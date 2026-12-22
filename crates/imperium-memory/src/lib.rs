//! Agent memory in two scopes: global (one fact per Markdown file with front matter, with an
//! index, term-based search, and a redaction check that keeps secrets out) and an environment's
//! own `Memory.md` ([`environment`]). The older project-shared and project-private scopes were
//! folded into the environment's file ([`migrate`]). Plus the session index ([`sessions`]) that
//! makes past sessions searchable, and the model cards agents search when they choose a model
//! ([`models`]), on the same retrieval primitives ([`retrieval`]).

#![warn(unreachable_pub)]

pub mod environment;
pub mod lessons;
pub mod migrate;
pub mod models;
pub mod retrieval;
mod search;
pub mod sessions;

use std::path::{Path, PathBuf};

use imperium_api::markdown::front_matter;

pub use search::score;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// About the user, across every project: `<data>/memory/global/`.
    Global,
    /// One environment's `Memory.md` ([`environment`]); not a folder of entries, so a [`Store`]
    /// holds none.
    Environment,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Environment => "environment",
        }
    }

    /// The scope named `text`. `project`, `project-private`, `project_private` and `private`
    /// are the names of the scopes that were folded into the environment's memory; they are
    /// still accepted, as [`Scope::Environment`], for one protocol version (0.31) so agents and
    /// scripts that use them keep working (see [`Scope::is_legacy_name`]).
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "global" => Scope::Global,
            "environment" => Scope::Environment,
            _ if Scope::is_legacy_name(text) => Scope::Environment,
            _ => return None,
        })
    }

    /// Whether `text` is the old name of a scope that is now the environment's memory.
    pub fn is_legacy_name(text: &str) -> bool {
        matches!(
            text,
            "project" | "project-private" | "project_private" | "private"
        )
    }
}

/// What an entry records.
pub const KINDS: [&str; 5] = ["user", "feedback", "project", "reference", "lesson"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub description: String,
    /// One of [`KINDS`].
    pub kind: String,
    pub scope: Scope,
    pub created: String,
    pub source: String,
    pub body: String,
    /// `private: true` in the entry's file, which only the user writes: its text is a secret
    /// source for Ratio harnesses, and it is never put into a prompt unasked.
    pub private: bool,
    pub path: PathBuf,
}

impl Entry {
    /// The entry as its file holds it.
    fn to_markdown(&self) -> String {
        format!(
            "---\nname: {}\ndescription: {}\ntype: {}\nscope: {}\ncreated: {}\nsource: {}\n{}---\n\n{}\n",
            self.name,
            self.description.replace('\n', " "),
            self.kind,
            self.scope.as_str(),
            self.created,
            self.source,
            if self.private { "private: true\n" } else { "" },
            self.body.trim()
        )
    }
}

/// A memory to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    pub name: String,
    pub description: String,
    pub kind: String,
    pub scope: Scope,
    pub body: String,
    /// Where it came from, such as a session id.
    pub source: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("names are 1–64 lowercase letters, digits, and hyphens: {0:?}")]
    BadName(String),
    #[error("type must be one of user, feedback, project, reference, lesson: {0:?}")]
    BadKind(String),
    #[error("a description is required")]
    NoDescription,
    #[error("{0} memory is not kept as separate entries here")]
    NoScope(&'static str),
    #[error("refused: the entry looks like it contains a secret ({0})")]
    LooksSecret(&'static str),
    #[error("{0}")]
    TooLong(String),
    /// An edit that cannot be applied: no such memory, or `old_string` is missing, not unique,
    /// or the same as the replacement.
    #[error("{0}")]
    Edit(String),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
}

/// The user's global memory entries. (An environment's memory is its `Memory.md`, see
/// [`environment::EnvironmentMemory`].)
#[derive(Debug, Clone)]
pub struct Store {
    global: PathBuf,
}

impl Store {
    /// `data_dir` is Imperium's data folder.
    pub fn new(data_dir: &Path) -> Self {
        Store {
            global: data_dir.join("memory").join("global"),
        }
    }

    pub fn dir(&self, scope: Scope) -> Option<&Path> {
        match scope {
            Scope::Global => Some(&self.global),
            Scope::Environment => None,
        }
    }

    /// Every global entry, sorted by name.
    pub fn list(&self) -> Vec<Entry> {
        self.list_scope(Scope::Global)
    }

    fn list_scope(&self, scope: Scope) -> Vec<Entry> {
        let Some(dir) = self.dir(scope) else {
            return Vec::new();
        };
        let Ok(files) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut entries: Vec<Entry> = files
            .flatten()
            .map(|file| file.path())
            .filter(|path| {
                path.extension().is_some_and(|ext| ext == "md")
                    && path.file_name().is_some_and(|name| name != "INDEX.md")
            })
            .filter_map(|path| read_entry(&path, scope))
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    pub fn get(&self, name: &str) -> Option<Entry> {
        self.list().into_iter().find(|entry| entry.name == name)
    }

    /// Entries matching `query`, best first.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Entry> {
        let entries = self.list();
        let mut scored: Vec<(f64, Entry)> = score(&entries, query)
            .into_iter()
            .zip(entries)
            .filter(|(score, _)| *score > 0.0)
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, entry)| entry)
            .collect()
    }

    /// Saves an entry, replacing one of the same name in the same scope, and rewrites the
    /// scope's `INDEX.md`. An entry the user marked private stays private.
    pub fn save(&self, new: NewEntry) -> Result<Entry, MemoryError> {
        validate(&new)?;
        let dir = self
            .dir(new.scope)
            .ok_or(MemoryError::NoScope(new.scope.as_str()))?;
        std::fs::create_dir_all(dir).map_err(|error| io(dir, error))?;
        let path = dir.join(format!("{}.md", new.name));
        let old = read_entry(&path, new.scope);
        let private = old.as_ref().is_some_and(|old| old.private);
        let created = old.map_or_else(today, |old| old.created);
        let entry = Entry {
            name: new.name,
            description: new.description.trim().to_string(),
            kind: new.kind,
            scope: new.scope,
            created,
            source: new.source,
            body: new.body,
            private,
            path: path.clone(),
        };
        std::fs::write(&path, entry.to_markdown()).map_err(|error| io(&path, error))?;
        self.write_index(entry.scope)?;
        Ok(entry)
    }

    /// Deletes the named entry in `scope`; false when there was none.
    pub fn forget(&self, name: &str, scope: Scope) -> Result<bool, MemoryError> {
        let Some(dir) = self.dir(scope) else {
            return Ok(false);
        };
        let path = dir.join(format!("{name}.md"));
        match std::fs::remove_file(&path) {
            Ok(()) => {
                self.write_index(scope)?;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(io(&path, error)),
        }
    }

    /// Replaces the one occurrence of `old` in the body of the global entry `name` with `new`
    /// (the rules of `edit_file`: `old` must match exactly and be unique). The description, type
    /// and creation date stay; `source` becomes the editor's. Refuses text that looks like a
    /// secret. The scope's `INDEX.md` is rewritten.
    pub fn edit(
        &self,
        name: &str,
        old: &str,
        new: &str,
        source: &str,
    ) -> Result<Entry, MemoryError> {
        let mut entry = self.edited(name, old, new)?;
        entry.source = source.to_string();
        std::fs::write(&entry.path, entry.to_markdown()).map_err(|error| io(&entry.path, error))?;
        self.write_index(entry.scope)?;
        Ok(entry)
    }

    /// Whether [`edit`](Self::edit) would succeed, writing nothing; run before the user is asked
    /// to approve it.
    pub fn check_edit(&self, name: &str, old: &str, new: &str) -> Result<(), MemoryError> {
        self.edited(name, old, new).map(|_| ())
    }

    fn edited(&self, name: &str, old: &str, new: &str) -> Result<Entry, MemoryError> {
        let mut entry = self
            .get(name)
            .ok_or_else(|| MemoryError::Edit(format!("no global memory named {name:?}")))?;
        entry.body = replace_once(&entry.body, old, new)?;
        if let Some(reason) = looks_secret(&entry.body) {
            return Err(MemoryError::LooksSecret(reason));
        }
        Ok(entry)
    }

    /// Takes the global entry `name` out of memory, to `<data>/memory/trash/<name>.<date>.md`
    /// rather than deleting it (the user can move it back), and rewrites the index. Returns the
    /// file it went to, or `None` when there was no such entry.
    pub fn trash(&self, name: &str, scope: Scope) -> Result<Option<PathBuf>, MemoryError> {
        if scope != Scope::Global {
            return Ok(None);
        }
        let Some(entry) = self.get(name) else {
            return Ok(None);
        };
        let Some(trash) = self.global.parent().map(|memory| memory.join("trash")) else {
            return Ok(None);
        };
        std::fs::create_dir_all(&trash).map_err(|error| io(&trash, error))?;
        let stem = entry
            .path
            .file_stem()
            .map_or_else(|| name.to_string(), |s| s.to_string_lossy().into_owned());
        let date = today();
        let mut target = trash.join(format!("{stem}.{date}.md"));
        let mut n = 2;
        while target.exists() {
            target = trash.join(format!("{stem}.{date}-{n}.md"));
            n += 1;
        }
        std::fs::rename(&entry.path, &target).map_err(|error| io(&entry.path, error))?;
        self.write_index(scope)?;
        Ok(Some(target))
    }

    /// The index lines agents always see, cut at `max_chars`. Private entries are left out.
    pub fn index(&self, max_chars: usize) -> String {
        let mut text = String::new();
        for entry in self.list().into_iter().filter(|entry| !entry.private) {
            let line = format!(
                "- {} ({}, {}): {}\n",
                entry.name,
                entry.scope.as_str(),
                entry.kind,
                entry.description
            );
            if text.len() + line.len() > max_chars {
                text.push_str("- ... more entries; use memory_search\n");
                break;
            }
            text.push_str(&line);
        }
        text
    }

    fn write_index(&self, scope: Scope) -> Result<(), MemoryError> {
        let Some(dir) = self.dir(scope) else {
            return Ok(());
        };
        let mut text = format!(
            "# Memory index ({})\n\nGenerated by Imperium; edit the entries, not this file.\n\n",
            scope.as_str()
        );
        for entry in self.list_scope(scope) {
            text.push_str(&format!(
                "- [{}]({}.md): {}\n",
                entry.name, entry.name, entry.description
            ));
        }
        let path = dir.join("INDEX.md");
        std::fs::write(&path, text).map_err(|error| io(&path, error))
    }
}

/// `text` with its one occurrence of `old` replaced by `new`; none, several, an empty `old` or
/// an unchanged result is an error.
pub fn replace_once(text: &str, old: &str, new: &str) -> Result<String, MemoryError> {
    if old.is_empty() {
        return Err(MemoryError::Edit("old_string must not be empty".into()));
    }
    if old == new {
        return Err(MemoryError::Edit(
            "old_string and new_string are the same".into(),
        ));
    }
    match text.matches(old).count() {
        0 => Err(MemoryError::Edit(
            "old_string not found in the memory".into(),
        )),
        1 => Ok(text.replacen(old, new, 1)),
        n => Err(MemoryError::Edit(format!(
            "old_string occurs {n} times in the memory; include more context so it is unique"
        ))),
    }
}

fn io(path: &Path, error: std::io::Error) -> MemoryError {
    MemoryError::Io(path.display().to_string(), error)
}

fn read_entry(path: &Path, scope: Scope) -> Option<Entry> {
    let text = std::fs::read_to_string(path).ok()?;
    let (fields, body) = front_matter(&text);
    let name = fields.get("name").cloned().or_else(|| {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    })?;
    Some(Entry {
        name,
        description: fields.get("description").cloned().unwrap_or_default(),
        kind: fields
            .get("type")
            .cloned()
            .unwrap_or_else(|| "project".into()),
        scope,
        created: fields.get("created").cloned().unwrap_or_default(),
        source: fields.get("source").cloned().unwrap_or_default(),
        body: body.trim().to_string(),
        private: fields.get("private").is_some_and(|v| is_private(v)),
        path: path.to_path_buf(),
    })
}

/// Whether a `private` field says so: anything but a plain no does, so a misspelt mark keeps the
/// entry private.
fn is_private(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "false" | "no"
    )
}

fn validate(new: &NewEntry) -> Result<(), MemoryError> {
    let name_ok = !new.name.is_empty()
        && new.name.len() <= 64
        && new
            .name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !new.name.starts_with('-');
    if !name_ok {
        return Err(MemoryError::BadName(new.name.clone()));
    }
    if !KINDS.contains(&new.kind.as_str()) {
        return Err(MemoryError::BadKind(new.kind.clone()));
    }
    if new.description.trim().is_empty() {
        return Err(MemoryError::NoDescription);
    }
    if let Some(reason) = looks_secret(&format!("{}\n{}", new.description, new.body)) {
        return Err(MemoryError::LooksSecret(reason));
    }
    Ok(())
}

/// A reason the text looks like it holds a credential, if it does: any finding of
/// [`imperium_api::secrets`], certain or not.
pub fn looks_secret(text: &str) -> Option<&'static str> {
    imperium_api::secrets::any(text)
}

/// A stable folder name for a project: FNV-1a of its canonical path, in hex.
pub fn project_id(dir: &Path) -> String {
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in canonical.to_string_lossy().to_lowercase().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let name = canonical
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    format!("{slug}-{hash:016x}")
}

/// Today's date (UTC) as `YYYY-MM-DD`.
fn today() -> String {
    let days = imperium_api::time::unix_secs() / 86_400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, scope: Scope, description: &str, body: &str) -> NewEntry {
        NewEntry {
            name: name.into(),
            description: description.into(),
            kind: "feedback".into(),
            scope,
            body: body.into(),
            source: "test".into(),
        }
    }

    #[test]
    fn edit_replaces_one_occurrence_and_keeps_the_rest() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        store
            .save(entry(
                "tools",
                Scope::Global,
                "Tool choices",
                "Use pnpm.\nUse vitest.",
            ))
            .unwrap();
        let created = store.get("tools").unwrap().created;
        let edited = store.edit("tools", "pnpm", "bun", "session x").unwrap();
        assert_eq!(edited.body, "Use bun.\nUse vitest.");
        let again = store.get("tools").unwrap();
        assert_eq!(again.description, "Tool choices");
        assert_eq!(again.kind, "feedback");
        assert_eq!(again.created, created);
        assert_eq!(again.source, "session x");
        // Missing, non-unique, empty, unchanged and secret-looking edits change nothing.
        let missing = store.edit("tools", "yarn", "bun", "s").unwrap_err();
        assert!(missing.to_string().contains("not found"), "{missing}");
        let twice = store.edit("tools", "Use ", "Prefer ", "s").unwrap_err();
        assert!(twice.to_string().contains("2 times"), "{twice}");
        store.edit("tools", "", "x", "s").unwrap_err();
        store.edit("tools", "bun", "bun", "s").unwrap_err();
        store
            .edit(
                "tools",
                "bun",
                "sk-abcdefghijklmnopqrstuvwxyz0123456789",
                "s",
            )
            .unwrap_err();
        store.edit("absent", "a", "b", "s").unwrap_err();
        assert_eq!(store.get("tools").unwrap().body, "Use bun.\nUse vitest.");
    }

    #[test]
    fn a_private_entry_stays_private_and_out_of_the_index() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        let saved = store
            .save(entry("pin", Scope::Global, "The door", "It is 0000."))
            .unwrap();
        assert!(!saved.private);
        let text = std::fs::read_to_string(&saved.path).unwrap();
        std::fs::write(
            &saved.path,
            text.replacen("---\n", "---\nprivate: true\n", 1),
        )
        .unwrap();
        assert!(store.get("pin").unwrap().private);
        assert!(!store.index(1000).contains("pin"));
        // Neither an edit nor a replacement by an agent takes the mark off.
        assert!(store.edit("pin", "0000", "1111", "s").unwrap().private);
        assert!(store.get("pin").unwrap().private);
        store
            .save(entry("pin", Scope::Global, "The door", "It is 2222."))
            .unwrap();
        assert!(store.get("pin").unwrap().private);
    }

    #[test]
    fn trash_moves_an_entry_aside_and_updates_the_index() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        store
            .save(entry("a", Scope::Global, "first", "one"))
            .unwrap();
        store
            .save(entry("b", Scope::Global, "second", "two"))
            .unwrap();
        let moved = store.trash("a", Scope::Global).unwrap().unwrap();
        assert!(moved.starts_with(data.path().join("memory/trash")));
        assert!(std::fs::read_to_string(&moved).unwrap().contains("one"));
        assert!(store.get("a").is_none());
        let index = std::fs::read_to_string(data.path().join("memory/global/INDEX.md")).unwrap();
        assert!(index.contains("[b](b.md)"), "{index}");
        assert!(!index.contains("[a](a.md)"), "{index}");
        assert!(store.trash("a", Scope::Global).unwrap().is_none());
        // The same name saved and trashed again does not overwrite the first copy.
        store
            .save(entry("a", Scope::Global, "again", "three"))
            .unwrap();
        let second = store.trash("a", Scope::Global).unwrap().unwrap();
        assert_ne!(moved, second);
        assert!(moved.exists() && second.exists());
    }

    #[test]
    fn entries_save_list_search_and_forget() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        store
            .save(entry(
                "prefers-pnpm",
                Scope::Global,
                "Uses pnpm, never npm",
                "Run pnpm install.",
            ))
            .unwrap();
        let saved = store
            .save(entry(
                "windows-first",
                Scope::Global,
                "CI must pass on Windows",
                "Test with cmd quoting.",
            ))
            .unwrap();
        assert!(saved.path.starts_with(data.path()));
        let index = std::fs::read_to_string(data.path().join("memory/global/INDEX.md")).unwrap();
        assert!(
            index.contains("[windows-first](windows-first.md)"),
            "{index}"
        );

        let names: Vec<_> = store.list().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["prefers-pnpm", "windows-first"]);
        assert_eq!(
            store.search("which package manager, npm or pnpm?", 5)[0].name,
            "prefers-pnpm"
        );
        assert_eq!(store.search("windows quoting", 5)[0].name, "windows-first");
        assert!(store.search("kubernetes", 5).is_empty());
        assert!(
            store
                .index(1000)
                .contains("- prefers-pnpm (global, feedback): Uses pnpm, never npm")
        );

        // Saving again replaces the entry and keeps its creation date.
        let created = store.get("prefers-pnpm").unwrap().created;
        store
            .save(entry(
                "prefers-pnpm",
                Scope::Global,
                "Uses pnpm",
                "Updated.",
            ))
            .unwrap();
        let updated = store.get("prefers-pnpm").unwrap();
        assert_eq!(
            (updated.body.as_str(), updated.created),
            ("Updated.", created)
        );

        assert!(store.forget("windows-first", Scope::Global).unwrap());
        assert!(!store.forget("windows-first", Scope::Global).unwrap());
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn the_old_project_scope_names_mean_the_environment() {
        for name in ["project", "project-private", "project_private", "private"] {
            assert_eq!(Scope::parse(name), Some(Scope::Environment), "{name}");
            assert!(Scope::is_legacy_name(name));
        }
        assert_eq!(Scope::parse("environment"), Some(Scope::Environment));
        assert!(!Scope::is_legacy_name("environment"));
        assert_eq!(Scope::parse("global"), Some(Scope::Global));
        assert_eq!(Scope::parse("elsewhere"), None);
    }

    #[test]
    fn invalid_or_secret_entries_are_refused() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        let bad_name = store.save(entry("Has Spaces", Scope::Global, "d", "b"));
        assert!(matches!(bad_name, Err(MemoryError::BadName(_))));
        let not_entries = store.save(entry("x", Scope::Environment, "d", "b"));
        assert!(matches!(not_entries, Err(MemoryError::NoScope(_))));
        let key = store.save(entry(
            "key",
            Scope::Global,
            "the key",
            &["token is sk-", "abcdefghijklmnopqrstuvwx"].concat(),
        ));
        assert!(matches!(key, Err(MemoryError::LooksSecret(_))));
        assert_eq!(
            looks_secret("see docs/backlog.md and https://example.com/a/b"),
            None
        );
        assert!(looks_secret(&["ghp_", "0123456789abcdefghijABCDEFGHIJ"].concat()).is_some());
        let jwt = [
            "eyJ",
            "hbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTYifQ.c2lnbmF0dXJl",
        ]
        .concat();
        let url = ["postgres://admin:", "hunter2", "@db.internal/app"].concat();
        for (case, body) in [jwt, url].iter().enumerate() {
            let saved = store.save(entry("key", Scope::Global, "the key", body));
            assert!(
                matches!(saved, Err(MemoryError::LooksSecret(_))),
                "case {case}"
            );
        }
    }

    #[test]
    fn dates_and_project_ids_are_well_formed() {
        let date = today();
        assert_eq!(date.len(), 10);
        assert!(date.starts_with("20"));
        let id = project_id(Path::new("/some/My Project"));
        assert!(id.starts_with("my-project-"), "{id}");
    }
}
