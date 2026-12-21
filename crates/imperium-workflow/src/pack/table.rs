//! The trigger tables of an index file: their rows and the root-only notes in their cells.

use std::collections::BTreeSet;

use crate::text::{self, terms};

/// What a cell says is root only: for each `<words> section is root only` (or `sections are`),
/// the words naming the section.
pub(super) fn noted_root_sections(cell: &str) -> Vec<BTreeSet<String>> {
    let low = cell.to_lowercase();
    let mut found = Vec::new();
    for phrase in ["section is root only", "sections are root only"] {
        for (at, _) in low.match_indices(phrase) {
            let clause = low[..at]
                .rsplit([',', ';', '.', '(', ':'])
                .next()
                .unwrap_or_default();
            let mut words = terms(clause);
            words.retain(|word| !matches!(word.as_str(), "their" | "each" | "every"));
            if !words.is_empty() {
                found.push(words);
            }
        }
    }
    found
}

/// One row of a trigger table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub trigger: String,
    pub load: String,
    /// The row's other cells.
    pub notes: Vec<String>,
}

/// The rows of every table in `text` whose header has a `Load` column. Tables in fenced code
/// are not read.
pub(crate) fn table_rows(text: &str) -> Vec<Row> {
    let lines: Vec<&str> = text.lines().collect();
    let mut rows = Vec::new();
    let mut in_fence = false;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            index += 1;
            continue;
        }
        let header = if in_fence { None } else { text::cells(line) };
        let next = lines.get(index + 1).and_then(|line| text::cells(line));
        let (Some(header), Some(rule)) = (header, next) else {
            index += 1;
            continue;
        };
        if !text::separator(&rule) {
            index += 1;
            continue;
        }
        index += 2;
        let load = header
            .iter()
            .position(|cell| cell.eq_ignore_ascii_case("load"));
        while let Some(cells) = lines.get(index).and_then(|line| text::cells(line)) {
            index += 1;
            let Some(load) = load else { continue };
            if load == 0 || cells.len() <= load || cells[0].is_empty() {
                continue;
            }
            rows.push(Row {
                trigger: cells[0].clone(),
                load: cells[load].clone(),
                notes: cells
                    .iter()
                    .enumerate()
                    .filter(|(at, _)| *at != 0 && *at != load)
                    .map(|(_, cell)| cell.clone())
                    .collect(),
            });
        }
    }
    rows
}
