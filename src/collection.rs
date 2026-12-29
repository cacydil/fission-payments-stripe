//! Fixed charges for completed service periods, collected on a saved card.
//! The application chooses the amount, verifies consent, and persists the
//! draft ID and line details before authorizing automatic collection.
use super::{
    elements::{require_id, resource},
    push_metadata, validate_amount, MAX_FIELD_BYTES,
};
use crate::{CreateDraftInvoice, PaymentInvoice, StripeClient, StripeError};
use serde_json::Value;
use std::collections::BTreeMap;

/// Amount in minor units. Both period boundaries are Unix seconds as
/// specified by the invoice item API. Applications own period accounting.
pub struct CreatePeriodCharge<'a> {
    pub customer_id: &'a str,
    pub invoice_id: &'a str,
    pub description: &'a str,
    pub currency: &'a str,
    pub amount: i64,
    pub start: i64,
    pub end: i64,
    pub metadata: BTreeMap<String, String>,
    pub idempotency_key: &'a str,
}

/// Server-side line page. Check all pages before adding or collecting a line.
pub struct InvoiceLines(Value);

impl InvoiceLines {
    pub fn as_json(&self) -> &Value {
        &self.0
    }
}

fn check_description(text: &str) -> Result<(), StripeError> {
    if text.trim().is_empty() || text.len() > MAX_FIELD_BYTES || text.chars().any(char::is_control)
    {
        return Err(StripeError::InvalidRequest("description"));
    }
    Ok(())
}

impl StripeClient {
    /// An inert draft for an already authorized, customer-owned card. Pending
    /// items from other purchases are excluded. This does not start collection.
    pub async fn create_collection_draft(
        &self,
        request: CreateDraftInvoice,
        payment_method_id: &str,
        description: &str,
    ) -> Result<PaymentInvoice, StripeError> {
        require_id(payment_method_id, "pm_")?;
        check_description(description)?;
        self.draft_invoice(request, Some((payment_method_id, description)))
            .await
    }

    /// Retrieve the invoice without expanding payment client secrets.
    pub async fn invoice_details(&self, id: &str) -> Result<PaymentInvoice, StripeError> {
        require_id(id, "in_")?;
        PaymentInvoice::parse(self.retrieve(&format!("invoices/{id}")).await?, Some(id))
    }

    pub async fn invoice_lines(
        &self,
        invoice_id: &str,
        limit: u8,
        after: Option<&str>,
    ) -> Result<InvoiceLines, StripeError> {
        require_id(invoice_id, "in_")?;
        if !(1..=100).contains(&limit) {
            return Err(StripeError::InvalidRequest("page size"));
        }
        let mut path = format!("invoices/{invoice_id}/lines?limit={limit}");
        if let Some(cursor) = after {
            require_id(cursor, "il_")?;
            path.push_str("&starting_after=");
            path.push_str(cursor);
        }
        let raw: Value = self.retrieve(&path).await?;
        if raw["object"] != "list"
            || !raw["has_more"].is_boolean()
            || !raw["data"].as_array().is_some_and(|rows| {
                rows.len() <= usize::from(limit)
                    && rows.iter().all(|row| {
                        row["object"] == "line_item"
                            && row["invoice"] == invoice_id
                            && row["id"].as_str().is_some_and(|s| resource(s, "il_"))
                    })
            })
        {
            return Err(StripeError::InvalidResponse("invoice lines"));
        }
        Ok(InvoiceLines(raw))
    }

    /// Add one fixed, non-discountable amount to the specified invoice only.
    pub async fn create_period_charge(
        &self,
        request: CreatePeriodCharge<'_>,
    ) -> Result<String, StripeError> {
        require_id(request.customer_id, "cus_")?;
        require_id(request.invoice_id, "in_")?;
        validate_amount(request.amount, request.currency)?;
        check_description(request.description)?;
        if request.start < 0 || request.end < request.start {
            return Err(StripeError::InvalidRequest("billing period"));
        }
        let currency = request.currency.to_ascii_lowercase();
        let mut form = vec![
            ("invoice".into(), request.invoice_id.into()),
            ("customer".into(), request.customer_id.into()),
            ("description".into(), request.description.into()),
            ("amount".into(), request.amount.to_string()),
            ("currency".into(), currency.clone()),
            ("period[start]".into(), request.start.to_string()),
            ("period[end]".into(), request.end.to_string()),
            ("discountable".into(), "false".into()),
        ];
        push_metadata(&mut form, "metadata", &request.metadata)?;
        let item: Value = self
            .send_form("invoiceitems", request.idempotency_key, &form)
            .await?;
        if item["object"] != "invoiceitem"
            || item["invoice"] != request.invoice_id
            || item["customer"] != request.customer_id
            || item["amount"] != request.amount
            || item["currency"] != currency
            || item["period"]["start"] != request.start
            || item["period"]["end"] != request.end
            || request
                .metadata
                .iter()
                .any(|(key, value)| item["metadata"][key] != *value)
        {
            return Err(StripeError::InvalidResponse("period charge binding"));
        }
        item["id"]
            .as_str()
            .filter(|s| resource(s, "ii_"))
            .map(str::to_owned)
            .ok_or(StripeError::InvalidResponse("period charge identifier"))
    }

    /// This can charge the saved payment method. Use only after independently
    /// checking the draft, its customer and all lines. Reconcile payment later.
    pub async fn finalize_for_collection(
        &self,
        draft: &PaymentInvoice,
        key: &str,
    ) -> Result<PaymentInvoice, StripeError> {
        let id = draft.id();
        let before = draft.as_json();
        if before["status"] != "draft"
            || before["auto_advance"] != false
            || before["collection_method"] != "charge_automatically"
            || !before["default_payment_method"]
                .as_str()
                .is_some_and(|v| resource(v, "pm_"))
        {
            return Err(StripeError::InvalidRequest("collection draft"));
        }
        let raw = self
            .send_form(
                &format!("invoices/{id}/finalize"),
                key,
                &[("auto_advance".into(), "true".into())],
            )
            .await?;
        let invoice = PaymentInvoice::parse(raw, Some(id))?;
        let value = invoice.as_json();
        if [
            "customer",
            "livemode",
            "currency",
            "default_payment_method",
            "collection_method",
        ]
        .iter()
        .any(|key| value[*key] != before[*key])
            || !matches!(value["status"].as_str(), Some("open" | "paid"))
        {
            return Err(StripeError::InvalidResponse("invoice collection"));
        }
        Ok(invoice)
    }
}

#[cfg(test)]
#[path = "collection_tests.rs"]
mod tests;
