//! What a diff means for the user: loosened or removed restrictions and new triggers.

use super::diff::{Area, Change, FileChange, Finding, LOOSENING_ADDED, RESTRICTING_REMOVED, quote};
use super::snapshot::{MANIFEST, Snapshot};
use crate::pack::Pack;
use crate::pack::ROLES;
use crate::pack::Tree;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;

/// A snapshot read as a pack's files.
pub(super) struct Files<'a>(&'a Snapshot);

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
pub(super) type Offered = BTreeSet<(String, String, bool)>;

/// What a version of a pack offers agents by task: its candidates other than role files, and its
/// entry index. `None` when the version does not load.
pub(super) fn triggers(snapshot: &Snapshot) -> Option<(Offered, String)> {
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

pub(super) fn lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::to_string)
        .collect()
}

pub(super) fn role_file(path: &str) -> Option<&str> {
    let file = Path::new(path).file_name()?.to_str()?;
    let role = file.strip_prefix("AGENTS.")?.strip_suffix(".md")?;
    ROLES.contains(&role).then_some(role)
}

#[derive(Default)]
pub(super) struct Facts {
    entry: Option<String>,
    roles: BTreeMap<String, BTreeSet<String>>,
    local_paths: BTreeMap<String, String>,
    unreadable: bool,
}

pub(super) fn facts(snapshot: &Snapshot) -> Facts {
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

/// One finding; `loosening` says the change gives agents less to ask or check.
fn found(loosening: bool, path: &str, text: String) -> Finding {
    Finding {
        loosening,
        path: path.to_string(),
        text,
    }
}

/// What the manifest's structure says changed: readability, the entry index, role files and
/// the settings that fill local paths.
fn manifest_findings(before: &Facts, after: &Facts) -> Vec<Finding> {
    let mut out = Vec::new();
    if after.unreadable && !before.unreadable {
        out.push(found(
            true,
            MANIFEST,
            "the manifest can no longer be read, so the pack would not load as before".into(),
        ));
    }
    if before.entry != after.entry && !after.unreadable {
        out.push(found(
            true,
            MANIFEST,
            format!(
                "the always-loaded index changes from {} to {}",
                before.entry.as_deref().unwrap_or("AGENTS.md"),
                after.entry.as_deref().unwrap_or("AGENTS.md")
            ),
        ));
    }
    let no_files = BTreeSet::new();
    let roles: BTreeSet<&String> = before.roles.keys().chain(after.roles.keys()).collect();
    for role in roles {
        let was = before.roles.get(role).unwrap_or(&no_files);
        let now = after.roles.get(role).unwrap_or(&no_files);
        for file in was.difference(now) {
            out.push(found(
                true,
                MANIFEST,
                format!("agents in the {role} role are no longer required to load {file}"),
            ));
        }
        for file in now.difference(was) {
            out.push(found(
                false,
                MANIFEST,
                format!("agents in the {role} role are now required to load {file}"),
            ));
        }
    }
    for (file, setting) in &after.local_paths {
        match before.local_paths.get(file) {
            None => out.push(found(
                true,
                MANIFEST,
                format!("{file} will now be filled from your setting {setting}"),
            )),
            Some(was) if was != setting => out.push(found(
                true,
                MANIFEST,
                format!("{file} will now be filled from your setting {setting} (was {was})"),
            )),
            Some(_) => {}
        }
    }
    out
}

/// What agents are offered by task, as the resolver reads each version (IWC 1.1): an item the
/// update drops is no longer loaded for the tasks that matched it.
fn trigger_findings(old: &Snapshot, new: &Snapshot) -> Vec<Finding> {
    let mut out = Vec::new();
    let (Some((was, _)), Some((now, entry))) = (triggers(old), triggers(new)) else {
        return out;
    };
    for (reference, label, _) in was.difference(&now) {
        if now.iter().any(|(other, _, _)| other == reference) {
            continue;
        }
        out.push(found(
            true,
            &entry,
            format!("{reference} is no longer offered to agents (it matched: {label})"),
        ));
    }
    for (reference, label, _) in now.difference(&was) {
        if was.iter().any(|(other, _, _)| other == reference) {
            continue;
        }
        out.push(found(
            false,
            &entry,
            format!("{reference} is now offered to agents (it matches: {label})"),
        ));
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
        out.push(found(
            true,
            &entry,
            format!(
                "{reference} was offered only to the root agent and is now offered to every \
                 role (it matches: {label})"
            ),
        ));
    }
    if !was.is_empty() && now.is_empty() {
        out.push(found(
            true,
            &entry,
            "this version drops every task-triggered item: agents would load only the entry \
             index and role files, so the instructions matched to tasks are lost"
                .into(),
        ));
    }
    out
}

/// What changed in the files themselves: a removed role file, and wording that loosens or drops
/// a restriction.
fn file_findings(files: &[FileChange]) -> Vec<Finding> {
    let mut out = Vec::new();
    for file in files {
        if file.change == Change::Removed
            && let Some(role) = role_file(&file.path)
        {
            out.push(found(
                true,
                &file.path,
                format!("the {role} role's instruction file is removed"),
            ));
        }
        // The manifest is read structurally above; every other file, whatever its kind or
        // whether anything references it, is checked for wording.
        if file.area == Area::Manifest {
            continue;
        }
        for line in &file.added {
            let low = line.to_ascii_lowercase();
            if LOOSENING_ADDED.iter().any(|phrase| low.contains(phrase)) {
                out.push(found(
                    true,
                    &file.path,
                    format!(
                        "new wording that reduces asking or checking: \"{}\"",
                        quote(line)
                    ),
                ));
            }
        }
        for line in &file.removed {
            let low = line.to_ascii_lowercase();
            if RESTRICTING_REMOVED
                .iter()
                .any(|phrase| low.contains(phrase))
            {
                out.push(found(
                    true,
                    &file.path,
                    format!(
                        "a line that made agents ask or hold back is gone or reworded: \"{}\"",
                        quote(line)
                    ),
                ));
            }
        }
    }
    out
}

pub(super) fn findings(old: &Snapshot, new: &Snapshot, files: &[FileChange]) -> Vec<Finding> {
    let (before, after) = (facts(old), facts(new));
    let mut out = manifest_findings(&before, &after);
    out.extend(trigger_findings(old, new));
    out.extend(file_findings(files));
    out
}
