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
    let pattern = compile(part, fold);
    let mut found = Vec::new();
    for (count, entry) in entries.enumerate() {
        if count >= MAX_ENTRIES {
            return Err(Stop::Unreadable);
        }
        let entry = entry.map_err(|_| Stop::Unreadable)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && fnmatch(&pattern, &folded(&name, fold)) {
            found.push(base.join(&name));
        }
    }
    Ok(found)
}

/// A test for one character of a name.
type CharTest = Box<dyn Fn(char) -> bool>;

/// One step of a shell pattern.
enum Token {
    /// `*`: any run of characters, the empty one included.
    Run,
    /// `?`, a bracket class or a literal: exactly one character that passes the test.
    One(CharTest),
}

/// The characters of `text`, in lower case where the file system ignores case.
fn folded(text: &str, fold: bool) -> Vec<char> {
    if fold {
        text.to_lowercase().chars().collect()
    } else {
        text.chars().collect()
    }
}

/// Reads a shell pattern: `*`, `?` and bracket classes (`[a-z]`, `[!x]`, `[^x]`).
fn compile(pattern: &str, fold: bool) -> Vec<Token> {
    let pattern = folded(pattern, fold);
    let mut tokens = Vec::with_capacity(pattern.len());
    // Once one `[` has no closing `]`, no later one has: do not search the rest again.
    let mut may_close = true;
    let mut at = 0;
    while let Some(&c) = pattern.get(at) {
        at += 1;
        let token = match c {
            '*' => Token::Run,
            '?' => Token::One(Box::new(|_| true)),
            '[' if may_close => match class(&pattern[at..]) {
                Some((test, used)) => {
                    at += used;
                    Token::One(test)
                }
                // An unclosed `[` is a literal character.
                None => {
                    may_close = false;
                    Token::One(Box::new(|c| c == '['))
                }
            },
            literal => Token::One(Box::new(move |c| c == literal)),
        };
        tokens.push(token);
    }
    tokens
}

/// Whether a pattern matches a whole name, in about pattern length times name length steps at most.
///
/// Every token but `*` takes exactly one character, so the earliest place where the tokens
/// between two `*` fit is always as good as a later one: only the last `*` is ever retried.
fn fnmatch(pattern: &[Token], name: &[char]) -> bool {
    let (mut at, mut used) = (0, 0);
    // The token after the last `*` seen, and where in the name that `*` ends for now.
    let mut last_run: Option<(usize, usize)> = None;
    while let Some(&c) = name.get(used) {
        match pattern.get(at) {
            Some(Token::Run) => {
                at += 1;
                last_run = Some((at, used));
            }
            Some(Token::One(test)) if test(c) => {
                at += 1;
                used += 1;
            }
            _ => {
                let Some((after, end)) = last_run else {
                    return false;
                };
                at = after;
                used = end + 1;
                last_run = Some((after, used));
            }
        }
    }
    pattern[at..]
        .iter()
        .all(|token| matches!(token, Token::Run))
}

/// A bracket class after its `[`: a test for one character and how many pattern characters it
/// used (through the `]`), or `None` when it is not closed.
fn class(pattern: &[char]) -> Option<(CharTest, usize)> {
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use super::super::{Folders, Scope, Target, screen};
    use super::*;

    fn hits(pattern: &str, name: &str, fold: bool) -> bool {
        fnmatch(&compile(pattern, fold), &folded(name, fold))
    }

    /// The matcher before #717, which tried every split at each `*`: the reference for answers.
    fn every_split(pattern: &[char], name: &[char]) -> bool {
        match pattern.first() {
            None => name.is_empty(),
            Some('*') => (0..=name.len()).any(|skip| every_split(&pattern[1..], &name[skip..])),
            Some('?') => !name.is_empty() && every_split(&pattern[1..], &name[1..]),
            Some('[') => match (class(&pattern[1..]), name.first()) {
                (Some((hit, used)), Some(c)) => {
                    hit(*c) && every_split(&pattern[1 + used..], &name[1..])
                }
                (None, Some('[')) => every_split(&pattern[1..], &name[1..]),
                _ => false,
            },
            Some(c) => name.first() == Some(c) && every_split(&pattern[1..], &name[1..]),
        }
    }

    /// Every text of at most `longest` characters of `alphabet`.
    fn texts(alphabet: &str, longest: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        let mut from = 0;
        for _ in 0..longest {
            let end = all.len();
            for at in from..end {
                for c in alphabet.chars() {
                    all.push(format!("{}{c}", all[at]));
                }
            }
            from = end;
        }
        all
    }

    #[test]
    fn wildcards_match_as_a_shell_does() {
        // Pattern, name, whether it matches as spelled, whether it matches ignoring case.
        for (pattern, name, exact, ignoring_case) in [
            ("", "", true, true),
            ("", "a", false, false),
            ("*", "", true, true),
            ("*", "notes.txt", true, true),
            ("**", "a", true, true),
            ("*.txt", "notes.txt", true, true),
            ("*.txt", "notes.txt.bak", false, false),
            ("*.TXT", "notes.txt", false, true),
            ("no*", "notes", true, true),
            ("no*", "NOTES", false, true),
            ("a*b*c", "aXbXbXc", true, true),
            ("a*b*c", "acb", false, false),
            ("*ab", "aab", true, true),
            ("*a*ab", "aab", true, true),
            ("*aab*", "aaaab", true, true),
            ("a*a", "a", false, false),
            ("?", "", false, false),
            ("?", "a", true, true),
            ("?", "é", true, true),
            ("?", "ab", false, false),
            ("*?", "", false, false),
            ("*??", "ab", true, true),
            ("a?c", "abc", true, true),
            ("a?c", "ABC", false, true),
            ("É*", "été", false, true),
            ("[abc]x", "bx", true, true),
            ("[abc]x", "dx", false, false),
            ("[a-c]", "b", true, true),
            ("[a-c]", "B", false, true),
            ("[A-C]", "b", false, true),
            ("[a-c]", "-", false, false),
            ("[a-]", "-", true, true),
            ("[!a-c]", "d", true, true),
            ("[!a-c]", "b", false, false),
            ("[!a-c]", "B", true, false),
            ("[^x]", "a", true, true),
            ("[^x]", "x", false, false),
            ("[!x]", "", false, false),
            ("[]]", "]", true, true),
            ("[]a]", "a", true, true),
            ("[!]]", "]", false, false),
            ("[*]", "*", true, true),
            ("[*]", "a", false, false),
            ("*[0-9]", "file10", true, true),
            ("*[0-9].log", "a1b2.log", true, true),
            ("*[0-9].log", "a1b.log", false, false),
            ("[ab", "[ab", true, true),
            ("[ab", "a", false, false),
            ("[a*", "[abc", true, true),
            ("[[[", "[[[", true, true),
            ("[]", "[]", true, true),
        ] {
            assert_eq!(hits(pattern, name, false), exact, "{pattern} {name}");
            assert_eq!(hits(pattern, name, true), ignoring_case, "{pattern} {name}");
            for fold in [false, true] {
                assert_eq!(
                    hits(pattern, name, fold),
                    every_split(&folded(pattern, fold), &folded(name, fold)),
                    "{pattern} {name} {fold}"
                );
            }
        }
    }

    #[test]
    fn short_patterns_answer_as_the_old_matcher_did() {
        let names: Vec<Vec<char>> = texts("aB[]-", 3)
            .iter()
            .map(|name| name.chars().collect())
            .collect();
        for pattern in texts("*?[]!-aB", 4) {
            let tokens = compile(&pattern, false);
            let old: Vec<char> = pattern.chars().collect();
            for name in &names {
                assert_eq!(
                    fnmatch(&tokens, name),
                    every_split(&old, name),
                    "{pattern} {name:?}"
                );
            }
        }
    }

    #[test]
    fn one_name_costs_at_most_pattern_times_name_steps() {
        let name = ['a'; 200];
        for pattern in ["*a".repeat(100) + "*b", format!("*{}b", "a".repeat(99))] {
            let tests = Rc::new(Cell::new(0));
            let tokens: Vec<Token> = compile(&pattern, false)
                .into_iter()
                .map(|token| match token {
                    Token::Run => Token::Run,
                    Token::One(test) => {
                        let tests = Rc::clone(&tests);
                        Token::One(Box::new(move |c| {
                            tests.set(tests.get() + 1);
                            test(c)
                        }))
                    }
                })
                .collect();
            assert!(!fnmatch(&tokens, &name), "{pattern}");
            assert!(
                tests.get() <= tokens.len() * name.len(),
                "{} tests for {pattern}",
                tests.get()
            );
        }
    }

    #[test]
    fn a_word_with_many_wildcards_is_screened_in_under_a_second() {
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("a".repeat(30)), "").unwrap();
        let scope = Scope {
            folders: Folders::new([work.path()], true),
            cwd: work.path().to_path_buf(),
            home: None,
            local: true,
        };
        for wildcards in [24, 100, 400] {
            let line = format!("cat {}b", "*a".repeat(wildcards - 1) + "*");
            let started = Instant::now();
            let answer = screen(&Target::Command(line), false, &scope);
            let took = started.elapsed();
            assert!(answer.is_ok(), "{wildcards} wildcards: {answer:?}");
            assert!(
                took < Duration::from_secs(1),
                "{wildcards} wildcards took {took:?}"
            );
        }
    }
}
