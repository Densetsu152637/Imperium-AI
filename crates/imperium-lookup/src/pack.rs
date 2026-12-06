//! One pack, opened read-only as untrusted data.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags, params};

use crate::error::{Error, Result};
use crate::hash;
use crate::limits::Limits;
use crate::manifest::{Manifest, PackKind};
use crate::query::QueryPlan;
use crate::schema;

/// How a hit was found; lower sorts first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// The headword (or its last path segment) equals the query.
    Exact,
    /// The headword or an alias matched.
    Headword,
    /// Only the body matched.
    Body,
}

/// A stored entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Row id, the final tie-break of every ordering.
    pub rowid: i64,
    /// Headword.
    pub headword: String,
    /// Entry kind.
    pub kind: String,
    /// Part of speech.
    pub pos: String,
    /// Body text.
    pub body: String,
    /// Source page.
    pub url: Option<String>,
    /// Ordinal under the headword.
    pub ordinal: i64,
}

/// A ranked hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// How it was found.
    pub tier: Tier,
    /// `bm25` (lower is better); 0 for exact hits.
    pub score: f64,
    /// The entry.
    pub entry: Entry,
}

/// What one pack returned for one call.
#[derive(Debug, Default)]
pub struct PackHits {
    /// Hits in rank order.
    pub hits: Vec<Hit>,
}

/// The scan cap and the wall-clock budget of one call, enforced by SQLite's progress handler.
/// One guard is shared by every pack of a lookup, so the budget is per call.
#[derive(Debug)]
pub struct ScanGuard {
    limits: Limits,
    steps: AtomicU64,
    tripped: AtomicBool,
    deadline: Mutex<Instant>,
}

impl ScanGuard {
    /// A guard with the given limits.
    pub fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            steps: AtomicU64::new(0),
            tripped: AtomicBool::new(false),
            deadline: Mutex::new(Instant::now()),
        })
    }

    /// Starts a call: zeroes the step count and sets the deadline.
    pub fn arm(&self) {
        self.steps.store(0, Ordering::Relaxed);
        self.tripped.store(false, Ordering::Relaxed);
        if let Ok(mut deadline) = self.deadline.lock() {
            *deadline = Instant::now() + self.limits.wall_clock;
        }
    }

    /// Starts opening a pack: like [`ScanGuard::arm`] with a fixed generous deadline, so the
    /// schema check and the manifest read are bounded even when a call's budget is tiny.
    pub(crate) fn arm_open(&self) {
        self.steps.store(0, Ordering::Relaxed);
        self.tripped.store(false, Ordering::Relaxed);
        if let Ok(mut deadline) = self.deadline.lock() {
            *deadline = Instant::now() + Duration::from_secs(10);
        }
    }

    /// True once the cap or the deadline stopped a statement in this call.
    pub fn tripped(&self) -> bool {
        self.tripped.load(Ordering::Relaxed)
    }

    /// Virtual-machine steps counted in this call (granular to the progress interval).
    pub fn steps(&self) -> u64 {
        self.steps.load(Ordering::Relaxed)
    }

    fn tick(&self) -> bool {
        let steps = self.steps.fetch_add(
            self.limits.progress_interval.unsigned_abs().into(),
            Ordering::Relaxed,
        );
        let late = self
            .deadline
            .lock()
            .map(|d| Instant::now() >= *d)
            .unwrap_or(true);
        if steps >= self.limits.scan_steps || late {
            self.tripped.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
}

/// How a pack is opened.
#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    /// The SHA-256 the daemon pinned. When set, the file is hashed in full while it is open and
    /// the file SQLite then opens must be the one that was hashed.
    ///
    /// `None` skips the hash, which keeps a start inside the cold-start bound. It must only come
    /// from the daemon's verified-marker path (a valid marker for this exact file); the
    /// periodic re-hash is [`hash::rehash_due`]. Nothing else may pass `None` for a pack that
    /// was not verified.
    ///
    /// The pack directory must be owned by the daemon: no other principal may write to it.
    /// Symlinks are refused, and the file SQLite opens must have the same file identity (device
    /// and inode, or volume serial and file index), size and modification time as the file that
    /// was hashed. A writer that rewrites the same file in place inside that window and restores
    /// its modification time is outside what the reader can detect.
    pub verify_sha256: Option<String>,
}

/// What the reader compares to know the file it opened is the file it hashed: the real file
/// identity (device and inode, or volume serial and file index) plus size and modification time.
#[derive(Debug, PartialEq, Eq)]
struct Identity {
    handle: same_file::Handle,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

impl Identity {
    fn of_file(file: &std::fs::File) -> std::io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            handle: same_file::Handle::from_file(file.try_clone()?)?,
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    fn of_path(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        Ok(Self {
            handle: same_file::Handle::from_path(path)?,
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// Refuses a pack path that is a symlink, or whose directory is one.
fn refuse_symlinks(path: &Path) -> Result<()> {
    let io = |source| Error::Io {
        path: path.to_owned(),
        source,
    };
    let is_link = |p: &Path| -> Result<bool> {
        Ok(std::fs::symlink_metadata(p)
            .map_err(io)?
            .file_type()
            .is_symlink())
    };
    if is_link(path)? {
        return Err(Error::Unsafe("the pack file is a symlink".into()));
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
        && is_link(dir)?
    {
        return Err(Error::Unsafe("the pack directory is a symlink".into()));
    }
    Ok(())
}

fn file_uri(path: &Path) -> Result<String> {
    let abs = path.canonicalize().map_err(|source| Error::Io {
        path: path.to_owned(),
        source,
    })?;
    Ok(uri_from_path_text(&abs.to_string_lossy()))
}

/// The read-only immutable URI for a canonical path, with Windows verbatim and UNC forms mapped
/// to `file:///C:/...` and `file://server/share/...`.
pub(crate) fn uri_from_path_text(canonical: &str) -> String {
    let mut text = canonical.replace('\\', "/");
    if let Some(unc) = text.strip_prefix("//?/UNC/") {
        // `\?\UNC\server\share\f` is `//server/share/f`.
        text = format!("//{unc}");
    } else if let Some(stripped) = text.strip_prefix("//?/") {
        text = stripped.to_owned();
    }
    let mut enc = String::with_capacity(text.len() + 16);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b':' | b'-' | b'.' | b'_' | b'~') {
            enc.push(char::from(b));
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    let lead = if enc.starts_with('/') {
        "file:"
    } else {
        "file:///"
    };
    format!("{lead}{enc}?mode=ro&immutable=1")
}

/// Longest string or blob SQLite will build for a query (a body is at most 4,000 characters).
const MAX_VALUE_BYTES: i32 = 1 << 20;

/// Longest manifest JSON the reader parses.
const MAX_MANIFEST_BYTES: i64 = 64 * 1024;

fn read_manifest(conn: &Connection) -> Result<Manifest> {
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM manifest", [], |r| r.get(0))
        .map_err(|e| Error::Manifest(e.to_string()))?;
    if rows != 1 {
        return Err(Error::Manifest(format!("{rows} manifest rows, expected 1")));
    }
    let json: Option<String> = conn
        .query_row(
            "SELECT CASE WHEN length(CAST(json AS BLOB)) <= ?1 THEN json END FROM manifest",
            [MAX_MANIFEST_BYTES],
            |r| r.get(0),
        )
        .map_err(|e| Error::Manifest(e.to_string()))?;
    let json = json.ok_or_else(|| Error::Manifest("the manifest is too large".into()))?;
    Manifest::parse(&json)
}

fn authorize(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        AuthAction::Select => Authorization::Allow,
        AuthAction::Read { table_name, .. } if schema::readable(table_name) => Authorization::Allow,
        AuthAction::Function {
            function_name: "bm25" | "match" | "lower" | "length" | "min" | "max" | "count",
        } => Authorization::Allow,
        AuthAction::Pragma {
            pragma_name: "data_version",
            ..
        } => Authorization::Allow,
        _ => Authorization::Deny,
    }
}

/// An opened pack.
pub struct Pack {
    conn: Connection,
    manifest: Manifest,
    path: PathBuf,
    guard: Arc<ScanGuard>,
    limits: Limits,
}

impl std::fmt::Debug for Pack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pack")
            .field("path", &self.path)
            .field("name", &self.manifest.name)
            .finish()
    }
}

impl Pack {
    /// Opens a pack with its own guard and the default limits.
    pub fn open(path: &Path, options: &OpenOptions) -> Result<Self> {
        let limits = Limits::default();
        Self::open_with(path, options, ScanGuard::new(limits.clone()), limits)
    }

    /// Opens a pack under a shared guard.
    pub fn open_with(
        path: &Path,
        options: &OpenOptions,
        guard: Arc<ScanGuard>,
        limits: Limits,
    ) -> Result<Self> {
        refuse_symlinks(path)?;
        let mut file = std::fs::File::open(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;
        let hashed = Identity::of_file(&file).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;
        if let Some(expected) = &options.verify_sha256 {
            hash::verify_handle(path, &mut file, expected)?;
        }
        let mut conn = Connection::open_with_flags(
            file_uri(path)?,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch(
            "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA mmap_size=0; \
             PRAGMA cache_size=-2048; PRAGMA temp_store=MEMORY;",
        )?;
        // The file SQLite opened must be the file that was hashed.
        let opened = Identity::of_path(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;
        if opened != hashed {
            return Err(Error::Unsafe(
                "the pack file changed while it was opened".into(),
            ));
        }
        drop(file);
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
        if !conn.db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE)? {
            return Err(Error::Unsafe("defensive mode could not be enabled".into()));
        }
        conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_VALUE_BYTES)?;
        // The scan guard covers the schema check and the manifest read too.
        guard.arm_open();
        let handler_guard = Arc::clone(&guard);
        conn.progress_handler(limits.progress_interval, Some(move || handler_guard.tick()))?;
        schema::check(&conn)?;
        let manifest = read_manifest(&conn)?;
        conn.authorizer(Some(authorize))?;
        Ok(Self {
            conn,
            manifest,
            path: path.to_owned(),
            guard,
            limits,
        })
    }

    /// The validated manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The pack path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The guard (shared with the other packs of a lookup).
    pub fn guard(&self) -> &Arc<ScanGuard> {
        &self.guard
    }

    /// Whether the pack matches a kind filter.
    pub fn is_kind(&self, kind: PackKind) -> bool {
        self.manifest.kind == kind
    }

    fn entries(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Entry>> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(args, |r| {
            Ok(Entry {
                rowid: r.get(0)?,
                headword: r.get(1)?,
                kind: r.get(2)?,
                pos: r.get(3)?,
                body: r.get(4)?,
                url: r.get(5)?,
                ordinal: r.get(6)?,
            })
        })?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(Error::from)
    }

    /// Looks one entry up by key and ordinal (the parts of a passage id).
    pub fn entry(&self, key: &str, ordinal: i64) -> Result<Option<Entry>> {
        let found = self.entries(
            "SELECT id, headword, kind, pos, body, url, ordinal FROM entry \
             WHERE headword = ?1 AND ordinal = ?2",
            &[&key, &ordinal],
        )?;
        Ok(found.into_iter().next())
    }

    /// The ranked hits for a query: exact headword first, then the headword and alias index,
    /// then the body index only if fewer than `want` hits came back. A statement aborted by the
    /// scan cap ends the search; the guard says so ([`ScanGuard::tripped`]).
    pub fn search(&self, plan: &QueryPlan, want: usize) -> Result<PackHits> {
        let mut hits: Vec<Hit> = Vec::new();
        let ceiling = i64::try_from(want.saturating_mul(2).saturating_add(8)).unwrap_or(64);

        let stage = |sql: &str, args: &[&dyn rusqlite::ToSql]| self.entries(sql, args);
        let swallow = |r: Result<Vec<Entry>>| -> Result<Vec<Entry>> {
            match r {
                Err(Error::Sqlite(rusqlite::Error::SqliteFailure(e, _)))
                    if e.code == rusqlite::ErrorCode::OperationInterrupted
                        && self.guard.tripped() =>
                {
                    Ok(Vec::new())
                }
                other => other,
            }
        };

        let exact = swallow(stage(
            "SELECT id, headword, kind, pos, body, url, ordinal FROM entry \
             WHERE headword_norm = ?1 OR last_norm = ?2 \
             ORDER BY (headword_norm = ?1) DESC, id LIMIT ?3",
            &[&plan.exact, &plan.exact, &ceiling],
        ))?;
        for entry in exact {
            if hits.len() < want {
                hits.push(Hit {
                    tier: Tier::Exact,
                    score: 0.0,
                    entry,
                });
            }
        }

        for (tier, expr) in [
            (Tier::Headword, plan.fts("headword aliases", true)),
            (Tier::Body, plan.fts_all()),
        ] {
            if hits.len() >= want || self.guard.tripped() {
                break;
            }
            let Some(expr) = expr else { continue };
            let scored = swallow_scored(self.ranked(&expr, ceiling), &self.guard)?;
            for (score, entry) in scored {
                if hits.len() < want && !hits.iter().any(|h| h.entry.rowid == entry.rowid) {
                    hits.push(Hit { tier, score, entry });
                }
            }
        }
        Ok(PackHits { hits })
    }

    fn ranked(&self, expr: &str, ceiling: i64) -> Result<Vec<(f64, Entry)>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT e.id, e.headword, e.kind, e.pos, e.body, e.url, e.ordinal, r.s \
             FROM (SELECT rowid AS rid, bm25(entry_fts, 10.0, 6.0, 1.0) AS s FROM entry_fts \
                   WHERE entry_fts MATCH ?1 ORDER BY s, rowid LIMIT ?2) AS r \
             JOIN entry e ON e.id = r.rid ORDER BY r.s, e.id",
        )?;
        let rows = stmt.query_map(params![expr, ceiling], |r| {
            Ok((
                r.get::<_, f64>(7)?,
                Entry {
                    rowid: r.get(0)?,
                    headword: r.get(1)?,
                    kind: r.get(2)?,
                    pos: r.get(3)?,
                    body: r.get(4)?,
                    url: r.get(5)?,
                    ordinal: r.get(6)?,
                },
            ))
        })?;
        rows.collect::<std::result::Result<_, _>>()
            .map_err(Error::from)
    }

    /// Headwords near the query, by edit distance over headwords with the same first letter and
    /// a length within two. Bounded by `near_scan_rows` and the scan guard.
    pub fn near(&self, exact: &str) -> Result<Vec<(usize, String)>> {
        let Some(first) = exact.chars().next() else {
            return Ok(Vec::new());
        };
        let len = i64::try_from(exact.chars().count()).unwrap_or(i64::MAX);
        let max_dist = if len <= 4 { 1 } else { 2 };
        let rows: Result<Vec<(String, String)>> = (|| {
            let mut stmt = self.conn.prepare_cached(
                "SELECT headword, headword_norm FROM entry WHERE hw_first = ?1 \
                 AND hw_len BETWEEN ?2 AND ?3 LIMIT ?4",
            )?;
            let rows = stmt.query_map(
                params![
                    first.to_string(),
                    len - max_dist,
                    len + max_dist,
                    i64::try_from(self.limits.near_scan_rows).unwrap_or(i64::MAX)
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            rows.collect::<std::result::Result<_, _>>()
                .map_err(Error::from)
        })();
        let rows = match rows {
            Err(Error::Sqlite(rusqlite::Error::SqliteFailure(e, _)))
                if e.code == rusqlite::ErrorCode::OperationInterrupted && self.guard.tripped() =>
            {
                return Ok(Vec::new());
            }
            other => other?,
        };
        let max_dist = usize::try_from(max_dist).unwrap_or(1);
        Ok(rows
            .into_iter()
            .filter_map(|(headword, norm)| {
                let d = edit_distance(exact, &norm, max_dist)?;
                (d > 0).then_some((d, headword))
            })
            .collect())
    }
}

fn swallow_scored(r: Result<Vec<(f64, Entry)>>, guard: &ScanGuard) -> Result<Vec<(f64, Entry)>> {
    match r {
        Err(Error::Sqlite(rusqlite::Error::SqliteFailure(e, _)))
            if e.code == rusqlite::ErrorCode::OperationInterrupted && guard.tripped() =>
        {
            Ok(Vec::new())
        }
        other => other,
    }
}

/// Levenshtein distance, or `None` when it exceeds `max`.
fn edit_distance(a: &str, b: &str, max: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != cb);
            cur.push(sub.min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    let d = prev[b.len()];
    (d <= max).then_some(d)
}

#[cfg(test)]
impl Pack {
    pub(crate) fn raw(&self) -> &Connection {
        &self.conn
    }
}
