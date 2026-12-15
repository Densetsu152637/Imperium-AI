//! Reading a file's two sides and turning them into numbered hunks.

use super::*;

/// Contents as stored, for a diff: empty for a missing file, `None` for a blob over 2 MiB (its
/// size is asked first, so a large one is never read).
pub(super) fn contents(top: &Path, entry: Option<&Entry>) -> Result<Option<Vec<u8>>, String> {
    let Some(entry) = entry else {
        return Ok(Some(Vec::new()));
    };
    let size: u64 = text(&run(command(top).args(["cat-file", "-s", &entry.sha]))?)
        .parse()
        .map_err(|_| format!("git cat-file -s gave no size for {}", entry.sha))?;
    if size > MAX_DIFF_BYTES as u64 {
        return Ok(None);
    }
    blob(top, &entry.sha).map(Some)
}

/// Both sides as text, when neither is binary or too large.
pub(super) fn texts(old: Option<Vec<u8>>, new: Option<Vec<u8>>) -> Option<(String, String)> {
    let (old, new) = (old?, new?);
    if is_binary(&old) || is_binary(&new) {
        return None;
    }
    Some((String::from_utf8(old).ok()?, String::from_utf8(new).ok()?))
}

pub(super) fn is_binary(bytes: &[u8]) -> bool {
    bytes.len() > MAX_DIFF_BYTES
        || bytes[..bytes.len().min(8000)].contains(&0)
        || std::str::from_utf8(bytes).is_err()
}

/// A file's id: a digest of its path and both sides, so a whole-file action on a file that
/// changed since it was shown misses.
pub(super) fn file_id(path: &str, base: Option<&Entry>, working: Option<&Entry>) -> String {
    let side = |entry: Option<&Entry>| {
        entry.map_or_else(|| "-".to_string(), |e| format!("{} {}", e.mode, e.sha))
    };
    let mut digest = Sha256::new();
    digest.update(format!("{path}\n{}\n{}", side(base), side(working)).as_bytes());
    digest
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The mode a file gets: accepting keeps the working tree's (a mode change is part of what is
/// accepted), rejecting puts the base's back.
pub(super) fn result_mode(
    action: ReviewAction,
    base: Option<&Entry>,
    working: Option<&Entry>,
) -> String {
    let (first, second) = match action {
        ReviewAction::Accept => (working, base),
        ReviewAction::Reject => (base, working),
    };
    first
        .or(second)
        .map_or_else(|| "100644".to_string(), |entry| entry.mode.clone())
}

/// A line's text without its ending (`\r\n`, `\n`, or a lone `\r`, as the diff splits them).
pub(super) fn line_text(value: &str) -> &str {
    value
        .strip_suffix("\r\n")
        .or_else(|| value.strip_suffix('\n'))
        .or_else(|| value.strip_suffix('\r'))
        .unwrap_or(value)
}

/// A hunk as computed: its ranges in the old and new lines (0-based, end exclusive) and its
/// lines for display.
pub(super) struct Hunk {
    pub(super) old: std::ops::Range<usize>,
    pub(super) new: std::ops::Range<usize>,
    pub(super) lines: Vec<String>,
}

pub(super) fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    hunks_of(
        &TextDiff::configure()
            .algorithm(similar::Algorithm::RawMyers)
            .diff_lines(old, new),
    )
}

pub(super) fn hunks_of(diff: &TextDiff<'_, '_, str>) -> Vec<Hunk> {
    diff.grouped_ops(CONTEXT)
        .into_iter()
        .filter_map(|group| {
            let first = group.first()?;
            let last = group.last()?;
            let old = first.old_range().start..last.old_range().end;
            let new = first.new_range().start..last.new_range().end;
            let mut lines = Vec::new();
            for op in &group {
                for change in diff.iter_changes(op) {
                    let sign = match change.tag() {
                        ChangeTag::Equal => ' ',
                        ChangeTag::Delete => '-',
                        ChangeTag::Insert => '+',
                    };
                    lines.push(format!("{sign}{}", line_text(change.value())));
                }
            }
            Some(Hunk { old, new, lines })
        })
        .collect()
}

/// A hunk's id: a digest of where it is and what it changes, so a stale request misses.
pub(super) fn hunk_id(path: &str, hunk: &Hunk) -> String {
    let mut digest = Sha256::new();
    digest.update(path.as_bytes());
    digest.update(format!("{:?}{:?}", hunk.old, hunk.new).as_bytes());
    for line in &hunk.lines {
        digest.update(line.as_bytes());
        digest.update(b"\n");
    }
    digest
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) fn to_wire(path: &str, hunk: &Hunk) -> ReviewHunk {
    let count = |range: &std::ops::Range<usize>| u32::try_from(range.len()).unwrap_or(u32::MAX);
    // Unified diff numbering: 1-based, and the line before an empty range.
    let start = |range: &std::ops::Range<usize>| {
        let start = u32::try_from(range.start).unwrap_or(u32::MAX);
        if range.is_empty() { start } else { start + 1 }
    };
    let (old_start, old_lines) = (start(&hunk.old), count(&hunk.old));
    let (new_start, new_lines) = (start(&hunk.new), count(&hunk.new));
    ReviewHunk {
        id: hunk_id(path, hunk),
        header: format!("@@ -{old_start},{old_lines} +{new_start},{new_lines} @@"),
        old_start,
        old_lines,
        new_start,
        new_lines,
        lines: hunk.lines.clone(),
    }
}

/// One changed file as the review shows it.
pub(super) fn review_file(repo: &RepoReview, path: &str) -> Result<ReviewFile, String> {
    let (base, working) = (repo.base.get(path), repo.working.get(path));
    let status = match (base, working) {
        (None, _) => "added",
        (_, None) => "deleted",
        _ => "modified",
    };
    let both = texts(contents(&repo.top, base)?, contents(&repo.top, working)?);
    let binary = both.is_none();
    let hunks = match &both {
        None => Vec::new(),
        Some((old, new)) => hunks(old, new)
            .iter()
            .map(|hunk| to_wire(path, hunk))
            .collect(),
    };
    Ok(ReviewFile {
        id: file_id(path, base, working),
        repo: repo.top.display().to_string(),
        path: path.to_string(),
        status: status.to_string(),
        binary,
        hunks,
    })
}
