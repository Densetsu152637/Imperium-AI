//! The data a pack is read into: candidates, skills, the pack itself and the tree it is read from.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;

/// A file or section an agent may be asked to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// `<path>` or `<path>#<anchor>`, relative to the pack; or a skill of the pack,
    /// `skill:<name>[/<file>][#anchor]`.
    pub reference: String,
    /// What the index says it is for.
    pub label: String,
    pub terms: BTreeSet<String>,
    /// Offered to the root agent only.
    pub root_only: bool,
}

/// A skill in the pack's `skills/` folder, as the index reads it. It is served through the
/// session's skill loader; the pack keeps its text only to match sections and role marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackSkill {
    /// The bare name (front matter `name`, else the folder name).
    pub name: String,
    /// Its folder, relative to the pack: `skills/<folder>`.
    pub dir: String,
    /// `SKILL.md`.
    pub text: String,
    /// Other files in its folder, relative to it.
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Pack {
    pub name: String,
    pub root: PathBuf,
    /// The entry index, always loaded.
    pub entry: String,
    /// Files every agent in a role must load.
    pub roles: BTreeMap<String, Vec<String>>,
    pub candidates: Vec<Candidate>,
    /// Whether the user configured this folder (`workflow.packs`): its `@` imports may then
    /// reach outside the pack. A bundled pack is not trusted.
    pub trusted: bool,
    /// The namespace of the pack's skills: the manifest's `skills_prefix`, else the name in
    /// `.claude-plugin/plugin.json`.
    pub skills_prefix: Option<String>,
    /// The skills in `skills/`.
    pub skills: Vec<PackSkill>,
    /// Problems worth telling the user about when the pack loads.
    pub warnings: Vec<String>,
    /// References an index offers to every role.
    pub(crate) shared: BTreeSet<String>,
    /// References only the root's index offers.
    pub(crate) root_refs: BTreeSet<String>,
    /// `<reference>#<anchor>` of sections an index row says are for the root agent only.
    pub(crate) root_sections: BTreeSet<String>,
}

#[derive(Deserialize, Default)]
pub(super) struct Manifest {
    #[serde(default)]
    pub(super) name: Option<String>,
    #[serde(default)]
    pub(super) entry: Option<String>,
    #[serde(default)]
    pub(super) roles: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub(super) skills_prefix: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum PackError {
    #[error("{0} has no {1}")]
    NoEntry(String, String),
    #[error("{0}: {1}")]
    Manifest(String, String),
}

/// Where a pack's files are read from: a folder, or a snapshot of one.
pub(crate) trait Tree {
    /// A file's text, by `/`-separated path relative to the pack.
    fn read(&self, path: &str) -> Option<String>;
    fn is_file(&self, path: &str) -> bool;
    /// The names of the entries directly in `dir`, sorted.
    fn children(&self, dir: &str) -> Vec<String>;
}

pub(super) struct Folder<'a>(pub(super) &'a Path);

impl Tree for Folder<'_> {
    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.0.join(path)).ok()
    }

    fn is_file(&self, path: &str) -> bool {
        self.0.join(path).is_file()
    }

    fn children(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.0.join(dir))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}
