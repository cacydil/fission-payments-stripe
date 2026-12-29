use crate::{test_http::endpoint, *};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn metadata() -> BTreeMap<String, String> {
    BTreeMap::from([("ref".into(), "example".into())])
}

fn payment() -> Value {
    json!({"object":"payment_intent","id":"pi_sample","customer":"cus_sample",
        "currency":"gbp","livemode":false,"amount":2000,"amount_received":0,
        "status":"requires_payment_method","client_secret":"pi_sample_secret_example",
        "metadata":metadata()})
}

fn invoice() -> Value {
    json!({"object":"invoice","id":"in_sample","customer":"cus_sample","currency":"gbp",
        "status":"draft","total":0,"amount_remaining":0,"livemode":false,"auto_advance":false,
        "automatic_tax":{"enabled":true},"metadata":metadata()})
}

#[tokio::test]
async fn card_flow_is_explicit_and_never_charges_on_creation() {
    let (client, calls) = endpoint(payment());
    let record = client
        .create_card_payment(CreateCardPayment {
            customer_id: "cus_sample".into(),
            currency: "GBP".into(),
            amount_minor: 2000,
            metadata: metadata(),
            idempotency_key: "payment-1".into(),
        })
        .await
        .unwrap();
    let r = calls.join().unwrap();
    assert_eq!(r.method, "POST");
    assert_eq!(r.path, "/v1/payment_intents");
    assert_eq!(r.key.as_deref(), Some("payment-1"));
    assert_eq!(r.fields["payment_method_types[]"], "card");
    assert_eq!(r.fields["capture_method"], "automatic");
    assert_eq!(r.fields["metadata[ref]"], "example");
    assert_eq!(r.fields["customer"], "cus_sample");
    assert_eq!(r.fields["currency"], "gbp");
    assert_eq!(r.fields["amount"], "2000");
    for absent in [
        "setup_future_usage",
        "confirm",
        "payment_method",
        "off_session",
        "automatic_payment_methods[enabled]",
    ] {
        assert!(!r.fields.contains_key(absent));
    }
    assert!(!record.paid_in_full("cus_sample", 2000, "gbp", false));
}

#[tokio::test]
async fn full_payment_needs_both_success_and_funds_received() {
    for (state, cents, paid) in [
        ("requires_capture", 2000, false),
        ("processing", 0, false),
        ("succeeded", 1900, false),
        ("succeeded", 2000, true),
    ] {
        let mut pi = payment();
        pi["status"] = json!(state);
        pi["amount_received"] = json!(cents);
        let (client, calls) = endpoint(pi);
        let result = client.payment_details("pi_sample").await.unwrap();
        assert_eq!(calls.join().unwrap().method, "GET");
        assert_eq!(result.paid_in_full("cus_sample", 2000, "GBP", false), paid);
        assert!(!result.paid_in_full("cus_other", 2000, "gbp", false));
        assert!(!result.paid_in_full("cus_sample", 2000, "EUR", false));
        assert!(!result.paid_in_full("cus_sample", 2000, "GBP", true));
    }
    let (client, calls) = endpoint(payment());
    assert!(client.payment_details("pi_other").await.is_err());
    calls.join().unwrap();
    let mut pi = payment();
    pi["client_secret"] = json!("pi_other_secret_invalid");
    let (client, calls) = endpoint(pi);
    assert!(client.payment_details("pi_sample").await.is_err());
    calls.join().unwrap();
}

#[tokio::test]
async fn setup_and_optional_saving_remain_separate() {
    let (client, calls) = endpoint(json!({"id":"seti_a","status":"requires_payment_method",
        "client_secret":"seti_a_secret_test","customer":"cus_sample","metadata":metadata()}));
    let setup = client
        .create_card_setup_intent(CreateSetupIntent {
            customer_id: Some("cus_sample".into()),
            metadata: metadata(),
            idempotency_key: "save".into(),
        })
        .await
        .unwrap();
    assert_eq!(setup.id, "seti_a");
    let r = calls.join().unwrap();
    assert_eq!(r.path, "/v1/setup_intents");
    assert_eq!(r.fields["payment_method_types[]"], "card");
    assert_eq!(r.fields["usage"], "off_session");
    for (save, usage) in [
        (SavePaymentMethod::Disabled, None),
        (SavePaymentMethod::AskOnSession, Some("on_session")),
        (SavePaymentMethod::AskOffSession, Some("off_session")),
    ] {
        let (client, calls) = endpoint(
            json!({"object":"customer_session","customer":"cus_sample","livemode":false,"client_secret":"example"}),
        );
        client
            .element_session("cus_sample", save, "new-page")
            .await
            .unwrap();
        let r = calls.join().unwrap();
        assert_eq!(r.path, "/v1/customer_sessions");
        let p = "components[payment_element][features]";
        assert_eq!(
            r.fields[&format!("{p}[payment_method_redisplay]")],
            "enabled"
        );
        assert_eq!(r.fields[&format!("{p}[payment_method_remove]")], "disabled");
        assert_eq!(
            r.fields
                .get(&format!("{p}[payment_method_save_usage]"))
                .map(String::as_str),
            usage
        );
    }
}

#[tokio::test]
async fn tax_address_updates_are_scoped_and_clear_previous_optional_fields() {
    let customer =
        json!({"object":"customer","id":"cus_sample","metadata":metadata(),"livemode":false});
    let (client, calls) = endpoint(customer.clone());
    client
        .create_billing_customer("buyer@example.test", &metadata(), "customer")
        .await
        .unwrap();
    assert_eq!(calls.join().unwrap().path, "/v1/customers");
    let (client, calls) = endpoint(customer.clone());
    assert!(client.billing_customer("cus_other").await.is_err());
    calls.join().unwrap();
    let (client, calls) = endpoint(customer);
    let mut address = BillingAddress {
        line1: "Sample Street".into(),
        line2: None,
        city: "Example".into(),
        state: None,
        postal_code: "00000".into(),
        country: "USA".into(),
    };
    assert!(address.validate().is_err());
    address.country = "US".into();
    client
        .update_tax_address("cus_sample", address, "address")
        .await
        .unwrap();
    let r = calls.join().unwrap();
    assert_eq!(r.path, "/v1/customers/cus_sample");
    assert_eq!(r.fields["address[line2]"], "");
    assert_eq!(r.fields["address[state]"], "");
    assert_eq!(r.fields["tax[validate_location]"], "immediately");
}

#[tokio::test]
async fn isolated_draft_and_explicit_price_item() {
    let (client, calls) = endpoint(invoice());
    client
        .create_draft_invoice(CreateDraftInvoice {
            customer_id: "cus_sample".into(),
            currency: "gbp".into(),
            automatic_tax: true,
            metadata: metadata(),
            idempotency_key: "draft".into(),
        })
        .await
        .unwrap();
    let r = calls.join().unwrap();
    assert_eq!(r.path, "/v1/invoices");
    assert_eq!(r.fields["auto_advance"], "false");
    assert_eq!(r.fields["pending_invoice_items_behavior"], "exclude");
    assert_eq!(r.fields["payment_settings[payment_method_types][]"], "card");
    let (client, calls) = endpoint(
        json!({"object":"price","type":"one_time","product":"prod_a","id":"price_a","active":true,"currency":"gbp","unit_amount":10,"livemode":false}),
    );
    let price = client.one_time_price("price_a").await.unwrap();
    assert_eq!(calls.join().unwrap().path, "/v1/prices/price_a");
    for (price, field, expected) in [
        (
            InvoiceItemPrice::Existing {
                price_id: price.id,
                quantity: 200,
            },
            "pricing[price]",
            "price_a",
        ),
        (
            InvoiceItemPrice::Exclusive {
                product_id: price.product,
                currency: price.currency,
                unit_amount: 2000,
            },
            "price_data[unit_amount]",
            "2000",
        ),
    ] {
        let (client, calls) = endpoint(
            json!({"object":"invoiceitem","id":"ii_a", "customer":"cus_sample","invoice":"in_sample"}),
        );
        let item = client
            .create_invoice_item(CreateInvoiceItem {
                invoice_id: "in_sample".into(),
                customer_id: "cus_sample".into(),
                metadata: metadata(),
                idempotency_key: "line".into(),
                price,
            })
            .await
            .unwrap();
        let r = calls.join().unwrap();
        assert_eq!(item, "ii_a");
        assert_eq!(r.path, "/v1/invoiceitems");
        assert_eq!(r.fields["invoice"], "in_sample");
        assert_eq!(r.fields[field], expected);
        assert_eq!(r.fields["discountable"], "false");
    }
}

#[tokio::test]
async fn attach_and_prove_the_exact_allocation() {
    let mut open = invoice();
    open["status"] = json!("open");
    open["total"] = json!(2000);
    open["amount_remaining"] = json!(2000);
    let (client, calls) = endpoint(open.clone());
    client
        .finalize_for_payment("in_sample", "finalize")
        .await
        .unwrap();
    let r = calls.join().unwrap();
    assert_eq!(r.path, "/v1/invoices/in_sample/finalize");
    assert_eq!(r.fields["auto_advance"], "false");
    let (client, calls) = endpoint(open.clone());
    assert!(client
        .attach_payment("in_sample", "pi_sample", "attach")
        .await
        .is_err());
    calls.join().unwrap();
    open["payments"] = json!({"data":[{"invoice":"in_sample","currency":"gbp","payment":{"type":"payment_intent","payment_intent":"pi_sample"},"status":"open","amount_paid":null}]});
    let (client, calls) = endpoint(open.clone());
    client
        .attach_payment("in_sample", "pi_sample", "attach")
        .await
        .unwrap();
    let r = calls.join().unwrap();
    assert_eq!(r.path, "/v1/invoices/in_sample/attach_payment");
    assert_eq!(r.fields["payment_intent"], "pi_sample");
    let mut pi = payment();
    pi["amount_received"] = json!(2000);
    pi["status"] = json!("succeeded");
    let (client, calls) = endpoint(pi);
    let details = client.payment_details("pi_sample").await.unwrap();
    calls.join().unwrap();
    open["status"] = json!("paid");
    open["amount_remaining"] = json!(0);
    open["amount_paid"] = json!(2000);
    open["payments"]["data"][0]["status"] = json!("paid");
    for (allocated, ok) in [(1950, false), (2000, true)] {
        open["payments"]["data"][0]["amount_paid"] = json!(allocated);
        let (client, calls) = endpoint(open.clone());
        let inv = client.invoice_for_payment("in_sample").await.unwrap();
        let r = calls.join().unwrap();
        assert_eq!(r.expansions, ["payments", "confirmation_secret"]);
        assert_eq!(inv.paid_by(&details), ok);
    }
}
