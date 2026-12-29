//! Card subscriptions confirmed with Elements. Create prices and subscriptions
//! with independent, stable idempotency keys and retain their IDs server-side.

use super::{
    elements::{require_id, resource},
    price, push_metadata, subscription, valid_price_interval_count, validate_amount, PriceResponse,
    SubscriptionResponse,
};
use crate::{
    StripeClient, StripeError, StripePrice, StripePriceInterval, StripePriceRecurring,
    StripeSubscription,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Whether the recurring unit price already includes tax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecurringTaxBehavior {
    Exclusive,
    Inclusive,
}

/// A recurring, licensed, per-unit Price with a new Product.
/// Applications that already have a Price can use its ID directly.
pub struct CreateRecurringPrice {
    pub product_name: String,
    pub currency: String,
    pub unit_amount: i64,
    pub recurring: StripePriceRecurring,
    pub tax_behavior: RecurringTaxBehavior,
    pub metadata: BTreeMap<String, String>,
    pub idempotency_key: String,
}

/// A single-item subscription. Stripe saves the card on the subscription
/// when payment succeeds. Obtain the customer's consent before creating it.
pub struct CreateDirectSubscription {
    pub customer_id: String,
    pub price_id: String,
    pub quantity: u64,
    pub automatic_tax: bool,
    pub metadata: BTreeMap<String, String>,
    pub idempotency_key: String,
}

/// Server-side subscription details, including the expanded latest invoice
/// and pending SetupIntent. The response can contain client secrets. It
/// deliberately does not implement Debug or Serialize.
pub struct PaymentSubscription {
    pub subscription: StripeSubscription,
    pub livemode: bool,
    pub automatic_tax: bool,
    raw: Value,
}

impl PaymentSubscription {
    /// Sensitive provider response for server-side invoice and item checks.
    pub fn as_json(&self) -> &Value {
        &self.raw
    }

    fn parse(raw: Value) -> Result<Self, StripeError> {
        let invalid = || StripeError::InvalidResponse("subscription details");
        let summary =
            subscription(SubscriptionResponse::deserialize(&raw).map_err(|_| invalid())?)?;
        let livemode = raw["livemode"].as_bool().ok_or_else(invalid)?;
        let automatic_tax = raw["automatic_tax"]["enabled"]
            .as_bool()
            .ok_or_else(invalid)?;
        if raw["object"] != "subscription"
            || raw["items"]["has_more"] != false
            || !resource(&summary.id, "sub_")
            || !resource(&summary.customer_id, "cus_")
        {
            return Err(invalid());
        }
        let invoice = &raw["latest_invoice"];
        if !invoice.is_null()
            && (invoice["object"] != "invoice"
                || !invoice["id"].as_str().is_some_and(|id| resource(id, "in_"))
                || invoice["customer"] != summary.customer_id
                || invoice["livemode"] != livemode
                || invoice["parent"]["subscription_details"]["subscription"] != summary.id
                || !invoice["payments"]["data"].is_array())
        {
            return Err(StripeError::InvalidResponse("latest invoice"));
        }
        let setup = &raw["pending_setup_intent"];
        if !setup.is_null()
            && (setup["object"] != "setup_intent"
                || !setup["id"].as_str().is_some_and(|id| resource(id, "seti_"))
                || setup["customer"] != summary.customer_id
                || setup["livemode"] != livemode)
        {
            return Err(StripeError::InvalidResponse("pending setup intent"));
        }
        Ok(Self {
            subscription: summary,
            livemode,
            automatic_tax,
            raw,
        })
    }
}

// The PaymentIntent is referenced by the default InvoicePayment. Expanding
// the whole intent from here would exceed Stripe's four-level expansion limit.
const EXPANSIONS: [&str; 3] = [
    "latest_invoice.confirmation_secret",
    "latest_invoice.payments",
    "pending_setup_intent",
];

impl StripeClient {
    /// Create a recurring Price and its Product in a single request.
    pub async fn create_recurring_price(
        &self,
        request: CreateRecurringPrice,
    ) -> Result<StripePrice, StripeError> {
        validate_amount(request.unit_amount, &request.currency)?;
        if !valid_price_interval_count(request.recurring.interval, request.recurring.interval_count)
            || request.product_name.trim().is_empty()
            || request.product_name.len() > 250
        {
            return Err(StripeError::InvalidRequest("recurring price"));
        }
        let interval = match request.recurring.interval {
            StripePriceInterval::Day => "day",
            StripePriceInterval::Week => "week",
            StripePriceInterval::Month => "month",
            StripePriceInterval::Year => "year",
        };
        let tax = match request.tax_behavior {
            RecurringTaxBehavior::Exclusive => "exclusive",
            RecurringTaxBehavior::Inclusive => "inclusive",
        };
        let currency = request.currency.to_ascii_lowercase();
        let mut form = vec![
            ("product_data[name]".into(), request.product_name),
            ("currency".into(), currency.clone()),
            ("unit_amount".into(), request.unit_amount.to_string()),
            ("tax_behavior".into(), tax.into()),
            ("billing_scheme".into(), "per_unit".into()),
            ("recurring[usage_type]".into(), "licensed".into()),
            ("recurring[interval]".into(), interval.into()),
            (
                "recurring[interval_count]".into(),
                request.recurring.interval_count.to_string(),
            ),
        ];
        push_metadata(&mut form, "metadata", &request.metadata)?;
        let raw: Value = self
            .send_form("prices", &request.idempotency_key, &form)
            .await?;
        let result = price(
            PriceResponse::deserialize(&raw)
                .map_err(|_| StripeError::InvalidResponse("recurring price"))?,
        )?;
        if !result.active
            || !resource(&result.id, "price_")
            || result.currency != currency
            || result.unit_amount != request.unit_amount
            || result.recurring != request.recurring
            || result.metadata != request.metadata
            || raw["tax_behavior"] != tax
            || raw["billing_scheme"] != "per_unit"
            || raw["recurring"]["usage_type"] != "licensed"
            || !raw["product"]
                .as_str()
                .is_some_and(|id| resource(id, "prod_"))
        {
            return Err(StripeError::InvalidResponse("recurring price binding"));
        }
        Ok(result)
    }

    /// Finalize the first invoice without implicitly confirming a charge.
    /// A zero-due invoice can instead require a pending SetupIntent.
    pub async fn create_direct_subscription(
        &self,
        request: CreateDirectSubscription,
    ) -> Result<PaymentSubscription, StripeError> {
        require_id(&request.customer_id, "cus_")?;
        require_id(&request.price_id, "price_")?;
        if request.quantity == 0 {
            return Err(StripeError::InvalidRequest("subscription item"));
        }
        let mut form = vec![
            ("customer".into(), request.customer_id.clone()),
            ("items[0][price]".into(), request.price_id.clone()),
            ("items[0][quantity]".into(), request.quantity.to_string()),
            ("collection_method".into(), "charge_automatically".into()),
            ("payment_behavior".into(), "default_incomplete".into()),
            ("billing_mode[type]".into(), "flexible".into()),
            (
                "payment_settings[payment_method_types][0]".into(),
                "card".into(),
            ),
            (
                "payment_settings[save_default_payment_method]".into(),
                "on_subscription".into(),
            ),
            (
                "automatic_tax[enabled]".into(),
                request.automatic_tax.to_string(),
            ),
        ];
        push_metadata(&mut form, "metadata", &request.metadata)?;
        form.extend(EXPANSIONS.map(|name| ("expand[]".into(), name.into())));
        let result = PaymentSubscription::parse(
            self.send_form("subscriptions", &request.idempotency_key, &form)
                .await?,
        )?;
        let summary = &result.subscription;
        if summary.customer_id != request.customer_id
            || summary.metadata != request.metadata
            || result.automatic_tax != request.automatic_tax
            || summary.items.len() != 1
            || summary.items[0].price_id != request.price_id
            || result.raw["items"]["data"][0]["quantity"].as_u64() != Some(request.quantity)
            || result.raw["collection_method"] != "charge_automatically"
            || result.raw["payment_settings"]["save_default_payment_method"] != "on_subscription"
            || result.raw["latest_invoice"].is_null()
        {
            return Err(StripeError::InvalidResponse("subscription binding"));
        }
        Ok(result)
    }

    /// Read the current invoice and pending setup without starting a payment.
    pub async fn subscription_for_payment(
        &self,
        id: &str,
    ) -> Result<PaymentSubscription, StripeError> {
        require_id(id, "sub_")?;
        let path = {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            for field in EXPANSIONS {
                query.append_pair("expand[]", field);
            }
            format!("subscriptions/{id}?{}", query.finish())
        };
        let result = PaymentSubscription::parse(self.retrieve(&path).await?)?;
        if result.subscription.id != id {
            return Err(StripeError::InvalidResponse("subscription identifier"));
        }
        Ok(result)
    }
}

/// Change the quantity of one existing, licensed subscription item. Reuse
/// exactly the same change and time for the preview and the confirmed update.
pub struct SubscriptionQuantityChange<'a> {
    pub customer_id: &'a str,
    pub subscription_id: &'a str,
    pub item_id: &'a str,
    pub quantity: u64,
    pub proration_date: i64,
}

/// Preview totals are advisory. Verify the resulting invoice before granting
/// additional service, even when the update request succeeds.
#[derive(Deserialize)]
pub struct QuantityPreview {
    object: String,
    pub customer: String,
    pub livemode: bool,
    pub currency: String,
    pub amount_due: u64,
}

impl SubscriptionQuantityChange<'_> {
    fn validate(&self) -> Result<(), StripeError> {
        require_id(self.customer_id, "cus_")?;
        require_id(self.subscription_id, "sub_")?;
        require_id(self.item_id, "si_")?;
        if self.quantity == 0 || self.proration_date <= 0 {
            return Err(StripeError::InvalidRequest("subscription quantity or time"));
        }
        Ok(())
    }

    fn matches(&self, raw: &Value) -> bool {
        let items = if raw["pending_update"].is_null() {
            &raw["items"]["data"]
        } else {
            &raw["pending_update"]["subscription_items"]
        };
        items.as_array().is_some_and(|items| {
            let mut matching = items.iter().filter(|item| item["id"] == self.item_id);
            matching
                .next()
                .is_some_and(|item| item["quantity"] == self.quantity)
                && matching.next().is_none()
        })
    }
}

impl StripeClient {
    /// Request a fresh invoice preview. No subscription or invoice is created.
    pub async fn preview_subscription_quantity(
        &self,
        change: &SubscriptionQuantityChange<'_>,
    ) -> Result<QuantityPreview, StripeError> {
        change.validate()?;
        let form = [
            ("customer", change.customer_id),
            ("subscription", change.subscription_id),
            ("subscription_details[items][0][id]", change.item_id),
            (
                "subscription_details[items][0][quantity]",
                &change.quantity.to_string(),
            ),
            ("subscription_details[proration_behavior]", "always_invoice"),
            (
                "subscription_details[proration_date]",
                &change.proration_date.to_string(),
            ),
        ];
        let response = self
            .form_request("invoices/create_preview")?
            .form(&form)
            .send()
            .await
            .map_err(StripeError::Transport)?;
        let result: QuantityPreview = super::decode_response(response).await?;
        if result.object != "invoice"
            || result.customer != change.customer_id
            || result.currency.len() != 3
            || !result.currency.bytes().all(|b| b.is_ascii_lowercase())
        {
            return Err(StripeError::InvalidResponse(
                "subscription quantity preview",
            ));
        }
        Ok(result)
    }

    /// Invoice the change immediately. A pending update still reports the old
    /// active quantity until the payment succeeds. Check the expanded invoice
    /// and subscription status before updating your application.
    pub async fn update_subscription_quantity(
        &self,
        change: &SubscriptionQuantityChange<'_>,
        idempotency_key: &str,
    ) -> Result<PaymentSubscription, StripeError> {
        change.validate()?;
        let mut form = vec![
            ("items[0][id]".into(), change.item_id.into()),
            ("items[0][quantity]".into(), change.quantity.to_string()),
            ("proration_behavior".into(), "always_invoice".into()),
            ("proration_date".into(), change.proration_date.to_string()),
            ("payment_behavior".into(), "pending_if_incomplete".into()),
        ];
        form.extend(EXPANSIONS.map(|name| ("expand[]".into(), name.into())));
        let path = format!("subscriptions/{}", change.subscription_id);
        let result =
            PaymentSubscription::parse(self.send_form(&path, idempotency_key, &form).await?)?;
        if result.subscription.id != change.subscription_id
            || result.subscription.customer_id != change.customer_id
            || !change.matches(result.as_json())
        {
            return Err(StripeError::InvalidResponse(
                "subscription quantity binding",
            ));
        }
        Ok(result)
    }
}

#[cfg(test)]
#[path = "subscriptions_tests.rs"]
mod tests;
