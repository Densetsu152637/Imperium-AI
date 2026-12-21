use std::path::{Path, PathBuf};

use crate::edit_match::replace_matches;
use crate::file_locks::{self, FileGuard, hooks};
use crate::{ToolError, Workspace, remote_files};

/// Largest text returned to the model from one read, in characters (the line numbers and
/// notes count), and the budget of a read that gives a `limit`.
const MAX_READ_CHARS: usize = 100_000;

/// Lines one read returns when the call gives no `limit`, so a small model's context is not
/// filled by a large file; a note says how to read on.
const DEFAULT_READ_LINES: usize = 2000;

/// Character budget of a read with no `limit` and no known context window.
const DEFAULT_READ_BUDGET: usize = 32_000;

/// The context window a hosted model is assumed to have when the model table does not give
/// one: hosted models read far more than the 32k-character default allows, so a read with no
/// `limit` gets the full [`MAX_READ_CHARS`] budget (an eighth of this window, 4 characters a
/// token). A local model with an unknown window keeps the default.
pub const HOSTED_UNKNOWN_WINDOW_TOKENS: u64 = 200_000;

/// Smallest character budget a window can give a read with no `limit`.
const MIN_READ_BUDGET: usize = 8_000;

/// Entries one `list_dir` call returns; a longer folder is paged with `offset`.
const MAX_LIST_ENTRIES: usize = 500;

/// What one read may return, in characters: with an explicit `limit` the ceiling; without
/// one, about an eighth of the agent's context window (4 characters a token, at least
/// [`MIN_READ_BUDGET`]), or [`DEFAULT_READ_BUDGET`] when the window is not known.
fn read_budget(limit: Option<usize>, window_tokens: Option<u64>) -> usize {
    if limit.is_some() {
        return MAX_READ_CHARS;
    }
    match window_tokens {
        Some(window) => usize::try_from(window / 8 * 4)
            .unwrap_or(usize::MAX)
            .clamp(MIN_READ_BUDGET, MAX_READ_CHARS),
        None => DEFAULT_READ_BUDGET,
    }
}

/// [`read_file_in`] for a caller that does not know the agent's context window.
#[cfg(test)]
pub(crate) async fn read_file(
    workspace: &Workspace,
    path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<String, ToolError> {
    read_file_in(workspace, path, offset, limit, None).await
}

/// Reads a text file as numbered lines. `window_tokens` is the calling agent's context window,
/// when known; it sizes the character budget of a read that gives no `limit`.
pub(crate) async fn read_file_in(
    workspace: &Workspace,
    path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
    window_tokens: Option<u64>,
) -> Result<String, ToolError> {
    let bytes = if workspace.runtime().is_some() {
        remote_files::read_bytes(workspace, path).await?
    } else {
        let full = workspace.resolve(path)?;
        if tokio::fs::metadata(&full)
            .await
            .is_ok_and(|meta| meta.is_dir())
        {
            return Err(ToolError::Invalid(format!(
                "{path} is a directory; use list_dir to see what is in it"
            )));
        }
        tokio::fs::read(&full)
            .await
            .map_err(|error| ToolError::Io(format!("{path}: {error}")))?
    };
    let (text, note) = readable_text(bytes, path)?;
    let budget = read_budget(limit, window_tokens);
    let start = offset.unwrap_or(1).max(1) - 1;
    let total = text.lines().count();
    let lines = text
        .lines()
        .skip(start)
        .take(limit.unwrap_or(DEFAULT_READ_LINES))
        .enumerate();
    let mut out = String::new();
    if let Some(note) = note {
        out.push_str(&format!("[note: {note}]\n"));
    }
    let mut chars = out.chars().count();
    // The last whole line shown, and why the read stopped early, if the budget did it.
    let mut last = start;
    let mut stopped_by_budget = false;
    let mut oversize = false;
    for (index, line) in lines {
        let number = start + index + 1;
        let numbered = format!("{number:>6}\t{line}\n");
        let length = numbered.chars().count();
        if chars + length > budget {
            if last == start {
                // The first line alone is past the budget (a minified file): its start is shown.
                // Masked before the cut, so no part of an Imperium key is left in the clear.
                out.extend(
                    imperium_api::mask_keys(&numbered)
                        .chars()
                        .take(budget.saturating_sub(chars)),
                );
                out.push('\n');
                oversize = true;
            }
            stopped_by_budget = true;
            break;
        }
        out.push_str(&numbered);
        chars += length;
        last = number;
    }
    if oversize {
        out.push_str(&format!(
            "[truncated: line {} is longer than the {budget}-character read budget; use grep to find the part you need]\n",
            start + 1
        ));
    } else if last == start {
        out.push_str(&format!("[no lines in that range; the file has {total}]"));
    } else if last < total {
        let why = if stopped_by_budget {
            format!("; stopped at the {budget}-character read budget")
        } else {
            String::new()
        };
        out.push_str(&format!(
            "[lines {}-{last} of {total}{why}; use offset={} to read more]\n",
            start + 1,
            last + 1
        ));
    }
    Ok(out)
}

/// How much of a valid-UTF-8 file is scanned for NUL bytes before it is called binary.
const NUL_SCAN_BYTES: usize = 8 * 1024;

/// The text of a file's bytes for reading: UTF-8, or UTF-16 when it starts with a byte order
/// mark (what PowerShell's `>` and many Windows tools write). Editing keeps to UTF-8, so a
/// UTF-16 file is never rewritten in another encoding.
///
/// A file that is not valid in its encoding is still read when it is text (no NUL bytes in a
/// UTF-8 file): the bad bytes show as U+FFFD and the second value says so for a note to the
/// model. A file with NUL bytes and no byte order mark is binary and is refused.
fn readable_text(bytes: Vec<u8>, shown: &str) -> Result<(String, Option<&'static str>), ToolError> {
    let utf16 = |rest: &[u8], big_endian: bool| {
        let (pairs, dropped) = rest.as_chunks::<2>();
        let units: Vec<u16> = pairs
            .iter()
            .map(|pair| {
                if big_endian {
                    u16::from_be_bytes(*pair)
                } else {
                    u16::from_le_bytes(*pair)
                }
            })
            .collect();
        match String::from_utf16(&units) {
            Ok(text) if dropped.is_empty() => (text, None),
            Ok(text) => (
                text,
                Some("the file ends in a lone byte, which is left out"),
            ),
            Err(_) => (
                String::from_utf16_lossy(&units),
                Some("some of the file is not valid UTF-16; it shows as U+FFFD"),
            ),
        }
    };
    Ok(match bytes.as_slice() {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, false),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, true),
        _ => match String::from_utf8(bytes) {
            // Valid UTF-8 can still be binary (BOM-less UTF-16 of ASCII text is valid UTF-8 full
            // of NULs), so the head is checked for NUL bytes too.
            Ok(text) if text.as_bytes()[..text.len().min(NUL_SCAN_BYTES)].contains(&0) => {
                return Err(ToolError::Invalid(format!("{shown} is a binary file")));
            }
            Ok(text) => (text, None),
            Err(error) if error.as_bytes().contains(&0) => {
                return Err(ToolError::Invalid(format!("{shown} is a binary file")));
            }
            Err(error) => (
                String::from_utf8_lossy(error.as_bytes()).into_owned(),
                Some(
                    "the file is not valid UTF-8; invalid bytes show as U+FFFD. Do not rewrite the file from this text (edit_file will refuse it)",
                ),
            ),
        },
    })
}

/// How often a tool starts again when the file it holds the lock of turned out to be another.
const LOCK_ATTEMPTS: usize = 3;

/// Resolves `path` for writing and takes the lock of the file it names.
///
/// The key comes from a first open; the lock is taken after the permission check, any approval
/// and the hooks (the engine's dispatch runs those first, so a waiting approval holds no lock);
/// and the path is resolved again under the lock. When that names another file (a link was
/// swapped, a folder renamed) the lock is let go and the tool starts again with the right key.
async fn lock_target(workspace: &Workspace, path: &str) -> Result<(PathBuf, FileGuard), ToolError> {
    let io_error = |error: std::io::Error| ToolError::Io(format!("{path}: {error}"));
    for _ in 0..LOCK_ATTEMPTS {
        let full = workspace.resolve_writable(path)?;
        let key = file_locks::key_for(&full).map_err(io_error)?;
        hooks::park("before_lock", &full).await;
        let guard = file_locks::lock(&key).await;
        let again = workspace.resolve_writable(path)?;
        if file_locks::key_for(&again).map_err(io_error)? == key {
            return Ok((again, guard));
        }
    }
    Err(ToolError::Io(format!(
        "{path}: the file keeps changing its place; try again"
    )))
}

pub(crate) async fn write_file(
    workspace: &Workspace,
    path: &str,
    content: &str,
) -> Result<String, ToolError> {
    if workspace.runtime().is_some() {
        let shown = remote_files::write(workspace, path, content.as_bytes()).await?;
        return Ok(format!("wrote {} bytes to {shown}", content.len()));
    }
    let (full, _lock) = lock_target(workspace, path).await?;
    if let Some(parent) = full.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
    }
    tokio::fs::write(&full, content)
        .await
        .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
    Ok(format!(
        "wrote {} bytes to {}",
        content.len(),
        workspace.display(&full)
    ))
}

pub(crate) async fn edit_file(
    workspace: &Workspace,
    path: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<String, ToolError> {
    if old.is_empty() {
        return Err(ToolError::Invalid("old_string must not be empty".into()));
    }
    if workspace.runtime().is_some() {
        let text = remote_files::read_text(workspace, path).await?;
        let (replaced, count) = replace_matches(&text, old, new, path, replace_all)?;
        let shown = remote_files::write(workspace, path, replaced.as_bytes()).await?;
        return Ok(edited(&shown, count, replace_all));
    }
    let (full, _lock) = lock_target(workspace, path).await?;
    let text = read_text(&full, path).await?;
    let (replaced, count) = replace_matches(&text, old, new, path, replace_all)?;
    tokio::fs::write(&full, replaced)
        .await
        .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
    Ok(edited(&workspace.display(&full), count, replace_all))
}

/// The result line of an edit: a replace-all edit says how many places it changed.
fn edited(shown: &str, count: usize, replace_all: bool) -> String {
    if replace_all {
        format!("edited {shown} ({count} replacements)")
    } else {
        format!("edited {shown}")
    }
}

/// A sorted folder listing as one page of at most [`MAX_LIST_ENTRIES`] entries from `offset`
/// (0-based), with a note on how to continue when there are more.
pub(crate) fn page_listing(shown: &str, entries: &[String], offset: usize) -> String {
    if entries.is_empty() {
        return format!("{shown} is empty");
    }
    let total = entries.len();
    let page: Vec<&str> = entries
        .iter()
        .skip(offset)
        .take(MAX_LIST_ENTRIES)
        .map(String::as_str)
        .collect();
    if page.is_empty() {
        return format!("[no entries past offset {offset} ({total} in all)]");
    }
    let last = offset + page.len();
    let mut out = page.join("\n");
    if last < total {
        out.push_str(&format!(
            "\n[entries {}-{last} of {total}; use offset={last} to see more]",
            offset + 1
        ));
    }
    out
}

pub(crate) async fn list_dir(
    workspace: &Workspace,
    path: &str,
    offset: Option<usize>,
) -> Result<String, ToolError> {
    let offset = offset.unwrap_or(0);
    if workspace.runtime().is_some() {
        return remote_files::list(workspace, path, offset).await;
    }
    let full = workspace.resolve(path)?;
    let mut reader = tokio::fs::read_dir(&full)
        .await
        .map_err(|error| ToolError::Io(format!("{path}: {error}")))?;
    let mut entries = Vec::new();
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|error| ToolError::Io(format!("{path}: {error}")))?
    {
        let is_dir = entry.file_type().await.is_ok_and(|kind| kind.is_dir());
        let name = entry.file_name().to_string_lossy().to_string();
        entries.push(if is_dir { format!("{name}/") } else { name });
    }
    entries.sort();
    Ok(page_listing(&workspace.display(&full), &entries, offset))
}

async fn read_text(full: &Path, shown: &str) -> Result<String, ToolError> {
    let bytes = tokio::fs::read(full)
        .await
        .map_err(|error| ToolError::Io(format!("{shown}: {error}")))?;
    String::from_utf8(bytes).map_err(|_| ToolError::Invalid(format!("{shown} is not UTF-8 text")))
}

#[cfg(test)]
mod tests;
