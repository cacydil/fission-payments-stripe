use std::{collections::BTreeMap, time::Duration};

use async_trait::async_trait;
use reqwest::{Client, Response};
use serde::Deserialize;
use url::Url;
use zeroize::Zeroizing;

use crate::{
    CancelPaymentIntent, CaptureMethod, CapturePaymentIntent, ChargeRiskOutcome, CheckoutMode,
    CheckoutSession, CreateCheckoutSession, CreatePaymentIntent, CreatePortalSession, CreateRefund,
    CreateSetupIntent, PaymentIntent, PaymentMethodDetails, PortalSession, Refund, SetupIntent,
    StripeError, StripePrice, StripePriceInterval, StripePriceRecurring, StripeSubscription,
    SubscriptionItem, SubscriptionState, STRIPE_API_VERSION,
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
    /// Retrieves the intent with `latest_charge` expanded so Radar's
    /// `outcome` (risk level and outcome type) is available.
    async fn retrieve_payment_intent_with_charge(
        &self,
        id: &str,
    ) -> Result<PaymentIntent, StripeError>;
    async fn capture_payment_intent(
        &self,
        request: CapturePaymentIntent,
    ) -> Result<PaymentIntent, StripeError>;
    async fn cancel_payment_intent(
        &self,
        request: CancelPaymentIntent,
    ) -> Result<PaymentIntent, StripeError>;
    async fn create_refund(&self, request: CreateRefund) -> Result<Refund, StripeError>;
    async fn retrieve_refund(&self, id: &str) -> Result<Refund, StripeError>;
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
    async fn retrieve_price(&self, id: &str) -> Result<StripePrice, StripeError>;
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
        if request.capture_method == CaptureMethod::Manual {
            form.push((
                "capture_method".into(),
                CaptureMethod::Manual.as_str().into(),
            ));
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

    async fn retrieve_payment_intent_with_charge(
        &self,
        id: &str,
    ) -> Result<PaymentIntent, StripeError> {
        validate_stripe_id(id, "pi_")?;
        payment_intent(
            self.retrieve(&format!("payment_intents/{id}?expand[]=latest_charge"))
                .await?,
        )
    }

    async fn capture_payment_intent(
        &self,
        request: CapturePaymentIntent,
    ) -> Result<PaymentIntent, StripeError> {
        validate_stripe_id(&request.payment_intent_id, "pi_")?;
        if request.amount_to_capture_minor <= 0 {
            return Err(StripeError::InvalidRequest("amount to capture"));
        }
        let form = vec![(
            "amount_to_capture".into(),
            request.amount_to_capture_minor.to_string(),
        )];
        let response: PaymentIntentResponse = self
            .send_form(
                &format!("payment_intents/{}/capture", request.payment_intent_id),
                &request.idempotency_key,
                &form,
            )
            .await?;
        let intent = payment_intent(response)?;
        if intent.id != request.payment_intent_id {
            return Err(StripeError::InvalidResponse("payment intent identifier"));
        }
        Ok(intent)
    }

    async fn cancel_payment_intent(
        &self,
        request: CancelPaymentIntent,
    ) -> Result<PaymentIntent, StripeError> {
        validate_stripe_id(&request.payment_intent_id, "pi_")?;
        let form = vec![(
            "cancellation_reason".into(),
            request.reason.as_str().to_owned(),
        )];
        let response: PaymentIntentResponse = self
            .send_form(
                &format!("payment_intents/{}/cancel", request.payment_intent_id),
                &request.idempotency_key,
                &form,
            )
            .await?;
        let intent = payment_intent(response)?;
        if intent.id != request.payment_intent_id {
            return Err(StripeError::InvalidResponse("payment intent identifier"));
        }
        Ok(intent)
    }

    async fn create_refund(&self, request: CreateRefund) -> Result<Refund, StripeError> {
        validate_stripe_id(&request.payment_intent_id, "pi_")?;
        validate_amount(request.amount_minor, &request.currency)?;
        let mut form = vec![
            ("payment_intent".into(), request.payment_intent_id),
            ("amount".into(), request.amount_minor.to_string()),
        ];
        push_metadata(&mut form, "metadata", &request.metadata)?;
        refund(
            self.send_form("refunds", &request.idempotency_key, &form)
                .await?,
            &request.currency,
        )
    }

    async fn retrieve_refund(&self, id: &str) -> Result<Refund, StripeError> {
        validate_stripe_id(id, "re_")?;
        let response: RefundResponse = self.retrieve(&format!("refunds/{id}")).await?;
        let currency = response.currency.clone();
        refund(response, &currency)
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

    async fn retrieve_price(&self, id: &str) -> Result<StripePrice, StripeError> {
        validate_stripe_id(id, "price_")?;
        let response: PriceResponse = self.retrieve(&format!("prices/{id}")).await?;
        let price = price(response)?;
        if price.id != id {
            return Err(StripeError::InvalidResponse("price identifier"));
        }
        Ok(price)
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
    amount: i64,
    currency: String,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
    #[serde(default)]
    capture_method: Option<String>,
    #[serde(default)]
    amount_capturable: Option<i64>,
    #[serde(default)]
    amount_received: Option<i64>,
    /// A charge id, or the charge object when expanded.
    #[serde(default)]
    latest_charge: Option<serde_json::Value>,
    #[serde(default)]
    cancellation_reason: Option<String>,
    #[serde(default)]
    last_payment_error: Option<PaymentErrorResponse>,
}

#[derive(Deserialize)]
struct PaymentErrorResponse {
    code: Option<String>,
    decline_code: Option<String>,
}

#[derive(Deserialize)]
struct ChargeResponse {
    id: String,
    outcome: Option<ChargeOutcomeResponse>,
}

#[derive(Deserialize)]
struct ChargeOutcomeResponse {
    risk_level: Option<String>,
    risk_score: Option<i64>,
    #[serde(rename = "type")]
    outcome_type: Option<String>,
    network_status: Option<String>,
}

#[derive(Deserialize)]
struct RefundResponse {
    id: String,
    payment_intent: serde_json::Value,
    amount: i64,
    currency: String,
    status: String,
    failure_reason: Option<String>,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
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
struct PriceResponse {
    object: Option<String>,
    id: Option<String>,
    active: Option<bool>,
    currency: Option<String>,
    unit_amount: Option<i64>,
    recurring: Option<PriceRecurringResponse>,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
    #[serde(rename = "type")]
    price_type: Option<String>,
}

#[derive(Deserialize)]
struct PriceRecurringResponse {
    interval: Option<String>,
    interval_count: Option<u32>,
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
    if !valid_stripe_id(&response.id, "pi_")
        || response.status.is_empty()
        || validate_amount(response.amount, &response.currency).is_err()
    {
        return Err(StripeError::InvalidResponse("payment intent"));
    }
    let amount_capturable_minor = response.amount_capturable.unwrap_or(0);
    let amount_received_minor = response.amount_received.unwrap_or(0);
    if !(0..=response.amount).contains(&amount_capturable_minor)
        || !(0..=response.amount).contains(&amount_received_minor)
    {
        return Err(StripeError::InvalidResponse("payment intent amounts"));
    }
    let (latest_charge_id, latest_charge_risk) = match response.latest_charge {
        None | Some(serde_json::Value::Null) => (None, None),
        Some(serde_json::Value::String(id)) if valid_charge_id(&id) => (Some(id), None),
        Some(value @ serde_json::Value::Object(_)) => {
            let charge: ChargeResponse = serde_json::from_value(value)
                .map_err(|_| StripeError::InvalidResponse("payment intent charge"))?;
            if !valid_charge_id(&charge.id) {
                return Err(StripeError::InvalidResponse("payment intent charge"));
            }
            let risk = charge.outcome.map(|outcome| ChargeRiskOutcome {
                charge_id: charge.id.clone(),
                risk_level: nonempty(outcome.risk_level),
                risk_score: outcome.risk_score,
                outcome_type: nonempty(outcome.outcome_type),
                network_status: nonempty(outcome.network_status),
            });
            (Some(charge.id), risk)
        }
        Some(_) => return Err(StripeError::InvalidResponse("payment intent charge")),
    };
    Ok(PaymentIntent {
        id: response.id,
        client_secret: nonempty(response.client_secret),
        status: response.status,
        amount_minor: response.amount,
        currency: response.currency.to_ascii_uppercase(),
        metadata: response.metadata,
        capture_method: nonempty(response.capture_method),
        amount_capturable_minor,
        amount_received_minor,
        latest_charge_id,
        latest_charge_risk,
        cancellation_reason: nonempty(response.cancellation_reason),
        last_payment_error_code: response
            .last_payment_error
            .and_then(|error| nonempty(error.decline_code).or(nonempty(error.code))),
    })
}

fn refund(response: RefundResponse, expected_currency: &str) -> Result<Refund, StripeError> {
    let payment_intent_id = stripe_id_from_value(response.payment_intent)
        .ok_or(StripeError::InvalidResponse("refund payment intent"))?;
    if !valid_stripe_id(&response.id, "re_")
        || !valid_stripe_id(&payment_intent_id, "pi_")
        || response.status.is_empty()
        || response.currency.to_ascii_uppercase() != expected_currency.to_ascii_uppercase()
        || validate_amount(response.amount, &response.currency).is_err()
    {
        return Err(StripeError::InvalidResponse("refund"));
    }
    Ok(Refund {
        id: response.id,
        payment_intent_id,
        amount_minor: response.amount,
        currency: response.currency.to_ascii_uppercase(),
        status: response.status,
        failure_reason: response.failure_reason,
        metadata: response.metadata,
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

fn price(response: PriceResponse) -> Result<StripePrice, StripeError> {
    if response.object.as_deref() != Some("price")
        || response.price_type.as_deref() != Some("recurring")
    {
        return Err(StripeError::InvalidResponse("price object"));
    }
    let id = response
        .id
        .filter(|id| valid_stripe_id(id, "price_"))
        .ok_or(StripeError::InvalidResponse("price identifier"))?;
    let currency = response
        .currency
        .filter(|currency| {
            currency.len() == 3 && currency.bytes().all(|byte| byte.is_ascii_lowercase())
        })
        .ok_or(StripeError::InvalidResponse("price currency"))?;
    let unit_amount = response
        .unit_amount
        .filter(|amount| *amount >= 0)
        .ok_or(StripeError::InvalidResponse("price unit amount"))?;
    let recurring = response
        .recurring
        .ok_or(StripeError::InvalidResponse("price recurrence"))?;
    let interval = match recurring.interval.as_deref() {
        Some("day") => StripePriceInterval::Day,
        Some("week") => StripePriceInterval::Week,
        Some("month") => StripePriceInterval::Month,
        Some("year") => StripePriceInterval::Year,
        _ => return Err(StripeError::InvalidResponse("price interval")),
    };
    let interval_count = recurring
        .interval_count
        .filter(|count| valid_price_interval_count(interval, *count))
        .ok_or(StripeError::InvalidResponse("price interval count"))?;
    let active = response
        .active
        .ok_or(StripeError::InvalidResponse("price active state"))?;

    Ok(StripePrice {
        id,
        active,
        currency,
        unit_amount,
        recurring: StripePriceRecurring {
            interval,
            interval_count,
        },
        metadata: response.metadata,
    })
}

fn valid_price_interval_count(interval: StripePriceInterval, count: u32) -> bool {
    // Stripe bounds a recurring billing period to at most three years.
    let maximum = match interval {
        StripePriceInterval::Day => 1_095,
        StripePriceInterval::Week => 156,
        StripePriceInterval::Month => 36,
        StripePriceInterval::Year => 3,
    };
    (1..=maximum).contains(&count)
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

fn valid_charge_id(value: &str) -> bool {
    valid_stripe_id(value, "ch_") || valid_stripe_id(value, "py_")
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
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
        thread,
        time::Duration,
    };

    use super::*;

    fn test_secret() -> String {
        ["sk", "test", "price_retrieval_never_log"].join("_")
    }

    fn price_response(active: bool) -> PriceResponse {
        PriceResponse {
            object: Some("price".to_owned()),
            id: Some("price_monthly".to_owned()),
            active: Some(active),
            currency: Some("usd".to_owned()),
            unit_amount: Some(2_400),
            recurring: Some(PriceRecurringResponse {
                interval: Some("month".to_owned()),
                interval_count: Some(1),
            }),
            metadata: BTreeMap::from([("catalogue_revision".to_owned(), "monthly-r1".to_owned())]),
            price_type: Some("recurring".to_owned()),
        }
    }

    fn client_with_response(
        status: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (StripeClient, mpsc::Receiver<String>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (request_tx, request_rx) = mpsc::channel();
        let status = status.to_owned();
        let headers = headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect::<Vec<_>>();
        let body = body.to_owned();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1_024];
            loop {
                let read = stream.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            request_tx
                .send(String::from_utf8(request).unwrap())
                .unwrap();

            let mut response_headers = String::new();
            for (name, value) in headers {
                response_headers.push_str(&format!("{name}: {value}\r\n"));
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{response_headers}\r\n{body}",
                body.len()
            )
            .unwrap();
            stream.flush().unwrap();
        });
        let config =
            StripeClientConfig::with_api_base(test_secret(), format!("http://{address}/v1/"))
                .unwrap();
        (StripeClient::new(config).unwrap(), request_rx, server)
    }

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

    #[tokio::test]
    async fn retrieves_active_recurring_price_with_versioned_get() {
        let body = serde_json::json!({
            "object": "price",
            "id": "price_monthly",
            "active": true,
            "currency": "usd",
            "unit_amount": 2400,
            "recurring": {
                "interval": "month",
                "interval_count": 1
            },
            "metadata": {
                "catalogue_revision": "monthly-r1"
            },
            "type": "recurring"
        })
        .to_string();
        let (client, requests, server) = client_with_response("200 OK", &[], &body);

        let actual = client.retrieve_price("price_monthly").await.unwrap();

        assert_eq!(
            actual,
            StripePrice {
                id: "price_monthly".to_owned(),
                active: true,
                currency: "usd".to_owned(),
                unit_amount: 2_400,
                recurring: StripePriceRecurring {
                    interval: StripePriceInterval::Month,
                    interval_count: 1,
                },
                metadata: BTreeMap::from([(
                    "catalogue_revision".to_owned(),
                    "monthly-r1".to_owned(),
                )]),
            }
        );
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("GET /v1/prices/price_monthly HTTP/1.1\r\n"));
        let request = request.to_ascii_lowercase();
        assert!(request.contains("stripe-version: 2026-02-25.clover\r\n"));
        assert!(request.contains("authorization: bearer sk_test_price_retrieval_never_log\r\n"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn creates_bounded_refund_with_idempotency_and_metadata() {
        let body = serde_json::json!({
            "id": "re_checkout_1",
            "payment_intent": "pi_checkout_1",
            "amount": 1299,
            "currency": "pln",
            "status": "succeeded",
            "failure_reason": null,
            "metadata": {"refund_id": "refund-1"}
        })
        .to_string();
        let (client, requests, server) = client_with_response("200 OK", &[], &body);

        let refund = client
            .create_refund(CreateRefund {
                payment_intent_id: "pi_checkout_1".into(),
                amount_minor: 1299,
                currency: "PLN".into(),
                idempotency_key: "refund-1".into(),
                metadata: BTreeMap::from([("refund_id".into(), "refund-1".into())]),
            })
            .await
            .unwrap();

        assert_eq!(refund.id, "re_checkout_1");
        assert_eq!(refund.amount_minor, 1299);
        assert_eq!(refund.currency, "PLN");
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("POST /v1/refunds HTTP/1.1\r\n"));
        assert!(request
            .to_ascii_lowercase()
            .contains("idempotency-key: refund-1\r\n"));
        server.join().unwrap();
    }

    #[test]
    fn inactive_price_metadata_is_valid() {
        let actual = price(price_response(false)).unwrap();

        assert!(!actual.active);
        assert_eq!(actual.unit_amount, 2_400);
        assert_eq!(actual.recurring.interval, StripePriceInterval::Month);
    }

    #[test]
    fn missing_price_amount_is_invalid() {
        let mut response = price_response(true);
        response.unit_amount = None;

        assert!(matches!(
            price(response),
            Err(StripeError::InvalidResponse("price unit amount"))
        ));
    }

    #[test]
    fn missing_price_recurrence_is_invalid() {
        let mut response = price_response(true);
        response.recurring = None;

        assert!(matches!(
            price(response),
            Err(StripeError::InvalidResponse("price recurrence"))
        ));
    }

    #[test]
    fn malformed_price_metadata_is_invalid() {
        let mut wrong_object = price_response(true);
        wrong_object.object = Some("product".to_owned());
        let mut wrong_currency = price_response(true);
        wrong_currency.currency = Some("USD".to_owned());
        let mut negative_amount = price_response(true);
        negative_amount.unit_amount = Some(-1);
        let mut unknown_interval = price_response(true);
        unknown_interval.recurring.as_mut().unwrap().interval = Some("quarter".to_owned());
        let mut excessive_interval = price_response(true);
        excessive_interval
            .recurring
            .as_mut()
            .unwrap()
            .interval_count = Some(37);

        for response in [
            wrong_object,
            wrong_currency,
            negative_amount,
            unknown_interval,
            excessive_interval,
        ] {
            assert!(matches!(
                price(response),
                Err(StripeError::InvalidResponse(_))
            ));
        }
    }

    #[tokio::test]
    async fn provider_price_error_preserves_safe_diagnostics() {
        let secret = test_secret();
        let body = serde_json::json!({
            "error": {
                "code": "resource_missing",
                "message": format!("provider detail containing {secret}")
            }
        })
        .to_string();
        let (client, _requests, server) = client_with_response(
            "404 Not Found",
            &[("Request-Id", "req_price_missing")],
            &body,
        );

        let error = client.retrieve_price("price_missing").await.unwrap_err();

        assert!(matches!(
            &error,
            StripeError::Rejected {
                status: 404,
                provider_code: Some(code),
                request_id: Some(request_id),
            } if code == "resource_missing" && request_id == "req_price_missing"
        ));
        let diagnostics = format!("{error:?} {error}");
        assert!(!diagnostics.contains(&secret));
        assert!(!diagnostics.contains("provider detail"));
        server.join().unwrap();
    }

    fn intent_body(status: &str, extra: serde_json::Value) -> String {
        let mut body = serde_json::json!({
            "id": "pi_hold_1",
            "client_secret": "pi_hold_1_secret_x",
            "status": status,
            "amount": 1299,
            "currency": "pln",
            "capture_method": "manual",
            "amount_capturable": 1299,
            "amount_received": 0,
            "metadata": {"checkout_id": "checkout-1"},
            "latest_charge": "ch_hold_1",
        });
        for (key, value) in extra.as_object().unwrap() {
            body[key] = value.clone();
        }
        body.to_string()
    }

    #[tokio::test]
    async fn creates_manual_capture_intent() {
        let body = intent_body("requires_payment_method", serde_json::json!({}));
        let (client, requests, server) = client_with_response("200 OK", &[], &body);

        let intent = client
            .create_payment_intent(CreatePaymentIntent {
                amount_minor: 1299,
                currency: "PLN".into(),
                idempotency_key: "intent-1".into(),
                receipt_email: None,
                customer_id: None,
                payment_method_id: None,
                confirm: false,
                off_session: false,
                capture_method: CaptureMethod::Manual,
                metadata: BTreeMap::from([("checkout_id".into(), "checkout-1".into())]),
            })
            .await
            .unwrap();

        assert_eq!(intent.capture_method.as_deref(), Some("manual"));
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("POST /v1/payment_intents HTTP/1.1\r\n"));
        assert!(request.contains("capture_method=manual"));
        assert!(request
            .to_ascii_lowercase()
            .contains("idempotency-key: intent-1\r\n"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn automatic_capture_intent_omits_capture_method() {
        let body = intent_body("requires_payment_method", serde_json::json!({}));
        let (client, requests, server) = client_with_response("200 OK", &[], &body);
        client
            .create_payment_intent(CreatePaymentIntent {
                amount_minor: 1299,
                currency: "PLN".into(),
                idempotency_key: "intent-2".into(),
                receipt_email: None,
                customer_id: None,
                payment_method_id: None,
                confirm: false,
                off_session: false,
                capture_method: CaptureMethod::Automatic,
                metadata: BTreeMap::new(),
            })
            .await
            .unwrap();
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!request.contains("capture_method"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn retrieves_intent_with_expanded_radar_outcome() {
        let body = intent_body(
            "requires_capture",
            serde_json::json!({
                "latest_charge": {
                    "id": "ch_hold_1",
                    "outcome": {
                        "risk_level": "elevated",
                        "risk_score": 67,
                        "type": "manual_review",
                        "network_status": "approved_by_network"
                    }
                }
            }),
        );
        let (client, requests, server) = client_with_response("200 OK", &[], &body);

        let intent = client
            .retrieve_payment_intent_with_charge("pi_hold_1")
            .await
            .unwrap();

        let risk = intent.latest_charge_risk.unwrap();
        assert_eq!(risk.charge_id, "ch_hold_1");
        assert_eq!(risk.risk_level.as_deref(), Some("elevated"));
        assert_eq!(risk.outcome_type.as_deref(), Some("manual_review"));
        assert_eq!(risk.risk_score, Some(67));
        assert_eq!(intent.amount_capturable_minor, 1299);
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("GET /v1/payment_intents/pi_hold_1?expand"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn captures_with_amount_and_idempotency_key() {
        let body = intent_body(
            "succeeded",
            serde_json::json!({"amount_capturable": 0, "amount_received": 1299}),
        );
        let (client, requests, server) = client_with_response("200 OK", &[], &body);

        let intent = client
            .capture_payment_intent(CapturePaymentIntent {
                payment_intent_id: "pi_hold_1".into(),
                amount_to_capture_minor: 1299,
                idempotency_key: "capture-order-1".into(),
            })
            .await
            .unwrap();

        assert_eq!(intent.status, "succeeded");
        assert_eq!(intent.amount_received_minor, 1299);
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("POST /v1/payment_intents/pi_hold_1/capture HTTP/1.1\r\n"));
        assert!(request.contains("amount_to_capture=1299"));
        assert!(request
            .to_ascii_lowercase()
            .contains("idempotency-key: capture-order-1\r\n"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn cancels_with_reason_and_idempotency_key() {
        let body = intent_body(
            "canceled",
            serde_json::json!({"amount_capturable": 0, "cancellation_reason": "fraudulent"}),
        );
        let (client, requests, server) = client_with_response("200 OK", &[], &body);

        let intent = client
            .cancel_payment_intent(CancelPaymentIntent {
                payment_intent_id: "pi_hold_1".into(),
                reason: crate::PaymentIntentCancellationReason::Fraudulent,
                idempotency_key: "cancel-order-1".into(),
            })
            .await
            .unwrap();

        assert_eq!(intent.status, "canceled");
        assert_eq!(intent.cancellation_reason.as_deref(), Some("fraudulent"));
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(request.starts_with("POST /v1/payment_intents/pi_hold_1/cancel HTTP/1.1\r\n"));
        assert!(request.contains("cancellation_reason=fraudulent"));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn expired_authorization_capture_preserves_provider_code() {
        let body = serde_json::json!({
            "error": {"code": "payment_intent_unexpected_state", "message": "canceled"}
        })
        .to_string();
        let (client, _requests, server) = client_with_response("400 Bad Request", &[], &body);

        let error = client
            .capture_payment_intent(CapturePaymentIntent {
                payment_intent_id: "pi_hold_1".into(),
                amount_to_capture_minor: 1299,
                idempotency_key: "capture-order-1".into(),
            })
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            StripeError::Rejected { status: 400, provider_code: Some(ref code), .. }
                if code == "payment_intent_unexpected_state"
        ));
        server.join().unwrap();
    }

    #[tokio::test]
    async fn malformed_price_json_has_secret_safe_diagnostics() {
        let secret = test_secret();
        let body = format!(r#"{{"object":"price","ignored":"{secret}""#);
        let (client, _requests, server) = client_with_response("200 OK", &[], &body);

        let error = client.retrieve_price("price_malformed").await.unwrap_err();

        assert!(matches!(&error, StripeError::Transport(_)));
        let diagnostics = format!("{error:?} {error}");
        assert!(!diagnostics.contains(&secret));
        server.join().unwrap();
    }
}
