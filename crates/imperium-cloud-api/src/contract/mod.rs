//! The contract-test suite: one async function, [`run_contract`], that exercises every route and
//! error case of the Imperium Cloud API against any server, so the fake gateway
//! (`imperium-cloud-fake`) and the real service pass the same tests.
//!
//! ```ignore
//! let report = run_contract(&base_url, &test_key, ContractOptions::default()).await;
//! report.assert_ok();
//! ```
//!
//! # What the server must provide
//!
//! - `base_url` is the service origin (a trailing `/` or `/v1` is ignored); the suite adds the
//!   `/v1/...` and `/oauth/...` paths of [`crate::routes`].
//! - `test_key` is a valid `imk_test_` key with the `inference` and `read_account` scopes on an
//!   account whose default data policy is `no_training` or `zdr` (the `403` case is skipped when
//!   it is `standard`, since nothing is weaker) and whose balance covers a few requests.
//! - Cases that cannot happen on demand are requested with the `Imperium-Test-Scenario` header
//!   (see [`crate::scenario`]), which a server honours only for `imk_test_` keys. Each scenario
//!   that fails a request must do so before any charge.
//! - The sign-in flows have no human to approve them, so the scenarios `oauth_*` and `device_*`
//!   stand in for the user. A server whose sign-in cannot be driven that way (before stage K2)
//!   turns the groups off in [`ContractOptions`].
//!
//! The device cases wait the server's polling interval, so a full run takes several seconds.
//!
//! # Where this may run
//!
//! Scenarios are not a production feature (see [`crate::scenario`]): a key prefix is not a gate.
//! The suite runs only against a **staging deployment built with an explicit test-hooks feature**
//! (a build that refuses to start in production), where test keys spend an admin-funded test
//! ledger, are served by a scripted adapter and never a real provider, and the approve hooks
//! mint only `imk_test_` keys into the presenting key's own account. A production service must
//! answer `401` to every `imk_test_` key and `400` to a request carrying the
//! `Imperium-Test-Scenario` header; this suite refuses to run with a live key.
//!
//! The suite expects **an account of its own**: the balance-delta checks (`chat_charge_is_booked`,
//! the mid-stream settlement) would see other traffic's spending as a mismatch.

macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => {
        if !$cond {
            return Err(format!($($arg)*));
        }
    };
}

mod account;
mod chat;
mod flows;
mod http;

use std::fmt;
use std::future::Future;

use crate::key::{ApiKey, KeyKind};
use http::Ctx;

/// Which parts of the suite to run.
#[derive(Debug, Clone)]
pub struct ContractOptions {
    /// The catalogue id to chat with; the first model that serves the account's default policy
    /// when absent.
    pub model: Option<String>,
    /// Run the authorization-code (PKCE, loopback redirect) cases.
    pub oauth_code_flow: bool,
    /// Run the device-flow cases (these wait the polling interval).
    pub device_flow: bool,
    /// The `client_id` sent to the OAuth routes.
    pub client_id: String,
}

impl Default for ContractOptions {
    fn default() -> Self {
        Self {
            model: None,
            oauth_code_flow: true,
            device_flow: true,
            client_id: "imperium-contract-test".to_string(),
        }
    }
}

/// The result of one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The server behaved as the contract says.
    Passed,
    /// The case did not apply (the reason says why).
    Skipped(String),
    /// The server broke the contract (the reason says how).
    Failed(String),
}

/// One case and its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseReport {
    /// The case name.
    pub name: &'static str,
    /// How it went.
    pub outcome: Outcome,
}

/// The results of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContractReport {
    /// Every case, in run order.
    pub cases: Vec<CaseReport>,
}

impl ContractReport {
    /// The cases that failed.
    pub fn failures(&self) -> Vec<&CaseReport> {
        self.cases
            .iter()
            .filter(|case| matches!(case.outcome, Outcome::Failed(_)))
            .collect()
    }

    /// How many cases passed.
    pub fn passed(&self) -> usize {
        self.cases
            .iter()
            .filter(|case| case.outcome == Outcome::Passed)
            .count()
    }

    /// Panics, listing every failure, unless all cases passed or were skipped.
    pub fn assert_ok(&self) {
        let failures = self.failures();
        assert!(
            failures.is_empty(),
            "contract failures ({} of {}):\n{self}",
            failures.len(),
            self.cases.len()
        );
    }

    fn record(&mut self, name: &'static str, result: Result<Verdict, String>) {
        let outcome = match result {
            Ok(Verdict::Pass) => Outcome::Passed,
            Ok(Verdict::Skip(reason)) => Outcome::Skipped(reason),
            Err(reason) => Outcome::Failed(reason),
        };
        self.cases.push(CaseReport { name, outcome });
    }
}

impl fmt::Display for ContractReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for case in &self.cases {
            match &case.outcome {
                Outcome::Passed => writeln!(f, "  ok       {}", case.name)?,
                Outcome::Skipped(reason) => writeln!(f, "  skipped  {}: {reason}", case.name)?,
                Outcome::Failed(reason) => writeln!(f, "  FAILED   {}: {reason}", case.name)?,
            }
        }
        Ok(())
    }
}

/// A case that ran to its end.
pub(crate) enum Verdict {
    Pass,
    Skip(String),
}

pub(crate) type CaseResult = Result<Verdict, String>;

/// Shorthand for a passing case.
pub(crate) fn pass() -> CaseResult {
    Ok(Verdict::Pass)
}

async fn case(
    report: &mut ContractReport,
    name: &'static str,
    run: impl Future<Output = CaseResult>,
) {
    let result = run.await;
    report.record(name, result);
}

/// Runs the contract suite against the server at `base_url` with `test_key`.
///
/// It never panics on a contract failure: it returns a [`ContractReport`]; call
/// [`ContractReport::assert_ok`] to turn failures into a panic.
pub async fn run_contract(
    base_url: &str,
    test_key: &ApiKey,
    options: ContractOptions,
) -> ContractReport {
    let mut report = ContractReport::default();
    if test_key.kind() != KeyKind::Test {
        report.record(
            "setup",
            Err(format!(
                "the contract suite needs an imk_test_ key, not {test_key}: it relies on test \
                 scenarios that only a staging deployment honours"
            )),
        );
        return report;
    }
    let ctx = match Ctx::discover(base_url, test_key, options).await {
        Ok(ctx) => ctx,
        Err(reason) => {
            report.record("setup", Err(reason));
            return report;
        }
    };
    let ctx = &ctx;

    case(
        &mut report,
        "auth_missing_key_is_401",
        account::missing_key(ctx),
    )
    .await;
    case(
        &mut report,
        "auth_corrupt_key_is_401",
        account::corrupt_key(ctx),
    )
    .await;
    case(
        &mut report,
        "auth_guards_every_route",
        account::every_route_needs_a_key(ctx),
    )
    .await;
    case(&mut report, "models_catalogue", account::models(ctx)).await;
    case(&mut report, "account_balance", account::balance(ctx)).await;
    case(&mut report, "account_usage", account::usage(ctx)).await;
    case(
        &mut report,
        "account_usage_rejects_bad_query",
        account::usage_bad_query(ctx),
    )
    .await;
    case(
        &mut report,
        "account_usage_window_is_capped",
        account::usage_window_cap(ctx),
    )
    .await;
    case(
        &mut report,
        "account_usage_rejects_inverted_range",
        account::usage_inverted_range(ctx),
    )
    .await;
    case(&mut report, "account_limits", account::limits(ctx)).await;
    case(&mut report, "account_notices", account::notices(ctx)).await;

    case(&mut report, "chat_non_streaming", chat::non_streaming(ctx)).await;
    case(
        &mut report,
        "chat_charge_is_booked",
        chat::charge_is_booked(ctx),
    )
    .await;
    case(
        &mut report,
        "chat_streaming_final_usage",
        chat::streaming_usage(ctx),
    )
    .await;
    case(
        &mut report,
        "chat_streaming_tool_call",
        chat::streaming_tool_call(ctx),
    )
    .await;
    case(
        &mut report,
        "chat_non_streaming_tool_call",
        chat::non_streaming_tool_call(ctx),
    )
    .await;
    case(
        &mut report,
        "chat_mid_stream_failure",
        chat::mid_stream_failure(ctx),
    )
    .await;
    case(
        &mut report,
        "chat_bad_request_is_400",
        chat::bad_request(ctx),
    )
    .await;
    case(
        &mut report,
        "chat_unknown_model_is_404",
        chat::unknown_model(ctx),
    )
    .await;
    case(
        &mut report,
        "chat_402_insufficient_balance",
        chat::payment_required(ctx),
    )
    .await;
    case(
        &mut report,
        "chat_403_data_policy_widening",
        chat::data_policy_widening(ctx),
    )
    .await;
    case(&mut report, "chat_429_retry_after", chat::rate_limited(ctx)).await;
    case(&mut report, "chat_451_no_route", chat::no_route(ctx)).await;
    case(
        &mut report,
        "chat_5xx_provider_error",
        chat::provider_error(ctx),
    )
    .await;
    case(
        &mut report,
        "request_id_must_be_a_ulid",
        chat::malformed_request_id(ctx),
    )
    .await;
    case(
        &mut report,
        "request_id_charged_409",
        chat::charged_conflict(ctx),
    )
    .await;
    case(
        &mut report,
        "request_id_in_flight_409",
        chat::in_flight_conflict(ctx),
    )
    .await;
    case(
        &mut report,
        "request_id_released_runs_again",
        chat::released_runs_again(ctx),
    )
    .await;

    if ctx.options.oauth_code_flow {
        case(
            &mut report,
            "oauth_code_approved",
            flows::code_approved(ctx),
        )
        .await;
        case(
            &mut report,
            "oauth_code_ipv6_loopback",
            flows::code_ipv6(ctx),
        )
        .await;
        case(&mut report, "oauth_code_denied", flows::code_denied(ctx)).await;
        case(
            &mut report,
            "oauth_code_wrong_verifier",
            flows::code_wrong_verifier(ctx),
        )
        .await;
        case(
            &mut report,
            "oauth_code_other_client_id",
            flows::code_other_client(ctx),
        )
        .await;
        case(
            &mut report,
            "oauth_code_single_use",
            flows::code_single_use(ctx),
        )
        .await;
        case(
            &mut report,
            "oauth_redirect_must_be_loopback",
            flows::bad_redirects(ctx),
        )
        .await;
        case(
            &mut report,
            "oauth_plain_pkce_refused",
            flows::plain_pkce(ctx),
        )
        .await;
        case(
            &mut report,
            "oauth_token_rejects_bad_requests",
            flows::bad_token_requests(ctx),
        )
        .await;
    }
    case(
        &mut report,
        "request_id_is_scoped_per_key",
        flows::request_id_scoped_per_key(ctx),
    )
    .await;
    if ctx.options.device_flow {
        case(
            &mut report,
            "device_code_request_shape",
            flows::device_request_shape(ctx),
        )
        .await;
        let (approve, deny, expire, slow_down) = tokio::join!(
            flows::device_approve_then_revoke(ctx),
            flows::device_denied(ctx),
            flows::device_expired(ctx),
            flows::device_slow_down(ctx),
        );
        report.record("device_flow_approve_then_revoke", approve);
        report.record("device_flow_denied", deny);
        report.record("device_flow_expired", expire);
        report.record("device_flow_slow_down", slow_down);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_live_key_is_refused_without_sending_a_request() {
        let body = "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345";
        let live = ApiKey::from_body(KeyKind::Live, body).unwrap();
        // Nothing listens on this port: any request would fail differently from the refusal.
        let report = run_contract("http://127.0.0.1:1", &live, ContractOptions::default()).await;
        assert_eq!(report.cases.len(), 1);
        assert_eq!(report.cases[0].name, "setup");
        let Outcome::Failed(reason) = &report.cases[0].outcome else {
            panic!("{report}");
        };
        assert!(reason.contains("imk_test_"), "{reason}");
        assert!(
            !reason.contains(body),
            "the refusal leaks the key: {reason}"
        );
    }
}
