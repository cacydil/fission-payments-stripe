//! Secret-safe, server-side Stripe primitives for Fission applications.
//!
//! This crate deliberately contains no product catalogue, entitlement policy,
//! persistence model, or Fission UI dependency. Applications own those layers.

mod client;
mod error;
mod types;
mod webhook;

pub use client::{
    cards::*, collection::*, elements::*, invoices::*, subscriptions::*, StripeClient,
    StripeClientConfig, StripeTransport,
};
pub use error::{StripeError, StripeErrorCode};
pub use types::{
    CheckoutMode, CheckoutSession, CreateCheckoutSession, CreatePaymentIntent, CreatePortalSession,
    CreateRefund, CreateSetupIntent, PaymentIntent, PaymentMethodDetails, PortalSession, Refund,
    SetupIntent, StripePrice, StripePriceInterval, StripePriceRecurring, StripeSubscription,
    SubscriptionItem, SubscriptionState,
};
pub use webhook::{
    StripeEventEnvelope, StripeEventObject, StripeWebhookError, StripeWebhookVerifier,
    VerifiedStripeEvent,
};

/// Stripe API revision tested by this crate.
pub const STRIPE_API_VERSION: &str = "2026-02-25.clover";

#[cfg(test)]
mod elements_tests;
#[cfg(test)]
mod test_http;
