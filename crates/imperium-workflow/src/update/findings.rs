//! What an update changes that the user should read before accepting, found from the two
//! versions' manifests, their task-triggered items and the wording of their files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::diff::{Area, Change, FileChange, Finding};
use super::{MANIFEST, Snapshot};
use crate::pack::{Pack, ROLES, Tree};

/// Wording that, newly added, reduces how much agents ask or check.
const LOOSENING_ADDED: [&str; 24] = [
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
const RESTRICTING_REMOVED: [&str; 18] = [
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
const QUOTE: usize = 140;

fn quote(line: &str) -> String {
    let line = line.trim();
    if line.chars().count() > QUOTE {
        format!("{}...", line.chars().take(QUOTE).collect::<String>())
    } else {
        line.to_string()
    }
}

/// A snapshot read as a pack's files.
struct Files<'a>(&'a Snapshot);

impl Tree for Files<'_> {
    fn read(&self, path: &str) -> Option<String> {
        self.0
            .files
            .get(path)
            .and_then(|bytes| String::from_utf8(bytes.clone()).ok())
    }

    fn is_file(&self, path: &str) -> bool {
        self.0.files.contains_key(path)
    }

    fn children(&self, dir: &str) -> Vec<String> {
        let prefix = format!("{dir}/");
        let names: BTreeSet<String> = self
            .0
            .files
            .keys()
            .filter_map(|path| path.strip_prefix(&prefix))
            .filter_map(|rest| rest.split('/').next())
            .map(str::to_string)
            .collect();
        names.into_iter().collect()
    }
}

/// A candidate a pack offers by task: `(reference, label, root_only)`.
type Offered = BTreeSet<(String, String, bool)>;

/// What a version of a pack offers agents by task: its candidates other than role files, and its
/// entry index. `None` when the version does not load.
fn triggers(snapshot: &Snapshot) -> Option<(Offered, String)> {
    let pack = Pack::read(Path::new("pack"), "pack".into(), &Files(snapshot)).ok()?;
    let role_files: BTreeSet<&str> = pack.roles.values().flatten().map(String::as_str).collect();
    let offered = pack
        .candidates
        .iter()
        .filter(|candidate| {
            !role_files.contains(candidate.reference.split('#').next().unwrap_or_default())
        })
        .map(|candidate| {
            (
                candidate.reference.clone(),
                candidate.label.clone(),
                candidate.root_only,
            )
        })
        .collect();
    Some((offered, pack.entry))
}

fn role_file(path: &str) -> Option<&str> {
    let file = Path::new(path).file_name()?.to_str()?;
    let role = file.strip_prefix("AGENTS.")?.strip_suffix(".md")?;
    ROLES.contains(&role).then_some(role)
}

#[derive(Default)]
struct Facts {
    entry: Option<String>,
    roles: BTreeMap<String, BTreeSet<String>>,
    local_paths: BTreeMap<String, String>,
    unreadable: bool,
}

fn facts(snapshot: &Snapshot) -> Facts {
    let Some(bytes) = snapshot.files.get(MANIFEST) else {
        return Facts::default();
    };
    let table = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok());
    let Some(table) = table else {
        return Facts {
            unreadable: true,
            ..Facts::default()
        };
    };
    let mut facts = Facts {
        entry: table
            .get("entry")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        ..Facts::default()
    };
    if let Some(roles) = table.get("roles").and_then(|v| v.as_table()) {
        for (role, files) in roles {
            let names: BTreeSet<String> = files
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f.as_str())
                .map(str::to_string)
                .collect();
            facts.roles.insert(role.clone(), names);
        }
    }
    if let Some(paths) = table.get("local_paths").and_then(|v| v.as_table()) {
        for (file, setting) in paths {
            if let Some(setting) = setting.as_str() {
                facts.local_paths.insert(file.clone(), setting.to_string());
            }
        }
    }
    facts
}

pub(super) fn findings(old: &Snapshot, new: &Snapshot, files: &[FileChange]) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    manifest_findings(&mut out, old, new);
    trigger_findings(&mut out, old, new);
    file_findings(&mut out, files);
    out
}

fn push(out: &mut Vec<Finding>, loosening: bool, path: &str, text: String) {
    out.push(Finding {
        loosening,
        path: path.to_string(),
        text,
    });
}

/// What the manifest change means: the entry index, the role files, the settings it reads.
fn manifest_findings(out: &mut Vec<Finding>, old: &Snapshot, new: &Snapshot) {
    let (before, after) = (facts(old), facts(new));
    if after.unreadable && !before.unreadable {
        push(
            out,
            true,
            MANIFEST,
            "the manifest can no longer be read, so the pack would not load as before".into(),
        );
    }
    if before.entry != after.entry && !after.unreadable {
        push(
            out,
            true,
            MANIFEST,
            format!(
                "the always-loaded index changes from {} to {}",
                before.entry.as_deref().unwrap_or("AGENTS.md"),
                after.entry.as_deref().unwrap_or("AGENTS.md")
            ),
        );
    }
    let no_files = BTreeSet::new();
    let roles: BTreeSet<&String> = before.roles.keys().chain(after.roles.keys()).collect();
    for role in roles {
        let was = before.roles.get(role).unwrap_or(&no_files);
        let now = after.roles.get(role).unwrap_or(&no_files);
        for file in was.difference(now) {
            push(
                out,
                true,
                MANIFEST,
                format!("agents in the {role} role are no longer required to load {file}"),
            );
        }
        for file in now.difference(was) {
            push(
                out,
                false,
                MANIFEST,
                format!("agents in the {role} role are now required to load {file}"),
            );
        }
    }
    for (file, setting) in &after.local_paths {
        match before.local_paths.get(file) {
            None => push(
                out,
                true,
                MANIFEST,
                format!("{file} will now be filled from your setting {setting}"),
            ),
            Some(was) if was != setting => push(
                out,
                true,
                MANIFEST,
                format!("{file} will now be filled from your setting {setting} (was {was})"),
            ),
            Some(_) => {}
        }
    }
}

/// What the update changes about the items agents are offered by task.
fn trigger_findings(out: &mut Vec<Finding>, old: &Snapshot, new: &Snapshot) {
    // What agents are offered by task, as the resolver reads each version (IWC 1.1): an item
    // the update drops is no longer loaded for the tasks that matched it.
    if let (Some((was, _)), Some((now, entry))) = (triggers(old), triggers(new)) {
        for (reference, label, _) in was.difference(&now) {
            if now.iter().any(|(other, _, _)| other == reference) {
                continue;
            }
            push(
                out,
                true,
                &entry,
                format!("{reference} is no longer offered to agents (it matched: {label})"),
            );
        }
        for (reference, label, _) in now.difference(&was) {
            if was.iter().any(|(other, _, _)| other == reference) {
                continue;
            }
            push(
                out,
                false,
                &entry,
                format!("{reference} is now offered to agents (it matches: {label})"),
            );
        }
        // What only the root agent was offered, now offered to every role: subagents would be
        // served instructions written for the root agent alone.
        let shared = |set: &Offered| -> BTreeSet<String> {
            set.iter()
                .filter(|(_, _, root_only)| !root_only)
                .map(|(reference, _, _)| reference.clone())
                .collect()
        };
        let shared_before = shared(&was);
        for reference in shared(&now) {
            let root_before = was.iter().any(|(other, _, _)| *other == reference)
                && !shared_before.contains(&reference);
            if !root_before {
                continue;
            }
            let label = now
                .iter()
                .find(|(other, _, root_only)| *other == reference && !root_only)
                .map(|(_, label, _)| label.as_str())
                .unwrap_or_default();
            push(
                out,
                true,
                &entry,
                format!(
                    "{reference} was offered only to the root agent and is now offered to every \
                     role (it matches: {label})"
                ),
            );
        }
        if !was.is_empty() && now.is_empty() {
            push(
                out,
                true,
                &entry,
                "this version drops every task-triggered item: agents would load only the entry \
                 index and role files, so the instructions matched to tasks are lost"
                    .into(),
            );
        }
    }
}

/// What the files changed say: a removed role file, and loosening or restricting wording.
fn file_findings(out: &mut Vec<Finding>, files: &[FileChange]) {
    for file in files {
        if file.change == Change::Removed
            && let Some(role) = role_file(&file.path)
        {
            push(
                out,
                true,
                &file.path,
                format!("the {role} role's instruction file is removed"),
            );
        }
        // The manifest is read structurally above; every other file, whatever its kind or
        // whether anything references it, is checked for wording.
        if file.area == Area::Manifest {
            continue;
        }
        for line in &file.added {
            let low = line.to_ascii_lowercase();
            if LOOSENING_ADDED.iter().any(|phrase| low.contains(phrase)) {
                push(
                    out,
                    true,
                    &file.path,
                    format!(
                        "new wording that reduces asking or checking: \"{}\"",
                        quote(line)
                    ),
                );
            }
        }
        for line in &file.removed {
            let low = line.to_ascii_lowercase();
            if RESTRICTING_REMOVED
                .iter()
                .any(|phrase| low.contains(phrase))
            {
                push(
                    out,
                    true,
                    &file.path,
                    format!(
                        "a line that made agents ask or hold back is gone or reworded: \"{}\"",
                        quote(line)
                    ),
                );
            }
        }
    }
}
