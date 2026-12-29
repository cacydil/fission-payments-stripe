use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const DEFAULT_TOLERANCE_SECONDS: i64 = 300;
const MAX_SIGNATURE_HEADER_BYTES: usize = 4 * 1024;
const MAX_EVENT_BODY_BYTES: usize = 256 * 1024;

pub struct StripeWebhookVerifier {
    endpoint_secret: Zeroizing<String>,
    tolerance_seconds: i64,
}

impl StripeWebhookVerifier {
    pub fn new(endpoint_secret: impl Into<String>) -> Result<Self, StripeWebhookError> {
        let endpoint_secret = endpoint_secret.into();
        if !endpoint_secret.starts_with("whsec_")
            || !("whsec_".len() + 1..=512).contains(&endpoint_secret.len())
        {
            return Err(StripeWebhookError::InvalidConfiguration);
        }
        Ok(Self {
            endpoint_secret: Zeroizing::new(endpoint_secret),
            tolerance_seconds: DEFAULT_TOLERANCE_SECONDS,
        })
    }

    pub fn verify(
        &self,
        raw_body: &[u8],
        signature_header: &str,
        now_unix_seconds: i64,
    ) -> Result<VerifiedStripeEvent, StripeWebhookError> {
        if raw_body.is_empty() || raw_body.len() > MAX_EVENT_BODY_BYTES {
            return Err(StripeWebhookError::InvalidBodySize);
        }
        if signature_header.is_empty() || signature_header.len() > MAX_SIGNATURE_HEADER_BYTES {
            return Err(StripeWebhookError::MalformedSignature);
        }
        let (timestamp, signatures) = parse_signature_header(signature_header)?;
        if now_unix_seconds.abs_diff(timestamp) > self.tolerance_seconds as u64 {
            return Err(StripeWebhookError::Stale);
        }
        let mut mac = Hmac::<Sha256>::new_from_slice(self.endpoint_secret.as_bytes())
            .map_err(|_| StripeWebhookError::InvalidConfiguration)?;
        mac.update(timestamp.to_string().as_bytes());
        mac.update(b".");
        mac.update(raw_body);
        let expected = mac.finalize().into_bytes();
        if !signatures
            .iter()
            .any(|actual| bool::from(expected.as_slice().ct_eq(actual)))
        {
            return Err(StripeWebhookError::InvalidSignature);
        }
        let envelope: StripeEventEnvelope =
            serde_json::from_slice(raw_body).map_err(|_| StripeWebhookError::InvalidEvent)?;
        validate_event(&envelope)?;
        Ok(VerifiedStripeEvent {
            envelope,
            signed_timestamp_unix_seconds: timestamp,
        })
    }
}

impl std::fmt::Debug for StripeWebhookVerifier {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StripeWebhookVerifier")
            .field("endpoint_secret", &"<redacted>")
            .field("tolerance_seconds", &self.tolerance_seconds)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedStripeEvent {
    pub envelope: StripeEventEnvelope,
    pub signed_timestamp_unix_seconds: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StripeEventEnvelope {
    pub id: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub created: i64,
    pub livemode: bool,
    pub data: StripeEventObject,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StripeEventObject {
    pub object: serde_json::Value,
}

impl StripeEventEnvelope {
    pub fn object_id(&self) -> Option<&str> {
        self.data
            .object
            .get("id")
            .and_then(serde_json::Value::as_str)
    }
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum StripeWebhookError {
    #[error("Stripe webhook configuration is invalid")]
    InvalidConfiguration,
    #[error("Stripe webhook body has an invalid size")]
    InvalidBodySize,
    #[error("Stripe-Signature is malformed")]
    MalformedSignature,
    #[error("Stripe webhook timestamp is outside the accepted window")]
    Stale,
    #[error("Stripe webhook signature is invalid")]
    InvalidSignature,
    #[error("Stripe webhook event is invalid")]
    InvalidEvent,
}

fn parse_signature_header(header: &str) -> Result<(i64, Vec<[u8; 32]>), StripeWebhookError> {
    let mut timestamp = None;
    let mut signatures = Vec::new();
    for part in header.split(',') {
        let Some((name, value)) = part.split_once('=') else {
            return Err(StripeWebhookError::MalformedSignature);
        };
        match name.trim() {
            "t" => {
                let t = value
                    .parse::<i64>()
                    .map_err(|_| StripeWebhookError::MalformedSignature)?;
                if timestamp.is_some_and(|prior| prior != t) || t <= 0 {
                    return Err(StripeWebhookError::MalformedSignature);
                }
                timestamp = Some(t);
            }
            "v1" => {
                let decoded = decode_hex(value)?;
                signatures.push(
                    decoded
                        .try_into()
                        .map_err(|_| StripeWebhookError::MalformedSignature)?,
                );
            }
            _ => {}
        }
    }
    match (timestamp, signatures.is_empty()) {
        (Some(timestamp), false) => Ok((timestamp, signatures)),
        _ => Err(StripeWebhookError::MalformedSignature),
    }
}

fn decode_hex(value: &str) -> Result<Vec<u8>, StripeWebhookError> {
    if !value.len().is_multiple_of(2) {
        return Err(StripeWebhookError::MalformedSignature);
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let text =
                std::str::from_utf8(pair).map_err(|_| StripeWebhookError::MalformedSignature)?;
            u8::from_str_radix(text, 16).map_err(|_| StripeWebhookError::MalformedSignature)
        })
        .collect()
}

fn validate_event(event: &StripeEventEnvelope) -> Result<(), StripeWebhookError> {
    if !valid_id(&event.id, "evt_")
        || event.event_type.is_empty()
        || event.event_type.len() > 255
        || !event.event_type.is_ascii()
        || event.created <= 0
    {
        return Err(StripeWebhookError::InvalidEvent);
    }
    Ok(())
}

fn valid_id(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix)
        && value.len() <= 255
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_750_000_000;
    const BODY: &[u8] = br#"{"id":"evt_1","type":"customer.subscription.updated","created":1750000000,"livemode":false,"data":{"object":{"id":"sub_1"}}}"#;

    fn secret() -> String {
        ["whsec", "test", "fixture"].join("_")
    }

    fn signature(body: &[u8], timestamp: i64) -> String {
        let secret = secret();
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(timestamp.to_string().as_bytes());
        mac.update(b".");
        mac.update(body);
        format!(
            "t={timestamp},v1={}",
            mac.finalize()
                .into_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        )
    }

    #[test]
    fn verifies_exact_raw_body_and_exposes_object_id() {
        let verifier = StripeWebhookVerifier::new(secret()).unwrap();
        let event = verifier.verify(BODY, &signature(BODY, NOW), NOW).unwrap();
        assert_eq!(event.envelope.object_id(), Some("sub_1"));
        let changed = [BODY, b" "].concat();
        assert_eq!(
            verifier.verify(&changed, &signature(BODY, NOW), NOW),
            Err(StripeWebhookError::InvalidSignature)
        );
    }

    #[test]
    fn accepts_rotating_v1_signatures_and_rejects_stale_events() {
        let verifier = StripeWebhookVerifier::new(secret()).unwrap();
        let header = format!("t={NOW},v1={},{}", "00".repeat(32), signature(BODY, NOW));
        assert!(verifier.verify(BODY, &header, NOW).is_ok());
        assert_eq!(
            verifier.verify(BODY, &signature(BODY, NOW - 301), NOW),
            Err(StripeWebhookError::Stale)
        );
    }

    #[test]
    fn rejects_conflicting_timestamps_but_accepts_key_rotation() {
        let verifier = StripeWebhookVerifier::new(secret()).unwrap();
        let sig = signature(BODY, NOW);
        assert!(verifier
            .verify(BODY, &format!("{sig},v1={}", "00".repeat(32)), NOW)
            .is_ok());
        assert_eq!(
            verifier.verify(BODY, &format!("{sig},t={}", NOW + 1), NOW),
            Err(StripeWebhookError::MalformedSignature)
        );
    }

    #[test]
    fn debug_redacts_webhook_secret() {
        let verifier = StripeWebhookVerifier::new(secret()).unwrap();
        assert!(!format!("{verifier:?}").contains("test_fixture"));
    }
}
