use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StripeErrorCode {
    InvalidConfiguration,
    InvalidRequest,
    Transport,
    Rejected,
    InvalidResponse,
}

#[derive(Debug, thiserror::Error)]
pub enum StripeError {
    #[error("Stripe configuration is invalid: {0}")]
    InvalidConfiguration(&'static str),
    #[error("Stripe request is invalid: {0}")]
    InvalidRequest(&'static str),
    #[error("Stripe transport failed")]
    Transport(#[source] reqwest::Error),
    #[error("Stripe rejected the request with HTTP {status}")]
    Rejected {
        status: u16,
        provider_code: Option<String>,
        request_id: Option<String>,
    },
    #[error("Stripe returned an invalid response: {0}")]
    InvalidResponse(&'static str),
}

impl StripeError {
    pub fn code(&self) -> StripeErrorCode {
        match self {
            Self::InvalidConfiguration(_) => StripeErrorCode::InvalidConfiguration,
            Self::InvalidRequest(_) => StripeErrorCode::InvalidRequest,
            Self::Transport(_) => StripeErrorCode::Transport,
            Self::Rejected { .. } => StripeErrorCode::Rejected,
            Self::InvalidResponse(_) => StripeErrorCode::InvalidResponse,
        }
    }
}
