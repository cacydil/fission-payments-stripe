use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutMode {
    Payment,
    Subscription,
}

/// When Stripe moves authorized funds. `Manual` places a hold that the
/// application later captures or cancels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMethod {
    #[default]
    Automatic,
    Manual,
}

impl CaptureMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Manual => "manual",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatePaymentIntent {
    pub amount_minor: i64,
    pub currency: String,
    pub idempotency_key: String,
    pub receipt_email: Option<String>,
    pub customer_id: Option<String>,
    pub payment_method_id: Option<String>,
    pub confirm: bool,
    pub off_session: bool,
    pub capture_method: CaptureMethod,
    pub metadata: BTreeMap<String, String>,
}

/// Radar's assessment of the charge behind a PaymentIntent. Present only when
/// the intent is retrieved with its latest charge expanded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeRiskOutcome {
    pub charge_id: String,
    /// `normal`, `elevated`, `highest`, `not_assessed` or `unknown`.
    pub risk_level: Option<String>,
    pub risk_score: Option<i64>,
    /// `authorized`, `manual_review`, `issuer_declined`, `blocked` or `invalid`.
    pub outcome_type: Option<String>,
    pub network_status: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentIntent {
    pub id: String,
    pub client_secret: Option<String>,
    pub status: String,
    pub amount_minor: i64,
    pub currency: String,
    pub metadata: BTreeMap<String, String>,
    #[serde(default)]
    pub capture_method: Option<String>,
    #[serde(default)]
    pub amount_capturable_minor: i64,
    #[serde(default)]
    pub amount_received_minor: i64,
    #[serde(default)]
    pub latest_charge_id: Option<String>,
    #[serde(default)]
    pub latest_charge_risk: Option<ChargeRiskOutcome>,
    #[serde(default)]
    pub cancellation_reason: Option<String>,
    #[serde(default)]
    pub last_payment_error_code: Option<String>,
}

/// Captures an authorized PaymentIntent. `amount_to_capture_minor` must not
/// exceed the authorized amount; applications normally capture it in full.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturePaymentIntent {
    pub payment_intent_id: String,
    pub amount_to_capture_minor: i64,
    pub idempotency_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentIntentCancellationReason {
    Duplicate,
    Fraudulent,
    RequestedByCustomer,
    Abandoned,
}

impl PaymentIntentCancellationReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Duplicate => "duplicate",
            Self::Fraudulent => "fraudulent",
            Self::RequestedByCustomer => "requested_by_customer",
            Self::Abandoned => "abandoned",
        }
    }
}

/// Cancels a PaymentIntent that has not been captured, releasing any hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CancelPaymentIntent {
    pub payment_intent_id: String,
    pub reason: PaymentIntentCancellationReason,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateRefund {
    pub payment_intent_id: String,
    pub amount_minor: i64,
    pub currency: String,
    pub idempotency_key: String,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refund {
    pub id: String,
    pub payment_intent_id: String,
    pub amount_minor: i64,
    pub currency: String,
    pub status: String,
    pub failure_reason: Option<String>,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateSetupIntent {
    pub idempotency_key: String,
    pub customer_id: Option<String>,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupIntent {
    pub id: String,
    pub client_secret: Option<String>,
    pub status: String,
    pub payment_method_id: Option<String>,
    pub customer_id: Option<String>,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentMethodDetails {
    pub id: String,
    pub method_type: String,
    pub last4: Option<String>,
    pub expires_month: Option<i16>,
    pub expires_year: Option<i16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateCheckoutSession {
    pub mode: CheckoutMode,
    pub price_id: String,
    pub quantity: u64,
    pub success_url: String,
    pub cancel_url: String,
    pub customer_id: Option<String>,
    pub customer_email: Option<String>,
    pub client_reference_id: Option<String>,
    pub idempotency_key: String,
    pub metadata: BTreeMap<String, String>,
    pub subscription_metadata: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutSession {
    pub id: String,
    pub url: String,
    pub status: Option<String>,
    pub payment_status: Option<String>,
    pub payment_intent_id: Option<String>,
    pub subscription_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatePortalSession {
    pub customer_id: String,
    pub return_url: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalSession {
    pub id: String,
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StripePriceInterval {
    Day,
    Week,
    Month,
    Year,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripePriceRecurring {
    pub interval: StripePriceInterval,
    pub interval_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripePrice {
    pub id: String,
    pub active: bool,
    pub currency: String,
    pub unit_amount: i64,
    pub recurring: StripePriceRecurring,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionState {
    Active,
    Trialing,
    PastDue,
    Unpaid,
    Incomplete,
    IncompleteExpired,
    Paused,
    Cancelled,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionItem {
    pub price_id: String,
    pub quantity: u64,
    pub current_period_end_unix_seconds: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripeSubscription {
    pub id: String,
    pub customer_id: String,
    pub state: SubscriptionState,
    pub cancel_at_period_end: bool,
    pub created_unix_seconds: i64,
    pub metadata: BTreeMap<String, String>,
    pub items: Vec<SubscriptionItem>,
}
