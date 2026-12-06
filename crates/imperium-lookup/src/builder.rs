//! Writes a pack. Pack builders (nodes L2 and L3) and the test fixtures use this, so the
//! format has one writer.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use crate::error::{Error, Result};
use crate::manifest::Manifest;
use crate::schema::{OBJECTS, USER_VERSION};
use crate::text::{last_segment, norm};

/// One entry of a pack. Bodies are stored as given; the builder trims them (4,000 characters)
/// and splits long pages into ordinals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    /// The entry key: a word, or a fully qualified API path.
    pub headword: String,
    /// Inflected forms and alternate paths, searched with the headword.
    pub aliases: Vec<String>,
    /// Entry kind (`word`, `api`).
    pub kind: String,
    /// Part of speech or item kind; may be empty.
    pub pos: String,
    /// The text: a definition, or a signature plus summary.
    pub body: String,
    /// Source page.
    pub url: Option<String>,
    /// Distinguishes entries with one headword (senses, sections).
    pub ordinal: i64,
}

/// Writes one `pack.db` and the `manifest.json` beside it.
pub struct PackBuilder {
    conn: Connection,
    path: PathBuf,
    manifest: Manifest,
    rows: u64,
}

impl PackBuilder {
    /// Creates `dir/pack.db`. A manifest without its licence fields is refused here too.
    pub fn create(dir: &Path, manifest: Manifest) -> Result<Self> {
        manifest.validate()?;
        std::fs::create_dir_all(dir).map_err(|source| Error::Io {
            path: dir.to_owned(),
            source,
        })?;
        let path = dir.join("pack.db");
        if path.exists() {
            std::fs::remove_file(&path).map_err(|source| Error::Io {
                path: path.clone(),
                source,
            })?;
        }
        let conn = Connection::open(&path)?;
        conn.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;")?;
        for (kind, _, sql) in OBJECTS {
            if let (true, Some(sql)) = (matches!(*kind, "table" | "index"), sql) {
                conn.execute_batch(sql)?;
            }
        }
        conn.execute_batch("BEGIN")?;
        Ok(Self {
            conn,
            path,
            manifest,
            rows: 0,
        })
    }

    /// Adds an entry.
    pub fn add(&mut self, entry: &NewEntry) -> Result<()> {
        let body: String = entry.body.chars().take(4_000).collect();
        let head = norm(&entry.headword);
        let first: String = head.chars().next().map(String::from).unwrap_or_default();
        self.conn.execute(
            "INSERT INTO entry (headword, headword_norm, last_norm, hw_first, hw_len, kind, pos, \
             body, url, ordinal) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                entry.headword,
                head,
                last_segment(&head),
                first,
                i64::try_from(head.chars().count()).unwrap_or(i64::MAX),
                entry.kind,
                entry.pos,
                body,
                entry.url,
                entry.ordinal
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        self.conn.execute(
            "INSERT INTO entry_fts (rowid, headword, aliases, body) VALUES (?1, ?2, ?3, ?4)",
            params![id, entry.headword, entry.aliases.join(" "), body],
        )?;
        self.rows += 1;
        Ok(())
    }

    /// Writes the manifest (with the row count), commits and returns the pack path.
    pub fn finish(mut self) -> Result<PathBuf> {
        self.manifest.rows = self.rows;
        let json = serde_json::to_string_pretty(&self.manifest)
            .map_err(|e| Error::Manifest(e.to_string()))?;
        self.conn
            .execute("INSERT INTO manifest (json) VALUES (?1)", [&json])?;
        self.conn.execute_batch("COMMIT")?;
        self.conn
            .execute_batch(&format!("PRAGMA user_version={USER_VERSION}"))?;
        self.conn
            .execute_batch("INSERT INTO entry_fts(entry_fts) VALUES('optimize')")?;
        self.conn.execute_batch("VACUUM")?;
        drop(self.conn);
        let sidecar = self.path.with_file_name("manifest.json");
        std::fs::write(&sidecar, json).map_err(|source| Error::Io {
            path: sidecar,
            source,
        })?;
        Ok(self.path)
    }
}
