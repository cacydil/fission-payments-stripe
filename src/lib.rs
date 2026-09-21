//! Secret-safe, server-side Stripe primitives for Fission applications.
//!
//! This crate deliberately contains no product catalogue, entitlement policy,
//! persistence model, or Fission UI dependency. Applications own those layers.

mod client;
mod error;
mod types;
mod webhook;

pub use client::{StripeClient, StripeClientConfig, StripeTransport};
pub use error::{StripeError, StripeErrorCode};
pub use types::{
    CancelPaymentIntent, CaptureMethod, CapturePaymentIntent, ChargeRiskOutcome, CheckoutMode,
    CheckoutSession, CreateCheckoutSession, CreatePaymentIntent, CreatePortalSession, CreateRefund,
    CreateSetupIntent, PaymentIntent, PaymentIntentCancellationReason, PaymentMethodDetails,
    PortalSession, Refund, SetupIntent, StripePrice, StripePriceInterval, StripePriceRecurring,
    StripeSubscription, SubscriptionItem, SubscriptionState,
};
pub use webhook::{
    StripeEventEnvelope, StripeEventObject, StripeWebhookError, StripeWebhookVerifier,
    VerifiedStripeEvent,
};

/// Stripe API revision tested by this crate.
pub const STRIPE_API_VERSION: &str = "2026-02-25.clover";
