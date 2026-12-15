//! Workflow packs: a folder of Markdown instructions with an entry index (`AGENTS.md`) and an
//! optional `imperium-workflow.toml` manifest.
//!
//! Without a manifest the index is read by convention (IWC 1.0): each link in a list item of the
//! entry index is a candidate whose label (the words before the link plus its text) is its
//! trigger, and links to `AGENTS.<role>.md` are that role's files.
//!
//! IWC 1.1 adds the Imperium Doctrine layout, additively:
//!
//! - **Trigger tables.** A table in the entry index or a role file whose header has a `Load`
//!   column is an index: each row's first cell is a trigger, and its Load cell's links and skill
//!   names are the candidates. Links resolve against the folder of the file they are in and are
//!   normalised. Rows in the root role's files are for the root agent only; rows elsewhere serve
//!   every role. A Load cell that starts with `Never` names nothing to load.
//! - **Skills.** A pack's `skills/<name>/SKILL.md` folders are its skills, named
//!   `<prefix>:<name>` with the prefix from the manifest's `skills_prefix` or the pack's
//!   `.claude-plugin/plugin.json`. A Load cell naming `` skill `<prefix>:<name>` `` becomes the
//!   reference `skill:<prefix>:<name>`; a parenthesised section after it (`(Pickup)`) becomes the
//!   anchor, or names a supporting file (`(dispatch)` is `dispatch.md`).
//! - **Roles.** A file whose role line says `root`, a section marked `Root only`, a section an
//!   index row says is root only, the root role's own files, and a reference only the root's
//!   index lists are for the root agent only (see [`crate::ContextIndex::load_as`]).

use std::path::{Path, PathBuf};

/// The manifest file a pack may carry.
const MANIFEST: &str = "imperium-workflow.toml";
/// The source name of skill references: `skill:<prefix>:<name>[/<file>][#anchor]`.
pub(crate) const SKILL: &str = "skill";

/// The folder of the Imperium adapter pack, bundled beside the default pack.
pub const ADAPTER: &str = "imperium-adapter";

/// The bundled packs, from the default pack's folder: that pack, then the Imperium adapter pack
/// beside it when that folder has an entry index. Both stand in together when nothing is listed
/// or pinned.
pub fn bundled_with_adapter(pack: PathBuf) -> Vec<PathBuf> {
    let adapter = pack
        .parent()
        .map(|parent| parent.join(ADAPTER))
        .filter(|adapter| adapter.join("AGENTS.md").is_file());
    let mut packs = vec![pack];
    packs.extend(adapter);
    packs
}

/// Roles the convention recognises: `workflows/AGENTS.leaf.md` is the `leaf` role's file.
/// Other `AGENTS.<name>.md` files (such as debugging) are ordinary triggered workflows.
pub const ROLES: [&str; 3] = ["root", "manager", "leaf"];

fn role_of(path: &str) -> Option<String> {
    let file = Path::new(path).file_name()?.to_str()?;
    let role = file.strip_prefix("AGENTS.")?.strip_suffix(".md")?;
    ROLES.contains(&role).then(|| role.to_string())
}

mod build;
mod resolve;
mod skills;
mod table;
#[cfg(test)]
pub(crate) mod tests;
mod types;

pub(crate) use types::Tree;
pub use types::{Candidate, Pack, PackError, PackSkill};
