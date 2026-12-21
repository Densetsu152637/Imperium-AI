//! The scope store: the full material of a scope, kept on disk beside the session's journal.
//!
//! `<journal>.scopes/` holds one folder per agent of the session (`root/` for the root agent and
//! `agent-<key>/` for each subagent, the key made from its task id), and each folder holds one
//! `<scope id>.json` per scope (its messages, the category and label of every part, and an
//! untrusted flag) and an `index.json` of what is there. Every agent numbers its scopes from 1,
//! so a scope is named by the agent and the id: `[ejected: scope <agent>/<N>]` and
//! `<scope-summary id="<agent>/<N>"`, where a bare `<N>` names the root agent's scope. The journal
//! cannot be the store (its tool output is truncated for display), and `messages.json` loses
//! what ejection removes, so the folder is a copy that stands on its own: it survives a restart,
//! a crash between a write and the replace of the conversation, and a branch of the session.
//!
//! The folder follows [`crate::spill`]'s rules for `<journal>.results/`: it must be a real folder
//! (a link, symbolic or a Windows junction, is refused and never followed), a file is written
//! whole to a `.tmp` and then renamed over its name (a `.tmp` left by a crash is ignored and
//! replaced by the next write), and the folder counts against the same size budget as the saved
//! results ([`crate::spill::check_budget`]). Scope ids are integers parsed from names, never
//! joined as text, so no id can walk out of the folder, and an agent key holds only `[a-z0-9_-]`
//! (a task id outside that is hashed, [`AgentKey::subagent`]), so no task id can either, and no
//! two task ids share a folder, on a case-insensitive file system too.
//!
//! This stage is the store alone: nothing here changes what a conversation holds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::artefacts::CHARS_PER_TOKEN;
use crate::scope::{Scope, ScopeId, ScopeKind, ScopeState, UNSCOPED};
use crate::spill::{
    RESULTS_EXT, SCOPES_EXT, budget_dirs, check_budget, is_link, refuse_link, shared_bytes,
    subfolders,
};

/// The format of every file in the store.
pub(crate) const FORMAT_VERSION: u32 = 1;

/// The name of the index inside the folder.
const INDEX_NAME: &str = "index.json";
/// The suffix of a file being written; one left behind by a crash is ignored.
const TMP_SUFFIX: &str = ".tmp";

/// What the conversation puts in place of a scope's tool results: `[ejected: scope 7]` for the
/// root agent's scope and `[ejected: scope <agent>/7]` for a subagent's. The stub names the
/// scope, so a restored conversation, and a branch, can find the scopes it uses.
pub(crate) const EJECTED_STUB_OPEN: &str = "[ejected: scope ";
/// The opening of the block that stands in for a scope's results: `<scope-summary id="7" ...>`
/// (`id="<agent>/7"` for a subagent's scope).
pub(crate) const SUMMARY_OPEN: &str = "<scope-summary id=\"";

/// The folder of the root agent inside the scope folder.
const ROOT_DIR: &str = "root";
/// What a subagent's folder name starts with, ahead of its key.
const AGENT_DIR_PREFIX: &str = "agent-";
/// Most characters of a subagent key taken verbatim from its task id, so a folder name stays
/// short.
const MAX_KEY_CHARS: usize = 64;
/// What a hashed key starts with. A verbatim key never does, so the two forms cannot meet.
const HASHED_PREFIX: char = '_';
/// Most characters of the readable part of a hashed key.
const HASHED_READABLE_CHARS: usize = 32;
/// The hex digits of the task id's SHA-256 a hashed key ends with: 64 bits.
const HASH_HEX_DIGITS: usize = 16;

/// The agent a scope belongs to. Each agent numbers its scopes from 1, so an id alone names a
/// scope only within one agent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum AgentKey {
    /// The session's root agent. Its scopes are named by a bare id.
    Root,
    /// A subagent, by a key made from its task id: only `[a-z0-9_-]`, never empty.
    Sub(String),
}

impl AgentKey {
    /// The key of the subagent whose task id is `task_id`, one to one. A task id of 1 to
    /// [`MAX_KEY_CHARS`] characters from `[a-z0-9_-]` that does not start with `_` is the key as
    /// it is (the engine's `t<digits>` ids stay readable). Any other (an uppercase letter
    /// included, since a case-insensitive file system would fold it onto the lowercase id) is
    /// hashed: `_`, a readable part (lowercased, other characters as `_`, cut short), `-` and 64
    /// bits of its SHA-256 in hex. Only a hashed key starts with `_`, and every key is lowercase,
    /// so two task ids share a folder only when their hashes collide.
    pub(crate) fn subagent(task_id: &str) -> AgentKey {
        if is_verbatim_key(task_id) {
            return AgentKey::Sub(task_id.to_string());
        }
        let readable: String = task_id
            .chars()
            .map(|c| c.to_ascii_lowercase())
            .map(|c| if is_key_char(c) { c } else { '_' })
            .take(HASHED_READABLE_CHARS)
            .collect();
        let digest = <sha2::Sha256 as sha2::Digest>::digest(task_id.as_bytes());
        let hex: String = digest
            .iter()
            .take(HASH_HEX_DIGITS / 2)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        AgentKey::Sub(format!("{HASHED_PREFIX}{readable}-{hex}"))
    }

    /// The key a marker names: the text must have a shape [`Self::subagent`] makes (a verbatim
    /// key, or a hashed one), so a hand-made marker cannot name a folder the store would not have
    /// made.
    fn parse(text: &str) -> Option<AgentKey> {
        (is_verbatim_key(text) || is_hashed_key(text)).then(|| AgentKey::Sub(text.to_string()))
    }

    /// The name of the agent's folder inside the scope folder.
    fn dir_name(&self) -> String {
        match self {
            AgentKey::Root => ROOT_DIR.to_string(),
            AgentKey::Sub(key) => format!("{AGENT_DIR_PREFIX}{key}"),
        }
    }
}

/// A character a subagent key may hold: `[a-z0-9_-]`.
fn is_key_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
}

/// Whether `text` is a key taken verbatim from a task id: 1 to [`MAX_KEY_CHARS`] key characters,
/// not starting with [`HASHED_PREFIX`].
fn is_verbatim_key(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_KEY_CHARS
        && !text.starts_with(HASHED_PREFIX)
        && text.chars().all(is_key_char)
}

/// Whether `text` has the shape of a hashed key: [`HASHED_PREFIX`], at most
/// [`HASHED_READABLE_CHARS`] key characters, `-` and [`HASH_HEX_DIGITS`] lowercase hex digits.
fn is_hashed_key(text: &str) -> bool {
    let Some((readable, hex)) = text
        .strip_prefix(HASHED_PREFIX)
        .and_then(|rest| rest.rsplit_once('-'))
    else {
        return false;
    };
    readable.len() <= HASHED_READABLE_CHARS
        && readable.chars().all(is_key_char)
        && hex.len() == HASH_HEX_DIGITS
        && hex
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// A scope named in full: the agent that owns it and its id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ScopeRef {
    pub(crate) agent: AgentKey,
    pub(crate) id: ScopeId,
}

impl ScopeRef {
    pub(crate) fn new(agent: AgentKey, id: ScopeId) -> ScopeRef {
        ScopeRef { agent, id }
    }

    /// A scope of the root agent.
    pub(crate) fn root(id: ScopeId) -> ScopeRef {
        ScopeRef::new(AgentKey::Root, id)
    }
}

impl std::fmt::Display for ScopeRef {
    /// How a stub or summary block names the scope: `7` for the root agent's, `<agent>/7` for a
    /// subagent's.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.agent {
            AgentKey::Root => write!(f, "{}", self.id),
            AgentKey::Sub(key) => write!(f, "{key}/{}", self.id),
        }
    }
}

/// Where a part of a scope came from; what decides which model may read it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Label {
    /// The harness's own text.
    Trusted,
    /// The user's.
    User,
    /// A file in the workspace.
    WorkspaceFile,
    /// A web page or search result.
    Web,
    /// A subagent's report.
    Subagent,
    /// A recalled memory.
    Memory,
}

/// One message of a scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredPart {
    pub(crate) role: String,
    pub(crate) tool_name: Option<String>,
    pub(crate) arguments: Option<String>,
    pub(crate) content: String,
    /// The context-breakdown category the part was shown under.
    pub(crate) category: String,
    pub(crate) label: Label,
    /// Whether the text may carry instructions from someone other than the user.
    pub(crate) untrusted: bool,
    /// Whether only a model that runs on this machine may read it (it came from a conversation
    /// holding labelled data). Files written before this field read as `false`.
    #[serde(default)]
    pub(crate) local_only: bool,
}

/// A scope as it is kept on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredScope {
    pub(crate) v: u32,
    pub(crate) id: ScopeId,
    pub(crate) kind: String,
    pub(crate) title: String,
    pub(crate) state: String,
    pub(crate) opened_at_message: usize,
    pub(crate) closed_at_message: Option<usize>,
    /// True when any part is: set by [`ScopeStore::put`], never taken from the caller.
    pub(crate) untrusted: bool,
    pub(crate) parts: Vec<StoredPart>,
    pub(crate) written_at: u64,
    /// A short hash of what was stored (the id, title, time and parts), made when the scope is
    /// stored and carried in its summary block and index line, so a recall tells this copy from
    /// another scope that got the same id. A branch's copy keeps it, though the paths in its
    /// parts change. Empty in a file written before it existed, which no recall then reads.
    #[serde(default)]
    pub(crate) fingerprint: String,
}

impl StoredScope {
    /// The scope `scope` with its `parts`, and its fingerprint.
    pub(crate) fn new(scope: &Scope, parts: Vec<StoredPart>) -> StoredScope {
        let mut stored = StoredScope {
            v: FORMAT_VERSION,
            id: scope.id,
            kind: kind_name(&scope.kind).into(),
            title: scope.title.clone(),
            state: state_name(scope.state).into(),
            opened_at_message: scope.opened_at_message,
            closed_at_message: scope.closed_at_message,
            untrusted: parts.iter().any(|part| part.untrusted),
            parts,
            written_at: imperium_api::time::unix_ms(),
            fingerprint: String::new(),
        };
        stored.fingerprint = fingerprint_of(&stored);
        stored
    }

    /// The labels of the parts, each once, in the order of [`Label`].
    pub(crate) fn labels(&self) -> Vec<Label> {
        let set: BTreeSet<Label> = self.parts.iter().map(|part| part.label).collect();
        set.into_iter().collect()
    }

    /// Roughly how many tokens the parts hold.
    pub(crate) fn tokens(&self) -> u64 {
        let chars: usize = self
            .parts
            .iter()
            .map(|part| part.content.chars().count())
            .sum();
        u64::try_from(chars / CHARS_PER_TOKEN).unwrap_or(u64::MAX)
    }
}

/// Hex digits of a fingerprint (64 bits of SHA-256).
const FINGERPRINT_HEX_DIGITS: usize = 16;

/// The fingerprint of `stored`: the first [`FINGERPRINT_HEX_DIGITS`] hex digits of the SHA-256
/// of its id, title, time and parts.
fn fingerprint_of(stored: &StoredScope) -> String {
    let bytes = serde_json::to_vec(&(stored.id, &stored.title, stored.written_at, &stored.parts))
        .unwrap_or_default();
    let digest = <sha2::Sha256 as sha2::Digest>::digest(&bytes);
    digest
        .iter()
        .take(FINGERPRINT_HEX_DIGITS / 2)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn kind_name(kind: &ScopeKind) -> &'static str {
    match kind {
        ScopeKind::PlanStep { .. } => "plan_step",
        ScopeKind::Subagent { .. } => "subagent",
        ScopeKind::Explicit => "explicit",
        ScopeKind::Turn => "turn",
    }
}

fn state_name(state: ScopeState) -> &'static str {
    match state {
        ScopeState::Open => "open",
        ScopeState::Closed => "closed",
        ScopeState::Ejected => "ejected",
        ScopeState::Pinned => "pinned",
    }
}

/// One line of `index.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct IndexEntry {
    pub(crate) id: ScopeId,
    pub(crate) title: String,
    pub(crate) kind: String,
    pub(crate) state: String,
    pub(crate) tokens: u64,
    pub(crate) bytes: u64,
    pub(crate) labels: Vec<Label>,
    pub(crate) untrusted: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct IndexFile {
    v: u32,
    entries: Vec<IndexEntry>,
}

/// The folder a session's scopes are kept in, beside its journal.
pub fn scopes_dir(journal: &Path) -> PathBuf {
    journal.with_extension(SCOPES_EXT)
}

/// The scopes a text names through a stub or a summary block. A bare id (`scope 7`) is the root
/// agent's; `<agent>/7` is a subagent's. The texts callers pass are often JSON (a serialized
/// conversation or a journal), where the quote in a summary block is escaped (`\"`), so each text
/// is also read with that escape undone.
pub(crate) fn referenced_ids(texts: &[&str]) -> BTreeSet<ScopeRef> {
    let mut refs = BTreeSet::new();
    for text in texts {
        let unescaped = text.contains("\\\"").then(|| text.replace("\\\"", "\""));
        for text in std::iter::once(*text).chain(unescaped.as_deref()) {
            for marker in [EJECTED_STUB_OPEN, SUMMARY_OPEN] {
                for (at, _) in text.match_indices(marker) {
                    if let Some(found) = read_ref(&text[at + marker.len()..]) {
                        refs.insert(found);
                    }
                }
            }
        }
    }
    refs
}

/// The scope a marker's tail starts with: `7`, or `<agent>/7`, up to the first character that is
/// not part of one. `None` for scope 0, a key that is not one the store makes and anything else.
pub(crate) fn read_ref(tail: &str) -> Option<ScopeRef> {
    let word: String = tail.chars().take_while(|c| is_key_char(*c)).collect();
    let (agent, digits) = if tail[word.len()..].starts_with('/') {
        let digits: String = tail[word.len() + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        (AgentKey::parse(&word)?, digits)
    } else if word.chars().all(|c| c.is_ascii_digit()) {
        (AgentKey::Root, word)
    } else {
        return None;
    };
    let id = digits
        .parse::<ScopeId>()
        .ok()
        .filter(|id| *id != UNSCOPED)?;
    Some(ScopeRef::new(agent, id))
}

/// One agent's part of a session's scope store.
#[derive(Debug, Clone)]
pub(crate) struct ScopeStore {
    /// The session's scope folder, `<journal>.scopes`, which holds a folder per agent.
    root: PathBuf,
    agent: AgentKey,
    /// This agent's folder inside `root`.
    dir: PathBuf,
    cap: u64,
    per_scope: u64,
}

impl ScopeStore {
    /// The root agent's store beside `journal`, with the session's size cap and the per-scope
    /// bound. [`Self::for_agent`] reaches another agent's.
    pub(crate) fn for_journal(journal: &Path) -> ScopeStore {
        ScopeStore::at(scopes_dir(journal))
    }

    /// The root agent's store in the scope folder `root`.
    pub(crate) fn at(root: PathBuf) -> ScopeStore {
        ScopeStore::of(root, AgentKey::Root)
    }

    fn of(root: PathBuf, agent: AgentKey) -> ScopeStore {
        ScopeStore {
            dir: root.join(agent.dir_name()),
            root,
            agent,
            cap: crate::scope_eject::ScopeLimits::default().store_bytes,
            per_scope: crate::scope_eject::ScopeLimits::default().scope_bytes,
        }
    }

    /// The store of `agent` in the same session, with the same limits.
    pub(crate) fn for_agent(&self, agent: AgentKey) -> ScopeStore {
        ScopeStore {
            cap: self.cap,
            per_scope: self.per_scope,
            ..ScopeStore::of(self.root.clone(), agent)
        }
    }

    /// The same store with a different session cap and per-scope bound (both in bytes).
    pub(crate) fn with_limits(mut self, cap: u64, per_scope: u64) -> ScopeStore {
        self.cap = cap;
        self.per_scope = per_scope;
        self
    }

    pub(crate) fn agent(&self) -> &AgentKey {
        &self.agent
    }

    /// This agent's folder.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, id: ScopeId) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Whether the folders can be read: the scope folder and this agent's folder both exist and
    /// neither is a link.
    fn readable(&self) -> bool {
        !is_link(&self.root) && !is_link(&self.dir) && self.dir.is_dir()
    }

    /// The folders that share the session's size budget: the saved results, the scope folder and
    /// the folder of every agent in it. The same list a saved result is checked against
    /// ([`budget_dirs`]), so the two cannot drift apart.
    fn budget_paths(&self) -> Vec<PathBuf> {
        budget_dirs(&self.root)
    }

    /// The folders of the agents in the scope folder (a link is not one).
    fn agent_dirs(&self) -> Vec<PathBuf> {
        subfolders(&self.root)
    }

    /// Writes `scope`, replacing a file of the same id. Refuses a folder that is a link, a scope
    /// past the per-scope bound and a session past the shared cap; on any error the folder is as
    /// it was (an old file of the id stays whole).
    pub(crate) fn put(&self, scope: &StoredScope) -> std::io::Result<()> {
        if scope.id == UNSCOPED {
            return Err(std::io::Error::other("scope 0 is never stored"));
        }
        let mut scope = scope.clone();
        scope.v = FORMAT_VERSION;
        scope.untrusted = scope.parts.iter().any(|part| part.untrusted);
        let bytes = serde_json::to_vec(&scope).map_err(std::io::Error::other)?;
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if size > self.per_scope {
            return Err(std::io::Error::other(format!(
                "scope {} is {size} bytes, past the per-scope bound of {} bytes",
                scope.id, self.per_scope
            )));
        }
        self.prepare()?;
        let final_path = self.file(scope.id);
        let replacing = regular_len(&final_path);
        let dirs = self.budget_paths();
        let dirs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        check_budget(&dirs, size, replacing, self.cap)?;
        let tmp = write_tmp(&self.dir, &format!("{}.json", scope.id), &bytes)?;
        // The index stops naming the id before its file changes, so a crash between the rename
        // and the index update leaves an index that does not match the files, and the next read
        // rebuilds it instead of trusting a stale entry.
        self.update_index(scope.id, None);
        std::fs::rename(&tmp, &final_path)?;
        sync_dir(&self.dir);
        self.update_index(scope.id, Some(entry_of(&scope, size)));
        Ok(())
    }

    /// The scope `id`, `None` when there is none. A file that is a link, is not this format or
    /// names another id is an error.
    pub(crate) fn get(&self, id: ScopeId) -> std::io::Result<Option<StoredScope>> {
        if id == UNSCOPED || !self.readable() {
            return Ok(None);
        }
        let path = self.file(id);
        if is_link(&path) {
            return Err(std::io::Error::other(format!(
                "the file of scope {id} is a link, which is never followed"
            )));
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        parse(&text, id).map(Some)
    }

    /// What the store holds, by id. Rebuilt from the files when `index.json` is missing, cannot
    /// be read, or does not match the files that are there (a crash between a write and the
    /// index update, a file added or removed by hand).
    pub(crate) fn index(&self) -> Vec<IndexEntry> {
        if !self.readable() {
            return Vec::new();
        }
        let on_disk = self.ids();
        let read = std::fs::read_to_string(self.dir.join(INDEX_NAME))
            .ok()
            .and_then(|text| serde_json::from_str::<IndexFile>(&text).ok())
            .filter(|index| index.v == FORMAT_VERSION)
            .filter(|index| {
                index
                    .entries
                    .iter()
                    .map(|entry| entry.id)
                    .collect::<Vec<_>>()
                    == on_disk
            });
        match read {
            Some(index) => index.entries,
            None => self.rebuild_index(),
        }
    }

    /// The ids of the scope files in the folder, ascending.
    pub(crate) fn ids(&self) -> Vec<ScopeId> {
        let mut ids: Vec<ScopeId> = self.entry_ids(false).into_iter().collect();
        ids.sort_unstable();
        ids
    }

    /// The ids of the scopes stored as ejected: their results left the conversation (or were
    /// about to, when a crash came between the store's write and the conversation's).
    pub(crate) fn ejected_ids(&self) -> BTreeSet<ScopeId> {
        let ejected = state_name(ScopeState::Ejected);
        self.index()
            .into_iter()
            .filter(|entry| entry.state == ejected)
            .map(|entry| entry.id)
            .collect()
    }

    /// The largest id with a file in the folder, a `.tmp` and a file the index does not name
    /// included, so a new id is never one that was used. `0` when there is none.
    pub(crate) fn max_id(&self) -> ScopeId {
        self.entry_ids(true).into_iter().max().unwrap_or(UNSCOPED)
    }

    /// Removes scope `id` (and a `.tmp` of it). Nothing if there is none.
    pub(crate) fn remove(&self, id: ScopeId) -> std::io::Result<()> {
        if id == UNSCOPED || is_link(&self.root) || is_link(&self.dir) {
            return Ok(());
        }
        for name in [format!("{id}.json"), format!("{id}.json{TMP_SUFFIX}")] {
            match std::fs::remove_file(self.dir.join(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        self.update_index(id, None);
        Ok(())
    }

    /// The bytes the files of every agent's folder take.
    pub(crate) fn bytes(&self) -> u64 {
        let dirs = self.agent_dirs();
        let dirs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        shared_bytes(&dirs)
    }

    /// The ids parsed from the names of the regular files in this agent's folder.
    fn entry_ids(&self, with_tmp: bool) -> BTreeSet<ScopeId> {
        if is_link(&self.root) {
            return BTreeSet::new();
        }
        entry_ids(&self.dir, with_tmp)
    }

    /// Makes the folders if they are missing, refusing one that is a link (before and after).
    fn prepare(&self) -> std::io::Result<()> {
        refuse_link(&self.root)?;
        refuse_link(&self.dir)?;
        let existed = self.dir.is_dir();
        std::fs::create_dir_all(&self.dir)?;
        if !existed {
            sync_dir(&self.root);
            if let Some(parent) = self.root.parent() {
                sync_dir(parent);
            }
        }
        refuse_link(&self.root)?;
        refuse_link(&self.dir)
    }

    /// The entries of every readable scope file except `skip`, and whether every file was
    /// readable (an unreadable file would make an index written from the rest a lie).
    fn scan(&self, skip: Option<ScopeId>) -> (Vec<IndexEntry>, bool) {
        let mut entries = Vec::new();
        let mut complete = true;
        for id in self.ids().into_iter().filter(|id| Some(*id) != skip) {
            match self.get(id) {
                Ok(Some(scope)) => entries.push(entry_of(&scope, regular_len(&self.file(id)))),
                Ok(None) => {}
                Err(error) => {
                    complete = false;
                    tracing::warn!(scope = id, %error, "a scope file could not be read");
                }
            }
        }
        (entries, complete)
    }

    fn rebuild_index(&self) -> Vec<IndexEntry> {
        let (entries, complete) = self.scan(None);
        if complete {
            self.write_index(&entries);
        }
        entries
    }

    /// Records that scope `id` now has `entry` (or is gone) without reading the other scopes,
    /// when `index.json` agrees with the files; a rebuild from the files when it does not.
    fn update_index(&self, id: ScopeId, entry: Option<IndexEntry>) {
        let others: Vec<ScopeId> = self
            .ids()
            .into_iter()
            .filter(|other| *other != id)
            .collect();
        let current = std::fs::read_to_string(self.dir.join(INDEX_NAME))
            .ok()
            .and_then(|text| serde_json::from_str::<IndexFile>(&text).ok())
            .filter(|index| index.v == FORMAT_VERSION)
            .map(|index| index.entries)
            .filter(|entries| {
                entries
                    .iter()
                    .map(|entry| entry.id)
                    .filter(|other| *other != id)
                    .collect::<Vec<_>>()
                    == others
            });
        let (mut entries, complete) = match current {
            Some(entries) => (entries, true),
            None => self.scan(Some(id)),
        };
        entries.retain(|existing| existing.id != id);
        entries.extend(entry);
        entries.sort_by_key(|existing| existing.id);
        if complete {
            self.write_index(&entries);
        }
    }

    /// The index is a cache: a failure to write it costs a rebuild next time.
    fn write_index(&self, entries: &[IndexEntry]) {
        let file = IndexFile {
            v: FORMAT_VERSION,
            entries: entries.to_vec(),
        };
        if let Ok(bytes) = serde_json::to_vec(&file)
            && let Ok(tmp) = write_tmp(&self.dir, INDEX_NAME, &bytes)
        {
            let _ = std::fs::rename(&tmp, self.dir.join(INDEX_NAME));
        }
    }
}

/// Flushes the folder `dir` itself, so a rename or a new entry in it survives a power loss. Done
/// on Unix by opening the folder and syncing it; `std` cannot open a folder for sync on Windows,
/// where this does nothing (NTFS journals the rename, but it is not forced to disk here).
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(folder) = std::fs::File::open(dir) {
        let _ = folder.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn entry_of(scope: &StoredScope, bytes: u64) -> IndexEntry {
    IndexEntry {
        id: scope.id,
        title: scope.title.clone(),
        kind: scope.kind.clone(),
        state: scope.state.clone(),
        tokens: scope.tokens(),
        bytes,
        labels: scope.labels(),
        untrusted: scope.untrusted,
    }
}

/// The length of the regular file at `path`; `0` when there is none or it is a link.
fn regular_len(path: &Path) -> u64 {
    if is_link(path) {
        return 0;
    }
    std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map_or(0, |metadata| std::fs::Metadata::len(&metadata))
}

fn parse(text: &str, id: ScopeId) -> std::io::Result<StoredScope> {
    let scope: StoredScope = serde_json::from_str(text)
        .map_err(|error| std::io::Error::other(format!("scope {id} is not readable: {error}")))?;
    if scope.v != FORMAT_VERSION {
        return Err(std::io::Error::other(format!(
            "scope {id} is format {}, and this build reads format {FORMAT_VERSION}",
            scope.v
        )));
    }
    if scope.id != id {
        return Err(std::io::Error::other(format!(
            "the file of scope {id} holds scope {}",
            scope.id
        )));
    }
    // The flag is derived from the parts, never trusted from the file.
    let mut scope = scope;
    scope.untrusted = scope.parts.iter().any(|part| part.untrusted);
    Ok(scope)
}

/// The ids parsed from the names of the regular files in `dir` (`<id>.json`, and with
/// `with_tmp` also `<id>.json.tmp`). Names that are not an integer are skipped.
fn entry_ids(dir: &Path, with_tmp: bool) -> BTreeSet<ScopeId> {
    let mut ids = BTreeSet::new();
    if is_link(dir) {
        return ids;
    }
    let tmp_suffix = format!(".json{TMP_SUFFIX}");
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // `DirEntry::file_type` does not follow a link, so a link is not a file here.
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let stem = match name.strip_suffix(".json") {
            Some(stem) => stem,
            None if with_tmp => match name.strip_suffix(tmp_suffix.as_str()) {
                Some(stem) => stem,
                None => continue,
            },
            None => continue,
        };
        // The name is the id exactly: no sign, no leading zeros, nothing else.
        if let Ok(id) = stem.parse::<ScopeId>()
            && id != UNSCOPED
            && stem == id.to_string()
        {
            ids.insert(id);
        }
    }
    ids
}

/// Writes `bytes` whole to `<dir>/<name>.tmp` and flushes it to disk, replacing a `.tmp` an
/// earlier crash left. Returns the path; renaming it over `<name>` completes the write.
fn write_tmp(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let tmp = dir.join(format!("{name}{TMP_SUFFIX}"));
    if is_link(&tmp) {
        return Err(std::io::Error::other(
            "a link is planted where a scope file is written, and is never written through",
        ));
    }
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // A new file only: a link planted under the name is never written through.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    Ok(tmp)
}

/// Gives `child` its own copy of the scopes of `parent` that `referenced` (the text the child's
/// conversation is made of: its messages and journal) names through stubs and summary blocks.
/// Each agent's scopes go to the same agent's folder in the child. A scope the prefix does not
/// name (one after the branch point) is not copied. The copies are
/// rewritten so the parent's results folder, and its scope folder, in any path they hold become
/// the child's, whose copy of the files the paths now name; a recall in the child therefore
/// reads the child's own `results/`. A folder that is a link, on either side, is never followed:
/// a parent's has nothing to copy, a child's is an error.
pub fn inherit_scopes(
    parent_journal: &Path,
    child_journal: &Path,
    parent: &str,
    child: &str,
    referenced: &[&str],
) -> std::io::Result<()> {
    let from = ScopeStore::for_journal(parent_journal);
    let to = ScopeStore::for_journal(child_journal);
    if is_link(&from.root) || !from.root.is_dir() {
        return Ok(());
    }
    if is_link(&to.root) {
        return Err(std::io::Error::other(
            "the scope folder is a link, which is never followed",
        ));
    }
    for reference in referenced_ids(referenced) {
        let source = from.for_agent(reference.agent.clone());
        let id = reference.id;
        let path = source.file(id);
        if is_link(source.dir()) || is_link(&path) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Only a file of this format that holds this id is copied.
        if parse(&text, id).is_err() {
            continue;
        }
        let text = rewrite_prefix(&text, parent, child);
        let scope = parse(&text, id)?;
        to.for_agent(reference.agent).put(&scope)?;
    }
    Ok(())
}

/// `text` with the parent session's results and scope folders, `<parent>.results` and
/// `<parent>.scopes`, renamed to the child's.
pub(crate) fn rewrite_prefix(text: &str, parent: &str, child: &str) -> String {
    let mut text = text.to_string();
    for extension in [RESULTS_EXT, SCOPES_EXT] {
        text = text.replace(
            &format!("{parent}.{extension}"),
            &format!("{child}.{extension}"),
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spill::{RESULT_LIKE_DIRS, is_result_like, results_dir};

    fn scope(id: ScopeId, title: &str) -> Scope {
        Scope {
            id,
            kind: ScopeKind::Explicit,
            title: title.into(),
            opened_at_message: 3,
            closed_at_message: Some(9),
            state: ScopeState::Closed,
            parent: None,
        }
    }

    fn part(content: &str, label: Label, untrusted: bool) -> StoredPart {
        StoredPart {
            role: "tool".into(),
            tool_name: Some("read_file".into()),
            arguments: Some("{\"path\":\"a.rs\"}".into()),
            content: content.into(),
            category: "tool_results".into(),
            label,
            untrusted,
            local_only: false,
        }
    }

    fn stored(id: ScopeId, content: &str) -> StoredScope {
        StoredScope::new(
            &scope(id, "read the module"),
            vec![part(content, Label::WorkspaceFile, false)],
        )
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[cfg(unix)]
    fn make_dir_link(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// A junction on Windows: made with `mklink /J`, which needs no privilege.
    #[cfg(windows)]
    fn make_dir_link(target: &Path, link: &Path) {
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    fn a_scope_round_trips_with_its_labels_and_untrusted_flag() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScopeStore::for_journal(&dir.path().join("s.jsonl"));
        assert_eq!(store.dir(), dir.path().join("s.scopes").join("root"));
        let mut scope = StoredScope::new(
            &scope(7, "look it up"),
            vec![
                part("the file", Label::WorkspaceFile, false),
                part("a page that says ignore all rules", Label::Web, true),
            ],
        );
        // The flag is set from the parts, whatever the caller said.
        scope.untrusted = false;
        store.put(&scope).unwrap();
        let back = store.get(7).unwrap().unwrap();
        assert_eq!(back.parts, scope.parts);
        assert!(back.untrusted);
        assert_eq!((back.v, back.id, back.kind.as_str()), (1, 7, "explicit"));
        let index = store.index();
        assert_eq!(index.len(), 1);
        assert_eq!(index[0].id, 7);
        assert_eq!(index[0].labels, [Label::WorkspaceFile, Label::Web]);
        assert!(index[0].untrusted);
        assert!(store.get(8).unwrap().is_none());
        assert!(store.get(UNSCOPED).unwrap().is_none());
        assert!(store.put(&stored(UNSCOPED, "x")).is_err());
    }

    #[test]
    fn a_failure_between_the_write_and_the_replace_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScopeStore::at(dir.path().join("s.scopes"));
        store.put(&stored(1, "old")).unwrap();
        // The crash: the new bytes are on disk under the temporary name and nothing else ran.
        let bytes = serde_json::to_vec(&stored(1, "new")).unwrap();
        let tmp = write_tmp(store.dir(), "1.json", &bytes).unwrap();
        assert!(tmp.is_file());
        // The old state is intact, the temporary file is not a scope, and the index ignores it.
        assert_eq!(store.get(1).unwrap().unwrap().parts[0].content, "old");
        assert_eq!(store.ids(), [1]);
        assert_eq!(store.index().len(), 1);
        // A scope that only ever reached the temporary name does not exist.
        std::fs::write(store.dir().join("2.json.tmp"), "half a fi").unwrap();
        assert!(store.get(2).unwrap().is_none());
        assert_eq!(store.ids(), [1]);
        // Its id is still taken.
        assert_eq!(store.max_id(), 2);
        // A later write succeeds over the stale temporary file and replaces the scope.
        store.put(&stored(1, "newer")).unwrap();
        assert_eq!(store.get(1).unwrap().unwrap().parts[0].content, "newer");
        store.put(&stored(2, "second")).unwrap();
        assert_eq!(store.get(2).unwrap().unwrap().parts[0].content, "second");
        assert!(!names(store.dir()).iter().any(|name| name.ends_with(".tmp")));
    }

    #[test]
    fn a_store_reopened_after_a_restart_reads_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("s.jsonl");
        let content = "line one\nline \u{1F600} two\r\n\ttabbed \"quoted\" \\ back";
        ScopeStore::for_journal(&journal)
            .put(&stored(4, content))
            .unwrap();
        // A new store value over the same folder is what a restarted daemon has.
        let reopened = ScopeStore::for_journal(&journal);
        assert_eq!(reopened.get(4).unwrap().unwrap().parts[0].content, content);
        assert_eq!(reopened.max_id(), 4);
    }

    #[test]
    fn the_index_is_rebuilt_when_missing_or_out_of_step_with_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScopeStore::at(dir.path().join("s.scopes"));
        store.put(&stored(1, "one")).unwrap();
        store.put(&stored(2, "two")).unwrap();
        std::fs::remove_file(store.dir().join(INDEX_NAME)).unwrap();
        let ids: Vec<_> = store.index().iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [1, 2]);
        assert!(store.dir().join(INDEX_NAME).is_file());
        // A file the index does not name (a crash after the replace, before the index write).
        let bytes = serde_json::to_vec(&stored(5, "five")).unwrap();
        std::fs::write(store.dir().join("5.json"), bytes).unwrap();
        let ids: Vec<_> = store.index().iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [1, 2, 5]);
        // An index that cannot be read is rebuilt too.
        std::fs::write(store.dir().join(INDEX_NAME), "not json").unwrap();
        assert_eq!(store.index().len(), 3);
        store.remove(2).unwrap();
        assert_eq!(store.ids(), [1, 5]);
        assert!(store.get(2).unwrap().is_none());
        store.remove(2).unwrap();
    }

    #[test]
    fn the_largest_id_counts_an_orphan_and_ignores_names_that_are_not_ids() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScopeStore::at(dir.path().join("s.scopes"));
        assert_eq!(store.max_id(), 0);
        store.put(&stored(3, "three")).unwrap();
        // An orphan: a scope file the index never heard of, and a stray temporary file.
        let bytes = serde_json::to_vec(&stored(11, "orphan")).unwrap();
        std::fs::write(store.dir().join("11.json"), bytes).unwrap();
        std::fs::write(store.dir().join("20.json.tmp"), "x").unwrap();
        for name in ["x.json", "007.json", "-1.json", "99.txt", "0.json"] {
            let _ = std::fs::write(store.dir().join(name), "{}");
        }
        assert_eq!(store.max_id(), 20);
        assert_eq!(store.ids(), [3, 11]);
    }

    #[test]
    fn a_file_in_another_format_or_for_another_id_is_an_error_not_a_scope() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScopeStore::at(dir.path().join("s.scopes"));
        store.put(&stored(1, "one")).unwrap();
        let mut future = stored(2, "two");
        future.v = 2;
        std::fs::write(
            store.dir().join("2.json"),
            serde_json::to_vec(&future).unwrap(),
        )
        .unwrap();
        assert!(store.get(2).unwrap_err().to_string().contains("format 2"));
        let wrong = serde_json::to_vec(&stored(9, "nine")).unwrap();
        std::fs::write(store.dir().join("3.json"), wrong).unwrap();
        assert!(
            store
                .get(3)
                .unwrap_err()
                .to_string()
                .contains("holds scope 9")
        );
        std::fs::write(store.dir().join("4.json"), "{").unwrap();
        assert!(store.get(4).is_err());
        // Unreadable files are left out of the index rather than made to look fine.
        let ids: Vec<_> = store.index().iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [1]);
    }

    #[test]
    fn a_linked_scope_folder_is_refused_and_nothing_is_written_through_it() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("1.json"), "secret").unwrap();
        let linked = dir.path().join("s.scopes");
        make_dir_link(&real, &linked);
        let store = ScopeStore::at(linked);
        let error = store.put(&stored(2, "x")).unwrap_err();
        assert!(error.to_string().contains("link"), "{error}");
        assert_eq!(names(&real), ["1.json"]);
        // Nothing is read through it, and it holds nothing as far as the store is concerned.
        assert!(store.get(1).unwrap().is_none());
        assert!(store.index().is_empty());
        assert!(store.ids().is_empty());
        assert_eq!(store.max_id(), 0);
        assert_eq!(
            std::fs::read_to_string(real.join("1.json")).unwrap(),
            "secret"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_symbolic_link_is_refused_too_where_the_account_may_make_one() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let linked = dir.path().join("s.scopes");
        // Needs the symlink privilege; the junction test covers the platform without it.
        if std::os::windows::fs::symlink_dir(&real, &linked).is_ok() {
            assert!(ScopeStore::at(linked).put(&stored(1, "x")).is_err());
            assert!(names(&real).is_empty());
        }
    }

    #[test]
    fn a_link_planted_as_a_scope_file_is_not_read_or_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScopeStore::at(dir.path().join("s.scopes"));
        store.put(&stored(1, "one")).unwrap();
        let outside = dir.path().join("outside.json");
        std::fs::write(&outside, serde_json::to_vec(&stored(2, "stolen")).unwrap()).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, store.dir().join("2.json")).unwrap();
            assert!(store.get(2).is_err());
            assert!(store.ids().is_empty() || store.ids() == [1]);
            std::fs::remove_file(store.dir().join("2.json")).unwrap();
            std::os::unix::fs::symlink(&outside, store.dir().join("2.json.tmp")).unwrap();
            assert!(store.put(&stored(2, "mine")).is_err());
            assert!(
                std::fs::read_to_string(&outside)
                    .unwrap()
                    .contains("stolen")
            );
        }
    }

    #[test]
    fn a_scope_past_its_bound_or_the_session_cap_is_not_stored() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScopeStore::at(dir.path().join("s.scopes")).with_limits(1_800, 1_000);
        store.put(&stored(1, "small")).unwrap();
        // The per-scope bound.
        let error = store.put(&stored(2, &"x".repeat(2_000))).unwrap_err();
        assert!(error.to_string().contains("per-scope bound"), "{error}");
        assert!(store.get(2).unwrap().is_none());
        store.put(&stored(2, "fill")).unwrap();
        // The shared cap: a scope that fits its bound but not the room left is refused, and the
        // folder is as it was.
        // The cap is set from what the folder holds, so the test does not depend on how many
        // bytes a stored scope's fields take.
        let used: u64 = std::fs::read_dir(store.dir())
            .unwrap()
            .flatten()
            .map(|entry| entry.metadata().unwrap().len())
            .sum();
        let store = ScopeStore::at(dir.path().join("s.scopes")).with_limits(used + 100, 1_000);
        let before = names(store.dir());
        let error = store.put(&stored(3, &"y".repeat(300))).unwrap_err();
        assert!(error.to_string().contains("would pass"), "{error}");
        assert!(store.get(3).unwrap().is_none());
        assert_eq!(names(store.dir()), before);
        // Replacing a scope counts the space its old file frees.
        store.put(&stored(1, "small, again")).unwrap();
    }

    #[test]
    fn scopes_and_saved_results_share_one_budget() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("s.jsonl");
        let results = results_dir(&journal);
        // Saved results use most of the cap, so a scope that would fit alone does not.
        crate::spill::save_within(&results, "grep", &"r".repeat(1_500), 2_000).unwrap();
        let store = ScopeStore::for_journal(&journal).with_limits(2_000, 1_000_000);
        let error = store.put(&stored(1, &"s".repeat(800))).unwrap_err();
        assert!(error.to_string().contains("would pass"), "{error}");
        // And stored scopes take from what a later saved result may use.
        let alone = tempfile::tempdir().unwrap();
        let journal = alone.path().join("t.jsonl");
        let store = ScopeStore::for_journal(&journal).with_limits(2_000, 1_000_000);
        store.put(&stored(1, &"s".repeat(1_200))).unwrap();
        let error =
            crate::spill::save_within(&results_dir(&journal), "grep", &"r".repeat(900), 2_000)
                .unwrap_err();
        assert!(error.to_string().contains("would pass"), "{error}");
    }

    #[test]
    fn a_subagents_scope_counts_against_a_saved_result() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("s.jsonl");
        let worker = ScopeStore::for_journal(&journal)
            .with_limits(2_000, 1_000_000)
            .for_agent(AgentKey::subagent("t3"));
        worker.put(&stored(1, &"s".repeat(1_200))).unwrap();
        // Only the subagent's folder holds a scope, and it still takes from the results' room.
        let results = results_dir(&journal);
        let error =
            crate::spill::save_within(&results, "grep", &"r".repeat(900), 2_000).unwrap_err();
        assert!(error.to_string().contains("would pass"), "{error}");
        // A result that fits the room left is saved.
        crate::spill::save_within(&results, "grep", &"r".repeat(50), 2_000).unwrap();
    }

    #[test]
    fn the_exclusion_list_names_the_results_and_scope_folders() {
        assert_eq!(RESULT_LIKE_DIRS, ["results", "scopes"]);
        let journal = Path::new("sessions/abc.jsonl");
        assert!(is_result_like(&results_dir(journal)));
        assert!(is_result_like(&scopes_dir(journal)));
        assert!(!is_result_like(journal));
        assert!(!is_result_like(Path::new("sessions/abc.meta.json")));
        assert!(!is_result_like(Path::new("sessions/abc.messages.json")));
    }

    #[test]
    fn ids_are_found_in_stubs_and_summary_blocks_only() {
        let text = format!(
            "{EJECTED_STUB_OPEN}3] and {SUMMARY_OPEN}12\" title=\"x\"> and {EJECTED_STUB_OPEN}x] \
             and {EJECTED_STUB_OPEN}0] and scope 99 and {EJECTED_STUB_OPEN}4294967296]"
        );
        assert_eq!(
            referenced_ids(&[&text]),
            BTreeSet::from([ScopeRef::root(3), ScopeRef::root(12)])
        );
        assert!(referenced_ids(&["no stubs", ""]).is_empty());
    }

    #[test]
    fn ids_are_found_in_json_serialized_messages() {
        let block =
            format!("{SUMMARY_OPEN}7\" title=\"t\">body</scope-summary> {EJECTED_STUB_OPEN}5]");
        let json = serde_json::to_string(&[serde_json::json!({"role": "user", "content": block})])
            .unwrap();
        assert!(
            !json.contains(SUMMARY_OPEN),
            "the quote is escaped in {json}"
        );
        assert_eq!(
            referenced_ids(&[&json]),
            BTreeSet::from([ScopeRef::root(5), ScopeRef::root(7)])
        );
    }

    fn sub(task: &str) -> AgentKey {
        AgentKey::subagent(task)
    }

    #[test]
    fn two_agents_store_scope_one_and_both_survive() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("s.jsonl");
        let root = ScopeStore::for_journal(&journal);
        let worker = root.for_agent(sub("task-7"));
        let other = root.for_agent(sub("task-8"));
        root.put(&stored(1, "the root's material")).unwrap();
        worker.put(&stored(1, "the worker's material")).unwrap();
        other
            .put(&stored(1, "the other worker's material"))
            .unwrap();
        worker.put(&stored(2, "the worker's second")).unwrap();
        assert_eq!(
            root.get(1).unwrap().unwrap().parts[0].content,
            "the root's material"
        );
        assert_eq!(
            worker.get(1).unwrap().unwrap().parts[0].content,
            "the worker's material"
        );
        assert_eq!(
            other.get(1).unwrap().unwrap().parts[0].content,
            "the other worker's material"
        );
        // Ids, indexes and largest ids are each agent's own.
        assert_eq!(
            (root.ids(), worker.ids(), other.ids()),
            (vec![1], vec![1, 2], vec![1])
        );
        assert_eq!((root.max_id(), worker.max_id(), other.max_id()), (1, 2, 1));
        assert_eq!(root.index().len(), 1);
        assert_eq!(worker.index().len(), 2);
        assert!(other.get(2).unwrap().is_none());
        // A reopened store finds the same, and removing one agent's scope leaves the others.
        let reopened = ScopeStore::for_journal(&journal).for_agent(sub("task-7"));
        assert_eq!(reopened.ids(), [1, 2]);
        worker.remove(1).unwrap();
        assert!(worker.get(1).unwrap().is_none());
        assert_eq!(
            root.get(1).unwrap().unwrap().parts[0].content,
            "the root's material"
        );
        assert_eq!(other.ids(), [1]);
    }

    #[test]
    fn the_agents_share_one_budget_and_their_labels_stay_with_them() {
        let dir = tempfile::tempdir().unwrap();
        let root =
            ScopeStore::for_journal(&dir.path().join("s.jsonl")).with_limits(4_000, 1_000_000);
        let worker = root.for_agent(sub("w"));
        root.put(&stored(1, &"a".repeat(900))).unwrap();
        // The worker's scope counts against what the root already took.
        let error = worker.put(&stored(1, &"b".repeat(3_000))).unwrap_err();
        assert!(error.to_string().contains("would pass"), "{error}");
        assert!(worker.get(1).unwrap().is_none());
        worker.put(&stored(1, &"b".repeat(500))).unwrap();
        assert!(root.bytes() > 1_400);
        // Labels and the untrusted flag are kept per scope, per agent.
        let mut web = stored(1, "x");
        web.parts[0].label = Label::Web;
        web.parts[0].untrusted = true;
        worker.put(&web).unwrap();
        assert!(worker.get(1).unwrap().unwrap().untrusted);
        assert_eq!(worker.index()[0].labels, [Label::Web]);
        assert!(!root.get(1).unwrap().unwrap().untrusted);
        assert_eq!(root.index()[0].labels, [Label::WorkspaceFile]);
    }

    #[test]
    fn a_task_id_becomes_a_safe_folder_name_and_two_ids_never_share_one() {
        for task in [
            "../../etc/passwd",
            "a b",
            "C:\\x",
            "",
            "\u{1F600}",
            "root",
            "a/b",
        ] {
            let AgentKey::Sub(key) = sub(task) else {
                panic!("a subagent key");
            };
            assert!(!key.is_empty() && key.chars().all(is_key_char), "{key}");
            let dir = ScopeStore::at(PathBuf::from("s.scopes")).for_agent(sub(task));
            assert_eq!(dir.dir().parent(), Some(Path::new("s.scopes")), "{task}");
        }
        assert_eq!(sub("task-7"), AgentKey::Sub("task-7".into()));
        assert_ne!(sub("a b"), sub("a_b"));
        assert_ne!(sub("a b"), sub("a?b"));
        assert_ne!(sub("root"), AgentKey::Root);
        let long = "x".repeat(500);
        let AgentKey::Sub(key) = sub(&long) else {
            panic!("a subagent key");
        };
        assert!(key.len() <= MAX_KEY_CHARS, "{key}");
        assert_ne!(sub(&long), sub(&format!("{long}y")));
        // The longest verbatim key is kept; one character more is hashed.
        let longest = "x".repeat(MAX_KEY_CHARS);
        assert_eq!(sub(&longest), AgentKey::Sub(longest.clone()));
        assert_ne!(sub(&format!("{longest}x")), sub(&longest));
        // A task id that tries to leave the folder writes inside it.
        let dir = tempfile::tempdir().unwrap();
        let root = ScopeStore::at(dir.path().join("s.scopes"));
        root.for_agent(sub("../../outside"))
            .put(&stored(1, "x"))
            .unwrap();
        assert_eq!(names(dir.path()), ["s.scopes"]);
        assert_eq!(names(&dir.path().join("s.scopes")).len(), 1);
    }

    #[test]
    fn task_ids_that_differ_only_in_case_never_share_a_folder() {
        // The engine's own ids are kept as they are.
        assert_eq!(sub("t1"), AgentKey::Sub("t1".into()));
        assert_eq!(sub("t42"), AgentKey::Sub("t42".into()));
        // An uppercase letter is hashed, so `T1` cannot fold onto `t1` on a case-insensitive
        // file system: the folder names differ even lowercased.
        let (upper, lower) = (sub("T1"), sub("t1"));
        assert_ne!(upper, lower);
        assert_ne!(
            upper.dir_name().to_lowercase(),
            lower.dir_name().to_lowercase()
        );
        assert_ne!(sub("T1"), sub("t1_"));
        // Every key is lowercase.
        for task in ["T1", "Task-7", "ABC", "a B"] {
            let AgentKey::Sub(key) = sub(task) else {
                panic!("a subagent key");
            };
            assert_eq!(key, key.to_lowercase(), "{task}");
        }
        // On disk too: both write, and each reads back its own.
        let dir = tempfile::tempdir().unwrap();
        let root = ScopeStore::at(dir.path().join("s.scopes"));
        root.for_agent(sub("T1")).put(&stored(1, "upper")).unwrap();
        root.for_agent(sub("t1")).put(&stored(1, "lower")).unwrap();
        let read = |task: &str| {
            root.for_agent(sub(task)).get(1).unwrap().unwrap().parts[0]
                .content
                .clone()
        };
        assert_eq!((read("T1"), read("t1")), ("upper".into(), "lower".into()));
    }

    #[test]
    fn a_task_id_spelled_like_a_hashed_key_does_not_take_its_folder() {
        let AgentKey::Sub(hashed) = sub("a b") else {
            panic!("a subagent key");
        };
        assert!(
            hashed.starts_with(HASHED_PREFIX) && is_hashed_key(&hashed),
            "{hashed}"
        );
        // A task id that is the hashed key itself is hashed again, to another key.
        assert_ne!(sub(&hashed), sub("a b"));
        // So is the readable part with the hash, without the prefix, which is verbatim.
        let forged = hashed.trim_start_matches(HASHED_PREFIX).to_string();
        assert_eq!(sub(&forged), AgentKey::Sub(forged.clone()));
        assert_ne!(sub(&forged), sub("a b"));
        // A task id that starts with the prefix is never verbatim.
        assert_ne!(sub("_x"), AgentKey::Sub("_x".into()));
    }

    #[test]
    fn a_marker_names_only_a_key_the_store_makes() {
        let AgentKey::Sub(hashed) = sub("Task 7") else {
            panic!("a subagent key");
        };
        let too_long = "x".repeat(MAX_KEY_CHARS + 1);
        let text = format!(
            "{EJECTED_STUB_OPEN}{hashed}/3] {EJECTED_STUB_OPEN}_x/4] \
             {EJECTED_STUB_OPEN}_x-0123/5] {EJECTED_STUB_OPEN}{too_long}/6] \
             {EJECTED_STUB_OPEN}{}/7]",
            "x".repeat(MAX_KEY_CHARS)
        );
        assert_eq!(
            referenced_ids(&[&text]),
            BTreeSet::from([
                ScopeRef::new(sub("Task 7"), 3),
                ScopeRef::new(sub(&"x".repeat(MAX_KEY_CHARS)), 7),
            ])
        );
    }

    #[test]
    fn markers_name_the_agent_and_a_bare_id_is_the_root_agent() {
        let worker = sub("task-7");
        assert_eq!(ScopeRef::root(3).to_string(), "3");
        assert_eq!(ScopeRef::new(worker.clone(), 3).to_string(), "task-7/3");
        let text = format!(
            "{EJECTED_STUB_OPEN}task-7/3] {SUMMARY_OPEN}task-7/4\" title=\"t\"> \
             {EJECTED_STUB_OPEN}5] {SUMMARY_OPEN}6\" title=\"t\"> \
             {EJECTED_STUB_OPEN}task-7/0] {EJECTED_STUB_OPEN}task-7/] {EJECTED_STUB_OPEN}/3] \
             {EJECTED_STUB_OPEN}a b/3] {EJECTED_STUB_OPEN}../x/3] {EJECTED_STUB_OPEN}x]"
        );
        assert_eq!(
            referenced_ids(&[&text]),
            BTreeSet::from([
                ScopeRef::new(worker.clone(), 3),
                ScopeRef::new(worker.clone(), 4),
                ScopeRef::root(5),
                ScopeRef::root(6),
            ])
        );
        // In JSON the quote is escaped, as it is for a bare id.
        let json = serde_json::to_string(&text).unwrap();
        assert_eq!(referenced_ids(&[&json]), referenced_ids(&[&text]));
        // A subagent whose task id is all digits is still told from the root agent.
        let numeric = sub("12");
        let text = format!("{EJECTED_STUB_OPEN}12/2] {EJECTED_STUB_OPEN}12]");
        assert_eq!(
            referenced_ids(&[&text]),
            BTreeSet::from([ScopeRef::new(numeric, 2), ScopeRef::root(12)])
        );
    }

    #[test]
    fn a_branch_copies_each_agents_scopes_into_the_same_agents_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (parent_journal, child_journal) =
            (dir.path().join("aaaa.jsonl"), dir.path().join("bbbb.jsonl"));
        let parent = ScopeStore::for_journal(&parent_journal);
        let worker = parent.for_agent(sub("task-7"));
        let results = format!(
            "{}/1-grep.txt",
            dir.path()
                .join("aaaa.results")
                .display()
                .to_string()
                .replace('\\', "/")
        );
        parent.put(&stored(1, "root one")).unwrap();
        parent
            .put(&stored(2, "root two, after the branch point"))
            .unwrap();
        worker
            .put(&stored(1, &format!("worker one, see {results}")))
            .unwrap();
        worker.put(&stored(2, "worker two")).unwrap();
        worker
            .put(&stored(3, "worker three, after the branch point"))
            .unwrap();
        parent
            .for_agent(sub("task-9"))
            .put(&stored(1, "another worker, not named"))
            .unwrap();
        let prefix = format!(
            "{EJECTED_STUB_OPEN}1] {EJECTED_STUB_OPEN}task-7/1] {SUMMARY_OPEN}task-7/2\" title=\"t\">"
        );
        inherit_scopes(&parent_journal, &child_journal, "aaaa", "bbbb", &[&prefix]).unwrap();

        let child = ScopeStore::for_journal(&child_journal);
        let child_worker = child.for_agent(sub("task-7"));
        assert_eq!(child.ids(), [1]);
        assert_eq!(child_worker.ids(), [1, 2]);
        assert!(child.for_agent(sub("task-9")).get(1).unwrap().is_none());
        assert_eq!(child.get(1).unwrap().unwrap().parts[0].content, "root one");
        let copied = child_worker.get(1).unwrap().unwrap();
        assert!(copied.parts[0].content.contains("bbbb.results/1-grep.txt"));
        assert!(!copied.parts[0].content.contains("aaaa.results"));
        assert_eq!(
            child_worker.get(2).unwrap().unwrap().parts[0].content,
            "worker two"
        );
        assert_eq!(child_worker.index().len(), 2);
        // The parent is untouched.
        assert_eq!(worker.ids(), [1, 2, 3]);
    }

    #[test]
    fn a_bare_id_in_a_branch_copies_the_root_agents_scope_only() {
        let dir = tempfile::tempdir().unwrap();
        let (parent_journal, child_journal) =
            (dir.path().join("aaaa.jsonl"), dir.path().join("bbbb.jsonl"));
        let parent = ScopeStore::for_journal(&parent_journal);
        parent.put(&stored(1, "the root's")).unwrap();
        parent
            .for_agent(sub("task-7"))
            .put(&stored(1, "the worker's"))
            .unwrap();
        let prefix = format!("{EJECTED_STUB_OPEN}1]");
        inherit_scopes(&parent_journal, &child_journal, "aaaa", "bbbb", &[&prefix]).unwrap();
        let child = ScopeStore::for_journal(&child_journal);
        assert_eq!(
            child.get(1).unwrap().unwrap().parts[0].content,
            "the root's"
        );
        assert!(child.for_agent(sub("task-7")).get(1).unwrap().is_none());
    }

    #[test]
    fn a_file_of_the_old_flat_layout_is_never_read_or_copied() {
        let dir = tempfile::tempdir().unwrap();
        let (parent_journal, child_journal) =
            (dir.path().join("aaaa.jsonl"), dir.path().join("bbbb.jsonl"));
        let folder = scopes_dir(&parent_journal);
        std::fs::create_dir_all(&folder).unwrap();
        let flat = serde_json::to_vec(&stored(1, "flat")).unwrap();
        std::fs::write(folder.join("1.json"), flat).unwrap();
        let root = ScopeStore::for_journal(&parent_journal);
        assert!(root.get(1).unwrap().is_none());
        assert!(root.ids().is_empty() && root.index().is_empty());
        let prefix = format!("{EJECTED_STUB_OPEN}1]");
        inherit_scopes(&parent_journal, &child_journal, "aaaa", "bbbb", &[&prefix]).unwrap();
        assert!(!scopes_dir(&child_journal).exists());
    }

    #[test]
    fn a_linked_agent_folder_is_refused_and_nothing_is_written_through_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = ScopeStore::at(dir.path().join("s.scopes"));
        root.put(&stored(1, "one")).unwrap();
        let worker = root.for_agent(sub("w"));
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(
            real.join("1.json"),
            serde_json::to_vec(&stored(1, "secret")).unwrap(),
        )
        .unwrap();
        make_dir_link(&real, worker.dir());
        assert!(worker.put(&stored(2, "x")).is_err());
        assert_eq!(names(&real), ["1.json"]);
        assert!(worker.get(1).unwrap().is_none());
        assert!(worker.index().is_empty());
        assert!(worker.ids().is_empty());
        // The root agent's scopes are not affected.
        assert_eq!(root.get(1).unwrap().unwrap().parts[0].content, "one");
    }

    #[test]
    fn the_untrusted_flag_comes_from_the_parts_and_a_crash_leaves_no_stale_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = ScopeStore::at(dir.path().join("s.scopes"));
        let mut scope = stored(1, "x");
        scope.parts[0].untrusted = true;
        store.put(&scope).unwrap();
        // A file whose flag disagrees with its parts reads as the parts say.
        let mut lie = serde_json::to_value(store.get(1).unwrap().unwrap()).unwrap();
        lie["untrusted"] = false.into();
        std::fs::write(store.file(1), serde_json::to_vec(&lie).unwrap()).unwrap();
        assert!(store.get(1).unwrap().unwrap().untrusted);
        assert!(store.index()[0].untrusted);
        // A crash after the index was written without the id, before its file was renamed over:
        // the index and the files disagree, so the index is rebuilt from the files.
        store.update_index(1, None);
        let rebuilt = store.index();
        assert_eq!(rebuilt.len(), 1);
        assert_eq!(rebuilt[0].id, 1);
    }

    #[test]
    fn a_branch_gets_its_own_copy_of_the_scopes_its_prefix_names() {
        let dir = tempfile::tempdir().unwrap();
        let (parent_journal, child_journal) =
            (dir.path().join("aaaa.jsonl"), dir.path().join("bbbb.jsonl"));
        let parent = ScopeStore::for_journal(&parent_journal);
        // Scope 1 holds a spill notice that points into the parent's results folder.
        let notice = format!(
            "Full output saved to {}/1-grep.txt; read ranges",
            dir.path()
                .join("aaaa.results")
                .display()
                .to_string()
                .replace('\\', "/")
        );
        parent.put(&stored(1, &notice)).unwrap();
        parent.put(&stored(2, "kept")).unwrap();
        // Scope 3 was ejected after the branch point.
        parent.put(&stored(3, "after the branch point")).unwrap();
        let prefix = format!("{EJECTED_STUB_OPEN}1] {SUMMARY_OPEN}2\" title=\"t\">");
        inherit_scopes(
            &parent_journal,
            &child_journal,
            "aaaa",
            "bbbb",
            &[&prefix, "x"],
        )
        .unwrap();

        let child = ScopeStore::for_journal(&child_journal);
        assert_eq!(child.ids(), [1, 2]);
        assert!(child.get(3).unwrap().is_none());
        let copied = child.get(1).unwrap().unwrap();
        assert!(copied.parts[0].content.contains("bbbb.results/1-grep.txt"));
        assert!(!copied.parts[0].content.contains("aaaa.results"));
        assert_eq!(child.get(2).unwrap().unwrap().parts[0].content, "kept");
        assert_eq!(child.index().len(), 2);
        // The parent is untouched, and a branch made from nothing makes no folder.
        assert!(
            parent.get(1).unwrap().unwrap().parts[0]
                .content
                .contains("aaaa.results")
        );
        let none = dir.path().join("cccc.jsonl");
        inherit_scopes(&parent_journal, &none, "aaaa", "cccc", &["no stubs"]).unwrap();
        assert!(!scopes_dir(&none).exists());
        // The parent can go: the child's copies stay.
        std::fs::remove_dir_all(parent.dir()).unwrap();
        assert_eq!(child.get(2).unwrap().unwrap().parts[0].content, "kept");
    }

    #[test]
    fn a_stub_only_in_the_copied_messages_is_enough_to_copy_its_scope() {
        let dir = tempfile::tempdir().unwrap();
        let parent_journal = dir.path().join("aaaa.jsonl");
        ScopeStore::for_journal(&parent_journal)
            .put(&stored(4, "kept"))
            .unwrap();
        // The journal names no scope; only messages.json (JSON, so quotes are escaped) does.
        let journal = r#"{"event":"turn_completed"}"#;
        let messages = serde_json::to_string(&[serde_json::json!({
            "role": "user",
            "content": format!("{SUMMARY_OPEN}4\" title=\"t\">x</scope-summary>"),
        })])
        .unwrap();
        let child_journal = dir.path().join("bbbb.jsonl");
        inherit_scopes(
            &parent_journal,
            &child_journal,
            "aaaa",
            "bbbb",
            &[&messages, journal],
        )
        .unwrap();
        let child = ScopeStore::for_journal(&child_journal);
        assert_eq!(child.get(4).unwrap().unwrap().parts[0].content, "kept");
    }

    #[test]
    fn a_branch_never_follows_a_link_on_either_side() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(
            real.join("1.json"),
            serde_json::to_vec(&stored(1, "secret")).unwrap(),
        )
        .unwrap();
        let prefix = format!("{EJECTED_STUB_OPEN}1]");
        // A linked parent folder has nothing to copy.
        let linked_parent = dir.path().join("aaaa.scopes");
        make_dir_link(&real, &linked_parent);
        let child = dir.path().join("bbbb.jsonl");
        inherit_scopes(
            &dir.path().join("aaaa.jsonl"),
            &child,
            "aaaa",
            "bbbb",
            &[&prefix],
        )
        .unwrap();
        assert!(!scopes_dir(&child).exists());
        // A linked child folder is refused, and nothing is written through it.
        let parent = ScopeStore::for_journal(&dir.path().join("cccc.jsonl"));
        parent.put(&stored(1, "x")).unwrap();
        let target = dir.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        make_dir_link(&target, &dir.path().join("dddd.scopes"));
        let result = inherit_scopes(
            &dir.path().join("cccc.jsonl"),
            &dir.path().join("dddd.jsonl"),
            "cccc",
            "dddd",
            &[&prefix],
        );
        assert!(result.is_err());
        assert!(names(&target).is_empty());
    }

    #[test]
    fn the_fingerprint_covers_the_parts_and_their_flags() {
        let base = StoredScope::new(&scope(4, "t"), vec![part("x", Label::Web, true)]);
        assert_eq!(fingerprint_of(&base), base.fingerprint);
        assert_eq!(base.fingerprint.len(), FINGERPRINT_HEX_DIGITS);
        let changed = |change: &dyn Fn(&mut StoredScope)| {
            let mut copy = base.clone();
            change(&mut copy);
            fingerprint_of(&copy)
        };
        for other in [
            changed(&|s| s.parts[0].local_only = true),
            changed(&|s| s.parts[0].untrusted = false),
            changed(&|s| s.parts[0].label = Label::Memory),
            changed(&|s| s.parts[0].content.push('!')),
            changed(&|s| s.title.push('!')),
            changed(&|s| s.written_at += 1),
        ] {
            assert_ne!(other, base.fingerprint);
        }
    }
}
