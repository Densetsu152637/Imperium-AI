//! The per-call budget and the size bounds, kept in one struct so the caps stage can read it.

use std::time::Duration;

/// Bounds on one lookup call (result sizes, scan cap and wall clock).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Wall-clock budget of one call.
    pub wall_clock: Duration,
    /// Row-scan cap: SQLite virtual-machine steps one call may run before its statement is
    /// aborted by the progress handler.
    pub scan_steps: u64,
    /// The progress handler runs every this many virtual-machine instructions.
    pub progress_interval: i32,
    /// Longest accepted query, in characters.
    pub max_query_chars: usize,
    /// Most tokens of a query that reach the index; the rest are dropped.
    pub max_query_tokens: usize,
    /// Passages returned when the call names no limit.
    pub default_limit: usize,
    /// Most passages a call may ask for.
    pub max_limit: usize,
    /// Longest passage text, tail included, in characters.
    pub passage_chars: usize,
    /// Longest total of passage text, in characters (attribution lines sit outside it).
    pub total_chars: usize,
    /// Most `did_you_mean` headwords.
    pub max_did_you_mean: usize,
    /// Most headwords the near-miss scan reads.
    pub near_scan_rows: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            wall_clock: Duration::from_secs(2),
            scan_steps: 4_000_000,
            progress_interval: 1_000,
            max_query_chars: 256,
            max_query_tokens: 16,
            default_limit: 4,
            max_limit: 8,
            passage_chars: 1_200,
            total_chars: 6_000,
            max_did_you_mean: 3,
            near_scan_rows: 20_000,
        }
    }
}

/// The latency bounds, asserted by the tests on the CI runner class.
pub mod latency {
    use std::time::Duration;

    /// Server cold start (open every pack without a full hash).
    pub const COLD_START: Duration = Duration::from_millis(500);
    /// First query after start.
    pub const FIRST_QUERY: Duration = Duration::from_secs(1);
    /// Median query.
    pub const P50: Duration = Duration::from_millis(50);
    /// 95th-percentile query.
    pub const P95: Duration = Duration::from_millis(200);
}
