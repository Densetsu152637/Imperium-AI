//! Wildcards in a word's path: what a shell (or an MSYS program on Windows) would expand them
//! to, so every match is checked, not only the folder before the first wildcard.

use std::path::{Path, PathBuf};

use super::Stop;

/// Most entries of one folder a wildcard is matched against, and most matches in all.
const MAX_ENTRIES: usize = 2_000;
const MAX_MATCHES: usize = 2_000;

/// Whether a path part holds a wildcard.
fn wild(part: &str) -> bool {
    part.contains(['*', '?', '['])
}

/// Every path a word with wildcards may expand to, relative to `cwd`; `Ok(None)` for a word
/// with none.
///
/// # Errors
///
/// [`Stop::Unreadable`] for a part that could match `.` or `..` (a part starting with `.` that
/// holds a wildcard, or a bracket class naming `.`: `.?`, `.*`, `.[.]`, `[.]x`), for a wildcard
/// before the last part where paths cannot be listed (`local` is false), and for an expansion
/// past the bounds or a folder that cannot be listed.
pub(super) fn expand(word: &str, cwd: &Path, local: bool) -> Result<Option<Vec<PathBuf>>, Stop> {
    let parts: Vec<&str> = word.split(['/', '\\']).collect();
    if !parts.iter().any(|part| wild(part)) {
        return Ok(None);
    }
    if parts.iter().any(|part| wild(part) && may_match_dots(part)) {
        return Err(Stop::Unreadable);
    }
    if !local {
        let before_last = &parts[..parts.len() - 1];
        return if before_last.iter().any(|part| wild(part)) {
            Err(Stop::Unreadable)
        } else {
            Ok(Some(Vec::new()))
        };
    }
    let start = if word.starts_with(['/', '\\']) {
        PathBuf::from(&word[..1])
    } else {
        cwd.to_path_buf()
    };
    let mut current = vec![start];
    for part in parts.iter().filter(|part| !part.is_empty()) {
        let mut next = Vec::new();
        for base in &current {
            if wild(part) {
                next.extend(matches(base, part)?);
            } else {
                next.push(base.join(part));
            }
            if next.len() > MAX_MATCHES {
                return Err(Stop::Unreadable);
            }
        }
        current = next;
    }
    Ok(Some(current))
}

/// Whether a wildcard part could match a name starting with `.`, which a shell matches only
/// when the pattern spells the dot (`.` and `..` included).
fn may_match_dots(part: &str) -> bool {
    if part.starts_with('.') {
        return true;
    }
    // A bracket class that names `.` (`[.]`, `[!a.]`).
    let mut rest = part;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            return false;
        };
        if after[..close].contains('.') {
            return true;
        }
        rest = &after[close + 1..];
    }
    false
}

/// The entries of `base` a wildcard part matches; names starting with `.` are never matched.
fn matches(base: &Path, part: &str) -> Result<Vec<PathBuf>, Stop> {
    let Ok(entries) = std::fs::read_dir(base) else {
        // Nothing to list: the shell passes the word on unexpanded.
        return if base.exists() {
            Err(Stop::Unreadable)
        } else {
            Ok(Vec::new())
        };
    };
    let fold = cfg!(any(windows, target_os = "macos"));
    let mut found = Vec::new();
    for (count, entry) in entries.enumerate() {
        if count >= MAX_ENTRIES {
            return Err(Stop::Unreadable);
        }
        let entry = entry.map_err(|_| Stop::Unreadable)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && fnmatch(part, &name, fold) {
            found.push(base.join(&name));
        }
    }
    Ok(found)
}

/// Shell pattern matching of one name: `*`, `?` and bracket classes (`[a-z]`, `[!x]`, `[^x]`).
fn fnmatch(pattern: &str, name: &str, fold: bool) -> bool {
    let lower = |text: &str| {
        if fold {
            text.to_lowercase()
        } else {
            text.to_string()
        }
    };
    let pattern: Vec<char> = lower(pattern).chars().collect();
    let name: Vec<char> = lower(name).chars().collect();
    matches_from(&pattern, &name)
}

fn matches_from(pattern: &[char], name: &[char]) -> bool {
    match pattern.first() {
        None => name.is_empty(),
        Some('*') => (0..=name.len()).any(|skip| matches_from(&pattern[1..], &name[skip..])),
        Some('?') => !name.is_empty() && matches_from(&pattern[1..], &name[1..]),
        Some('[') => match (class(&pattern[1..]), name.first()) {
            (Some((hit, used)), Some(c)) => {
                hit(*c) && matches_from(&pattern[1 + used..], &name[1..])
            }
            // An unclosed `[` is a literal character.
            (None, Some('[')) => matches_from(&pattern[1..], &name[1..]),
            _ => false,
        },
        Some(c) => name.first() == Some(c) && matches_from(&pattern[1..], &name[1..]),
    }
}

/// A bracket class after its `[`: a test for one character and how many pattern characters it
/// used (through the `]`), or `None` when it is not closed.
#[allow(clippy::type_complexity)]
fn class(pattern: &[char]) -> Option<(Box<dyn Fn(char) -> bool>, usize)> {
    let negated = matches!(pattern.first(), Some('!' | '^'));
    let start = usize::from(negated);
    // A `]` first in the class is a member.
    let close = pattern
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, c)| **c == ']')
        .map(|(at, _)| at)?;
    let members: Vec<char> = pattern[start..close].to_vec();
    let test = move |c: char| {
        let mut hit = false;
        let mut at = 0;
        while at < members.len() {
            if at + 2 < members.len() && members[at + 1] == '-' {
                hit |= (members[at]..=members[at + 2]).contains(&c);
                at += 3;
            } else {
                hit |= members[at] == c;
                at += 1;
            }
        }
        hit != negated
    };
    Some((Box::new(test), close + 1))
}
