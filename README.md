# fission-payments-stripe

Server-side Stripe transport and webhook primitives for Fission applications.

It provides bounded typed requests for PaymentIntents, SetupIntents, Checkout,
billing portal sessions, recurring Price metadata, and subscriptions, plus
exact-body Stripe webhook verification. Product plans, pricing policy,
entitlements, persistence, and account policy remain application
responsibilities.

Secret keys and webhook signing secrets are redacted from debug output. Supply
them at runtime through the embedding server's secret manager or environment;
never commit them to source control.

Licensed under the MIT License.
