//! Which file names may be written back onto a host, by what the host's file system would make
//! of them.

use crate::paths::FOLDS_CASE;

/// What the host's file system does with a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostRules {
    /// Windows' reserved device names and forbidden characters.
    pub windows_names: bool,
    /// Names that differ only by case are the same file.
    pub case_insensitive: bool,
    /// NTFS resolves some spellings to other names: 8.3 short names, trailing dots and spaces,
    /// alternate data streams.
    pub ntfs_aliases: bool,
}

impl HostRules {
    /// The rules of the OS this code runs on.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::windows()
        } else {
            Self {
                windows_names: false,
                case_insensitive: FOLDS_CASE,
                ntfs_aliases: false,
            }
        }
    }

    /// A Windows host (NTFS).
    #[must_use]
    pub const fn windows() -> Self {
        Self {
            windows_names: true,
            case_insensitive: true,
            ntfs_aliases: true,
        }
    }

    /// A case-sensitive POSIX host.
    #[must_use]
    pub const fn posix() -> Self {
        Self {
            windows_names: false,
            case_insensitive: false,
            ntfs_aliases: false,
        }
    }
}

/// Why one path component cannot be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameProblem {
    /// Empty, `.`, `..`, a NUL, or a separator that is not `/`.
    Invalid,
    /// A name NTFS can resolve to another one.
    NtfsAlias,
    /// A form of `.git` (including NTFS's spellings of it).
    GitInternal,
}

const RESERVED: &[&str] = &[
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "COM0",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT0",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
    "CONIN$",
    "CONOUT$",
];

fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_uppercase();
    RESERVED.iter().any(|reserved| *reserved == upper)
}

/// `.git`, in any case and in the spellings NTFS resolves to it.
fn is_git_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    // An alternate data stream (`.git::$INDEX_ALLOCATION`) names the same file.
    let base = lower.split(':').next().unwrap_or(&lower);
    let base = base.trim_end_matches(['.', ' ']);
    base == ".git" || base == "git~1"
}

/// The problem with one path component under `rules`, if any.
pub(crate) fn component_problem(name: &str, rules: HostRules) -> Option<NameProblem> {
    if name.is_empty() || name == "." || name == ".." || name.contains('\0') {
        return Some(NameProblem::Invalid);
    }
    if name.eq_ignore_ascii_case(".git") || (rules.ntfs_aliases && is_git_name(name)) {
        return Some(NameProblem::GitInternal);
    }
    if rules.windows_names
        && (name.contains('\\')
            || name
                .chars()
                .any(|c| c.is_control() || "<>\"|?*".contains(c))
            || is_reserved(name))
    {
        return Some(NameProblem::Invalid);
    }
    if rules.ntfs_aliases {
        let has_short_name = name
            .char_indices()
            .any(|(at, c)| c == '~' && name[at + 1..].starts_with(|d: char| d.is_ascii_digit()));
        if has_short_name || name.ends_with('.') || name.ends_with(' ') || name.contains(':') {
            return Some(NameProblem::NtfsAlias);
        }
    }
    None
}
