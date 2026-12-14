//! The test-scenario convention the cloud contract suite relies on.
//!
//! Some cases cannot happen on demand against a real service (a `429`, a mid-stream failure, a
//! user approving a device code). So the contract suite (in the private Imperium-Cloud repository) asks for them with the request header
//! `Imperium-Test-Scenario: <name>`, sent together with an `imk_test_` key.
//!
//! **A key prefix is not a gate.** The approve scenarios mint keys without the consent page or a
//! passkey, and the others skip the reserve, rate-limit and route checks. So scenarios are
//! honoured **only by a staging deployment built with an explicit test-hooks feature**, and a
//! build with that feature must refuse to start in production. A production build answers `401`
//! to every `imk_test_` key and `400` to any request carrying the `Imperium-Test-Scenario`
//! header. In staging:
//!
//! - test keys spend only an admin-funded test ledger;
//! - they are served by a scripted adapter, never a real provider;
//! - the approve scenarios mint only `imk_test_` keys, and only into the presenting key's own
//!   account.
//!
//! Every scenario that fails a request before the provider is reached must do so **before any
//! charge**, leaving the request id free to run again. `mid_stream_failure` is the exception: it
//! fails after the stream began, so it is charged (see its variant).

use std::fmt;
use std::str::FromStr;

/// The header that selects a scenario.
pub const TEST_SCENARIO_HEADER: &str = "Imperium-Test-Scenario";

/// What a test key can ask a server to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scenario {
    /// Chat: answer `402 insufficient_balance` (no charge).
    InsufficientBalance,
    /// Chat: answer `429 rate_limited` with `Retry-After` (no charge).
    RateLimited,
    /// Chat: answer `451 no_route_for_policy` (no charge).
    NoRoute,
    /// Chat: answer `502 provider_error` (no charge).
    ProviderError,
    /// Chat: stay in flight for a few seconds before answering, so a reused id meets `409`.
    Slow,
    /// Chat (streaming): send some chunks, then fail with an error event (or, only as a
    /// transport failure, a dropped connection). The request was dispatched, so it is settled on
    /// the provider's usage or on the full hold (`estimated`): the id becomes `request_charged`,
    /// and the error event carries the charge.
    MidStreamFailure,
    /// Chat: answer with a tool call to the first tool in the request.
    ToolCall,
    /// Authorize: redirect with a code (the default for the fake).
    OauthApprove,
    /// Authorize: redirect with `error=access_denied`.
    OauthDeny,
    /// Device code: pending on the first poll, then approved.
    DeviceApprove,
    /// Device code: pending on the first poll, then `access_denied`.
    DeviceDeny,
    /// Device code: `expired_token` at the first poll.
    DeviceExpire,
    /// Device code: `slow_down` at the first poll, then approved when the longer interval is kept.
    DeviceSlowDown,
}

impl Scenario {
    /// Every scenario.
    pub const ALL: [Scenario; 13] = [
        Self::InsufficientBalance,
        Self::RateLimited,
        Self::NoRoute,
        Self::ProviderError,
        Self::Slow,
        Self::MidStreamFailure,
        Self::ToolCall,
        Self::OauthApprove,
        Self::OauthDeny,
        Self::DeviceApprove,
        Self::DeviceDeny,
        Self::DeviceExpire,
        Self::DeviceSlowDown,
    ];

    /// The header value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InsufficientBalance => "insufficient_balance",
            Self::RateLimited => "rate_limited",
            Self::NoRoute => "no_route",
            Self::ProviderError => "provider_error",
            Self::Slow => "slow",
            Self::MidStreamFailure => "mid_stream_failure",
            Self::ToolCall => "tool_call",
            Self::OauthApprove => "oauth_approve",
            Self::OauthDeny => "oauth_deny",
            Self::DeviceApprove => "device_approve",
            Self::DeviceDeny => "device_deny",
            Self::DeviceExpire => "device_expire",
            Self::DeviceSlowDown => "device_slow_down",
        }
    }
}

impl fmt::Display for Scenario {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A header value that names no scenario.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown test scenario `{0}`")]
pub struct UnknownScenario(pub String);

impl FromStr for Scenario {
    type Err = UnknownScenario;

    fn from_str(text: &str) -> Result<Self, UnknownScenario> {
        Self::ALL
            .into_iter()
            .find(|scenario| scenario.as_str() == text.trim())
            .ok_or_else(|| UnknownScenario(text.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_scenario_round_trips() {
        for scenario in Scenario::ALL {
            assert_eq!(scenario.as_str().parse::<Scenario>(), Ok(scenario));
        }
        assert!("bogus".parse::<Scenario>().is_err());
    }
}
