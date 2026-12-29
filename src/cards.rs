//! Customer-scoped billing reads and saved payment method management.
//! Verify the Customer belongs to the signed-in user before every mutation.
//! Applications decide whether an outstanding bill permits removal.
use super::elements::{require_id, resource};
use crate::{StripeClient, StripeError};
use serde_json::Value;

/// Select a Customer's billing objects. Stripe's default subscription list
/// excludes canceled subscriptions.
#[derive(Clone, Copy)]
pub enum CustomerResources {
    Cards,
    Subscriptions,
    Invoices,
    OpenInvoices,
    DraftInvoices,
}

/// Private server-side response. Expose only selected presentation fields
/// to the customer, never the entire response.
pub struct CustomerResponse(Value);

impl CustomerResponse {
    pub fn as_json(&self) -> &Value {
        &self.0
    }
    pub fn into_json(self) -> Value {
        self.0
    }
}

fn scoped_card(card: &Value, customer: &str, id: &str) -> Result<(), StripeError> {
    if card["object"] != "payment_method"
        || card["type"] != "card"
        || card["id"] != id
        || card["customer"] != customer
    {
        return Err(StripeError::InvalidResponse("customer card binding"));
    }
    Ok(())
}

impl StripeClient {
    pub async fn customer_resources(
        &self,
        customer: &str,
        kind: CustomerResources,
        limit: u8,
        after: Option<&str>,
    ) -> Result<CustomerResponse, StripeError> {
        require_id(customer, "cus_")?;
        if !(1..=100).contains(&limit) {
            return Err(StripeError::InvalidRequest("page size"));
        }
        let (collection, object, prefix, filter) = match kind {
            CustomerResources::Cards => ("payment_methods", "payment_method", "pm_", "&type=card"),
            CustomerResources::Subscriptions => ("subscriptions", "subscription", "sub_", ""),
            CustomerResources::Invoices => ("invoices", "invoice", "in_", ""),
            CustomerResources::OpenInvoices => ("invoices", "invoice", "in_", "&status=open"),
            CustomerResources::DraftInvoices => ("invoices", "invoice", "in_", "&status=draft"),
        };
        let mut path = format!("{collection}?customer={customer}&limit={limit}{filter}");
        if let Some(after) = after {
            require_id(after, prefix)?;
            path.push_str("&starting_after=");
            path.push_str(after);
        }
        let response: Value = self.retrieve(&path).await?;
        if response["object"] != "list"
            || !response["has_more"].is_boolean()
            || !response["data"].as_array().is_some_and(|items| {
                items.len() <= usize::from(limit)
                    && items.iter().all(|item| {
                        item["object"] == object
                            && item["customer"] == customer
                            && item["id"].as_str().is_some_and(|id| resource(id, prefix))
                            && match kind {
                                CustomerResources::Cards => item["type"] == "card",
                                CustomerResources::OpenInvoices => item["status"] == "open",
                                CustomerResources::DraftInvoices => item["status"] == "draft",
                                _ => true,
                            }
                    })
            })
        {
            return Err(StripeError::InvalidResponse("customer resources"));
        }
        Ok(CustomerResponse(response))
    }

    pub async fn customer_card(
        &self,
        customer: &str,
        method: &str,
    ) -> Result<CustomerResponse, StripeError> {
        require_id(customer, "cus_")?;
        require_id(method, "pm_")?;
        let card = self
            .retrieve(&format!("customers/{customer}/payment_methods/{method}"))
            .await?;
        scoped_card(&card, customer, method)?;
        Ok(CustomerResponse(card))
    }

    pub async fn customer_invoice_settings(
        &self,
        customer: &str,
    ) -> Result<CustomerResponse, StripeError> {
        self.invoice_settings(customer, false).await
    }

    /// Expand the default method for checking card type, expiry and ownership.
    pub async fn customer_with_invoice_default(
        &self,
        customer: &str,
    ) -> Result<CustomerResponse, StripeError> {
        self.invoice_settings(customer, true).await
    }

    async fn invoice_settings(
        &self,
        customer: &str,
        expand: bool,
    ) -> Result<CustomerResponse, StripeError> {
        require_id(customer, "cus_")?;
        let suffix = if expand {
            "?expand%5B%5D=invoice_settings.default_payment_method"
        } else {
            ""
        };
        let response: Value = self
            .retrieve(&format!("customers/{customer}{suffix}"))
            .await?;
        if expand {
            match response["invoice_settings"].get("default_payment_method") {
                Some(Value::Null) => (),
                Some(method)
                    if method["object"] == "payment_method"
                        && method["customer"] == customer
                        && method["id"].as_str().is_some_and(|s| resource(s, "pm_")) => {}
                _ => return Err(StripeError::InvalidResponse("invoice default binding")),
            }
        }
        if response["object"] != "customer"
            || response["id"] != customer
            || !response["invoice_settings"].is_object()
        {
            return Err(StripeError::InvalidResponse("customer invoice settings"));
        }
        Ok(CustomerResponse(response))
    }

    /// The caller can inspect the card first to enforce e.g. expiry policy.
    pub async fn set_invoice_payment_method(
        &self,
        customer: &str,
        method: &str,
        key: &str,
    ) -> Result<CustomerResponse, StripeError> {
        require_id(customer, "cus_")?;
        require_id(method, "pm_")?;
        let response: Value = self
            .send_form(
                &format!("customers/{customer}"),
                key,
                &[(
                    "invoice_settings[default_payment_method]".into(),
                    method.into(),
                )],
            )
            .await?;
        if response["object"] != "customer"
            || response["id"] != customer
            || response["invoice_settings"]["default_payment_method"] != method
        {
            return Err(StripeError::InvalidResponse("customer invoice default"));
        }
        Ok(CustomerResponse(response))
    }

    /// Detach only a card retrieved through the intended Customer. The card
    /// response cannot be constructed from an arbitrary client-supplied ID.
    pub async fn detach_customer_card(
        &self,
        customer: &str,
        card: &CustomerResponse,
        key: &str,
    ) -> Result<(), StripeError> {
        require_id(customer, "cus_")?;
        let id = card.0["id"].as_str().unwrap_or_default();
        require_id(id, "pm_")?;
        scoped_card(&card.0, customer, id)?;
        let result: Value = self
            .send_form(&format!("payment_methods/{id}/detach"), key, &[])
            .await?;
        if result["object"] != "payment_method"
            || result["id"] != id
            || result.get("customer") != Some(&Value::Null)
        {
            return Err(StripeError::InvalidResponse("card detach"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_http::endpoint;
    use serde_json::json;

    #[tokio::test]
    async fn customer_lists_are_scoped_before_and_after_the_call() {
        let invoice =
            json!({"id":"in_sample","object":"invoice","customer":"cus_sample","status":"open"});
        let page = json!({"object":"list","has_more":false,"data":[invoice]});
        let (client, calls) = endpoint(page.clone());
        client
            .customer_resources(
                "cus_sample",
                CustomerResources::OpenInvoices,
                1,
                Some("in_prior"),
            )
            .await
            .unwrap();
        let r = calls.join().unwrap();
        assert_eq!(r.fields["starting_after"], "in_prior");
        assert_eq!(r.fields["status"], "open");
        assert_eq!(r.fields["customer"], "cus_sample");
        let (client, calls) = endpoint(page);
        assert!(client
            .customer_resources("cus_other", CustomerResources::Invoices, 1, None)
            .await
            .is_err());
        calls.join().unwrap();
    }

    #[tokio::test]
    async fn detach_requires_a_bound_payment_method_and_a_null_customer_response() {
        let (client, calls) = endpoint(
            json!({"id":"pm_sample","object":"payment_method","type":"card","customer":"cus_sample"}),
        );
        let card = client
            .customer_card("cus_sample", "pm_sample")
            .await
            .unwrap();
        assert_eq!(
            calls.join().unwrap().path,
            "/v1/customers/cus_sample/payment_methods/pm_sample"
        );
        assert!(client
            .detach_customer_card("cus_other", &card, "detach")
            .await
            .is_err());
        let (client, calls) =
            endpoint(json!({"object":"payment_method","id":"pm_sample","customer":null}));
        client
            .detach_customer_card("cus_sample", &card, "detach")
            .await
            .unwrap();
        assert_eq!(
            calls.join().unwrap().path,
            "/v1/payment_methods/pm_sample/detach"
        );
        let customer = json!({"object":"customer","id":"cus_sample","invoice_settings":{"default_payment_method":"pm_sample"}});
        let (client, calls) = endpoint(customer.clone());
        client
            .customer_invoice_settings("cus_sample")
            .await
            .unwrap();
        assert_eq!(calls.join().unwrap().method, "GET");
        let (client, calls) = endpoint(customer);
        client
            .set_invoice_payment_method("cus_sample", "pm_sample", "default")
            .await
            .unwrap();
        assert_eq!(
            calls.join().unwrap().fields["invoice_settings[default_payment_method]"],
            "pm_sample"
        );
    }
}
