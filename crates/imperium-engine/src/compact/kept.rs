//! What a compaction keeps word for word beside its summary, and what gives way first when the
//! context is small.
//!
//! The order in which text gives way: loaded reference text first (it can be loaded again), then
//! the older messages (the summary stands in for them), then the summary's own length down to
//! [`useful_summary`]. The user's current task, the paths of the files read and changed and the
//! plan never give way: a compaction that cannot keep them with a useful summary is refused.
//!
//! The task and the paths travel inside the `<conversation-summary>` block, in blocks of their
//! own, so a later compaction (also after a restart) reads them back from the text alone.

use std::cmp::Reverse;
use std::collections::HashMap;

use imperium_api::{ChatMessage, truncate_chars};

use super::{
    BELOW_TRIGGER_PERCENT, ITEM_SEP, MAX_SUMMARY_TOKENS, MIN_SUMMARY_TOKENS, PINNED_CLOSE,
    PINNED_HEAD, TARGET_PERCENT,
};
use crate::agent::effective_call;
use crate::breakdown::{Category, Spans, estimate_tokens, restored_spans};
use crate::instructions;

/// The most tokens the user's current task keeps, and the share of the budget (one part in this
/// many) it never exceeds. A longer one is shortened in the middle, with a mark.
const TASK_TOKENS: u64 = 4_096;
const TASK_SHARE: u64 = 8;
/// The same for the list of files read and changed; past it the files read longest ago go first.
const FILE_TOKENS: u64 = 512;
const FILE_SHARE: u64 = 32;
/// The shortest summary worth writing on a window with room for one, and the share of the budget
/// (one part in this many) it is on a smaller one.
const USEFUL_SUMMARY_TOKENS: u64 = 256;
const USEFUL_SUMMARY_SHARE: u64 = 50;
/// A request shorter than this ("yes, go on") may only make sense with the one before it, so that
/// one is kept too.
const SHORT_REQUEST_CHARS: usize = 80;
/// What one request costs besides its text (its separator), and what the mark of a shortened one
/// takes, in tokens.
const REQUEST_OVERHEAD: u64 = 4;
const MARK_TOKENS: u64 = 24;
/// Longest path listed, and most names in the note about left-out references.
const MAX_PATH_CHARS: usize = 400;
const MAX_NAMES: usize = 40;

const SUMMARY_OPEN: &str = "<conversation-summary>";
const SUMMARY_CLOSE: &str = "</conversation-summary>";
const TASK_OPEN: &str = "<current-task>";
const TASK_CLOSE: &str = "</current-task>";
const TASK_INTRO: &str = "What the user asked for, in the user's own words, oldest first. The \
     last request is the current task:";
const REQUEST: &str = "\n[request]\n";
const FILES_OPEN: &str = "<working-files>";
const FILES_CLOSE: &str = "</working-files>";
const FILES_INTRO: &str = "Files of this work so far, newest first. Use these paths; open a file \
     again when you need its text:";
const CHANGED: &str = "- changed: ";
const READ: &str = "- read: ";
/// Starts the item of the kept-context block that names what was left out of it.
const NOTE_HEAD: &str =
    "[left out to make room: load one again with the tool named when you need it]";

/// The most tokens the kept notes may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    pub task: u64,
    pub files: u64,
}

/// The limits for a conversation that may use `budget` tokens.
pub(crate) fn limits(budget: u64) -> Limits {
    Limits {
        task: (budget / TASK_SHARE).min(TASK_TOKENS),
        files: (budget / FILE_SHARE).min(FILE_TOKENS),
    }
}

/// The fewest tokens a summary needs to be of use in a conversation of `budget` tokens.
pub(crate) fn useful_summary(budget: u64) -> u64 {
    (budget / USEFUL_SUMMARY_SHARE).clamp(MIN_SUMMARY_TOKENS, USEFUL_SUMMARY_TOKENS)
}

/// How a compaction divides the room that is left after what never gives way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shares {
    /// The most loaded reference text may take.
    pub references: u64,
    /// What the summary may take.
    pub summary: u64,
    /// What the most recent messages may take.
    pub recent: u64,
}

/// The shares of a compaction to `budget` (started by `trigger`, mid-turn), when `fixed` tokens
/// never give way and `references` says how many tokens of loaded reference text fit a given
/// room. References take at most half of the room, a third of the rest goes to the summary and
/// what remains to the recent messages. `None` when not even a useful summary fits.
pub(crate) fn shares(
    budget: u64,
    trigger: Option<u64>,
    fixed: u64,
    references: impl FnOnce(u64) -> u64,
) -> Option<Shares> {
    let useful = useful_summary(budget);
    if fixed + useful > budget {
        return None;
    }
    // Well under the trigger, or the next call would trigger it again.
    let most = trigger.map_or(budget, |trigger| trigger.min(budget)) * BELOW_TRIGGER_PERCENT / 100;
    // Well under the budget, so the conversation can go on; nearer to it when what never gives
    // way would leave no room to work in.
    let usual = (budget * TARGET_PERCENT / 100).min(most);
    let aim = if usual >= fixed + budget / TASK_SHARE {
        usual
    } else {
        most
    };
    let room = aim.saturating_sub(fixed);
    let limit = room / 2;
    let free = room.saturating_sub(references(limit).min(limit));
    let summary = (free / 3).clamp(useful, MAX_SUMMARY_TOKENS);
    Some(Shares {
        references: limit,
        summary,
        recent: free.saturating_sub(summary),
    })
}

/// One message of the user's: a turn's, one that joined a running turn, or one an earlier
/// compaction kept.
#[derive(Debug)]
struct Request {
    text: String,
    /// The message of the conversation that holds it.
    index: usize,
    steering: bool,
}

/// The user's requests in `messages`, oldest first.
fn requests(messages: &[ChatMessage], spans: &HashMap<usize, Spans>) -> Vec<Request> {
    let mut found = Vec::new();
    for (index, message) in messages.iter().enumerate().skip(1) {
        let ChatMessage::User { content, .. } = message else {
            continue;
        };
        if instructions::is_message(message) || crate::queue::is_background_notice(message) {
            continue;
        }
        found.extend(carried_requests(content).into_iter().map(|text| Request {
            steering: is_steering(&text),
            text,
            index,
        }));
        let text = user_text(content, spans.get(&index));
        if !text.trim().is_empty() {
            found.push(Request {
                steering: crate::queue::is_steering_message(message),
                text: text.trim().to_string(),
                index,
            });
        }
    }
    found
}

fn is_steering(text: &str) -> bool {
    crate::queue::is_steering_message(&ChatMessage::user(text))
}

/// The part of a user message the user wrote, without what the engine put before it. A message
/// without recorded parts may hold a compaction's blocks followed by the preamble of the message
/// they were merged into, so the preamble is taken off until none is left.
fn user_text(content: &str, spans: Option<&Spans>) -> String {
    if let Some(spans) = spans {
        return spans
            .iter()
            .filter(|(category, _)| *category == Category::User)
            .filter_map(|(_, range)| content.get(range.clone()))
            .collect::<Vec<_>>()
            .join("\n\n");
    }
    let mut text = content;
    loop {
        let start = restored_spans(text)
            .last()
            .map_or(0, |(_, range)| range.start);
        if start == 0 {
            return text.to_string();
        }
        text = &text[start..];
    }
}

/// The inside of the block `open`..`close` that an earlier compaction put into the summary
/// `content` holds. The last one in the summary: the engine writes its blocks after the model's
/// text, whose own tags are broken ([`defang`]).
fn carried<'a>(content: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let summary = &content[content.find(SUMMARY_OPEN)?..];
    let summary = &summary[..summary.find(SUMMARY_CLOSE)?];
    let inner = &summary[summary.rfind(open)? + open.len()..];
    Some(&inner[..inner.find(close)?])
}

fn carried_requests(content: &str) -> Vec<String> {
    carried(content, TASK_OPEN, TASK_CLOSE)
        .map(|inner| {
            inner
                .strip_suffix('\n')
                .unwrap_or(inner)
                .split(REQUEST)
                .skip(1)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The summary a model wrote, with the tags of the engine's own blocks broken: text it repeats
/// from a tool result cannot pose as the user's request.
pub(crate) fn defang(summary: &str) -> String {
    [TASK_OPEN, FILES_OPEN, SUMMARY_CLOSE]
        .iter()
        .fold(summary.to_string(), |text, tag| {
            text.replace(*tag, &tag.replace('<', "\u{2039}"))
        })
}

/// The user's text as the block holds it: only what would close the block or start another
/// request in it is changed.
fn escape(text: &str) -> String {
    text.replace(TASK_OPEN, "<\\current-task>")
        .replace(TASK_CLOSE, "<\\/current-task>")
        .replace(FILES_OPEN, "<\\working-files>")
        .replace(SUMMARY_CLOSE, "<\\/conversation-summary>")
        .replace(REQUEST, "\n\\[request]\n")
}

/// Collects the requests to keep, by their place in the conversation, within `room` tokens.
struct Picked {
    room: u64,
    cut: usize,
    texts: Vec<(usize, String)>,
}

impl Picked {
    /// Keeps `request` whole; false when it does not fit. One the conversation still holds word
    /// for word (at or after the cut) needs no copy.
    fn whole(&mut self, at: usize, request: &Request) -> bool {
        if request.index >= self.cut {
            return true;
        }
        let text = escape(&request.text);
        let tokens = estimate_tokens(&text) + REQUEST_OVERHEAD;
        if tokens > self.room {
            return false;
        }
        self.room -= tokens;
        self.texts.push((at, text));
        true
    }
}

/// The `<current-task>` block for a compaction that summarises `messages[1..cut]`: the user's
/// latest request word for word, what they added while the agent worked, and the request before a
/// very short one, in at most about `limit` tokens. Empty when the kept messages still hold them.
pub(crate) fn task_block(
    messages: &[ChatMessage],
    spans: &HashMap<usize, Spans>,
    cut: usize,
    limit: u64,
) -> String {
    let all = requests(messages, spans);
    let Some(current) = all
        .iter()
        .rposition(|request| !request.steering)
        .or(all.len().checked_sub(1))
    else {
        return String::new();
    };
    let mut picked = Picked {
        room: limit,
        cut,
        texts: Vec::new(),
    };
    if !picked.whole(current, &all[current]) {
        let text = shorten_request(&escape(&all[current].text), limit);
        picked.texts.push((current, text));
        picked.room = 0;
    }
    let mut left_out = 0;
    for at in (current + 1..all.len()).rev() {
        if !picked.whole(at, &all[at]) {
            left_out += 1;
        }
    }
    let mut at = current;
    while at > 0 && all[at].text.chars().count() < SHORT_REQUEST_CHARS {
        at -= 1;
        if !picked.whole(at, &all[at]) {
            break;
        }
    }
    if picked.texts.is_empty() {
        return String::new();
    }
    picked.texts.sort_by_key(|(at, _)| *at);
    let texts: String = picked
        .texts
        .iter()
        .map(|(_, text)| format!("{REQUEST}{text}"))
        .collect();
    let note = if left_out == 0 {
        String::new()
    } else {
        format!("\n({left_out} later messages of the user's were left out to fit.)")
    };
    format!("{TASK_OPEN}\n{TASK_INTRO}{note}{texts}\n{TASK_CLOSE}")
}

/// `text` in at most about `limit` tokens: its start and its end, with a mark between them that
/// says how much is missing.
fn shorten_request(text: &str, limit: u64) -> String {
    let total = text.chars().count();
    let tokens = estimate_tokens(text).max(1);
    let share = total as u64 * limit.saturating_sub(MARK_TOKENS) / tokens;
    let mut keep = usize::try_from(share).unwrap_or(total).min(total);
    loop {
        let tail = keep / 3;
        let head: String = text.chars().take(keep - tail).collect();
        let end: String = text.chars().skip(total - tail).collect();
        let short = format!(
            "{head}\n[... {} characters of this request left out to fit the context window ...]\n{end}",
            total - keep
        );
        if keep == 0 || estimate_tokens(&short) <= limit {
            return short;
        }
        keep = keep * 4 / 5;
    }
}

/// The files `messages` read and changed, oldest use first: from the calls that worked, and from
/// the list an earlier compaction kept.
fn files(messages: &[ChatMessage]) -> Vec<(String, bool)> {
    let mut found: Vec<(String, bool)> = Vec::new();
    let mut note = |path: &str, changed: bool| {
        let path = path.trim();
        if path.is_empty()
            || path.chars().count() > MAX_PATH_CHARS
            || path.contains(|c: char| c.is_control() || c == '<' || c == '>')
        {
            return;
        }
        let known = found.iter().position(|(seen, _)| seen == path);
        let before = known.is_some_and(|at| found.remove(at).1);
        found.push((path.to_string(), changed || before));
    };
    let mut calls: HashMap<&str, (String, bool)> = HashMap::new();
    for message in messages {
        match message {
            ChatMessage::User { content, .. } => {
                let lines = carried(content, FILES_OPEN, FILES_CLOSE).unwrap_or_default();
                for line in lines.lines().rev() {
                    if let Some(path) = line.strip_prefix(CHANGED) {
                        note(path, true);
                    } else if let Some(path) = line.strip_prefix(READ) {
                        note(path, false);
                    }
                }
            }
            ChatMessage::Assistant { tool_calls, .. } => {
                for call in tool_calls {
                    let inner = effective_call(call);
                    let changed = match inner.function.name.as_str() {
                        "read_file" => false,
                        "write_file" | "edit_file" => true,
                        _ => continue,
                    };
                    let path = serde_json::from_str::<serde_json::Value>(&inner.function.arguments)
                        .ok()
                        .and_then(|value| value.get("path")?.as_str().map(str::to_string));
                    if let Some(path) = path {
                        calls.insert(&call.id, (path, changed));
                    }
                }
            }
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                if !content.starts_with("error")
                    && let Some((path, changed)) = calls.get(tool_call_id.as_str())
                {
                    note(path, *changed);
                }
            }
            ChatMessage::System { .. } => {}
        }
    }
    found
}

/// The `<working-files>` block: the files read and changed in `messages`, the changed ones first
/// and each kind newest first, in at most about `limit` tokens. Empty when there are none.
pub(crate) fn files_block(messages: &[ChatMessage], limit: u64) -> String {
    let files = files(messages);
    if files.is_empty() {
        return String::new();
    }
    let mut room = limit.saturating_sub(estimate_tokens(FILES_INTRO) + 2 * REQUEST_OVERHEAD);
    let mut lines = String::new();
    let mut listed = 0;
    let changed = files.iter().rev().filter(|(_, changed)| *changed);
    let read = files.iter().rev().filter(|(_, changed)| !changed);
    for (path, changed) in changed.chain(read) {
        let line = format!("{}{path}\n", if *changed { CHANGED } else { READ });
        let tokens = estimate_tokens(&line);
        if tokens > room {
            break;
        }
        room -= tokens;
        lines.push_str(&line);
        listed += 1;
    }
    if listed < files.len() {
        lines.push_str(&format!(
            "({} more left out to fit)\n",
            files.len() - listed
        ));
    }
    format!("{FILES_OPEN}\n{FILES_INTRO}\n{lines}{FILES_CLOSE}")
}

/// Everything kept word for word in a compaction that summarises `messages[1..cut]`: the task,
/// then the files.
pub(crate) fn notes(
    messages: &[ChatMessage],
    spans: &HashMap<usize, Spans>,
    cut: usize,
    limits: Limits,
) -> String {
    join(&[
        &task_block(messages, spans, cut, limits.task),
        &files_block(messages, limits.files),
    ])
}

/// The parts that are not empty, a blank line between them.
pub(crate) fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The loaded reference text a compaction carries over, after some of it gave way.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct References {
    /// The kept-context block; empty when nothing is carried.
    pub text: String,
    /// The names of what this compaction left out, as the note in the block lists them.
    pub dropped: Vec<String>,
    /// Whether a skill's instructions, or an instruction file, were among them: they may be
    /// loaded again.
    pub dropped_skill: bool,
    pub dropped_instructions: bool,
}

impl References {
    pub(crate) fn tokens(&self) -> u64 {
        estimate_tokens(&self.text)
    }
}

/// The kinds of item in the kept-context block, the last to give way first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Manifest,
    /// A project's instruction file.
    Instructions,
    Skill,
    /// What `context_load` returned.
    Reference,
}

const LOADED_OPEN: &str = "<loaded reference=\"";
const FILE_OPEN: &str = "<instruction-file path=\"";

fn kind(item: &str) -> Kind {
    if item.starts_with("<context-manifest") {
        Kind::Manifest
    } else if item.starts_with(FILE_OPEN) {
        Kind::Instructions
    } else if item.starts_with(LOADED_OPEN) {
        Kind::Reference
    } else {
        Kind::Skill
    }
}

/// The lines that name `item` in the note, with the tool that loads each again.
fn names(item: &str) -> Vec<String> {
    let attributes = |open: &str, tool: &str| -> Vec<String> {
        item.split(open)
            .skip(1)
            .filter_map(|rest| rest.split_once('"'))
            .map(|(name, _)| format!("- {tool}: {name}"))
            .collect()
    };
    match kind(item) {
        Kind::Manifest => Vec::new(),
        Kind::Instructions => attributes(FILE_OPEN, "read_file"),
        Kind::Reference => attributes(LOADED_OPEN, "context_load"),
        Kind::Skill => {
            let first = item.lines().find(|line| !line.trim().is_empty());
            let title = first.unwrap_or_default().trim_start_matches(['#', ' ']);
            let title = title.strip_prefix("Skill: ").unwrap_or(title);
            vec![format!("- load_skill: {}", truncate_chars(title, 80))]
        }
    }
}

/// `pinned` (a [`super::pinned_context`] block) cut to about `room` tokens. Whole items give
/// way: what `context_load` returned first, then skills, then instruction files, and the manifest
/// last; within a kind the oldest first. The block names what was left out, now or by an earlier
/// compaction, so the agent can load it again; a name goes once its text is back.
pub(crate) fn fit_references(pinned: &str, room: u64) -> References {
    let Some(inner) = pinned
        .strip_prefix(PINNED_HEAD)
        .and_then(|inner| inner.strip_suffix(PINNED_CLOSE))
    else {
        return References::default();
    };
    let (notes, items): (Vec<&str>, Vec<&str>) = inner
        .split(ITEM_SEP)
        .partition(|item| item.starts_with(NOTE_HEAD));
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&at| (kind(items[at]), Reverse(at)));
    let mut left = room;
    let mut keep = vec![false; items.len()];
    for at in order {
        let tokens = estimate_tokens(items[at]) + REQUEST_OVERHEAD;
        if tokens <= left {
            left -= tokens;
            keep[at] = true;
        }
    }
    let mut out = References::default();
    let mut kept: Vec<&str> = Vec::new();
    for (item, keep) in items.iter().zip(keep) {
        if keep {
            kept.push(item);
            continue;
        }
        out.dropped.extend(names(item));
        out.dropped_skill |= kind(item) == Kind::Skill;
        out.dropped_instructions |= kind(item) == Kind::Instructions;
    }
    let back: Vec<String> = kept.iter().flat_map(|item| names(item)).collect();
    let mut missing: Vec<&str> = Vec::new();
    let earlier = notes.iter().flat_map(|note| note.lines().skip(1));
    for name in out.dropped.iter().map(String::as_str).chain(earlier) {
        if !missing.contains(&name) && !back.iter().any(|kept| kept == name) {
            missing.push(name);
        }
    }
    missing.truncate(MAX_NAMES);
    let note = format!("{NOTE_HEAD}\n{}", missing.join("\n"));
    if !missing.is_empty() {
        kept.push(&note);
    }
    if !kept.is_empty() {
        out.text = format!("{PINNED_HEAD}{}{PINNED_CLOSE}", kept.join(ITEM_SEP));
    }
    out
}

#[cfg(test)]
mod tests;
