use super::*;
use crate::{test_http::endpoint, StripeClientConfig, SubscriptionState};
use serde_json::json;

fn monthly() -> CreateRecurringPrice {
    CreateRecurringPrice {
        product_name: "Monthly plan".into(),
        currency: "USD".into(),
        unit_amount: 1299,
        recurring: StripePriceRecurring {
            interval: StripePriceInterval::Month,
            interval_count: 1,
        },
        tax_behavior: RecurringTaxBehavior::Exclusive,
        metadata: BTreeMap::from([("plan".into(), "monthly".into())]),
        idempotency_key: "new-price".into(),
    }
}

fn create() -> CreateDirectSubscription {
    CreateDirectSubscription {
        customer_id: "cus_example".into(),
        price_id: "price_monthly".into(),
        quantity: 3,
        automatic_tax: true,
        metadata: BTreeMap::from([("order".into(), "first".into())]),
        idempotency_key: "new-subscription".into(),
    }
}

fn result() -> Value {
    json!({
        "object":"subscription", "id":"sub_example", "customer":"cus_example",
        "livemode":false, "automatic_tax":{"enabled":true},
        "collection_method":"charge_automatically","payment_settings":{"save_default_payment_method":"on_subscription"},
        "created":1000, "cancel_at_period_end":false, "status":"incomplete",
        "metadata":{"order":"first"},
        "items":{"has_more":false, "data":[{"price":{"id":"price_monthly"}, "quantity":3, "current_period_end":2000}]},
        "latest_invoice":{
            "object":"invoice", "id":"in_example", "customer":"cus_example", "livemode":false,
            "parent":{"subscription_details":{"subscription":"sub_example"}},
            "confirmation_secret":{"type":"payment_intent","client_secret":"example-only"},
            "payments":{"has_more":false, "data":[{"payment":{"type":"payment_intent","payment_intent":"pi_example"}}]}
        },
        "pending_setup_intent":null
    })
}

#[tokio::test]
async fn recurring_price_creates_its_product_and_checks_the_price() {
    let price = json!({
        "object":"price", "id":"price_monthly", "product":"prod_example", "active":true,
        "type":"recurring", "tax_behavior":"exclusive", "billing_scheme":"per_unit",
        "currency":"usd", "unit_amount":1299, "metadata":{"plan":"monthly"},
        "recurring":{"interval":"month","interval_count":1,"usage_type":"licensed"}
    });
    let (client, task) = endpoint(price.clone());
    let created = client.create_recurring_price(monthly()).await.unwrap();
    assert_eq!(created.id, "price_monthly");
    let request = task.join().unwrap();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/prices");
    assert_eq!(request.key.as_deref(), Some("new-price"));
    assert_eq!(request.fields["product_data[name]"], "Monthly plan");
    assert_eq!(request.fields["currency"], "usd");
    assert_eq!(request.fields["unit_amount"], "1299");
    assert_eq!(request.fields["tax_behavior"], "exclusive");
    assert_eq!(request.fields["recurring[interval]"], "month");
    assert_eq!(request.fields["recurring[interval_count]"], "1");
    assert_eq!(request.fields["metadata[plan]"], "monthly");
    let mut changed = price;
    changed["unit_amount"] = json!(1);
    let (client, task) = endpoint(changed);
    assert!(matches!(
        client.create_recurring_price(monthly()).await,
        Err(StripeError::InvalidResponse(_))
    ));
    task.join().unwrap();
}

#[tokio::test]
async fn creates_incomplete_subscription_then_recovers_intents_by_id() {
    let (client, task) = endpoint(result());
    let created = client.create_direct_subscription(create()).await.unwrap();
    assert_eq!(created.subscription.state, SubscriptionState::Incomplete);
    assert_eq!(
        created.as_json()["latest_invoice"]["payments"]["data"][0]["payment"]["payment_intent"],
        "pi_example"
    );
    let request = task.join().unwrap();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/subscriptions");
    assert_eq!(request.key.as_deref(), Some("new-subscription"));
    assert_eq!(request.fields["customer"], "cus_example");
    assert_eq!(request.fields["items[0][price]"], "price_monthly");
    assert_eq!(request.fields["items[0][quantity]"], "3");
    assert_eq!(request.fields["payment_behavior"], "default_incomplete");
    assert_eq!(request.fields["billing_mode[type]"], "flexible");
    assert_eq!(request.fields["collection_method"], "charge_automatically");
    assert_eq!(
        request.fields["payment_settings[save_default_payment_method]"],
        "on_subscription"
    );
    assert_eq!(
        request.fields["payment_settings[payment_method_types][0]"],
        "card"
    );
    assert_eq!(request.fields["automatic_tax[enabled]"], "true");
    assert_eq!(request.fields["metadata[order]"], "first");
    let expected = [
        "latest_invoice.confirmation_secret",
        "latest_invoice.payments",
        "pending_setup_intent",
    ];
    assert_eq!(request.expansions, expected);

    let mut value = result();
    value["status"] = json!("active");
    value["latest_invoice"]["confirmation_secret"] = Value::Null;
    value["latest_invoice"]["payments"]["data"] = json!([]);
    value["pending_setup_intent"] = json!({
        "id":"seti_example","object":"setup_intent","livemode":false,
        "customer":"cus_example","status":"requires_payment_method"
    });
    let (client, task) = endpoint(value);
    let fetched = client
        .subscription_for_payment("sub_example")
        .await
        .unwrap();
    assert_eq!(
        fetched.as_json()["pending_setup_intent"]["id"],
        "seti_example"
    );
    let request = task.join().unwrap();
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, "/v1/subscriptions/sub_example");
    assert_eq!(request.key, None);
    assert_eq!(request.expansions, expected);
}

#[tokio::test]
async fn rejects_inconsistent_and_unbound_objects() {
    for (field, wrong) in [
        ("/metadata/order", json!("other")),
        ("/items/data/0/quantity", json!(1)),
        ("/items/data/0/price/id", json!("price_other")),
        ("/automatic_tax/enabled", json!(false)),
        ("/latest_invoice/customer", json!("cus_other")),
        ("/latest_invoice/livemode", json!(true)),
        (
            "/latest_invoice/parent/subscription_details/subscription",
            json!("sub_other"),
        ),
        ("/pending_setup_intent", json!("seti_unexpanded")),
    ] {
        let mut value = result();
        *value.pointer_mut(field).unwrap() = wrong;
        let (client, task) = endpoint(value);
        assert!(
            matches!(
                client.create_direct_subscription(create()).await,
                Err(StripeError::InvalidResponse(_))
            ),
            "{field}"
        );
        task.join().unwrap();
    }
    let (client, task) = endpoint(result());
    assert!(matches!(
        client.subscription_for_payment("sub_other").await,
        Err(StripeError::InvalidResponse(_))
    ));
    task.join().unwrap();
}

#[tokio::test]
async fn invalid_input_fails_before_network() {
    let config = StripeClientConfig::with_api_base(
        ["sk", "test", "unused"].join("_"),
        "http://127.0.0.1:1/v1/",
    )
    .unwrap();
    let client = StripeClient::new(config).unwrap();
    let mut price = monthly();
    price.recurring.interval_count = 0;
    assert!(matches!(
        client.create_recurring_price(price).await,
        Err(StripeError::InvalidRequest(_))
    ));
    let mut request = create();
    request.quantity = 0;
    assert!(matches!(
        client.create_direct_subscription(request).await,
        Err(StripeError::InvalidRequest(_))
    ));
    for id in [
        "sub_",
        "sub_fake?expand=secret",
        "sub_one/other",
        "price_example",
    ] {
        assert!(matches!(
            client.subscription_for_payment(id).await,
            Err(StripeError::InvalidRequest(_))
        ));
    }
}

fn change() -> SubscriptionQuantityChange<'static> {
    SubscriptionQuantityChange {
        customer_id: "cus_example",
        subscription_id: "sub_example",
        item_id: "si_target",
        quantity: 7,
        proration_date: 1550,
    }
}

#[tokio::test]
async fn quantity_preview_and_update_share_the_same_item_and_time() {
    let (client, calls) = endpoint(json!({"object":"invoice","customer":"cus_example",
        "livemode":false, "currency":"usd", "amount_due": 163}));
    let preview = client
        .preview_subscription_quantity(&change())
        .await
        .unwrap();
    assert_eq!(preview.amount_due, 163);
    let read = calls.join().unwrap();
    assert_eq!(read.method, "POST");
    assert_eq!(read.path, "/v1/invoices/create_preview");
    assert!(read.key.is_none());
    assert_eq!(read.fields["customer"], "cus_example");
    assert_eq!(read.fields["subscription"], "sub_example");
    assert_eq!(
        read.fields["subscription_details[items][0][id]"],
        "si_target"
    );
    assert_eq!(read.fields["subscription_details[items][0][quantity]"], "7");
    assert_eq!(
        read.fields["subscription_details[proration_behavior]"],
        "always_invoice"
    );
    assert_eq!(read.fields["subscription_details[proration_date]"], "1550");

    for pending in [true, false] {
        let mut sub = result();
        sub["status"] = json!("active");
        sub["items"]["data"][0]["id"] = json!("si_target");
        if pending {
            sub["pending_update"] = json!({"subscription_items":[{"id":"si_target","quantity":7}]});
        } else {
            sub["items"]["data"][0]["quantity"] = json!(7);
        }
        let (client, calls) = endpoint(sub);
        let updated = client
            .update_subscription_quantity(&change(), "change-1")
            .await
            .unwrap();
        assert_eq!(
            updated.as_json()["items"]["data"][0]["quantity"],
            if pending { 3 } else { 7 }
        );
        let write = calls.join().unwrap();
        assert_eq!(write.method, "POST");
        assert_eq!(write.path, "/v1/subscriptions/sub_example");
        assert_eq!(write.key.as_deref(), Some("change-1"));
        assert_eq!(
            write.fields["items[0][id]"],
            read.fields["subscription_details[items][0][id]"]
        );
        assert_eq!(
            write.fields["items[0][quantity]"],
            read.fields["subscription_details[items][0][quantity]"]
        );
        assert_eq!(
            write.fields["proration_date"],
            read.fields["subscription_details[proration_date]"]
        );
        assert_eq!(write.fields["proration_behavior"], "always_invoice");
        assert_eq!(write.fields["payment_behavior"], "pending_if_incomplete");
        assert_eq!(write.expansions, EXPANSIONS);
    }
}

#[tokio::test]
async fn quantity_changes_reject_wrong_customers_items_and_unapplied_targets() {
    let (client, calls) = endpoint(json!({"object":"invoice","customer":"cus_other",
        "livemode":false, "currency":"usd", "amount_due": 163}));
    assert!(client
        .preview_subscription_quantity(&change())
        .await
        .is_err());
    calls.join().unwrap();
    for update in [
        Value::Null,
        json!({"subscription_items":[{"id":"si_other","quantity":7}]}),
        json!({"subscription_items":[{"id":"si_target","quantity":6}]}),
    ] {
        let mut sub = result();
        sub["items"]["data"][0]["id"] = json!("si_target");
        sub["pending_update"] = update;
        let (client, calls) = endpoint(sub);
        assert!(client
            .update_subscription_quantity(&change(), "change-1")
            .await
            .is_err());
        calls.join().unwrap();
    }
}
