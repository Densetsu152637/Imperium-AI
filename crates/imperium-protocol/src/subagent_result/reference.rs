//! The one-line Doctrine report reference and its consistency checks.

use std::path::Path;

use super::{Extracted, ResultStatus, SubagentResult, extract, trailing_json_block};

/// The most bytes that can be read for a referenced report.
pub const MAX_REPORT_BYTES: u64 = 64 * 1024;
const MAX_POINTER_CHARS: usize = 400;
const MAX_TASK_CHARS: usize = 120;
const MAX_EXCERPT_CHARS: usize = 120;
const MAX_PROSE_CHARS: usize = 6_000;

/// A result file hand-back (Doctrine's `doctrine-ref/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportReference<'a> {
    task: &'a str,
    status: ResultStatus,
    passed: usize,
    total: usize,
    path: &'a str,
    open: Option<&'a str>,
}

impl<'a> ReportReference<'a> {
    /// Parses a pointer when the reply is meant to be a pointer. Other replies are left inline.
    pub fn parse(reply: &'a str) -> Result<Option<Self>, String> {
        let reply = reply.trim();
        if reply.starts_with("INVALID RESULT ") {
            return Err("the agent marked its report reference invalid".into());
        }
        let Some(line) = reply.strip_prefix("RESULT ") else {
            return Ok(None);
        };
        if reply.contains(['\r', '\n']) || reply.chars().count() > MAX_POINTER_CHARS {
            return Err("a result reference must fit on one line of at most 400 characters".into());
        }
        let invalid =
            || "expected RESULT <task id> | <status> | <passed>/<total> pass | <path>".to_string();
        let mut fields = line.split(" | ");
        let task = fields
            .next()
            .filter(|task| !task.is_empty())
            .ok_or_else(invalid)?;
        let status = match fields.next() {
            Some("ready for review") => ResultStatus::ReadyForReview,
            Some("blocked") => ResultStatus::Blocked,
            _ => return Err(invalid()),
        };
        let counts = fields
            .next()
            .and_then(|s| s.strip_suffix(" pass"))
            .ok_or_else(invalid)?;
        let (passed, total) = counts.split_once('/').ok_or_else(invalid)?;
        let passed = count(passed).ok_or_else(invalid)?;
        let total = count(total)
            .filter(|&total| passed <= total)
            .ok_or_else(invalid)?;
        let path = fields
            .next()
            .filter(|path| !path.is_empty())
            .ok_or_else(invalid)?;
        let open = fields
            .next()
            .map(|field| {
                field
                    .strip_prefix("open: ")
                    .filter(|part| {
                        !part.trim().is_empty() && part.chars().count() <= MAX_EXCERPT_CHARS
                    })
                    .ok_or_else(invalid)
            })
            .transpose()?;
        if fields.next().is_some() {
            return Err(invalid());
        }
        Ok(Some(Self {
            task,
            status,
            passed,
            total,
            path,
            open,
        }))
    }

    /// Verifies the path and returns a single file name for a reader confined to the inbox.
    pub fn file_name(&self, directory: &Path, task_id: &str) -> Result<&'a str, String> {
        let task = one_line(task_id, MAX_TASK_CHARS);
        if self.task != task {
            return Err("the result reference names a different task".into());
        }
        let path = Path::new(self.path);
        if !path.is_absolute()
            || path.parent() != Some(directory)
            || self
                .path
                .split(['/', '\\'])
                .any(|part| matches!(part, "." | ".."))
        {
            return Err("the result must be a file directly in this session's report inbox".into());
        }
        let stem: String = task
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let round = name
            .strip_prefix(&format!("{stem}.r"))
            .and_then(|name| name.strip_suffix(".md"));
        if !round.is_some_and(|round| !round.starts_with('0') && count(round).is_some()) {
            return Err(format!(
                "the result file must use the name {stem}.rN.md (round N starts at 1)"
            ));
        }
        Ok(name)
    }

    /// Validates the file's result and checks it agrees with this pointer.
    pub fn validate(&self, report: &str) -> Result<SubagentResult, String> {
        if report.len() as u64 > MAX_REPORT_BYTES {
            return Err("the referenced result file exceeds 64 KiB".into());
        }
        let report = report.trim_start_matches('\u{feff}');
        let Some((prose, _)) = trailing_json_block(report) else {
            return Err("the referenced file must end with a doctrine-result/1 block".into());
        };
        if prose.trim().chars().count() > MAX_PROSE_CHARS {
            return Err("the referenced result file exceeds the 6000-character prose limit".into());
        }
        let result = match extract(report) {
            Extracted::Valid(result) => *result,
            Extracted::Invalid(why) => return Err(why),
            Extracted::Absent => return Err("the referenced report has no result block".into()),
        };
        let passed = result
            .verdicts
            .iter()
            .filter(|verdict| verdict.pass == Some(true))
            .count();
        if one_line(&result.task_id, MAX_TASK_CHARS) != self.task
            || result.status != self.status
            || passed != self.passed
            || result.verdicts.len() != self.total
        {
            return Err(
                "the result reference's task, status and counts must match the file".into(),
            );
        }
        let open = result
            .verdicts
            .iter()
            .find(|verdict| verdict.pass != Some(true))
            .map(|verdict| {
                format!(
                    "{} ({})",
                    verdict.goal,
                    if verdict.pass == Some(false) {
                        "false"
                    } else {
                        "null"
                    }
                )
            })
            .or_else(|| {
                (result.status == ResultStatus::Blocked)
                    .then(|| format!("blocked: {}", result.next_action.action))
            });
        let excerpt = open
            .as_deref()
            .map(|text| one_line(text, MAX_EXCERPT_CHARS));
        if excerpt.as_deref() != self.open {
            return Err(
                "the open excerpt must match the file's first unpassed verdict or blocking action"
                    .into(),
            );
        }
        Ok(result)
    }
}

fn count(digits: &str) -> Option<usize> {
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

fn one_line(text: &str, limit: usize) -> String {
    let text = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "/");
    if text.chars().count() <= limit {
        return text;
    }
    let prefix: String = text.chars().take(limit - 3).collect();
    format!("{}...", prefix.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_file_matches_reference_and_critic_failure_is_retained() {
        let root = std::env::temp_dir();
        let path = root.join("t1.r2.md");
        let message = format!(
            "RESULT t1 | ready for review | 0/1 pass | {} | open: Check (false)",
            path.display()
        );
        let pointer = ReportReference::parse(&message).unwrap().unwrap();
        assert_eq!(pointer.file_name(&root, "t1").unwrap(), "t1.r2.md");
        assert!(pointer.file_name(&root, "t2").is_err());
        assert!(pointer.file_name(&root.join("other"), "t1").is_err());
        let file = "Details.\n\x60\x60\x60json\n{\"schema\":\"doctrine-result/1\",\"task_id\":\"t1\",\"status\":\"ready for review\",\"verdicts\":[{\"goal\":\"Check\",\"pass\":false,\"evidence\":\"missing\"}],\"commits\":[],\"paths\":[],\"next_action\":{\"action\":\"fix\",\"owner\":\"root\"},\"lessons\":[]}\n\x60\x60\x60";
        let result = pointer.validate(file).unwrap();
        assert_eq!(result.verdicts[0].pass, Some(false));
        assert!(pointer.validate(&file.replace("false", "null")).is_err());
        assert!(pointer.validate(&file.replace("t1", "t2")).is_err());
        assert!(ReportReference::parse("RESULT t1 | blocked | 3/1 pass | x").is_err());
        assert!(ReportReference::parse("INVALID RESULT t1").is_err());
        assert_eq!(ReportReference::parse(file).unwrap(), None);
    }
}
