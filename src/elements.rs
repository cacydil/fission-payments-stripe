//! Server-side objects for a customer-bound Stripe Payment Element.
//! Applications own the association between a signed-in user and a Customer.
//! Deliver secrets only to the same user over a private, non-cacheable response.
use super::{push_metadata, setup_intent, valid_stripe_id, validate_amount, SetupIntentResponse};
use crate::{CreateSetupIntent, SetupIntent, StripeClient, StripeError};
use serde::Deserialize;
use std::collections::BTreeMap;

pub(super) fn resource(id: &str, prefix: &str) -> bool {
    id.len() > prefix.len() && valid_stripe_id(id, prefix)
}

pub(super) fn require_id(id: &str, prefix: &str) -> Result<(), StripeError> {
    if !resource(id, prefix) {
        return Err(StripeError::InvalidRequest("resource ID"));
    }
    Ok(())
}

/// Create a card-only intent that the customer confirms in Elements.
/// Capture is automatic. No card is charged by the creation call.
pub struct CreateCardPayment {
    pub customer_id: String,
    pub amount_minor: i64,
    pub currency: String,
    pub metadata: BTreeMap<String, String>,
    pub idempotency_key: String,
}

/// A customer-bound PaymentIntent. A status of `requires_capture` is an
/// authorization only. This type deliberately omits Debug and Serialize.
#[derive(Deserialize)]
pub struct PaymentDetails {
    object: String,
    pub id: String,
    pub amount: i64,
    pub amount_received: i64,
    pub currency: String,
    pub customer: String,
    pub livemode: bool,
    pub status: String,
    pub metadata: BTreeMap<String, String>,
    pub client_secret: Option<String>,
}

impl PaymentDetails {
    fn checked(self) -> Result<Self, StripeError> {
        if self.object != "payment_intent"
            || !resource(&self.id, "pi_")
            || !resource(&self.customer, "cus_")
            || validate_amount(self.amount, &self.currency).is_err()
            || self.amount_received < 0
            || self.status.is_empty()
            || self.client_secret.as_deref().is_some_and(|s| {
                s.strip_prefix(&self.id)
                    .and_then(|s| s.strip_prefix("_secret_"))
                    .is_none_or(str::is_empty)
            })
        {
            return Err(StripeError::InvalidResponse("payment intent details"));
        }
        Ok(self)
    }

    /// Compare the full amount received and the original terms. Applications
    /// must also match the expected intent ID and any order metadata.
    pub fn paid_in_full(&self, customer: &str, amount: i64, currency: &str, live: bool) -> bool {
        self.status == "succeeded"
            && self.customer == customer
            && self.livemode == live
            && self.amount == amount
            && amount > 0
            && self.amount_received == amount
            && self.currency.eq_ignore_ascii_case(currency)
    }
}

/// A short-lived client secret used only by the authenticated customer.
#[derive(Deserialize)]
pub struct ElementSession {
    object: String,
    pub customer: String,
    pub livemode: bool,
    pub client_secret: String,
}

/// Which additional consent to request in the Payment Element. Redisplay
/// uses Stripe's default filter for methods previously saved for display.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SavePaymentMethod {
    Disabled,
    AskOnSession,
    AskOffSession,
}

#[derive(Deserialize)]
pub struct BillingCustomer {
    object: String,
    pub id: String,
    pub livemode: bool,
    pub metadata: BTreeMap<String, String>,
}

impl BillingCustomer {
    fn checked(self, id: Option<&str>) -> Result<Self, StripeError> {
        if self.object != "customer"
            || !resource(&self.id, "cus_")
            || id.is_some_and(|id| id != self.id)
        {
            return Err(StripeError::InvalidResponse("customer"));
        }
        Ok(self)
    }
}

/// Postal fields returned by a billing Address Element. Provide a complete
/// replacement so moving countries clears a stale region or line 2.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BillingAddress {
    pub line1: String,
    pub line2: Option<String>,
    #[serde(default, deserialize_with = "optional_text")]
    pub city: String,
    pub state: Option<String>,
    #[serde(default, deserialize_with = "optional_text")]
    pub postal_code: String,
    pub country: String,
}

// The Address Element may return null for fields unused in a country.
fn optional_text<'de, D: serde::Deserializer<'de>>(value: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(value)?.unwrap_or_default())
}

impl BillingAddress {
    pub fn validate(&self) -> Result<(), StripeError> {
        if self.country.len() != 2
            || !self.country.bytes().all(|c| c.is_ascii_uppercase())
            || self.line1.trim().is_empty()
            || [
                self.line1.as_str(),
                self.line2.as_deref().unwrap_or_default(),
                &self.city,
                self.state.as_deref().unwrap_or_default(),
                &self.postal_code,
            ]
            .iter()
            .any(|s| s.len() > 200 || s.chars().any(char::is_control))
        {
            return Err(StripeError::InvalidRequest("billing address"));
        }
        Ok(())
    }
}

impl StripeClient {
    pub async fn create_card_payment(
        &self,
        request: CreateCardPayment,
    ) -> Result<PaymentDetails, StripeError> {
        require_id(&request.customer_id, "cus_")?;
        validate_amount(request.amount_minor, &request.currency)?;
        let currency = request.currency.to_ascii_lowercase();
        let mut form = vec![
            ("customer".into(), request.customer_id.clone()),
            ("currency".into(), currency.clone()),
            ("amount".into(), request.amount_minor.to_string()),
            ("payment_method_types[]".into(), "card".into()),
            ("capture_method".into(), "automatic".into()),
        ];
        push_metadata(&mut form, "metadata", &request.metadata)?;
        let details = self
            .send_form::<PaymentDetails>("payment_intents", &request.idempotency_key, &form)
            .await?
            .checked()?;
        if details.customer != request.customer_id
            || details.amount != request.amount_minor
            || details.currency != currency
            || details.metadata != request.metadata
        {
            return Err(StripeError::InvalidResponse("payment intent binding"));
        }
        Ok(details)
    }

    pub async fn payment_details(&self, id: &str) -> Result<PaymentDetails, StripeError> {
        require_id(id, "pi_")?;
        let details = self
            .retrieve::<PaymentDetails>(&format!("payment_intents/{id}"))
            .await?
            .checked()?;
        if details.id != id {
            return Err(StripeError::InvalidResponse("payment intent ID"));
        }
        Ok(details)
    }

    /// Use with a deferred Element configured for mode setup, cards only
    /// and off-session use. Obtain explicit consent before this call.
    pub async fn create_card_setup_intent(
        &self,
        request: CreateSetupIntent,
    ) -> Result<SetupIntent, StripeError> {
        let customer = request.customer_id.as_deref().unwrap_or_default();
        require_id(customer, "cus_")?;
        let mut form = vec![
            ("customer".into(), customer.into()),
            ("usage".into(), "off_session".into()),
            ("payment_method_types[]".into(), "card".into()),
        ];
        push_metadata(&mut form, "metadata", &request.metadata)?;
        let setup = setup_intent(
            self.send_form::<SetupIntentResponse>("setup_intents", &request.idempotency_key, &form)
                .await?,
        )?;
        if setup.customer_id != request.customer_id
            || setup.metadata != request.metadata
            || !resource(&setup.id, "seti_")
            || setup
                .client_secret
                .as_deref()
                .is_none_or(|s| !s.starts_with(&format!("{}_secret_", setup.id)))
        {
            return Err(StripeError::InvalidResponse("setup intent binding"));
        }
        Ok(setup)
    }

    /// Create a new CustomerSession for one render. Never reuse a previous
    /// session key on reload. Card removal stays disabled.
    pub async fn element_session(
        &self,
        customer: &str,
        save: SavePaymentMethod,
        key: &str,
    ) -> Result<ElementSession, StripeError> {
        require_id(customer, "cus_")?;
        let features = "components[payment_element][features]";
        let mut form = vec![
            ("customer".into(), customer.into()),
            ("components[payment_element][enabled]".into(), "true".into()),
            (
                format!("{features}[payment_method_redisplay]"),
                "enabled".into(),
            ),
            (
                format!("{features}[payment_method_remove]"),
                "disabled".into(),
            ),
        ];
        if save != SavePaymentMethod::Disabled {
            let usage = if save == SavePaymentMethod::AskOnSession {
                "on_session"
            } else {
                "off_session"
            };
            form.push((format!("{features}[payment_method_save]"), "enabled".into()));
            form.push((
                format!("{features}[payment_method_save_usage]"),
                usage.into(),
            ));
        }
        let session: ElementSession = self.send_form("customer_sessions", key, &form).await?;
        if session.object != "customer_session"
            || session.customer != customer
            || session.client_secret.is_empty()
        {
            return Err(StripeError::InvalidResponse("customer session"));
        }
        Ok(session)
    }

    pub async fn create_billing_customer(
        &self,
        email: &str,
        metadata: &BTreeMap<String, String>,
        key: &str,
    ) -> Result<BillingCustomer, StripeError> {
        if email.trim().is_empty() || email.len() > 512 || email.chars().any(char::is_control) {
            return Err(StripeError::InvalidRequest("customer email"));
        }
        let mut form = vec![("email".into(), email.into())];
        push_metadata(&mut form, "metadata", metadata)?;
        let response = self
            .send_form::<BillingCustomer>("customers", key, &form)
            .await?
            .checked(None)?;
        if response.metadata != *metadata {
            return Err(StripeError::InvalidResponse("customer binding"));
        }
        Ok(response)
    }

    pub async fn billing_customer(&self, customer: &str) -> Result<BillingCustomer, StripeError> {
        require_id(customer, "cus_")?;
        self.retrieve::<BillingCustomer>(&format!("customers/{customer}"))
            .await?
            .checked(Some(customer))
    }

    /// Replace the billing address only after validating the customer belongs
    /// to the current account. Ask Stripe Tax to reject unusable locations.
    pub async fn update_tax_address(
        &self,
        customer: &str,
        address: BillingAddress,
        key: &str,
    ) -> Result<BillingCustomer, StripeError> {
        require_id(customer, "cus_")?;
        address.validate()?;
        let form = [
            ("address[line1]".into(), address.line1),
            ("address[line2]".into(), address.line2.unwrap_or_default()),
            ("address[city]".into(), address.city),
            ("address[postal_code]".into(), address.postal_code),
            ("address[state]".into(), address.state.unwrap_or_default()),
            ("address[country]".into(), address.country),
            ("tax[validate_location]".into(), "immediately".into()),
        ];
        self.send_form::<BillingCustomer>(&format!("customers/{customer}"), key, &form)
            .await?
            .checked(Some(customer))
    }
}
