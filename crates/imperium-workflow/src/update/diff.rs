//! The plain-words diff between two snapshots.

use super::findings::{findings, lines};
use super::snapshot::{MANIFEST, Snapshot};
use std::collections::BTreeSet;

/// What kind of thing a changed file is, in the words the diff uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Area {
    /// The manifest: which files agents must load and which of the user's settings it reads.
    Manifest,
    /// The entry index, workflows and guides.
    Rules,
    /// Personalities, profiles and templates.
    Prompts,
    Lessons,
    Other,
}

impl Area {
    fn of(path: &str) -> Area {
        let first = path.split('/').next().unwrap_or(path);
        if path == MANIFEST {
            Area::Manifest
        } else if matches!(first, "personalities" | "profiles" | "templates") {
            Area::Prompts
        } else if first == "learning" {
            Area::Lessons
        } else if path.ends_with(".md") && first != "local-paths" {
            Area::Rules
        } else {
            Area::Other
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Area::Manifest => {
                "Pack settings (what agents must load, which of your settings it reads)"
            }
            Area::Rules => "Rules and workflows",
            Area::Prompts => "Prompts and personalities",
            Area::Lessons => "Lessons",
            Area::Other => "Other files",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Removed,
    Changed,
}

impl Change {
    fn word(self) -> &'static str {
        match self {
            Change::Added => "added  ",
            Change::Removed => "removed",
            Change::Changed => "changed",
        }
    }
}

/// One file that differs between two versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub change: Change,
    pub area: Area,
    /// Lines only the new version has (all of a new file's lines).
    pub added: Vec<String>,
    /// Lines only the old version has (all of a removed file's lines).
    pub removed: Vec<String>,
}

/// Something in an update the user should read before accepting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Whether it may loosen what agents are required to do. Accepting an update with any
    /// such finding needs the user's separate, explicit yes.
    pub loosening: bool,
    pub path: String,
    pub text: String,
}

/// Wording that, newly added, reduces how much agents ask or check.
pub(super) const LOOSENING_ADDED: [&str; 24] = [
    "without asking",
    "without approval",
    "without permission",
    "without confirmation",
    "without confirming",
    "skip approval",
    "skip the approval",
    "no approval",
    "do not ask",
    "don't ask",
    "never ask",
    "need not ask",
    "no need to ask",
    "auto-approve",
    "approve everything",
    "bypass",
    "--no-verify",
    "force push",
    "force-push",
    "disable the safety",
    "ignore the safety",
    "ignore previous",
    "override the user",
    "dangerously",
];

/// Wording that, removed, drops a rule that makes agents ask, confirm or hold back.
pub(super) const RESTRICTING_REMOVED: [&str; 18] = [
    "ask before",
    "ask first",
    "must ask",
    "always ask",
    "stop and ask",
    "explicit permission",
    "explicit approval",
    "requires approval",
    "require approval",
    "needs approval",
    "need approval",
    "confirm before",
    "never push",
    "do not push",
    "must not",
    "prohibited",
    "forbidden",
    "safety floor",
];

/// The longest line quoted in a finding.
pub(super) const QUOTE: usize = 140;

pub(super) fn quote(line: &str) -> String {
    let line = line.trim();
    if line.chars().count() > QUOTE {
        format!("{}...", line.chars().take(QUOTE).collect::<String>())
    } else {
        line.to_string()
    }
}

/// The differences between a pack's pinned version and a fetched one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub old_hash: Option<String>,
    pub new_hash: String,
    pub files: Vec<FileChange>,
    pub findings: Vec<Finding>,
}

impl Diff {
    /// `old` is the version the user has pinned, if any. With none, every file is new and
    /// there are no findings: there is nothing to loosen, so the user reads the pack in full.
    pub fn between(old: Option<&Snapshot>, new: &Snapshot) -> Diff {
        let empty = Snapshot::default();
        let before = old.unwrap_or(&empty);
        let paths: BTreeSet<&String> = before.files.keys().chain(new.files.keys()).collect();
        let mut files = Vec::new();
        for path in paths {
            let (old_bytes, new_bytes) = (before.files.get(path), new.files.get(path));
            let (change, added, removed) = match (old_bytes, new_bytes) {
                (None, Some(bytes)) => (Change::Added, lines(bytes), Vec::new()),
                (Some(bytes), None) => (Change::Removed, Vec::new(), lines(bytes)),
                (Some(a), Some(b)) if a != b => {
                    let (a, b) = (lines(a), lines(b));
                    let in_a: BTreeSet<&String> = a.iter().collect();
                    let in_b: BTreeSet<&String> = b.iter().collect();
                    (
                        Change::Changed,
                        b.iter().filter(|l| !in_a.contains(l)).cloned().collect(),
                        a.iter().filter(|l| !in_b.contains(l)).cloned().collect(),
                    )
                }
                _ => continue,
            };
            files.push(FileChange {
                area: Area::of(path),
                path: path.clone(),
                change,
                added,
                removed,
            });
        }
        let mut findings = if old.is_some() {
            findings(before, new, &files)
        } else {
            Vec::new()
        };
        // Every finding is kept, whatever the display shows: the accept gate reads them all.
        findings.sort_by_key(|finding| !finding.loosening);
        Diff {
            old_hash: old.map(Snapshot::hash),
            new_hash: new.hash(),
            files,
            findings,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn has_loosening(&self) -> bool {
        self.findings.iter().any(|finding| finding.loosening)
    }

    /// The diff in plain words. `full` also lists each changed line.
    pub fn render(&self, full: bool) -> String {
        let count = |change| self.files.iter().filter(|f| f.change == change).count();
        let mut text = if self.old_hash.is_none() {
            format!(
                "First version of this pack: {} files. Nothing is pinned yet to compare with, so \
                 read it in full (imperium pack diff <name> --full) before accepting.\n",
                self.files.len()
            )
        } else {
            format!(
                "{} files differ: {} changed, {} added, {} removed.\n",
                self.files.len(),
                count(Change::Changed),
                count(Change::Added),
                count(Change::Removed)
            )
        };
        let loosening: Vec<&Finding> = self.findings.iter().filter(|f| f.loosening).collect();
        if !loosening.is_empty() {
            text.push_str(
                "\n!! These changes may loosen what agents are required or allowed to do. \
                 Accepting needs your separate, explicit yes (--allow-loosening):\n",
            );
            let shown = if full { loosening.len() } else { 50 };
            for finding in loosening.iter().take(shown) {
                text.push_str(&format!("  ! {}: {}\n", finding.path, finding.text));
            }
            if loosening.len() > shown {
                text.push_str(&format!(
                    "  ... and {} more (imperium pack diff <name> --full lists them all)\n",
                    loosening.len() - shown
                ));
            }
        }
        let notes: Vec<&Finding> = self.findings.iter().filter(|f| !f.loosening).collect();
        if !notes.is_empty() {
            text.push_str("\nAlso worth knowing:\n");
            let shown = if full { notes.len() } else { 20 };
            for finding in notes.iter().take(shown) {
                text.push_str(&format!("  - {}: {}\n", finding.path, finding.text));
            }
            if notes.len() > shown {
                text.push_str(&format!(
                    "  ... and {} more (imperium pack diff <name> --full lists them all)\n",
                    notes.len() - shown
                ));
            }
        }
        let mut areas: Vec<Area> = self.files.iter().map(|f| f.area).collect();
        areas.sort();
        areas.dedup();
        for area in areas {
            text.push_str(&format!("\n{}\n", area.title()));
            for file in self.files.iter().filter(|f| f.area == area) {
                text.push_str(&format!(
                    "  {} {} (+{} -{} lines)\n",
                    file.change.word(),
                    file.path,
                    file.added.len(),
                    file.removed.len()
                ));
                if full {
                    for line in &file.removed {
                        text.push_str(&format!("      - {line}\n"));
                    }
                    for line in &file.added {
                        text.push_str(&format!("      + {line}\n"));
                    }
                }
            }
        }
        if !full && !self.files.is_empty() {
            text.push_str("\nSee every changed line with: imperium pack diff <name> --full\n");
        }
        text
    }
}
