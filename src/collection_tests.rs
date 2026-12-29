use super::*;
use crate::{test_http::endpoint, BillingAddress};
use serde::Deserialize;
use serde_json::json;

fn draft() -> Value {
    json!({"object":"invoice","id":"in_sample","status":"draft","customer":"cus_sample",
           "currency":"gbp","livemode":false, "automatic_tax":{"enabled":false},
           "collection_method":"charge_automatically","auto_advance":false,"default_payment_method":"pm_saved",
           "amount_remaining":0,"total":0,"metadata":{"period":"example"}})
}

fn charge() -> CreatePeriodCharge<'static> {
    CreatePeriodCharge {
        customer_id: "cus_sample",
        invoice_id: "in_sample",
        amount: 310,
        currency: "gbp",
        start: 1000,
        end: 1999,
        description: "Recorded service",
        metadata: BTreeMap::new(),
        idempotency_key: "line-1",
    }
}

#[tokio::test]
async fn collection_is_separate_from_creating_an_inert_draft() {
    let (client, calls) = endpoint(draft());
    let invoice = client
        .create_collection_draft(
            CreateDraftInvoice {
                customer_id: "cus_sample".into(),
                currency: "GBP".into(),
                automatic_tax: false,
                metadata: BTreeMap::from([("period".into(), "example".into())]),
                idempotency_key: "invoice-1".into(),
            },
            "pm_saved",
            "Example period",
        )
        .await
        .unwrap();
    let post = calls.join().unwrap();
    assert_eq!(post.path, "/v1/invoices");
    assert_eq!(post.fields["default_payment_method"], "pm_saved");
    assert_eq!(post.fields["auto_advance"], "false");
    assert_eq!(post.fields["pending_invoice_items_behavior"], "exclude");
    assert_eq!(post.fields["description"], "Example period");
    let mut finalized = draft();
    finalized["status"] = json!("open");
    finalized["auto_advance"] = json!(true);
    let (client, calls) = endpoint(finalized.clone());
    client
        .finalize_for_collection(&invoice, "collect-1")
        .await
        .unwrap();
    let request = calls.join().unwrap();
    assert_eq!(request.path, "/v1/invoices/in_sample/finalize");
    assert_eq!(request.fields["auto_advance"], "true");
    assert_eq!(request.key.as_deref(), Some("collect-1"));

    finalized["default_payment_method"] = json!("pm_other");
    let (client, calls) = endpoint(finalized);
    assert!(client
        .finalize_for_collection(&invoice, "collect-2")
        .await
        .is_err());
    calls.join().unwrap();
}

#[tokio::test]
async fn fixed_period_amount_is_bound_to_the_draft_and_both_boundaries() {
    let mut item = json!({"object":"invoiceitem","id":"ii_sample","customer":"cus_sample","invoice":"in_sample",
        "currency":"gbp","amount":310,"period":{"start":1000,"end":1999}});
    let (client, calls) = endpoint(item.clone());
    assert_eq!(
        client.create_period_charge(charge()).await.unwrap(),
        "ii_sample"
    );
    let request = calls.join().unwrap();
    assert_eq!(request.path, "/v1/invoiceitems");
    assert_eq!(request.fields["discountable"], "false");
    assert_eq!(request.fields["period[start]"], "1000");
    assert_eq!(request.fields["period[end]"], "1999");
    assert_eq!(request.fields["invoice"], "in_sample");
    item["period"]["start"] = json!(900);
    let (client, calls) = endpoint(item);
    assert!(client.create_period_charge(charge()).await.is_err());
    calls.join().unwrap();
}

#[tokio::test]
async fn recovery_rejects_mixed_invoices_and_unbound_payment_methods() {
    let (client, calls) = endpoint(draft());
    let value = client.invoice_details("in_sample").await.unwrap();
    assert_eq!(calls.join().unwrap().path, "/v1/invoices/in_sample");
    assert_eq!(value.id(), "in_sample");
    for (invoice, valid) in [("in_sample", true), ("in_other", false)] {
        let (client, calls) = endpoint(json!({"object":"list","has_more":false,"data":[
            {"object":"line_item","id":"il_row","invoice":invoice}
        ]}));
        assert_eq!(
            client
                .invoice_lines("in_sample", 10, Some("il_before"))
                .await
                .is_ok(),
            valid
        );
        let request = calls.join().unwrap();
        assert_eq!(request.path, "/v1/invoices/in_sample/lines");
        assert_eq!(request.fields["starting_after"], "il_before");
        let (client, calls) = endpoint(
            json!({"object":"customer","id":"cus_sample","invoice_settings":{
                "default_payment_method":{"object":"payment_method","id":"pm_sample",
                "customer":if valid{"cus_sample"}else{"cus_other"}}
            }}),
        );
        assert_eq!(
            client
                .customer_with_invoice_default("cus_sample")
                .await
                .is_ok(),
            valid
        );
        assert_eq!(
            calls.join().unwrap().expansions,
            ["invoice_settings.default_payment_method"]
        );
    }
}

#[test]
fn unused_optional_address_fields_can_be_null() {
    let mut raw = json!({"line1":"Example","country":"IE","city":null,"postal_code":null});
    let address = BillingAddress::deserialize(&raw).unwrap();
    assert!(address.city.is_empty() && address.postal_code.is_empty());
    assert!(address.validate().is_ok());
    raw["city"] = json!(true);
    assert!(BillingAddress::deserialize(&raw).is_err());
}
