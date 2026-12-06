//! The structured result a subagent may end its report with: a fenced `json` block of the
//! `doctrine-result/1` schema.
//!
//! The block is an optional, versioned field of a subagent's final message. A valid one is
//! carried parsed beside the report text (`task_finished.result`); the schema itself is exported
//! next to the tool schemas (`schemas/results/doctrine-result-1.schema.json`). It is carried and
//! validated here, nothing more: what a consumer does with it is its own concern.
//!
//! The harness workers' text contract (`Status: ready`, `partial` or `blocked`, then `Done:` and
//! `Not done:` lines) is unchanged and stays the text of the report. The block adds to it:
//! `ready for review` matches `Status: ready`, and `blocked` matches `Status: blocked`; a text
//! `Status: partial` has no counterpart (the schema has two statuses), so such a worker's block
//! says `blocked` with a verdict whose `pass` is `false` or `null` for what is left.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// The schema's identifier: the value of a result's `schema` field.
pub const SCHEMA_ID: &str = "doctrine-result/1";

/// The schema, as the Doctrine template ships it, and as exported under `schemas/results/`.
pub const SCHEMA_JSON: &str = include_str!("../schemas/results/doctrine-result-1.schema.json");

/// A subagent's structured result (`doctrine-result/1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SubagentResult {
    pub schema: String,
    pub task_id: String,
    pub status: ResultStatus,
    pub verdicts: Vec<ResultVerdict>,
    pub commits: Vec<String>,
    pub paths: Vec<String>,
    pub next_action: ResultNextAction,
    pub lessons: Vec<ResultLesson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub loading: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gaps: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub processes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum ResultStatus {
    #[serde(rename = "ready for review")]
    ReadyForReview,
    #[serde(rename = "blocked")]
    Blocked,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ResultVerdict {
    pub goal: String,
    pub pass: Option<bool>,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ResultNextAction {
    pub action: String,
    pub owner: ResultOwner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "lowercase")]
pub enum ResultOwner {
    Root,
    Leaf,
    User,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ResultLesson {
    pub trigger: String,
    pub lesson: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub evidence: Option<String>,
}

/// What a final message holds at its end.
#[derive(Debug, Clone, PartialEq)]
pub enum Extracted {
    /// No fenced `json` block ends the message.
    Absent,
    /// A block ends the message and matches the schema.
    Valid(Box<SubagentResult>),
    /// A block ends the message but is not JSON or breaks the schema; the text says how.
    Invalid(String),
}

/// Reads the structured result from the end of a subagent's final message.
pub fn extract(message: &str) -> Extracted {
    let Some(body) = trailing_json_block(message) else {
        return Extracted::Absent;
    };
    match serde_json::from_str::<Value>(body) {
        Err(error) => Extracted::Invalid(format!("the json block does not parse: {error}")),
        Ok(value) => match validate(&value) {
            Ok(result) => Extracted::Valid(Box::new(result)),
            Err(problem) => Extracted::Invalid(problem),
        },
    }
}

/// The text of the fenced `json` block that ends `message`, if one does.
fn trailing_json_block(message: &str) -> Option<&str> {
    let trimmed = message.trim_end();
    let inner = trimmed.strip_suffix("```")?;
    let open = inner.rfind("```")?;
    // The fence opens a line, and its info string is `json` alone.
    if !inner[..open].is_empty() && !inner[..open].ends_with('\n') {
        return None;
    }
    let after = &inner[open + 3..];
    let (info, body) = after.split_once('\n')?;
    (info.trim() == "json").then_some(body)
}

/// Checks `value` against `doctrine-result/1` and reads it.
pub fn validate(value: &Value) -> Result<SubagentResult, String> {
    let object = value.as_object().ok_or("the result must be a json object")?;
    for key in [
        "schema",
        "task_id",
        "status",
        "verdicts",
        "commits",
        "paths",
        "next_action",
        "lessons",
    ] {
        if !object.contains_key(key) {
            return Err(format!("`{key}` is missing"));
        }
    }
    if object["schema"] != SCHEMA_ID {
        return Err(format!("`schema` must be \"{SCHEMA_ID}\""));
    }
    text(&object["task_id"], "task_id", 1, usize::MAX)?;
    one_of(&object["status"], "status", &["ready for review", "blocked"])?;
    let verdicts = array(&object["verdicts"], "verdicts", 1, usize::MAX)?;
    for (index, verdict) in verdicts.iter().enumerate() {
        let at = format!("verdicts[{index}]");
        let verdict = verdict
            .as_object()
            .ok_or_else(|| format!("`{at}` must be an object"))?;
        for key in ["goal", "pass", "evidence"] {
            if !verdict.contains_key(key) {
                return Err(format!("`{at}.{key}` is missing"));
            }
        }
        text(&verdict["goal"], &format!("{at}.goal"), 1, usize::MAX)?;
        if !(verdict["pass"].is_boolean() || verdict["pass"].is_null()) {
            return Err(format!("`{at}.pass` must be true, false or null"));
        }
        text(
            &verdict["evidence"],
            &format!("{at}.evidence"),
            0,
            usize::MAX,
        )?;
    }
    for item in array(&object["commits"], "commits", 0, usize::MAX)? {
        let sha = item.as_str().unwrap_or_default();
        let hex =
            (7..=40).contains(&sha.len()) && sha.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !hex {
            return Err("`commits` holds only hexadecimal commit ids of 7 to 40 characters".into());
        }
    }
    strings(&object["paths"], "paths")?;
    let next = object["next_action"]
        .as_object()
        .ok_or("`next_action` must be an object")?;
    for key in ["action", "owner"] {
        if !next.contains_key(key) {
            return Err(format!("`next_action.{key}` is missing"));
        }
    }
    text(&next["action"], "next_action.action", 0, usize::MAX)?;
    one_of(
        &next["owner"],
        "next_action.owner",
        &["root", "leaf", "user", "none"],
    )?;
    let lessons = array(&object["lessons"], "lessons", 0, 5)?;
    for (index, lesson) in lessons.iter().enumerate() {
        let at = format!("lessons[{index}]");
        let lesson = lesson
            .as_object()
            .ok_or_else(|| format!("`{at}` must be an object"))?;
        for key in ["trigger", "lesson"] {
            if !lesson.contains_key(key) {
                return Err(format!("`{at}.{key}` is missing"));
            }
        }
        text(&lesson["trigger"], &format!("{at}.trigger"), 0, 200)?;
        text(&lesson["lesson"], &format!("{at}.lesson"), 0, 500)?;
        if let Some(evidence) = lesson.get("evidence") {
            text(evidence, &format!("{at}.evidence"), 0, 300)?;
        }
    }
    if let Some(loading) = object.get("loading") {
        text(loading, "loading", 0, usize::MAX)?;
    }
    for key in ["gaps", "processes"] {
        if let Some(list) = object.get(key) {
            strings(list, key)?;
        }
    }
    serde_json::from_value(value.clone())
        .map_err(|error| format!("the result is unreadable: {error}"))
}

fn text(value: &Value, name: &str, min: usize, max: usize) -> Result<(), String> {
    let string = value
        .as_str()
        .ok_or_else(|| format!("`{name}` must be a string"))?;
    let length = string.chars().count();
    if length < min {
        return Err(format!("`{name}` must not be empty"));
    }
    if length > max {
        return Err(format!("`{name}` is longer than {max} characters"));
    }
    Ok(())
}

fn one_of(value: &Value, name: &str, allowed: &[&str]) -> Result<(), String> {
    match value.as_str() {
        Some(found) if allowed.contains(&found) => Ok(()),
        _ => Err(format!("`{name}` must be one of: {}", allowed.join(", "))),
    }
}

fn array<'a>(
    value: &'a Value,
    name: &str,
    min: usize,
    max: usize,
) -> Result<&'a [Value], String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("`{name}` must be an array"))?;
    if items.len() < min {
        return Err(format!("`{name}` needs at least {min} item"));
    }
    if items.len() > max {
        return Err(format!("`{name}` holds at most {max} items"));
    }
    Ok(items)
}

fn strings(value: &Value, name: &str) -> Result<(), String> {
    for item in array(value, name, 0, usize::MAX)? {
        if !item.is_string() {
            return Err(format!("`{name}` holds only strings"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block() -> Value {
        json!({
            "schema": "doctrine-result/1",
            "task_id": "t1",
            "status": "ready for review",
            "verdicts": [{"goal": "fix it", "pass": true, "evidence": "tests pass"}],
            "commits": ["abc1234"],
            "paths": ["src/lib.rs"],
            "next_action": {"action": "review", "owner": "root"},
            "lessons": []
        })
    }

    fn six_lessons() -> Value {
        Value::Array(vec![json!({"trigger": "t", "lesson": "l"}); 6])
    }

    fn fenced(value: &Value) -> String {
        format!("All done.\n\n```json\n{value}\n```\n")
    }

    #[test]
    fn the_embedded_schema_is_the_doctrine_one() {
        let schema: Value = serde_json::from_str(SCHEMA_JSON).expect("the schema parses");
        assert_eq!(schema["$id"], SCHEMA_ID);
        assert_eq!(schema["properties"]["schema"]["const"], SCHEMA_ID);
        let required: Vec<&str> = schema["required"]
            .as_array()
            .expect("required")
            .iter()
            .map(|key| key.as_str().expect("key"))
            .collect();
        assert_eq!(required.len(), 8);
        assert!(required.iter().all(|key| block().get(key).is_some()));
    }

    #[test]
    fn a_valid_trailing_block_is_read() {
        let Extracted::Valid(result) = extract(&fenced(&block())) else {
            panic!("a valid block");
        };
        assert_eq!(result.task_id, "t1");
        assert_eq!(result.status, ResultStatus::ReadyForReview);
        assert_eq!(result.next_action.owner, ResultOwner::Root);
        assert_eq!(result.verdicts[0].pass, Some(true));
    }

    #[test]
    fn a_result_round_trips_through_its_schema_shape() {
        let Extracted::Valid(result) = extract(&fenced(&block())) else {
            panic!("a valid block");
        };
        assert_eq!(serde_json::to_value(&*result).unwrap(), block());
    }

    #[test]
    fn a_message_without_a_trailing_json_block_has_none() {
        assert_eq!(extract("just prose"), Extracted::Absent);
        assert_eq!(extract("```rust\nfn main() {}\n```"), Extracted::Absent);
        // A block that does not end the message is not the result.
        let early = format!("{}\nand then more words", fenced(&block()));
        assert_eq!(extract(&early), Extracted::Absent);
    }

    #[test]
    fn a_broken_block_says_what_is_wrong() {
        let Extracted::Invalid(problem) = extract("```json\n{not json}\n```") else {
            panic!("invalid");
        };
        assert!(problem.contains("does not parse"));
        let cases = [
            ("schema", json!("doctrine-result/2"), "`schema`"),
            ("status", json!("accepted"), "`status`"),
            ("verdicts", json!([]), "`verdicts`"),
            ("commits", json!(["not-a-sha"]), "`commits`"),
            ("lessons", six_lessons(), "`lessons`"),
            (
                "next_action",
                json!({"action": "x", "owner": "boss"}),
                "owner",
            ),
        ];
        for (key, value, expect) in cases {
            let mut broken = block();
            broken[key] = value;
            let Extracted::Invalid(problem) = extract(&fenced(&broken)) else {
                panic!("{key} should be invalid");
            };
            assert!(problem.contains(expect), "{key}: {problem}");
        }
        let mut missing = block();
        missing.as_object_mut().unwrap().remove("paths");
        assert_eq!(
            extract(&fenced(&missing)),
            Extracted::Invalid("`paths` is missing".into())
        );
    }

    #[test]
    fn lesson_and_verdict_limits_hold() {
        let mut long = block();
        long["lessons"] = json!([{"trigger": "x".repeat(201), "lesson": "y"}]);
        assert!(matches!(extract(&fenced(&long)), Extracted::Invalid(_)));
        let mut null_pass = block();
        null_pass["verdicts"] = json!([{"goal": "g", "pass": null, "evidence": ""}]);
        null_pass["loading"] = json!("loaded");
        null_pass["gaps"] = json!(["none"]);
        assert!(matches!(extract(&fenced(&null_pass)), Extracted::Valid(_)));
    }
}
