//! Loop detection for a turn (`agents.loop_detection`): watches the tool calls an agent makes
//! and the text it replies with, and says when it is going round in circles.
//!
//! A turn has no step cap by default (`agents.max_steps = 0`), so this is what ends a turn that
//! makes no progress. Four patterns count, each `repeat_limit` times:
//!
//! - calls the permission system refused (denied or unanswered), however they differ, with no
//!   allowed call between them: the turn is blocked on approval;
//! - the same call (tool name and canonical arguments) with the same result, one right after
//!   the other, within the last `window` calls;
//! - a cycle of 2 to 8 calls, calls and results alike, that comes round again and again with
//!   nothing between;
//! - the same reply text, round after round, with no call that came back with anything new.
//!
//! A call whose result differs from the last one with the same arguments is progress, not a
//! loop: polling a running build, or reading a file that changed. A call that changes things
//! (anything but a read-only tool) that differs from the one before it
//! starts the count again, so edit, test, edit, test is never a loop however the test fails.
//! `await_tasks` and `command_output` wait on something else and are never counted.
//!
//! The first detection in a turn is a [`Detection::Nudge`] (the engine tells the model); the
//! second is a [`Detection::Stop`] (the engine ends the turn).

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::Value;

/// How a description of refused calls starts; [`stop_message`] reports it as the outcome.
const BLOCKED: &str = "blocked on approval";
/// Longest cycle looked for.
const MAX_PERIOD: usize = 8;
/// Whether the tool only looks: a different call to one of them does not start the count
/// again. From the tools' own metadata (a built-in file tool's access, a model-facing tool's
/// `read_only`); a tool nothing is known about (a plugin's, an MCP server's) changes things.
/// The part of a result that says how a call went. An edit's result goes on to show the file
/// around the change, whose line numbers move with each repeat of the same edit, so only its
/// first line counts.
fn outcome<'a>(name: &str, result: &'a str) -> &'a str {
    if imperium_tools::Invocation::access_of(name) == Some(imperium_tools::Access::Write) {
        imperium_tools::without_content(result)
    } else {
        result
    }
}

fn observing(name: &str) -> bool {
    imperium_tools::Invocation::access_of(name) == Some(imperium_tools::Access::Read)
        || imperium_protocol::tools::is_read_only(name)
}
/// Tools that wait on work running elsewhere (a command, subagents): repeating one with an
/// unchanged result is waiting, not looping, so the guard ignores them.
const WAITING: &[&str] = &["await_tasks", "command_output"];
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
pub(crate) enum Detection {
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
pub(crate) struct LoopGuard {
    config: LoopGuardConfig,
    calls: VecDeque<Call>,
    /// Labels of the latest refused calls since the last allowed one (at most the limit).
    refused: VecDeque<String>,
    /// How many calls in a row were refused.
    refused_streak: u32,
    /// Calls of the round being recorded that were not seen before.
    fresh_this_round: bool,
    last_text: String,
    text_streak: u32,
    nudged: bool,
    /// New calls since the last one that repeated the one before it; enough of them end the
    /// warning, so a loop that starts again much later is warned about again.
    quiet: usize,
}

impl LoopGuard {
    pub(crate) fn new(config: LoopGuardConfig) -> Self {
        Self {
            config: LoopGuardConfig {
                // One repeat is no loop, and the window must hold the repeats.
                repeat_limit: config.repeat_limit.max(2),
                window: config.window.max(config.repeat_limit.max(2)),
                ..config
            },
            calls: VecDeque::new(),
            refused: VecDeque::new(),
            refused_streak: 0,
            fresh_this_round: false,
            last_text: String::new(),
            text_streak: 0,
            nudged: false,
            quiet: 0,
        }
    }

    /// Notes a finished tool call: its name, its arguments as sent, and what it returned.
    pub(crate) fn record_call(&mut self, name: &str, arguments: &str, result: &str) {
        // A call that could not be read, whose command or path was refused as it stood, or whose
        // tool does not exist ran nothing. It counts as one entry, whatever its text: a model
        // that writes the broken call a little differently each time makes no progress either.
        let refused_text = result
            .strip_prefix("error: ")
            .is_some_and(|why| why.starts_with(imperium_tools::NOTHING_RAN));
        if crate::agent::call_repair::unreadable(arguments) || refused_text {
            self.record_idle(format!("{name}(arguments that could not be used)"));
        } else if crate::agent::call_repair::is_unknown_tool(result) {
            self.record_idle("a call to a tool that does not exist".to_owned());
        } else if !WAITING.contains(&name) {
            // An allowed call ends a run of refused ones; a call that ran nothing does not.
            self.refused.clear();
            self.refused_streak = 0;
            let canonical = canonical_arguments(arguments);
            let call = Call {
                key: hash(&(name, &canonical)),
                result: hash(&outcome(name, result)),
                label: label(name, &canonical),
            };
            self.record(call, !observing(name));
        }
    }

    /// Notes a call to `name`, a tool the caller does not have, which nothing could run.
    pub(crate) fn record_unlisted(&mut self, name: &str) {
        self.record_idle(format!("{name}(not among the tools here)"));
    }

    /// Notes a call that ran nothing: it neither waits nor changes anything, whatever its tool.
    fn record_idle(&mut self, label: String) {
        let call = Call {
            key: hash(&label),
            result: 0,
            label,
        };
        self.record(call, false);
    }

    /// Notes `call`, which may have changed something when `changes`.
    fn record(&mut self, call: Call, changes: bool) {
        if !self.config.enabled {
            return;
        }
        let repeats_last = self.calls.back() == Some(&call);
        let novel = !self.calls.contains(&call);
        if changes && !repeats_last && novel {
            // A call that changes things, and did not just happen with the same result, is
            // progress: what came before it no longer counts. One that did (a failing edit
            // or test tried again) keeps the history, so a cycle through it is seen.
            self.calls.clear();
            self.fresh_this_round = true;
        } else if novel {
            self.fresh_this_round = true;
        }
        self.calls.push_back(call);
        if repeats_last {
            self.quiet = 0;
        } else if novel {
            // Only calls not seen lately count as quiet: a cycle coming round again is the
            // loop the warning is about, so the lap that follows it must still stop the turn.
            self.quiet += 1;
            if self.quiet >= self.window().max(MAX_PERIOD + 1) {
                self.nudged = false;
            }
        }
        let keep = self
            .window()
            .max(MAX_PERIOD * self.config.repeat_limit as usize);
        while self.calls.len() > keep {
            self.calls.pop_front();
        }
    }

    /// Notes a call the permission system refused, so it never ran. It is not progress: it
    /// neither clears the history nor counts as a new result.
    pub(crate) fn record_refused(&mut self, name: &str, arguments: &str) {
        if !self.config.enabled || WAITING.contains(&name) {
            return;
        }
        self.refused
            .push_back(label(name, &canonical_arguments(arguments)));
        while self.refused.len() > self.limit() {
            self.refused.pop_front();
        }
        self.refused_streak = self.refused_streak.saturating_add(1);
    }

    /// Ends a round (one model reply and its tool calls) and says whether the turn is looping.
    /// `text` is what the model said in that reply.
    pub(crate) fn end_round(&mut self, text: &str) -> Option<Detection> {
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
            .blocked()
            .or_else(|| self.same_call())
            .or_else(|| self.cycle())
            .or_else(|| self.same_text(text));
        let what = found?;
        // Counting starts again after a detection, so a stop needs fresh repeats.
        self.calls.clear();
        self.refused.clear();
        self.refused_streak = 0;
        self.text_streak = 0;
        self.quiet = 0;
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

    fn blocked(&self) -> Option<String> {
        (self.refused_streak as usize >= self.limit()).then(|| {
            let latest: Vec<&str> = self.refused.iter().map(String::as_str).collect();
            format!(
                "{BLOCKED}: {} tool calls in a row were denied or unanswered with none allowed \
                 between them (latest: {})",
                self.refused_streak,
                latest.join(", ")
            )
        })
    }

    fn same_call(&self) -> Option<String> {
        let latest = self.calls.back()?;
        let count = self
            .calls
            .iter()
            .rev()
            .take(self.window())
            .take_while(|call| *call == latest)
            .count();
        (count >= self.limit()).then(|| {
            format!(
                "{} returned the same result {count} times in a row",
                latest.label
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
pub(crate) fn nudge_text(what: &str) -> String {
    let body = imperium_api::framing::defuse_harness_tags(&nudge_body(what));
    format!("<loop-notice>{body}</loop-notice>")
}

/// The words of [`nudge_text`] without its tag, for a caller that frames the notice itself.
pub(crate) fn nudge_body(what: &str) -> String {
    format!(
        "Loop guard: {what}. You are repeating yourself without making progress. \
         Change your approach, or finish and report what you have."
    )
}

/// The outcome of a turn ended by a second detection.
pub(crate) fn stop_message(what: &str) -> String {
    if what.starts_with(BLOCKED) {
        format!("stopped: {what}")
    } else {
        format!("stopped: loop detected ({what})")
    }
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
    fn calls_that_could_not_be_read_are_counted_whatever_their_tool() {
        // A waiting tool, and two that change things in turn: none of these calls ran.
        for names in [&["command_output"][..], &["write_file", "run_command"][..]] {
            let mut guard = guard();
            let mut found = Vec::new();
            for turn in 0..names.len() * 6 {
                // Never the same text twice.
                let (name, broken) = (names[turn % names.len()], format!("{{x{turn}"));
                found.extend(round(&mut guard, name, &broken, &format!("error {turn}")));
            }
            assert!(
                matches!(found[..], [Detection::Nudge(_), Detection::Stop(_)]),
                "{names:?}: {found:?}"
            );
        }
    }

    #[test]
    fn refused_commands_and_paths_are_counted_whatever_their_text() {
        let mut guard = guard();
        let mut found = Vec::new();
        for turn in 0..6 {
            let arguments = format!(r#"{{"command":"echo D:\new{turn}"}}"#);
            let error = imperium_tools::ToolError::ControlText(format!("text {turn}"));
            let answer = format!("error: {error}");
            found.extend(round(&mut guard, "run_command", &arguments, &answer));
        }
        assert!(
            matches!(found[..], [Detection::Nudge(_), Detection::Stop(_)]),
            "{found:?}"
        );
    }

    #[test]
    fn calls_to_tools_that_do_not_exist_are_counted_whatever_their_name() {
        let mut guard = guard();
        let mut found = Vec::new();
        for turn in 0..6 {
            let name = format!("read_fil{turn}");
            let answer = format!("error: unknown tool {name:?}\nClosest valid names: read_file.");
            found.extend(round(&mut guard, &name, "{}", &answer));
        }
        assert!(
            matches!(found[..], [Detection::Nudge(_), Detection::Stop(_)]),
            "{found:?}"
        );
    }

    #[test]
    fn refused_calls_are_counted_per_tool() {
        let mut guard = guard();
        let mut found = Vec::new();
        for turn in 0..12 {
            guard.record_unlisted(["write_file", "run_command"][turn % 2]);
            found.extend(guard.end_round(""));
        }
        assert!(
            matches!(found[..], [Detection::Nudge(_), Detection::Stop(_)]),
            "{found:?}"
        );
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
    fn an_edit_repeated_with_another_region_is_still_the_same_result() {
        let mut guard = guard();
        let mut found = None;
        for region in ["     1\ta", "     2\ta", "     3\ta"] {
            found = round(
                &mut guard,
                "edit_file",
                "{}",
                &format!("edited a.txt\n{region}\n"),
            );
        }
        assert!(matches!(found, Some(Detection::Nudge(_))), "{found:?}");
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
            found = round(&mut guard, "read_file", "{}", "failed").or(found);
            found = round(&mut guard, "grep", "{}", "text").or(found);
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
        let calls = [
            "read_file",
            "grep",
            "glob",
            "list_dir",
            "web_search",
            "web_fetch",
        ];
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
    fn polling_a_command_or_subagents_is_never_a_loop() {
        let mut guard = guard();
        for _ in 0..40 {
            assert_eq!(round(&mut guard, "command_output", "{}", "running"), None);
            assert_eq!(round(&mut guard, "await_tasks", "{}", "pending"), None);
        }
    }

    #[test]
    fn edit_and_test_with_the_same_failure_is_never_a_loop() {
        let mut guard = guard();
        for _ in 0..20 {
            assert_eq!(round(&mut guard, "edit_file", r#"{"p":1}"#, "ok"), None);
            assert_eq!(
                round(&mut guard, "run_command", r#"{"c":"t"}"#, "FAILED"),
                None
            );
        }
    }

    #[test]
    fn a_read_then_the_same_failing_edit_over_and_over_is_a_loop() {
        let mut guard = guard();
        let step = |guard: &mut LoopGuard| {
            let read = round(guard, "read_file", r#"{"p":"a"}"#, "text");
            read.or(round(
                guard,
                "edit_file",
                r#"{"p":"a","new":"b"}"#,
                "no match",
            ))
        };
        let mut found = None;
        for _ in 0..4 {
            found = step(&mut guard).or(found);
        }
        let Some(Detection::Nudge(what)) = found else {
            panic!("expected a nudge");
        };
        assert!(what.contains("cycle of 2"), "{what}");
        let mut found = None;
        for _ in 0..4 {
            found = step(&mut guard).or(found);
        }
        assert!(matches!(found, Some(Detection::Stop(_))), "{found:?}");
    }

    #[test]
    fn a_read_then_edits_that_differ_is_never_a_loop() {
        let mut guard = guard();
        for index in 0..30 {
            assert_eq!(round(&mut guard, "read_file", r#"{"p":"a"}"#, "text"), None);
            let args = format!(r#"{{"p":"a","new":"{index}"}}"#);
            assert_eq!(round(&mut guard, "edit_file", &args, "no match"), None);
            assert_eq!(
                round(
                    &mut guard,
                    "run_command",
                    r#"{"c":"t"}"#,
                    &format!("fail {index}")
                ),
                None
            );
        }
    }

    #[test]
    fn a_command_repeated_with_the_same_output_is_a_loop() {
        let mut guard = guard();
        round(&mut guard, "run_command", r#"{"c":"ls"}"#, "x");
        round(&mut guard, "run_command", r#"{"c":"ls"}"#, "x");
        assert!(matches!(
            round(&mut guard, "run_command", r#"{"c":"ls"}"#, "x"),
            Some(Detection::Nudge(_))
        ));
    }

    #[test]
    fn calls_with_something_between_are_not_in_a_row() {
        let mut guard = guard();
        for index in 0..30 {
            assert_eq!(round(&mut guard, "read_file", r#"{"p":"a"}"#, "x"), None);
            let args = format!(r#"{{"p":{index}}}"#);
            assert_eq!(round(&mut guard, "grep", &args, "y"), None);
        }
    }

    #[test]
    fn a_loop_long_after_the_warning_is_warned_about_again() {
        let mut guard = guard();
        let stuck = |guard: &mut LoopGuard| {
            round(guard, "read_file", r#"{"p":"a"}"#, "x");
            round(guard, "read_file", r#"{"p":"a"}"#, "x");
            round(guard, "read_file", r#"{"p":"a"}"#, "x")
        };
        assert!(matches!(stuck(&mut guard), Some(Detection::Nudge(_))));
        for index in 0..12 {
            let args = format!(r#"{{"p":"f{index}"}}"#);
            assert_eq!(round(&mut guard, "read_file", &args, "y"), None);
        }
        assert!(matches!(stuck(&mut guard), Some(Detection::Nudge(_))));
        // A loop that goes on right after the warning is stopped.
        round(&mut guard, "read_file", r#"{"p":"a"}"#, "x");
        round(&mut guard, "read_file", r#"{"p":"a"}"#, "x");
        assert!(matches!(
            round(&mut guard, "read_file", r#"{"p":"a"}"#, "x"),
            Some(Detection::Stop(_))
        ));
    }

    #[test]
    fn a_read_only_tool_outside_any_name_list_counts_as_observing() {
        // `list_models` and `glob` say they only look; `deploy_site` says nothing.
        assert!(observing("list_models"));
        assert!(observing("command_output"));
        assert!(!observing("deploy_site"));
        let mut guard = guard();
        let mut found = None;
        for _ in 0..4 {
            found = round(&mut guard, "list_models", "{}", "a").or(found);
            found = round(&mut guard, "web_search", r#"{"q":"x"}"#, "b").or(found);
        }
        assert!(found.is_some(), "a cycle of read-only calls is seen");
    }

    #[test]
    fn a_cycle_of_five_or_seven_calls_is_detected() {
        for period in [5_usize, 7, 8] {
            let mut guard = guard();
            let mut found = None;
            for _ in 0..3 {
                for step in 0..period {
                    let args = format!(r#"{{"n":{step}}}"#);
                    found = round(&mut guard, "grep", &args, &format!("r{step}")).or(found);
                }
            }
            assert!(
                matches!(&found, Some(Detection::Nudge(what)) if what.contains(&format!("cycle of {period}"))),
                "period {period}: {found:?}"
            );
        }
    }

    #[test]
    fn the_nudge_text_is_unchanged() {
        assert_eq!(
            nudge_text("x"),
            "<loop-notice>Loop guard: x. You are repeating yourself without making progress. Change your approach, or finish and report what you have.</loop-notice>"
        );
    }

    #[test]
    fn a_small_window_still_stops_a_cycle_after_the_warning() {
        // The reset after a warning counts new calls only, so a cycle shorter than the window
        // that goes on after the warning is stopped, whatever the window.
        let mut guard = LoopGuard::new(LoopGuardConfig {
            window: 3,
            ..LoopGuardConfig::default()
        });
        let mut seen = Vec::new();
        for _ in 0..6 {
            for step in 0..5 {
                let args = format!(r#"{{"n":{step}}}"#);
                seen.extend(round(&mut guard, "grep", &args, &format!("r{step}")));
            }
        }
        assert!(
            matches!(seen.first(), Some(Detection::Nudge(_))),
            "{seen:?}"
        );
        assert!(matches!(seen.get(1), Some(Detection::Stop(_))), "{seen:?}");
    }

    /// One round of one refused call.
    fn refused(guard: &mut LoopGuard, args: &str) -> Option<Detection> {
        guard.record_refused("run_command", args);
        guard.end_round("")
    }

    #[test]
    fn different_refused_calls_nudge_then_stop() {
        let mut guard = guard();
        let mut found = Vec::new();
        for n in 0..6 {
            found.extend(refused(&mut guard, &format!(r#"{{"n":{n}}}"#)));
        }
        assert!(
            matches!(&found[..], [Detection::Nudge(_), Detection::Stop(what)]
                if stop_message(what).starts_with("stopped: blocked on approval")),
            "{found:?}"
        );
    }

    #[test]
    fn an_allowed_call_ends_the_run_of_refused_ones() {
        let mut guard = guard();
        for n in 0..10 {
            let args = format!(r#"{{"n":{n}}}"#);
            assert_eq!(refused(&mut guard, &args), None);
            assert_eq!(refused(&mut guard, &args), None);
            assert_eq!(round(&mut guard, "write_file", &args, "ok"), None);
        }
    }

    /// A call that could not be read or has no such tool ran nothing, so it is no way out of a run
    /// of refused ones.
    #[test]
    fn a_call_that_ran_nothing_does_not_end_the_run_of_refused_ones() {
        let mut guard = guard();
        assert_eq!(refused(&mut guard, r#"{"n":1}"#), None);
        assert_eq!(refused(&mut guard, r#"{"n":2}"#), None);
        guard.record_unlisted("write_file");
        assert_eq!(guard.end_round(""), None);
        assert!(matches!(
            refused(&mut guard, r#"{"n":3}"#),
            Some(Detection::Nudge(_))
        ));
    }

    #[test]
    fn disabled_never_fires() {
        let mut guard = LoopGuard::new(LoopGuardConfig::off());
        for _ in 0..50 {
            assert_eq!(round(&mut guard, "read", "{}", "x"), None);
        }
    }
}
