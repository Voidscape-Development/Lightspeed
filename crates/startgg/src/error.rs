//! What can go wrong asking start.gg, so "it failed" can be told from
//! "there's nothing": what shows the data keeps the last it got on an error.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The network, the servers, an answer that makes no sense: retry later.
    Transient,
    /// The API key is missing, wrong, or not allowed to see this.
    Auth,
    /// The tournament, event or set doesn't exist (anymore).
    NotFound,
    /// Too many requests.
    RateLimited,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    pub kind: ErrorKind,
    pub message: String,
    /// What the provider answered, if anything.
    pub response: Option<Value>,
    /// Seconds the provider asked to wait.
    pub retry_after: Option<f64>,
}

impl ProviderError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        ProviderError {
            kind,
            message: message.into(),
            response: None,
            retry_after: None,
        }
    }

    pub fn transient(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Transient, message)
    }

    /// The error for an HTTP answer that isn't a success.
    pub fn from_status(status: u16, message: impl Into<String>, response: Option<Value>, retry_after: Option<f64>) -> Self {
        let kind = match status {
            401 | 403 => ErrorKind::Auth,
            404 => ErrorKind::NotFound,
            429 => ErrorKind::RateLimited,
            _ => ErrorKind::Transient,
        };
        ProviderError {
            kind,
            message: message.into(),
            response,
            retry_after: retry_after.filter(|_| status == 429),
        }
    }

    /// Whether the same request might work later without the user doing anything.
    pub fn retryable(&self) -> bool {
        matches!(self.kind, ErrorKind::Transient | ErrorKind::RateLimited)
    }
}

pub type Result<T> = std::result::Result<T, ProviderError>;
