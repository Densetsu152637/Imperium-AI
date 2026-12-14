//! The error body and codes of the gateway, and what each HTTP status means.
//!
//! | Status | Code | Meaning |
//! | --- | --- | --- |
//! | 400 | `invalid_request` | malformed body, header or query |
//! | 401 | `invalid_api_key` | key missing, malformed, unknown, revoked or expired; never retried |
//! | 402 | `insufficient_balance`, `cap_exceeded` | balance or a cloud cap used up (`cap` names it) |
//! | 403 | `data_policy_widening` | the request asked for a weaker data policy than the account default |
//! | 404 | `model_not_found` | no such catalogue id |
//! | 409 | `request_in_flight`, `request_charged` | a reused `Imperium-Request-Id` (the latter carries the `charge`) |
//! | 429 | `rate_limited` | back off, honouring `Retry-After` |
//! | 451 | `no_route_for_policy` | no provider route meets the request's data policy or region |
//! | 5xx | `provider_error` (502), `service_unavailable` (503), `internal_error` (500) | retried under the existing rules |

use serde::{Deserialize, Serialize};

use crate::currency::Currency;

/// The `Retry-After` header, in whole seconds (sent with `429` and in-flight `409`).
pub const RETRY_AFTER_HEADER: &str = "Retry-After";

/// A machine-readable error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// `400`.
    InvalidRequest,
    /// `401`.
    InvalidApiKey,
    /// `402`: the wallet cannot cover the hold.
    InsufficientBalance,
    /// `402`: a cloud cap (see [`CapKind`]) would be exceeded.
    CapExceeded,
    /// `403`.
    DataPolicyWidening,
    /// `404`.
    ModelNotFound,
    /// `409`: the id is still being served; no charge yet.
    RequestInFlight,
    /// `409`: the id was served and charged; the body carries the charge.
    RequestCharged,
    /// `429`.
    RateLimited,
    /// `451`.
    NoRouteForPolicy,
    /// `500`.
    InternalError,
    /// `502`.
    ProviderError,
    /// `503`.
    ServiceUnavailable,
    /// A code this crate does not know.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// The HTTP status this code is sent with (`500` for an unknown code).
    pub fn status(self) -> u16 {
        match self {
            Self::InvalidRequest => 400,
            Self::InvalidApiKey => 401,
            Self::InsufficientBalance | Self::CapExceeded => 402,
            Self::DataPolicyWidening => 403,
            Self::ModelNotFound => 404,
            Self::RequestInFlight | Self::RequestCharged => 409,
            Self::RateLimited => 429,
            Self::NoRouteForPolicy => 451,
            Self::ProviderError => 502,
            Self::ServiceUnavailable => 503,
            Self::InternalError | Self::Unknown => 500,
        }
    }

    /// The OpenAI-style `type` string for the code.
    pub fn error_type(self) -> &'static str {
        match self {
            Self::InvalidRequest | Self::ModelNotFound | Self::DataPolicyWidening => {
                "invalid_request_error"
            }
            Self::InvalidApiKey => "authentication_error",
            Self::InsufficientBalance | Self::CapExceeded => "billing_error",
            Self::RequestInFlight | Self::RequestCharged => "idempotency_error",
            Self::RateLimited => "rate_limit_error",
            Self::NoRouteForPolicy => "policy_error",
            Self::InternalError
            | Self::ProviderError
            | Self::ServiceUnavailable
            | Self::Unknown => "server_error",
        }
    }
}

/// Which limit a `402` ran into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapKind {
    /// The wallet balance itself.
    Balance,
    /// The per-request cap.
    PerRequest,
    /// The daily cap.
    Daily,
    /// The monthly cap.
    Monthly,
    /// The concurrent-request cap.
    Concurrency,
    /// A cap this crate does not know.
    #[serde(other)]
    Unknown,
}

/// What a request was charged: the amount in micro-units of the account's currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Charge {
    /// Micro-units of `currency`.
    pub cost_micro: i64,
    /// The account's billing currency.
    pub currency: Currency,
}

/// The body of every non-2xx answer from `/v1` routes: `{"error": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// The error.
    pub error: ErrorDetail,
}

/// The error inside an [`ErrorBody`]; also the payload of a mid-stream error event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorDetail {
    /// A human-readable message; never content from the request.
    pub message: String,
    /// The OpenAI-style type string.
    #[serde(rename = "type", default)]
    pub kind: String,
    /// The code.
    pub code: ErrorCode,
    /// Which cap a `402` hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<CapKind>,
    /// The charge: of a `request_charged` `409`, or of a stream that failed after it began
    /// (settled on the provider's usage, or on the full hold when `estimated`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge: Option<Charge>,
    /// Whether `charge` is the full hold because the provider reported no usage.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub estimated: bool,
}

impl ErrorBody {
    /// A body for `code` with `message`.
    pub fn new(code: ErrorCode, message: &str) -> Self {
        Self {
            error: ErrorDetail {
                message: message.to_string(),
                kind: code.error_type().to_string(),
                code,
                cap: None,
                charge: None,
                estimated: false,
            },
        }
    }

    /// Names the cap a `402` hit.
    pub fn with_cap(mut self, cap: CapKind) -> Self {
        self.error.cap = Some(cap);
        self
    }

    /// Attaches the charge of a `request_charged` `409` or of a failed stream.
    pub fn with_charge(mut self, charge: Charge) -> Self {
        self.error.charge = Some(charge);
        self
    }

    /// Marks the attached charge as the full hold (no provider usage was reported).
    pub fn estimated(mut self) -> Self {
        self.error.estimated = true;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_match_the_table() {
        assert_eq!(ErrorCode::InvalidApiKey.status(), 401);
        assert_eq!(ErrorCode::InsufficientBalance.status(), 402);
        assert_eq!(ErrorCode::CapExceeded.status(), 402);
        assert_eq!(ErrorCode::DataPolicyWidening.status(), 403);
        assert_eq!(ErrorCode::RequestInFlight.status(), 409);
        assert_eq!(ErrorCode::RequestCharged.status(), 409);
        assert_eq!(ErrorCode::RateLimited.status(), 429);
        assert_eq!(ErrorCode::NoRouteForPolicy.status(), 451);
        assert_eq!(ErrorCode::ProviderError.status(), 502);
    }

    #[test]
    fn charged_conflict_carries_the_charge() {
        let body =
            ErrorBody::new(ErrorCode::RequestCharged, "already charged").with_charge(Charge {
                cost_micro: 1_500,
                currency: Currency::Aud,
            });
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(json["error"]["code"], "request_charged");
        assert_eq!(json["error"]["charge"]["cost_micro"], 1500);
        assert_eq!(json["error"]["charge"]["currency"], "AUD");
        assert_eq!(serde_json::from_value::<ErrorBody>(json).unwrap(), body);
    }

    #[test]
    fn unknown_codes_still_parse() {
        let body: ErrorBody =
            serde_json::from_str(r#"{"error":{"message":"m","code":"brand_new"}}"#).unwrap();
        assert_eq!(body.error.code, ErrorCode::Unknown);
    }
}
