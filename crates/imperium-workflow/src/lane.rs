//! Imperium's host-lane gate for workflow pack text.

use crate::text;

pub(crate) const CLAUDE_ONLY: &str = "for the Claude lane only";

fn claude_heading(heading: &str) -> bool {
    heading
        .trim()
        .to_ascii_lowercase()
        .ends_with("(claude lane)")
}

/// Lane metadata is in the front matter or before the first section of the document.
pub(crate) fn claude_file(document: &str) -> bool {
    let (fields, body) = imperium_api::markdown::front_matter(document);
    if fields.iter().any(|(key, value)| {
        key.eq_ignore_ascii_case("lane") && value.trim().eq_ignore_ascii_case("claude")
    }) {
        return true;
    }
    for line in body.lines().map(str::trim) {
        if line.starts_with("## ")
            || line.starts_with("###")
            || line.starts_with("```")
            || line.starts_with("~~~")
        {
            break;
        }
        let line = line.to_ascii_lowercase();
        let metadata = if line.starts_with("role:") {
            line.split_once(" lane:").map(|(_, lane)| lane)
        } else {
            line.strip_prefix("lane:")
        };
        if metadata.is_some_and(|lane| {
            let lane = lane.trim_start();
            lane == "claude" || lane.starts_with("claude.")
        }) {
            return true;
        }
    }
    false
}

pub(crate) fn denied(document: &str, anchor: &str) -> bool {
    claude_file(document)
        || (!anchor.is_empty() && text::section_within(document, anchor, claude_heading))
}

pub(crate) fn redact(document: &str) -> String {
    text::redact_sections(
        document,
        1,
        |section| claude_heading(&section.heading),
        |_| format!("(A section {CLAUDE_ONLY} was left out.)"),
    )
}
