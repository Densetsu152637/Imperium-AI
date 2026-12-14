//! Loop detection for a turn (`agents.loop_detection`): watches the tool calls an agent makes
//! and the text it replies with, and says when it is going round in circles.
//!
//! A turn has no step cap by default (`agents.max_steps = 0`), so this is what ends a turn that
//! makes no progress. Three patterns count, each `repeat_limit` times:
//!
//! - the same call (tool name and canonical arguments) with the same result, within the last
//!   `window` calls;
//! - a cycle of 2 to 4 calls, calls and results alike, that comes round again and again;
//! - the same reply text, round after round, with no call that came back with anything new.
//!
//! A call whose result differs from the last one with the same arguments is progress, not a
//! loop: polling a running build, or reading a file that changed.
//!
//! The first detection in a turn is a [`Detection::Nudge`] (the engine tells the model); the
//! second is a [`Detection::Stop`] (the engine ends the turn).

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::Value;

/// Longest cycle looked for.
const MAX_PERIOD: usize = 4;
/// Longest a call's arguments run in a description of what repeated.
const LABEL_CHARS: usize = 100;

/// The settings that govern loop detection, from `[agents]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopGuardConfig {
    /// Whether loops are looked for at all (`agents.loop_detection`).
    pub enabled: bool,
    /// How many times a pattern must repeat to count (`agents.loop_repeat_limit`).
    pub repeat_limit: u32,
    /// How many recent calls the same-call check looks at (`agents.loop_window`).
    pub window: u32,
}

impl Default for LoopGuardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            repeat_limit: 3,
            window: 12,
        }
    }
}

impl LoopGuardConfig {
    /// A guard that never fires: for runs that must stay exactly as they are (evaluations).
    pub fn off() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }
}

/// What the guard found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detection {
    /// First detection in the turn: tell the model, with this description of what repeated.
    Nudge(String),
    /// A second detection in the same turn: end it, with this description.
    Stop(String),
}

#[derive(Clone, PartialEq, Eq)]
struct Call {
    /// Hash of the tool name and canonical arguments.
    key: u64,
    /// Hash of the result.
    result: u64,
    /// For the description: the tool name and the start of its arguments.
    label: String,
}

/// One turn's loop watch. Make a new one at the start of each turn.
pub struct LoopGuard {
    config: LoopGuardConfig,
    calls: VecDeque<Call>,
    /// Calls of the round being recorded that were not seen before.
    fresh_this_round: bool,
    last_text: String,
    text_streak: u32,
    nudged: bool,
}

impl LoopGuard {
    pub fn new(config: LoopGuardConfig) -> Self {
        Self {
            config: LoopGuardConfig {
                // One repeat is no loop, and the window must hold the repeats.
                repeat_limit: config.repeat_limit.max(2),
                window: config.window.max(config.repeat_limit.max(2)),
                ..config
            },
            calls: VecDeque::new(),
            fresh_this_round: false,
            last_text: String::new(),
            text_streak: 0,
            nudged: false,
        }
    }

    /// Notes a finished tool call: its name, its arguments as sent, and what it returned.
    pub fn record_call(&mut self, name: &str, arguments: &str, result: &str) {
        if !self.config.enabled {
            return;
        }
        let canonical = canonical_arguments(arguments);
        let call = Call {
            key: hash(&(name, &canonical)),
            result: hash(&result),
            label: label(name, &canonical),
        };
        if !self.calls.contains(&call) {
            self.fresh_this_round = true;
        }
        self.calls.push_back(call);
        let keep = self
            .window()
            .max(MAX_PERIOD * self.config.repeat_limit as usize);
        while self.calls.len() > keep {
            self.calls.pop_front();
        }
    }

    /// Ends a round (one model reply and its tool calls) and says whether the turn is looping.
    /// `text` is what the model said in that reply.
    pub fn end_round(&mut self, text: &str) -> Option<Detection> {
        if !self.config.enabled {
            return None;
        }
        let progress = std::mem::take(&mut self.fresh_this_round);
        let text = text.trim();
        if text.is_empty() || progress || text != self.last_text {
            self.text_streak = u32::from(!text.is_empty());
        } else {
            self.text_streak += 1;
        }
        text.clone_into(&mut self.last_text);
        let found = self
            .same_call()
            .or_else(|| self.cycle())
            .or_else(|| self.same_text(text));
        let what = found?;
        // Counting starts again after a detection, so a stop needs fresh repeats.
        self.calls.clear();
        self.text_streak = 0;
        Some(if std::mem::replace(&mut self.nudged, true) {
            Detection::Stop(what)
        } else {
            Detection::Nudge(what)
        })
    }

    fn window(&self) -> usize {
        self.config.window as usize
    }

    fn limit(&self) -> usize {
        self.config.repeat_limit as usize
    }

    fn same_call(&self) -> Option<String> {
        let recent = self.calls.iter().rev().take(self.window());
        let latest = self.calls.back()?;
        let count = recent.filter(|call| *call == latest).count();
        (count >= self.limit()).then(|| {
            format!(
                "{} returned the same result {count} times in the last {} calls",
                latest.label,
                self.calls.len().min(self.window())
            )
        })
    }

    fn cycle(&self) -> Option<String> {
        let calls: Vec<&Call> = self.calls.iter().collect();
        (2..=MAX_PERIOD).find_map(|period| {
            let span = period * self.limit();
            let tail = calls.get(calls.len().checked_sub(span)?..)?;
            let repeating = (period..span).all(|index| tail[index] == tail[index - period]);
            // A pattern that is one call over and over is the same-call check's.
            let varied = tail[..period].iter().any(|call| *call != tail[0]);
            (repeating && varied).then(|| {
                let steps: Vec<&str> = tail[..period]
                    .iter()
                    .map(|call| call.label.as_str())
                    .collect();
                format!(
                    "a cycle of {period} calls ({}) repeated {} times",
                    steps.join(", "),
                    self.limit()
                )
            })
        })
    }

    fn same_text(&self, text: &str) -> Option<String> {
        (self.text_streak as usize >= self.limit()).then(|| {
            format!(
                "the same reply \"{}\" {} times with no new result from any tool",
                truncate(text, LABEL_CHARS),
                self.text_streak
            )
        })
    }
}

/// The tell-the-model notice for a first detection.
pub fn nudge_text(what: &str) -> String {
    format!(
        "<loop-notice>Loop guard: {what}. You are repeating yourself without making progress. \
         Change your approach, or finish and report what you have.</loop-notice>"
    )
}

/// The outcome of a turn ended by a second detection.
pub fn stop_message(what: &str) -> String {
    format!("stopped: loop detected ({what})")
}

fn hash(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn label(name: &str, canonical: &str) -> String {
    format!("{name}({})", truncate(canonical, LABEL_CHARS))
}

fn truncate(text: &str, chars: usize) -> String {
    let mut shown: String = text.chars().take(chars).collect();
    if text.chars().nth(chars).is_some() {
        shown.push_str("...");
    }
    shown
}

/// The arguments with object keys in sorted order and no insignificant whitespace, so the same
/// call spelt two ways is one call. Arguments that are not JSON compare as trimmed text.
fn canonical_arguments(arguments: &str) -> String {
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) => {
            let mut out = String::new();
            write_canonical(&value, &mut out);
            out
        }
        Err(_) => arguments.trim().to_string(),
    }
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> LoopGuard {
        LoopGuard::new(LoopGuardConfig::default())
    }

    /// One round of one call.
    fn round(guard: &mut LoopGuard, name: &str, args: &str, result: &str) -> Option<Detection> {
        guard.record_call(name, args, result);
        guard.end_round("")
    }

    #[test]
    fn the_same_call_with_the_same_result_nudges_then_stops() {
        let mut guard = guard();
        assert_eq!(round(&mut guard, "read_file", r#"{"path":"a"}"#, "x"), None);
        assert_eq!(round(&mut guard, "read_file", r#"{"path":"a"}"#, "x"), None);
        let Some(Detection::Nudge(what)) = round(&mut guard, "read_file", r#"{"path":"a"}"#, "x")
        else {
            panic!("expected a nudge");
        };
        assert!(what.contains("read_file"), "{what}");
        assert_eq!(round(&mut guard, "read_file", r#"{"path":"a"}"#, "x"), None);
        assert_eq!(round(&mut guard, "read_file", r#"{"path":"a"}"#, "x"), None);
        assert!(matches!(
            round(&mut guard, "read_file", r#"{"path":"a"}"#, "x"),
            Some(Detection::Stop(_))
        ));
    }

    #[test]
    fn argument_order_and_spacing_do_not_make_a_call_new() {
        let mut guard = guard();
        round(&mut guard, "grep", r#"{"a":1,"b":2}"#, "r");
        round(&mut guard, "grep", r#"{ "b": 2, "a": 1 }"#, "r");
        assert!(matches!(
            round(&mut guard, "grep", r#"{"a":1,"b":2}"#, "r"),
            Some(Detection::Nudge(_))
        ));
    }

    #[test]
    fn a_cycle_of_two_calls_is_detected() {
        // A window as short as the limit leaves the same-call check silent for a cycle.
        let mut guard = LoopGuard::new(LoopGuardConfig {
            window: 3,
            ..LoopGuardConfig::default()
        });
        let mut found = None;
        for _ in 0..3 {
            found = round(&mut guard, "edit", "{}", "failed").or(found);
            found = round(&mut guard, "read", "{}", "text").or(found);
        }
        let Some(Detection::Nudge(what)) = found else {
            panic!("expected a nudge");
        };
        assert!(what.contains("cycle of 2"), "{what}");
    }

    #[test]
    fn the_same_call_with_different_results_is_progress() {
        let mut guard = guard();
        for index in 0..30 {
            let result = format!("build step {index}");
            assert_eq!(round(&mut guard, "poll", "{}", &result), None);
        }
    }

    #[test]
    fn distinct_calls_are_not_a_loop() {
        let mut guard = guard();
        for index in 0..100 {
            let args = format!(r#"{{"n":{index}}}"#);
            assert_eq!(round(&mut guard, "read", &args, "same"), None);
        }
    }

    #[test]
    fn the_same_reply_text_without_new_results_is_detected() {
        let mut guard = LoopGuard::new(LoopGuardConfig {
            window: 3,
            ..LoopGuardConfig::default()
        });
        // Six different calls twice over: no call check fires (a cycle is 4 calls at most),
        // but the model says the same thing each round.
        let mut found = None;
        let calls = ["a", "b", "c", "d", "e", "f"];
        for name in calls {
            guard.record_call(name, "{}", "r");
            guard.end_round("Trying again");
        }
        for name in calls {
            guard.record_call(name, "{}", "r");
            found = guard.end_round("Trying again").or(found);
        }
        let Some(Detection::Nudge(what)) = found else {
            panic!("expected a nudge");
        };
        assert!(what.contains("same reply"), "{what}");
    }

    #[test]
    fn disabled_never_fires() {
        let mut guard = LoopGuard::new(LoopGuardConfig::off());
        for _ in 0..50 {
            assert_eq!(round(&mut guard, "read", "{}", "x"), None);
        }
    }
}
