//! Single-customer invoicing for the Payment Element. Creation never sweeps
//! pending items into the draft. Finalization for Elements leaves automatic advancement off.
//! Use a separate idempotency key for each POST and store returned resource IDs.
use super::{
    elements::{require_id, resource},
    push_metadata, validate_amount,
};
use crate::{StripeClient, StripeError};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub struct CreateDraftInvoice {
    pub customer_id: String,
    pub currency: String,
    pub automatic_tax: bool,
    pub metadata: BTreeMap<String, String>,
    pub idempotency_key: String,
}

/// Choose an existing Price with a quantity or a one-off, tax-exclusive
/// unit amount for an existing Product.
pub enum InvoiceItemPrice {
    Existing {
        price_id: String,
        quantity: u64,
    },
    Exclusive {
        product_id: String,
        currency: String,
        unit_amount: i64,
    },
}

pub struct CreateInvoiceItem {
    pub invoice_id: String,
    pub customer_id: String,
    pub price: InvoiceItemPrice,
    pub metadata: BTreeMap<String, String>,
    pub idempotency_key: String,
}

/// Information about a fixed one-time Price. Recurring and tiered prices
/// cannot be used as a one-time unit price.
#[derive(Deserialize)]
pub struct OneTimePrice {
    object: String,
    #[serde(rename = "type")]
    kind: String,
    pub id: String,
    pub product: String,
    pub active: bool,
    pub livemode: bool,
    pub currency: String,
    pub unit_amount: i64,
    pub tax_behavior: Option<String>,
}

/// An invoice can contain secrets and hosted links. Keep it server-side.
pub struct PaymentInvoice {
    raw: Value,
}

impl PaymentInvoice {
    pub(super) fn parse(raw: Value, expected: Option<&str>) -> Result<Self, StripeError> {
        if raw["object"] != "invoice"
            || !raw["id"].as_str().is_some_and(|s| resource(s, "in_"))
            || !raw["customer"]
                .as_str()
                .is_some_and(|s| resource(s, "cus_"))
            || !raw["livemode"].is_boolean()
            || expected.is_some_and(|id| raw["id"] != id)
            || !raw["status"].is_string()
            || !raw["currency"].is_string()
            || !raw["amount_remaining"].is_i64()
            || !raw["total"].is_i64()
        {
            return Err(StripeError::InvalidResponse("invoice details"));
        }
        Ok(Self { raw })
    }

    pub fn id(&self) -> &str {
        self.raw["id"]
            .as_str()
            .expect("invoice ID validated during parsing")
    }

    pub fn as_json(&self) -> &Value {
        &self.raw
    }

    /// Check the exact InvoicePayment allocation. A paid invoice by itself
    /// does not prove which PaymentIntent supplied the money.
    pub fn paid_by(&self, intent: &crate::PaymentDetails) -> bool {
        let v = &self.raw;
        v["status"] == "paid"
            && v["amount_remaining"] == 0
            && v["amount_paid"] == intent.amount
            && v["total"] == intent.amount
            && v["customer"] == intent.customer
            && v["currency"] == intent.currency
            && v["livemode"] == intent.livemode
            && intent.status == "succeeded"
            && intent.amount_received == intent.amount
            && intent.amount > 0
            && v["payments"]["data"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["status"] == "paid"
                        && row["invoice"] == self.id()
                        && row["amount_paid"] == intent.amount
                        && row["currency"] == intent.currency
                        && row["payment"]["type"] == "payment_intent"
                        && row["payment"]["payment_intent"] == intent.id
                })
            })
    }
}

impl StripeClient {
    pub async fn one_time_price(&self, id: &str) -> Result<OneTimePrice, StripeError> {
        require_id(id, "price_")?;
        let price: OneTimePrice = self.retrieve(&format!("prices/{id}")).await?;
        if price.id != id
            || price.object != "price"
            || price.kind != "one_time"
            || !resource(&price.product, "prod_")
            || validate_amount(price.unit_amount, &price.currency).is_err()
        {
            return Err(StripeError::InvalidResponse("one-time price"));
        }
        Ok(price)
    }

    /// Start a manual draft, without pending items or automatic collection.
    pub async fn create_draft_invoice(
        &self,
        request: CreateDraftInvoice,
    ) -> Result<PaymentInvoice, StripeError> {
        self.draft_invoice(request, None).await
    }

    pub(super) async fn draft_invoice(
        &self,
        request: CreateDraftInvoice,
        saved_card: Option<(&str, &str)>,
    ) -> Result<PaymentInvoice, StripeError> {
        require_id(&request.customer_id, "cus_")?;
        validate_amount(1, &request.currency)?;
        let currency = request.currency.to_ascii_lowercase();
        let mut form = vec![
            ("customer".into(), request.customer_id.clone()),
            ("currency".into(), currency.clone()),
            ("collection_method".into(), "charge_automatically".into()),
            ("auto_advance".into(), "false".into()),
            ("pending_invoice_items_behavior".into(), "exclude".into()),
            (
                "payment_settings[payment_method_types][]".into(),
                "card".into(),
            ),
            (
                "automatic_tax[enabled]".into(),
                request.automatic_tax.to_string(),
            ),
        ];
        if let Some((id, description)) = saved_card {
            form.push(("default_payment_method".into(), id.to_owned()));
            form.push(("description".into(), description.to_owned()));
        }
        push_metadata(&mut form, "metadata", &request.metadata)?;
        let invoice = PaymentInvoice::parse(
            self.send_form("invoices", &request.idempotency_key, &form)
                .await?,
            None,
        )?;
        let raw = invoice.as_json();
        if raw["customer"] != request.customer_id
            || raw["currency"] != currency
            || raw["status"] != "draft"
            || saved_card.is_some_and(|(id, _)| {
                raw["default_payment_method"] != id
                    || raw["collection_method"] != "charge_automatically"
            })
            || raw["auto_advance"] != false
            || raw["automatic_tax"]["enabled"] != request.automatic_tax
            || !request
                .metadata
                .iter()
                .all(|(k, v)| raw["metadata"][k] == *v)
        {
            return Err(StripeError::InvalidResponse("invoice binding"));
        }
        Ok(invoice)
    }

    /// Explicitly bind a line to the supplied draft, never to the next invoice.
    pub async fn create_invoice_item(
        &self,
        request: CreateInvoiceItem,
    ) -> Result<String, StripeError> {
        require_id(&request.invoice_id, "in_")?;
        require_id(&request.customer_id, "cus_")?;
        let mut form = vec![
            ("invoice".into(), request.invoice_id.clone()),
            ("customer".into(), request.customer_id.clone()),
            ("discountable".into(), "false".into()),
        ];
        match request.price {
            InvoiceItemPrice::Existing { price_id, quantity } => {
                require_id(&price_id, "price_")?;
                if quantity == 0 {
                    return Err(StripeError::InvalidRequest("quantity"));
                }
                form.push(("pricing[price]".into(), price_id));
                form.push(("quantity".into(), quantity.to_string()));
            }
            InvoiceItemPrice::Exclusive {
                product_id,
                currency,
                unit_amount,
            } => {
                require_id(&product_id, "prod_")?;
                validate_amount(unit_amount, &currency)?;
                form.extend([
                    ("price_data[product]".into(), product_id),
                    ("price_data[currency]".into(), currency.to_ascii_lowercase()),
                    ("price_data[unit_amount]".into(), unit_amount.to_string()),
                    ("price_data[tax_behavior]".into(), "exclusive".into()),
                    ("quantity".into(), "1".into()),
                ]);
            }
        }
        push_metadata(&mut form, "metadata", &request.metadata)?;
        let raw: Value = self
            .send_form("invoiceitems", &request.idempotency_key, &form)
            .await?;
        if raw["object"] != "invoiceitem"
            || raw["invoice"] != request.invoice_id
            || raw["customer"] != request.customer_id
        {
            return Err(StripeError::InvalidResponse("invoice item binding"));
        }
        raw["id"]
            .as_str()
            .filter(|s| resource(s, "ii_"))
            .map(str::to_owned)
            .ok_or(StripeError::InvalidResponse("invoice item ID"))
    }

    pub async fn finalize_for_payment(
        &self,
        id: &str,
        key: &str,
    ) -> Result<PaymentInvoice, StripeError> {
        require_id(id, "in_")?;
        let raw = self
            .send_form(
                &format!("invoices/{id}/finalize"),
                key,
                &[
                    ("auto_advance".into(), "false".into()),
                    ("expand[]".into(), "payments".into()),
                ],
            )
            .await?;
        let invoice = PaymentInvoice::parse(raw, Some(id))?;
        if invoice.raw["auto_advance"] != false || invoice.raw["status"] == "draft" {
            return Err(StripeError::InvalidResponse("invoice finalization"));
        }
        Ok(invoice)
    }

    /// Attach an existing PaymentIntent before client confirmation. Pass only
    /// the attached intent's secret to the client. Never disclose a second
    /// payment path for the same invoice.
    pub async fn attach_payment(
        &self,
        id: &str,
        intent: &str,
        key: &str,
    ) -> Result<PaymentInvoice, StripeError> {
        require_id(id, "in_")?;
        require_id(intent, "pi_")?;
        let raw = self
            .send_form(
                &format!("invoices/{id}/attach_payment"),
                key,
                &[
                    ("payment_intent".into(), intent.into()),
                    ("expand[]".into(), "payments".into()),
                ],
            )
            .await?;
        let invoice = PaymentInvoice::parse(raw, Some(id))?;
        if !invoice.raw["payments"]["data"]
            .as_array()
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["invoice"] == id
                        && row["payment"]["type"] == "payment_intent"
                        && row["payment"]["payment_intent"] == intent
                })
            })
        {
            return Err(StripeError::InvalidResponse("invoice payment attachment"));
        }
        Ok(invoice)
    }

    /// Retrieve current invoice allocations and the default confirmation
    /// secret (used for subscription invoices). Do not serialize this response.
    pub async fn invoice_for_payment(&self, id: &str) -> Result<PaymentInvoice, StripeError> {
        require_id(id, "in_")?;
        let path = format!("invoices/{id}?expand%5B%5D=payments&expand%5B%5D=confirmation_secret");
        PaymentInvoice::parse(self.retrieve(&path).await?, Some(id))
    }
}
