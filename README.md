# fission-payments-stripe

Server-side Stripe transport and webhook primitives for Fission applications.

It provides bounded typed requests for PaymentIntents, SetupIntents, Checkout,
billing portal sessions, recurring Price metadata, and subscriptions, plus
exact-body Stripe webhook verification. Product plans, pricing policy,
entitlements, persistence, and account policy remain application
responsibilities.

Retrieved recurring Prices preserve Stripe's metadata map so an application can
bind provider-side catalogue entries to its own versioned pricing policy. The
metadata keys and values remain application-defined; this crate does not assign
product-specific meaning to them.

Secret keys and webhook signing secrets are redacted from debug output. Supply
them at runtime through the embedding server's secret manager or environment;
never commit them to source control.

## Payment Element

The new methods are inherent methods on `StripeClient`. Existing
`StripeTransport` implementations and hosted flows keep their interfaces.
Use `fission-payments` with the optional `stripe-elements` feature to mount
the browser component. This crate uses Stripe API `2026-02-25.clover`.

1. Resolve the authenticated user's Customer on your server. Use
   `create_billing_customer` or `billing_customer` and verify the binding and
   live/test mode. Treat the browser's identifiers as untrusted.
2. Choose the amount and currency on the server. `create_card_payment` creates
   an unconfirmed, automatic-capture card PaymentIntent. Save its ID before
   handing the client secret to the same customer. Never log the secret or
   place it in an application URL.
3. Optionally issue an `element_session` per render to show eligible saved
   cards. `SavePaymentMethod` controls the additional save checkbox. For a
   separate off-session card agreement, obtain consent and use
   `create_card_setup_intent`. Validate the returned SetupIntent, Customer and
   saved method before calling `set_invoice_payment_method`.
4. Verify the raw signed webhook body with `StripeWebhookVerifier` and check
   mode and account scope. Retrieve `payment_details` and match the original
   ID and order metadata before checking `paid_in_full`. Treat
   `requires_capture`, processing and an interrupted browser as unsettled.
   Grant access once using your application's durable concurrency controls.

Bind each POST to a different stable idempotency key. A timeout is ambiguous.
Reconcile saved object IDs before retrying and keep Stripe's
[idempotency retention](https://docs.stripe.com/api/idempotent_requests)
in mind.

### Invoices

For a standalone invoice, create a draft with `create_draft_invoice`. Add
explicit items with `create_invoice_item`, inspect the complete line list,
and finalize with `finalize_for_payment`. Verify the tax calculation, totals
and remaining amount before proceeding. When using a separate PaymentIntent,
[attach it](https://docs.stripe.com/api/invoices/attach_payment) with
`attach_payment` before confirming it. Expose only that intent's secret.
After payment, use `invoice_for_payment` and check `paid_by` as well as the
intent and application bindings. This full-payment helper assumes one payment
covers the entire total without credits or split allocations.

### Subscriptions

Use an existing recurring Price or `create_recurring_price`. After the
customer accepts the renewal terms, call `create_direct_subscription`
with the selected price and quantity. This creates a `default_incomplete`
subscription with a first invoice. Use the invoice's confirmation secret
for a payment, or the pending SetupIntent when Stripe requires one.
Read `subscription_for_payment` to recover the same subscription and verify
the customer, recurring item, status, invoice and payment evidence. Handle
renewals and cancellation through signed events and authoritative reads.

Use the same `SubscriptionQuantityChange` for `preview_subscription_quantity`
and `update_subscription_quantity`. Keep the proration timestamp and the
previous allowance until you can verify the invoice, the paid amount and the
effective quantity. The latter call may initiate a charge on the saved card.
An update waiting on authentication leaves the previous quantity active.

### Saved card collection

Verify the customer's consent, ownership and current saved method before using
`create_collection_draft`. Persist its ID. Use `invoice_details` and
`invoice_lines` to recover an existing invoice and to check the full set of
lines before appending a fixed `create_period_charge`. Only use
`finalize_for_collection` when the customer has authorized automatic charging
and you have verified the complete invoice. It enables automatic collection.
Keep this flow separate from Element confirmation on standalone invoices.

### Tests

`cargo test` exercises the API client with a loopback HTTP server and
synthetic event signatures. No account or network credentials are required.

Licensed under the MIT License.
