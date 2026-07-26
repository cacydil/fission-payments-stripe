use std::{collections::BTreeMap, time::Duration};

use async_trait::async_trait;
use reqwest::{Client, Response};
use serde::Deserialize;
use url::Url;
use zeroize::Zeroizing;

use crate::{
    CheckoutMode, CheckoutSession, CreateCheckoutSession, CreatePaymentIntent, CreatePortalSession,
    CreateSetupIntent, PaymentIntent, PaymentMethodDetails, PortalSession, SetupIntent,
    StripeError, StripeSubscription, SubscriptionItem, SubscriptionState, STRIPE_API_VERSION,
};

const DEFAULT_API_BASE: &str = "https://api.stripe.com/v1/";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_METADATA_ENTRIES: usize = 32;
const MAX_FIELD_BYTES: usize = 512;

pub struct StripeClientConfig {
    secret_key: Zeroizing<String>,
    api_base: Url,
    api_version: String,
    timeout: Duration,
}

impl StripeClientConfig {
    pub fn new(secret_key: impl Into<String>) -> Result<Self, StripeError> {
        Self::with_api_base(secret_key, DEFAULT_API_BASE)
    }

    pub fn with_api_base(
        secret_key: impl Into<String>,
        api_base: impl AsRef<str>,
    ) -> Result<Self, StripeError> {
        let secret_key = secret_key.into();
        if !(secret_key.starts_with("sk_test_") || secret_key.starts_with("sk_live_"))
            || secret_key.len() > MAX_FIELD_BYTES
        {
            return Err(StripeError::InvalidConfiguration("secret key"));
        }
        let api_base = Url::parse(api_base.as_ref())
            .map_err(|_| StripeError::InvalidConfiguration("API base URL"))?;
        if api_base.scheme() != "https"
            && !(api_base.scheme() == "http"
                && matches!(api_base.host_str(), Some("127.0.0.1" | "localhost" | "::1")))
        {
            return Err(StripeError::InvalidConfiguration("API base URL"));
        }
        Ok(Self {
            secret_key: Zeroizing::new(secret_key),
            api_base,
            api_version: STRIPE_API_VERSION.to_owned(),
            timeout: DEFAULT_TIMEOUT,
        })
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Result<Self, StripeError> {
        if timeout.is_zero() || timeout > Duration::from_secs(120) {
            return Err(StripeError::InvalidConfiguration("request timeout"));
        }
        self.timeout = timeout;
        Ok(self)
    }
}

impl std::fmt::Debug for StripeClientConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StripeClientConfig")
            .field("secret_key", &"<redacted>")
            .field("api_base", &self.api_base)
            .field("api_version", &self.api_version)
            .field("timeout", &self.timeout)
            .finish()
    }
}

pub struct StripeClient {
    http: Client,
    config: StripeClientConfig,
}

impl StripeClient {
    pub fn new(config: StripeClientConfig) -> Result<Self, StripeError> {
        let http = Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(StripeError::Transport)?;
        Ok(Self { http, config })
    }

    fn endpoint(&self, path: &str) -> Result<Url, StripeError> {
        self.config
            .api_base
            .join(path)
            .map_err(|_| StripeError::InvalidConfiguration("API endpoint"))
    }

    async fn send_form<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        idempotency_key: &str,
        form: &[(String, String)],
    ) -> Result<T, StripeError> {
        validate_idempotency_key(idempotency_key)?;
        let response = self
            .http
            .post(self.endpoint(path)?)
            .bearer_auth(self.config.secret_key.as_str())
            .header("Stripe-Version", &self.config.api_version)
            .header("Idempotency-Key", idempotency_key)
            .form(form)
            .send()
            .await
            .map_err(StripeError::Transport)?;
        decode_response(response).await
    }

    async fn retrieve<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, StripeError> {
        let response = self
            .http
            .get(self.endpoint(path)?)
            .bearer_auth(self.config.secret_key.as_str())
            .header("Stripe-Version", &self.config.api_version)
            .send()
            .await
            .map_err(StripeError::Transport)?;
        decode_response(response).await
    }
}

#[async_trait]
pub trait StripeTransport: Send + Sync {
    async fn create_payment_intent(
        &self,
        request: CreatePaymentIntent,
    ) -> Result<PaymentIntent, StripeError>;
    async fn retrieve_payment_intent(&self, id: &str) -> Result<PaymentIntent, StripeError>;
    async fn create_setup_intent(
        &self,
        request: CreateSetupIntent,
    ) -> Result<SetupIntent, StripeError>;
    async fn retrieve_setup_intent(&self, id: &str) -> Result<SetupIntent, StripeError>;
    async fn retrieve_payment_method(&self, id: &str) -> Result<PaymentMethodDetails, StripeError>;
    async fn create_checkout_session(
        &self,
        request: CreateCheckoutSession,
    ) -> Result<CheckoutSession, StripeError>;
    async fn create_portal_session(
        &self,
        request: CreatePortalSession,
    ) -> Result<PortalSession, StripeError>;
    async fn retrieve_subscription(&self, id: &str) -> Result<StripeSubscription, StripeError>;
}

#[async_trait]
impl StripeTransport for StripeClient {
    async fn create_payment_intent(
        &self,
        request: CreatePaymentIntent,
    ) -> Result<PaymentIntent, StripeError> {
        validate_amount(request.amount_minor, &request.currency)?;
        validate_optional_id(request.customer_id.as_deref(), "cus_")?;
        validate_optional_id(request.payment_method_id.as_deref(), "pm_")?;
        if request.off_session && !request.confirm {
            return Err(StripeError::InvalidRequest(
                "off-session intents must be confirmed",
            ));
        }
        let mut form = vec![
            ("amount".into(), request.amount_minor.to_string()),
            ("currency".into(), request.currency.to_ascii_lowercase()),
            ("automatic_payment_methods[enabled]".into(), "true".into()),
        ];
        push_optional(&mut form, "receipt_email", request.receipt_email);
        push_optional(&mut form, "customer", request.customer_id);
        push_optional(&mut form, "payment_method", request.payment_method_id);
        if request.confirm {
            form.push(("confirm".into(), "true".into()));
        }
        if request.off_session {
            form.push(("off_session".into(), "true".into()));
        }
        push_metadata(&mut form, "metadata", &request.metadata)?;
        let response: PaymentIntentResponse = self
            .send_form("payment_intents", &request.idempotency_key, &form)
            .await?;
        payment_intent(response)
    }

    async fn retrieve_payment_intent(&self, id: &str) -> Result<PaymentIntent, StripeError> {
        validate_stripe_id(id, "pi_")?;
        payment_intent(self.retrieve(&format!("payment_intents/{id}")).await?)
    }

    async fn create_setup_intent(
        &self,
        request: CreateSetupIntent,
    ) -> Result<SetupIntent, StripeError> {
        validate_optional_id(request.customer_id.as_deref(), "cus_")?;
        let mut form = vec![
            ("automatic_payment_methods[enabled]".into(), "true".into()),
            ("usage".into(), "off_session".into()),
        ];
        push_optional(&mut form, "customer", request.customer_id);
        push_metadata(&mut form, "metadata", &request.metadata)?;
        let response: SetupIntentResponse = self
            .send_form("setup_intents", &request.idempotency_key, &form)
            .await?;
        setup_intent(response)
    }

    async fn retrieve_setup_intent(&self, id: &str) -> Result<SetupIntent, StripeError> {
        validate_stripe_id(id, "seti_")?;
        setup_intent(self.retrieve(&format!("setup_intents/{id}")).await?)
    }

    async fn retrieve_payment_method(&self, id: &str) -> Result<PaymentMethodDetails, StripeError> {
        validate_stripe_id(id, "pm_")?;
        let response: PaymentMethodResponse =
            self.retrieve(&format!("payment_methods/{id}")).await?;
        Ok(response.into())
    }

    async fn create_checkout_session(
        &self,
        request: CreateCheckoutSession,
    ) -> Result<CheckoutSession, StripeError> {
        validate_stripe_id(&request.price_id, "price_")?;
        if request.quantity == 0 || request.quantity > 100 {
            return Err(StripeError::InvalidRequest("checkout quantity"));
        }
        validate_return_url(&request.success_url)?;
        validate_return_url(&request.cancel_url)?;
        validate_optional_id(request.customer_id.as_deref(), "cus_")?;
        let mut form = vec![
            (
                "mode".into(),
                match request.mode {
                    CheckoutMode::Payment => "payment",
                    CheckoutMode::Subscription => "subscription",
                }
                .into(),
            ),
            ("success_url".into(), request.success_url),
            ("cancel_url".into(), request.cancel_url),
            ("line_items[0][price]".into(), request.price_id),
            (
                "line_items[0][quantity]".into(),
                request.quantity.to_string(),
            ),
        ];
        push_optional(&mut form, "customer", request.customer_id);
        push_optional(&mut form, "customer_email", request.customer_email);
        push_optional(
            &mut form,
            "client_reference_id",
            request.client_reference_id,
        );
        push_metadata(&mut form, "metadata", &request.metadata)?;
        if request.mode == CheckoutMode::Subscription {
            push_metadata(
                &mut form,
                "subscription_data[metadata]",
                &request.subscription_metadata,
            )?;
        } else if !request.subscription_metadata.is_empty() {
            return Err(StripeError::InvalidRequest(
                "subscription metadata requires subscription mode",
            ));
        }
        let response: CheckoutSessionResponse = self
            .send_form("checkout/sessions", &request.idempotency_key, &form)
            .await?;
        checkout_session(response)
    }

    async fn create_portal_session(
        &self,
        request: CreatePortalSession,
    ) -> Result<PortalSession, StripeError> {
        validate_stripe_id(&request.customer_id, "cus_")?;
        validate_return_url(&request.return_url)?;
        let response: PortalSessionResponse = self
            .send_form(
                "billing_portal/sessions",
                &request.idempotency_key,
                &[
                    ("customer".into(), request.customer_id),
                    ("return_url".into(), request.return_url),
                ],
            )
            .await?;
        if !valid_stripe_id(&response.id, "bps_") || !valid_hosted_url(&response.url) {
            return Err(StripeError::InvalidResponse("portal session"));
        }
        Ok(PortalSession {
            id: response.id,
            url: response.url,
        })
    }

    async fn retrieve_subscription(&self, id: &str) -> Result<StripeSubscription, StripeError> {
        validate_stripe_id(id, "sub_")?;
        let response: SubscriptionResponse = self.retrieve(&format!("subscriptions/{id}")).await?;
        subscription(response)
    }
}

#[derive(Deserialize)]
struct PaymentIntentResponse {
    id: String,
    client_secret: Option<String>,
    status: String,
}

#[derive(Deserialize)]
struct SetupIntentResponse {
    id: String,
    client_secret: Option<String>,
    status: String,
    payment_method: Option<serde_json::Value>,
    customer: Option<serde_json::Value>,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct PaymentMethodResponse {
    id: String,
    #[serde(rename = "type")]
    method_type: String,
    card: Option<CardResponse>,
}

#[derive(Deserialize)]
struct CardResponse {
    last4: Option<String>,
    exp_month: Option<i16>,
    exp_year: Option<i16>,
    wallet: Option<WalletResponse>,
}

#[derive(Deserialize)]
struct WalletResponse {
    #[serde(rename = "type")]
    wallet_type: Option<String>,
}

#[derive(Deserialize)]
struct CheckoutSessionResponse {
    id: String,
    url: Option<String>,
    status: Option<String>,
    payment_status: Option<String>,
    payment_intent: Option<serde_json::Value>,
    subscription: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct PortalSessionResponse {
    id: String,
    url: String,
}

#[derive(Deserialize)]
struct SubscriptionResponse {
    id: String,
    customer: serde_json::Value,
    status: String,
    cancel_at_period_end: bool,
    created: i64,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
    items: SubscriptionItemsResponse,
}

#[derive(Deserialize)]
struct SubscriptionItemsResponse {
    data: Vec<SubscriptionItemResponse>,
}

#[derive(Deserialize)]
struct SubscriptionItemResponse {
    quantity: Option<u64>,
    current_period_end: i64,
    price: StripeIdResponse,
}

#[derive(Deserialize)]
struct StripeIdResponse {
    id: String,
}

#[derive(Deserialize)]
struct StripeErrorResponse {
    error: StripeErrorObject,
}

#[derive(Deserialize)]
struct StripeErrorObject {
    code: Option<String>,
}

fn payment_intent(response: PaymentIntentResponse) -> Result<PaymentIntent, StripeError> {
    if !valid_stripe_id(&response.id, "pi_") || response.status.is_empty() {
        return Err(StripeError::InvalidResponse("payment intent"));
    }
    Ok(PaymentIntent {
        id: response.id,
        client_secret: nonempty(response.client_secret),
        status: response.status,
    })
}

fn setup_intent(response: SetupIntentResponse) -> Result<SetupIntent, StripeError> {
    if !valid_stripe_id(&response.id, "seti_") || response.status.is_empty() {
        return Err(StripeError::InvalidResponse("setup intent"));
    }
    Ok(SetupIntent {
        id: response.id,
        client_secret: nonempty(response.client_secret),
        status: response.status,
        payment_method_id: response.payment_method.and_then(stripe_id_from_value),
        customer_id: response.customer.and_then(stripe_id_from_value),
        metadata: response.metadata,
    })
}

fn checkout_session(response: CheckoutSessionResponse) -> Result<CheckoutSession, StripeError> {
    let url = response
        .url
        .filter(|url| valid_hosted_url(url))
        .ok_or(StripeError::InvalidResponse("checkout URL"))?;
    if !valid_stripe_id(&response.id, "cs_") {
        return Err(StripeError::InvalidResponse("checkout session"));
    }
    Ok(CheckoutSession {
        id: response.id,
        url,
        status: response.status,
        payment_status: response.payment_status,
        payment_intent_id: response.payment_intent.and_then(stripe_id_from_value),
        subscription_id: response.subscription.and_then(stripe_id_from_value),
    })
}

fn subscription(response: SubscriptionResponse) -> Result<StripeSubscription, StripeError> {
    if !valid_stripe_id(&response.id, "sub_") || response.created <= 0 {
        return Err(StripeError::InvalidResponse("subscription"));
    }
    let customer_id = stripe_id_from_value(response.customer)
        .filter(|id| valid_stripe_id(id, "cus_"))
        .ok_or(StripeError::InvalidResponse("subscription customer"))?;
    let state = match response.status.as_str() {
        "active" => SubscriptionState::Active,
        "trialing" => SubscriptionState::Trialing,
        "past_due" => SubscriptionState::PastDue,
        "unpaid" => SubscriptionState::Unpaid,
        "incomplete" => SubscriptionState::Incomplete,
        "incomplete_expired" => SubscriptionState::IncompleteExpired,
        "paused" => SubscriptionState::Paused,
        "canceled" => SubscriptionState::Cancelled,
        _ => SubscriptionState::Unknown,
    };
    let mut items = Vec::with_capacity(response.items.data.len().min(16));
    if response.items.data.is_empty() || response.items.data.len() > 16 {
        return Err(StripeError::InvalidResponse("subscription items"));
    }
    for item in response.items.data {
        if !valid_stripe_id(&item.price.id, "price_") || item.current_period_end <= 0 {
            return Err(StripeError::InvalidResponse("subscription item"));
        }
        items.push(SubscriptionItem {
            price_id: item.price.id,
            quantity: item.quantity.unwrap_or(1),
            current_period_end_unix_seconds: item.current_period_end,
        });
    }
    Ok(StripeSubscription {
        id: response.id,
        customer_id,
        state,
        cancel_at_period_end: response.cancel_at_period_end,
        created_unix_seconds: response.created,
        metadata: response.metadata,
        items,
    })
}

async fn decode_response<T: for<'de> Deserialize<'de>>(
    response: Response,
) -> Result<T, StripeError> {
    let status = response.status();
    let request_id = response
        .headers()
        .get("request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if !status.is_success() {
        let provider_code = response
            .json::<StripeErrorResponse>()
            .await
            .ok()
            .and_then(|response| response.error.code);
        return Err(StripeError::Rejected {
            status: status.as_u16(),
            provider_code,
            request_id,
        });
    }
    response.json().await.map_err(StripeError::Transport)
}

fn validate_amount(amount: i64, currency: &str) -> Result<(), StripeError> {
    if amount <= 0 {
        return Err(StripeError::InvalidRequest("amount"));
    }
    if currency.len() != 3 || !currency.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return Err(StripeError::InvalidRequest("currency"));
    }
    Ok(())
}

fn validate_idempotency_key(value: &str) -> Result<(), StripeError> {
    if value.is_empty() || value.len() > 255 || !value.is_ascii() {
        return Err(StripeError::InvalidRequest("idempotency key"));
    }
    Ok(())
}

fn validate_optional_id(value: Option<&str>, prefix: &str) -> Result<(), StripeError> {
    if value.is_some_and(|value| !valid_stripe_id(value, prefix)) {
        return Err(StripeError::InvalidRequest("Stripe identifier"));
    }
    Ok(())
}

fn validate_stripe_id(value: &str, prefix: &str) -> Result<(), StripeError> {
    if !valid_stripe_id(value, prefix) {
        return Err(StripeError::InvalidRequest("Stripe identifier"));
    }
    Ok(())
}

fn valid_stripe_id(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix)
        && value.len() <= 255
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn validate_return_url(value: &str) -> Result<(), StripeError> {
    let url = Url::parse(value).map_err(|_| StripeError::InvalidRequest("return URL"))?;
    if url.scheme() == "https"
        || (url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1")))
    {
        Ok(())
    } else {
        Err(StripeError::InvalidRequest("return URL"))
    }
}

fn valid_hosted_url(value: &str) -> bool {
    Url::parse(value)
        .ok()
        .is_some_and(|url| url.scheme() == "https")
}

fn push_optional(form: &mut Vec<(String, String)>, key: &str, value: Option<String>) {
    if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
        form.push((key.to_owned(), value));
    }
}

fn push_metadata(
    form: &mut Vec<(String, String)>,
    prefix: &str,
    metadata: &BTreeMap<String, String>,
) -> Result<(), StripeError> {
    if metadata.len() > MAX_METADATA_ENTRIES {
        return Err(StripeError::InvalidRequest("metadata"));
    }
    for (key, value) in metadata {
        if key.is_empty()
            || key.len() > 40
            || value.is_empty()
            || value.len() > MAX_FIELD_BYTES
            || !key.is_ascii()
        {
            return Err(StripeError::InvalidRequest("metadata"));
        }
        form.push((format!("{prefix}[{key}]"), value.clone()));
    }
    Ok(())
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

fn stripe_id_from_value(value: serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(id) if !id.trim().is_empty() => Some(id),
        serde_json::Value::Object(mut object) => object
            .remove("id")
            .and_then(|id| id.as_str().map(str::to_owned)),
        _ => None,
    }
}

impl From<PaymentMethodResponse> for PaymentMethodDetails {
    fn from(response: PaymentMethodResponse) -> Self {
        let wallet = response
            .card
            .as_ref()
            .and_then(|card| card.wallet.as_ref())
            .and_then(|wallet| wallet.wallet_type.clone());
        Self {
            id: response.id,
            method_type: wallet.unwrap_or(response.method_type),
            last4: response.card.as_ref().and_then(|card| card.last4.clone()),
            expires_month: response.card.as_ref().and_then(|card| card.exp_month),
            expires_year: response.card.and_then(|card| card.exp_year),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_debug_redacts_secret() {
        let config = StripeClientConfig::new(["sk", "test", "do_not_print"].join("_")).unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("do_not_print"));
        assert!(debug.contains("<redacted>"));
    }

    #[test]
    fn production_return_urls_require_https() {
        assert!(validate_return_url("https://example.com/complete").is_ok());
        assert!(validate_return_url("http://localhost:8123/complete").is_ok());
        assert!(validate_return_url("http://example.com/complete").is_err());
    }

    #[test]
    fn metadata_is_bounded() {
        let metadata = (0..33)
            .map(|index| (format!("key{index}"), "value".to_owned()))
            .collect();
        assert!(push_metadata(&mut Vec::new(), "metadata", &metadata).is_err());
    }
}
