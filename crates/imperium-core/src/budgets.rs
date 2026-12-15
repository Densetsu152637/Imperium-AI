//! Budgets and alerts. Every model call a session makes is recorded by local day, environment,
//! and model spec in `<data>/usage.json`, so windows survive restarts. Budgets from the user
//! config (`[budgets]`) count those records over daily, weekly, or monthly windows in local
//! time, alert once per threshold per window (`budgets.alert`), and, once used up, can make new
//! turns in their scope ask first or stop, and the same check runs before every model call and
//! subagent spawn ([`CallGate`], [`check`]), so a budget used up mid-turn stops the next call.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{Datelike, Days, Local, Months, NaiveDate, Weekday};
use imperium_config::{
    Budget, BudgetAction, BudgetScope, BudgetSettings, BudgetWindow, DEFAULT_THRESHOLDS, WeekStart,
};
use imperium_protocol::budgets as wire;
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::state::DaemonState;

mod book;
mod gate;
mod rpc;
mod session;
mod tally;
mod windows;

pub(crate) use gate::ApiReservation;
pub use gate::CallGate;
pub(crate) use gate::check;
pub(crate) use gate::reserve_api_call;
pub(crate) use gate::stops_for;
use rpc::action_to_wire;
pub(crate) use rpc::get;
pub(crate) use rpc::result;
pub(crate) use rpc::set;
pub(crate) use rpc::usage;
pub(crate) use session::record;
pub(crate) use session::watch_session;
use session::{environment_label, label};
pub(crate) use windows::window;
use windows::{applies, day, endpoint, share, thresholds, used};

#[cfg(test)]
mod tests;

/// The source of calls that come through the OpenAI-compatible API server.
pub(crate) const SOURCE_API: &str = "api";
/// The source of the model calls of auto-fix wakes: a woken turn of a session, and the sessions
/// auto-fix starts. `github.autofix.budget_usd_per_day` counts them.
pub(crate) const SOURCE_AUTOFIX: &str = "autofix";

/// How many days of usage are kept.
const KEEP_DAYS: u64 = 400;
const DATE: &str = "%Y-%m-%d";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One model call, as a budget counts it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallUsage {
    pub environment_id: Option<String>,
    /// The entry point the call came through when it was not a session's (`api`).
    pub source: Option<String>,
    /// `<endpoint>:<model>`.
    pub spec: String,
    /// Prompt plus completion tokens.
    pub tokens: u64,
    /// `None` when the model has no prices.
    pub cost_usd: Option<f64>,
    /// The currency of `cost_usd` when the Imperium Cloud gateway charged it (`AUD` or `USD`);
    /// `None` for a cost priced locally, which is in US dollars.
    pub currency: Option<String>,
}

/// Usage in one day for one environment and model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Row {
    /// Empty for sessions outside an environment.
    #[serde(default)]
    environment: String,
    /// Empty for a session's calls.
    #[serde(default)]
    source: String,
    spec: String,
    tokens: u64,
    cost_usd: f64,
    /// The currency `cost_usd` is in: empty for US dollars priced locally, else the gateway's
    /// charge currency (`AUD` or `USD`). A budget aimed at the `imperium` endpoint counts in the
    /// account's currency.
    #[serde(default)]
    currency: String,
    calls: u64,
}

/// The thresholds a budget has alerted in its current window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Alerted {
    window_start: String,
    thresholds: Vec<u32>,
}

/// What `usage.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Ledger {
    /// Rows by local day (`YYYY-MM-DD`).
    #[serde(default)]
    days: BTreeMap<String, Vec<Row>>,
    /// By budget id.
    #[serde(default)]
    alerted: BTreeMap<String, Alerted>,
}

/// An alert to send: a budget crossed `threshold`.
#[derive(Debug, Clone, PartialEq)]
pub struct Fired {
    pub budget: Budget,
    pub threshold: u32,
    pub share: f64,
    pub window_end: NaiveDate,
}

/// A used-up budget that stops or questions a new turn.
#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    pub budget: Budget,
    pub window_end: NaiveDate,
}

/// Where a budget stands.
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    pub budget: Budget,
    pub window_start: NaiveDate,
    pub window_end: NaiveDate,
    pub tokens: u64,
    pub cost_usd: f64,
    pub share: f64,
    pub alerted: Vec<u32>,
}

/// The budgets, the usage ledger, and where the ledger is saved.
#[derive(Debug)]
pub struct BudgetBook {
    path: Option<PathBuf>,
    inner: Mutex<(BudgetSettings, Ledger)>,
    /// Calls that were admitted but have not been recorded yet, with what they are expected to
    /// use, so calls that arrive together cannot all pass a budget that has room for one.
    reserved: Mutex<Vec<Reserved>>,
    /// Budgets from environments' own configuration files, by environment id: counted beside
    /// the user's, but not part of their settings (they are never saved).
    environment_limits: Mutex<BTreeMap<String, Vec<Budget>>>,
    next_reservation: std::sync::atomic::AtomicU64,
    /// Sessions whose calls count under a source (an entry point) for now, with how many
    /// holders tagged them: an auto-fix wake's turn, or a session auto-fix started.
    sources: Mutex<HashMap<String, (String, u32)>>,
}

/// What an admitted call is expected to use until it is recorded.
#[derive(Debug)]
struct Reserved {
    id: u64,
    environment: Option<String>,
    spec: String,
    source: Option<String>,
    tokens: u64,
    cost_usd: f64,
}

/// Tokens, cost, and calls for one key.
#[derive(Debug, Clone, PartialEq)]
pub struct Total {
    pub key: String,
    pub tokens: u64,
    pub cost_usd: f64,
    pub calls: u64,
}

/// Where a model call, or a session about to make them, comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Origin<'a> {
    /// The environment of the session.
    pub environment: Option<&'a str>,
    /// The model it calls, `<endpoint>:<model>`.
    pub spec: Option<&'a str>,
    /// The entry point, for calls that are not a session's (`api`).
    pub source: Option<&'a str>,
}
