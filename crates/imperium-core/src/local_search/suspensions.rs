//! The engines that pushed back, and until when they are left alone.
//!
//! SearXNG pauses an engine that shows a challenge page or refuses a search, but only in its
//! memory. Imperium stops the server when it is idle, so it keeps the pauses itself, in
//! `run/suspensions.json`, and leaves a paused engine out of the settings file until its time is
//! over: an engine that said no is not asked again sooner because the server restarted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use imperium_local::searxng_env;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The longest pause kept, whatever is reported: SearXNG's own longest one.
const LONGEST_MS: u64 = 15 * 24 * 3600 * 1000;
/// Engines read from one report.
const MOST: usize = 100;

/// The kind of refusal. SearXNG's own words are never kept: part of them comes from the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reason {
    Captcha,
    TooManyRequests,
    AccessDenied,
    Other,
}

impl Reason {
    /// From SearXNG's text or the name of its exception (`SearxEngineCaptchaException`).
    fn of(text: &str) -> Self {
        let letters: String = text
            .chars()
            .filter(char::is_ascii_alphabetic)
            .map(|letter| letter.to_ascii_lowercase())
            .collect();
        if letters.contains("captcha") {
            Reason::Captcha
        } else if letters.contains("toomanyrequests") {
            Reason::TooManyRequests
        } else if letters.contains("accessdenied") {
            Reason::AccessDenied
        } else {
            Reason::Other
        }
    }

    /// Its name on the wire.
    pub(super) fn name(self) -> &'static str {
        match self {
            Reason::Captcha => "captcha",
            Reason::TooManyRequests => "too_many_requests",
            Reason::AccessDenied => "access_denied",
            Reason::Other => "other",
        }
    }

    fn words(self) -> &'static str {
        match self {
            Reason::Captcha => "CAPTCHA",
            Reason::TooManyRequests => "too many requests",
            Reason::AccessDenied => "access denied",
            Reason::Other => "errors",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Suspension {
    pub(super) reason: Reason,
    /// Milliseconds since 1970.
    pub(super) until_ms: u64,
}

/// Paused engines by name.
pub(super) type Suspensions = BTreeMap<String, Suspension>;

fn path(data_dir: &Path) -> PathBuf {
    searxng_env::run_dir(data_dir).join("suspensions.json")
}

/// The pauses that are not over at `now_ms`. None when the record cannot be read.
pub(super) fn read(data_dir: &Path, now_ms: u64) -> Suspensions {
    let text = std::fs::read_to_string(path(data_dir)).unwrap_or_default();
    let mut kept: Suspensions = serde_json::from_str(&text).unwrap_or_default();
    kept.retain(|_, pause| pause.until_ms > now_ms);
    for pause in kept.values_mut() {
        pause.until_ms = pause.until_ms.min(now_ms.saturating_add(LONGEST_MS));
    }
    kept
}

/// What the launcher's `/imperium/suspensions` answered: the seconds left and SearXNG's reason,
/// by engine. Anything that does not read as that is left out.
pub(super) fn reported(body: &Value, now_ms: u64) -> Suspensions {
    let known = imperium_config::local_search_engines();
    body.as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| known.contains(name))
        .filter_map(|(name, said)| {
            let left_ms = said.get("remaining_s")?.as_u64()?.saturating_mul(1000);
            let reason = Reason::of(said.get("reason").and_then(Value::as_str).unwrap_or(""));
            let until_ms = now_ms.saturating_add(left_ms.min(LONGEST_MS));
            (left_ms > 0).then(|| (name.clone(), Suspension { reason, until_ms }))
        })
        .take(MOST)
        .collect()
}

/// Adds `reported` to the record. A report replaces what was kept for its engines: it is the
/// server's own end time.
pub(super) fn keep(data_dir: &Path, reported: Suspensions, now_ms: u64) -> std::io::Result<()> {
    if reported.is_empty() {
        return Ok(());
    }
    let mut kept = read(data_dir, now_ms);
    kept.extend(reported);
    let path = path(data_dir);
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, serde_json::to_string_pretty(&kept)?)?;
    std::fs::rename(&temp, &path)
}

/// What to answer when every one of `engines` is paused: each with its reason and the time left.
/// `None` when one can be asked, or when there is none at all.
pub(super) fn all_paused(engines: &[String], paused: &Suspensions, now_ms: u64) -> Option<String> {
    let each: Vec<String> = engines
        .iter()
        .map(|name| {
            let pause = paused.get(name)?;
            let minutes = pause.until_ms.saturating_sub(now_ms).div_ceil(60_000);
            let left = if minutes < 120 {
                format!("{minutes} min")
            } else {
                format!("{} h", minutes.div_ceil(60))
            };
            Some(format!("{name}: {}, {left} left", pause.reason.words()))
        })
        .collect::<Option<_>>()?;
    (!each.is_empty()).then(|| {
        format!(
            "every engine of local search refused searches and is paused ({}), so this search was \
             not sent: do not retry it",
            each.join("; ")
        )
    })
}
