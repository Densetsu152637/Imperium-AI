//! The account routes: balance, usage, limits and notices, and sign-out.
//!
//! Every amount is an integer in micro-units of the account's currency. Where a route also
//! returns a ready-made string (`*_display`), it carries `A$` or `US$`, never a bare `$`.

use serde::{Deserialize, Serialize};

use crate::currency::Currency;
use crate::policy::DataPolicy;

/// The account's tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// A prepaid wallet for the gateway.
    Free,
    /// Adds the hosted phone relay.
    Paid,
    /// Granted, not bought.
    Developer,
    /// A tier this crate does not know.
    #[serde(other)]
    Unknown,
}

/// `GET /v1/account/balance`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Balance {
    /// The billing currency.
    pub currency: Currency,
    /// The wallet balance.
    pub balance_micro: i64,
    /// Held for requests in flight.
    pub reserved_micro: i64,
    /// The account's tier.
    pub tier: Tier,
    /// `balance_micro` rendered with the currency symbol.
    pub balance_display: String,
}

/// How `GET /v1/account/usage` groups its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageGroupBy {
    /// One row per model.
    Model,
    /// One row per UTC day.
    Day,
    /// One row per key.
    Key,
}

/// The query of `GET /v1/account/usage`. Dates are `YYYY-MM-DD` (UTC, inclusive).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageQuery {
    /// First day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Last day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Grouping; the gateway defaults to `model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by: Option<UsageGroupBy>,
}

/// Whether `text` is a real `YYYY-MM-DD` calendar date (02-30 is not one).
pub fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !(digits(0..4) && digits(5..7) && digits(8..10)) {
        return false;
    }
    let month: u32 = text[5..7].parse().unwrap_or(0);
    let day: u32 = text[8..10].parse().unwrap_or(0);
    if !(1..=12).contains(&month) {
        return false;
    }
    let year: u32 = text[0..4].parse().unwrap_or(0);
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let last = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=last).contains(&day)
}

/// The longest window, in days, that `GET /v1/account/usage` answers; a longer one is refused
/// with 400 `invalid_request`, so a key holder cannot force a full-history ledger scan.
pub const MAX_USAGE_WINDOW_DAYS: i64 = 366;

/// Days since 1970-01-01 of a `YYYY-MM-DD` date, or `None` when it is not a date shape.
pub fn day_number(text: &str) -> Option<i64> {
    if !is_date(text) {
        return None;
    }
    let year: i64 = text[0..4].parse().ok()?;
    let month: i64 = text[5..7].parse().ok()?;
    let day: i64 = text[8..10].parse().ok()?;
    // Days-from-civil (proleptic Gregorian).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let shifted = (month + 9) % 12;
    let doy = (153 * shifted + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// The answer of `GET /v1/account/usage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageReport {
    /// The billing currency.
    pub currency: Currency,
    /// The grouping applied.
    pub group_by: UsageGroupBy,
    /// One row per group.
    pub rows: Vec<UsageRow>,
    /// The sum of the rows' charges.
    pub total_charged_micro: i64,
    /// `total_charged_micro` rendered with the currency symbol.
    pub total_charged_display: String,
}

/// One usage row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRow {
    /// The model id, the day or the key label, by `group_by`.
    pub group: String,
    /// Requests in the group.
    pub requests: u64,
    /// Prompt tokens.
    pub prompt_tokens: u64,
    /// Cached prompt tokens.
    pub cached_tokens: u64,
    /// Completion tokens.
    pub completion_tokens: u64,
    /// Reasoning tokens.
    pub reasoning_tokens: u64,
    /// What the ledger charged.
    pub charged_micro: i64,
    /// Whether any charge in the group was estimated (a failed stream settled at the hold).
    pub estimated: bool,
    /// Whether the developer allowance covered the group.
    pub developer_covered: bool,
}

/// `GET /v1/account/limits`: the caps held in the cloud. There is no write route for a key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    /// The billing currency of the amounts.
    pub currency: Currency,
    /// Largest hold for one request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_request_micro: Option<i64>,
    /// Daily cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_micro: Option<i64>,
    /// Monthly cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_micro: Option<i64>,
    /// Concurrent requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<u32>,
    /// The account's default data policy (set in the portal only).
    pub data_policy: DataPolicy,
}

/// What a security notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    /// Someone started account recovery.
    RecoveryAttempt,
    /// A key was minted.
    NewKey,
    /// A device was registered.
    NewDevice,
    /// A cap changed.
    CapChange,
    /// Auto top-up was set up or changed.
    AutoTopUpChange,
    /// A key or the account was frozen after losses.
    KeyFrozen,
    /// A device key expired after 90 days unused.
    KeyExpired,
    /// Account deletion was requested.
    DeletionRequest,
    /// A developer grant changed.
    DeveloperGrant,
    /// The free trial ends soon.
    TrialEnding,
    /// Any kind this crate does not know.
    #[serde(other)]
    Other,
}

/// One security notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    /// A stable id, so the app shows each notice once.
    pub id: String,
    /// What it is about.
    pub kind: NoticeKind,
    /// The text to show.
    pub message: String,
    /// RFC 3339 UTC time.
    pub created_at: String,
    /// Where the user can cancel or revoke.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal_url: Option<String>,
}

/// `GET /v1/account/notices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoticeList {
    /// Newest first.
    pub notices: Vec<Notice>,
}

/// `POST /v1/keys/self/revoke`: the presented key stops working at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revoked {
    /// Always `true`.
    pub revoked: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_tier_parses_as_unknown() {
        assert_eq!(
            serde_json::from_str::<Tier>("\"paid\"").unwrap(),
            Tier::Paid
        );
        assert_eq!(
            serde_json::from_str::<Tier>("\"enterprise\"").unwrap(),
            Tier::Unknown
        );
    }

    #[test]
    fn day_numbers_count_days() {
        assert_eq!(day_number("1970-01-01"), Some(0));
        assert_eq!(day_number("2000-03-01"), Some(11_017));
        assert_eq!(
            day_number("2024-12-31"),
            day_number("2024-01-01").map(|d| d + 365)
        );
        assert_eq!(day_number("nope"), None);
    }

    #[test]
    fn date_shape_is_checked() {
        assert!(is_date("2026-11-29"));
        assert!(!is_date("2026-13-01"));
        assert!(!is_date("2026-11-00"));
        assert!(!is_date("2026-02-30"));
        assert!(!is_date("2026-02-29"));
        assert!(is_date("2024-02-29"));
        assert!(!is_date("2026-04-31"));
        assert!(!is_date("26-11-29"));
        assert!(!is_date("yesterday"));
        assert!(!is_date("2026/11/29"));
    }

    #[test]
    fn usage_query_round_trips_as_json() {
        let query = UsageQuery {
            from: Some("2026-11-01".into()),
            to: None,
            group_by: Some(UsageGroupBy::Day),
        };
        let json = serde_json::to_value(&query).unwrap();
        assert_eq!(json["group_by"], "day");
        assert_eq!(serde_json::from_value::<UsageQuery>(json).unwrap(), query);
    }
}
