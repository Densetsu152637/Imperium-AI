//! Tells Hardware-Lock which memory the local runtime keeps resident.
//!
//! Hardware-Lock is a Claude Code plugin that admits heavy jobs by weighted leases of RAM, VRAM
//! and GPU compute. A model the runtime keeps loaded between sessions holds its memory with no
//! lease, so the lock sees it only as unexplained outside use and an agent task that asks for
//! the model's VRAM again queues behind the idle model. While a model is loaded this module
//! keeps one *external holder* record for it in the lock folder:
//! `<lock folder>/v2/external/imperium-<pid>.json`, keyed to the model server's process id. The
//! lock counts the record as a lease while that process runs and deletes it once the process is
//! gone, so a crashed server never strands memory. Agents on a resident model then ask for GPU
//! compute only (see `docs/04-models-and-routing.md`).
//!
//! It is best effort and never touches a model load: with no lock folder (Hardware-Lock is not
//! installed) nothing is written; a failed write is logged and tried again on the next look.
//! The lock folder is `~/.claude/hardware-lock`, or `IMPERIUM_HARDWARE_LOCK_ROOT` for a machine
//! whose Hardware-Lock has the `lockRoot` option set.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_local::supervisor::{LoadedStatus, Supervisor};

/// How often the holdings are looked at again when nothing signals a change.
const TICK: Duration = Duration::from_secs(15);
/// The longest label Hardware-Lock shows; a model id is cut to leave room for the rest.
const MODEL_LABEL_CHARS: usize = 120;
/// What the record says it is for.
const REASON: &str = "model kept loaded between sessions; agents on it ask for gpu compute only";
const MIB: u64 = 1024 * 1024;

/// What one loaded model server holds, in the units Hardware-Lock leases.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Holding {
    pid: u32,
    model: String,
    vram_mib: u64,
    ram_mib: u64,
}

impl Holding {
    /// The record's file stem and id: one per server process.
    fn id(&self) -> String {
        format!("imperium-{}", self.pid)
    }
}

/// The folder Hardware-Lock keeps its state in, from the environment: `override_root` (the
/// `IMPERIUM_HARDWARE_LOCK_ROOT` variable) when set and non-empty, else `<home>/.claude/hardware-lock`.
fn lock_root(override_root: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    match override_root.filter(|v| !v.is_empty()) {
        Some(root) => Some(PathBuf::from(root)),
        None => home
            .filter(|h| !h.is_empty())
            .map(|h| Path::new(&h).join(".claude").join("hardware-lock")),
    }
}

/// The home folder variable of this OS, as `~` is read elsewhere in the daemon.
fn home_var() -> Option<OsString> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
}

/// A MiB count of `bytes`, rounded up so a small holding never reads as none.
fn mib(bytes: u64) -> u64 {
    bytes.div_ceil(MIB)
}

/// The holdings of the loaded models: those whose server runs as a process (a crashed one is
/// out: its process is gone) and that hold some memory.
fn holdings(loaded: &[LoadedStatus]) -> BTreeMap<u32, Holding> {
    loaded
        .iter()
        .filter(|m| !m.crashed)
        .filter_map(|m| {
            let pid = m.pid?;
            let (vram_mib, ram_mib) = (mib(m.vram_bytes), mib(m.ram_bytes));
            (vram_mib + ram_mib > 0).then(|| {
                (
                    pid,
                    Holding {
                        pid,
                        model: m.model_id.clone(),
                        vram_mib,
                        ram_mib,
                    },
                )
            })
        })
        .collect()
}

/// What to do to bring the records in line: the holdings to write (new, or changed since they
/// were written) and the process ids whose record goes.
fn changes<'a>(
    written: &BTreeMap<u32, Written>,
    wanted: &'a BTreeMap<u32, Holding>,
) -> (Vec<&'a Holding>, Vec<u32>) {
    let write = wanted
        .values()
        .filter(|h| written.get(&h.pid).is_none_or(|w| w.holding != **h))
        .collect();
    let remove = written
        .keys()
        .filter(|pid| !wanted.contains_key(pid))
        .copied()
        .collect();
    (write, remove)
}

/// The record's text: what Hardware-Lock's `parseExternalHolder` reads.
fn record(h: &Holding, acquired_at_ms: u64, image: &str, started_ms: u64) -> String {
    let label: String = h
        .model
        .chars()
        .filter(|c| !c.is_control())
        .take(MODEL_LABEL_CHARS)
        .collect();
    let amounts: serde_json::Map<String, serde_json::Value> =
        [("vram", h.vram_mib), ("ram", h.ram_mib)]
            .into_iter()
            .filter(|(_, n)| *n > 0)
            .map(|(id, n)| (id.to_string(), n.into()))
            .collect();
    serde_json::json!({
        "v": 1,
        "id": h.id(),
        "pid": h.pid,
        "hardware": format!("imperium runtime: {label} resident"),
        "reason": REASON,
        "amounts": amounts,
        "acquiredAt": acquired_at_ms,
        "image": image,
        "procStartedAt": started_ms,
    })
    .to_string()
}

/// What the process table says `pid` is: its image name and start time (ms since the epoch), or
/// `None` when it is gone. Hardware-Lock checks both, so a pid another program reuses after a
/// crash does not keep the record alive.
fn identity(pid: u32) -> Option<(String, u64)> {
    let pid = sysinfo::Pid::from_u32(pid);
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    let process = system.process(pid)?;
    let name = process.name().to_string_lossy().into_owned();
    (!name.is_empty()).then(|| (name, process.start_time().saturating_mul(1000)))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A record written, and when its holding began (kept across rewrites).
#[derive(Debug, Clone)]
struct Written {
    holding: Holding,
    since_ms: u64,
}

/// Keeps the records of one runtime in step with what it has loaded.
#[derive(Debug)]
struct Registrar {
    /// The lock folder; the records live in `<root>/v2/external`.
    root: PathBuf,
    written: BTreeMap<u32, Written>,
    /// Reads what a pid is from the process table (a stub in tests).
    identify: fn(u32) -> Option<(String, u64)>,
    /// Records left by an earlier daemon are cleared at the first look at a lock folder.
    cleared: bool,
}

impl Registrar {
    fn new(root: PathBuf) -> Self {
        Registrar::with_identity(root, identity)
    }

    fn with_identity(root: PathBuf, identify: fn(u32) -> Option<(String, u64)>) -> Self {
        Registrar {
            root,
            written: BTreeMap::new(),
            identify,
            cleared: false,
        }
    }

    /// Deletes the records an earlier daemon left (its servers are gone with it, or are not
    /// this daemon's to hold), assuming one daemon per user. Failures are logged.
    fn clear_stale(&self) {
        let Ok(entries) = std::fs::read_dir(self.folder()) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let ours = name.starts_with("imperium-")
                && (name.ends_with(".json") || name.ends_with(".tmp"));
            if ours && let Err(error) = std::fs::remove_file(entry.path()) {
                tracing::debug!(%name, %error, "could not clear a stale Hardware-Lock holder record");
            }
        }
    }

    fn folder(&self) -> PathBuf {
        self.root.join("v2").join("external")
    }

    fn path(&self, pid: u32) -> PathBuf {
        self.folder().join(format!("imperium-{pid}.json"))
    }

    /// Writes a record whole: a temp file in the folder, renamed onto the final name, so the
    /// lock never reads half a record.
    fn write(&self, h: &Holding, since_ms: u64) -> io::Result<()> {
        let (image, started_ms) = (self.identify)(h.pid)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the server process is gone"))?;
        let folder = self.folder();
        std::fs::create_dir_all(&folder)?;
        let temp = folder.join(format!("imperium-{}.tmp", h.pid));
        std::fs::write(&temp, record(h, since_ms, &image, started_ms))?;
        std::fs::rename(&temp, self.path(h.pid)).inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
    }

    fn remove(&self, pid: u32) -> io::Result<()> {
        match std::fs::remove_file(self.path(pid)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// Brings the records in line with `loaded`. With no lock folder (Hardware-Lock is not
    /// installed) nothing is written and what was is forgotten. Failures are logged, and the
    /// holding concerned is tried again on the next look.
    fn sync(&mut self, loaded: &[LoadedStatus]) {
        let wanted = if self.root.is_dir() {
            if !self.cleared {
                self.clear_stale();
                self.cleared = true;
            }
            holdings(loaded)
        } else {
            BTreeMap::new()
        };
        let (write, remove) = changes(&self.written, &wanted);
        for pid in remove {
            match self.remove(pid) {
                Ok(()) => {
                    self.written.remove(&pid);
                }
                Err(error) => {
                    tracing::debug!(pid, %error, "could not remove a Hardware-Lock holder record")
                }
            }
        }
        for h in write {
            let since = self.written.get(&h.pid).map_or_else(now_ms, |w| w.since_ms);
            match self.write(h, since) {
                Ok(()) => {
                    self.written.insert(
                        h.pid,
                        Written {
                            holding: h.clone(),
                            since_ms: since,
                        },
                    );
                }
                Err(error) => {
                    tracing::debug!(pid = h.pid, %error, "could not write a Hardware-Lock holder record")
                }
            }
        }
    }
}

impl Drop for Registrar {
    /// The runtime is going away: its records go with it (best effort; the lock reclaims them
    /// once the server processes are gone anyway).
    fn drop(&mut self) {
        for pid in self.written.keys() {
            let _ = self.remove(*pid);
        }
    }
}

/// Starts keeping Hardware-Lock told what `supervisor` holds resident, on the current Tokio
/// runtime if there is one. It ends, and removes its records, when the supervisor is dropped.
pub(crate) fn start(supervisor: &Arc<Supervisor>) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let Some(root) = lock_root(std::env::var_os("IMPERIUM_HARDWARE_LOCK_ROOT"), home_var()) else {
        return;
    };
    let weak = Arc::downgrade(supervisor);
    let changes = supervisor.changes();
    tokio::spawn(async move {
        let mut registrar = Registrar::new(root.clone());
        loop {
            let changed = changes.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let Some(supervisor) = weak.upgrade() else {
                return;
            };
            let loaded = supervisor.loaded();
            drop(supervisor);
            registrar = match tokio::task::spawn_blocking(move || {
                registrar.sync(&loaded);
                registrar
            })
            .await
            {
                Ok(done) => done,
                Err(error) => {
                    // The sync panicked: its records went with the dropped registrar. Start
                    // afresh on the same folder rather than leave registration off.
                    tracing::warn!(%error, "the Hardware-Lock holder sync failed; starting it again");
                    Registrar::new(root.clone())
                }
            };
            let _ = tokio::time::timeout(TICK, changed).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * MIB;

    fn status(model: &str, pid: Option<u32>, vram: u64, ram: u64) -> LoadedStatus {
        LoadedStatus {
            cpu_moe_layers: 0,
            model_id: model.into(),
            runtime: "llamacpp".into(),
            base_url: String::new(),
            pid,
            slots: 4,
            slots_in_use: 0,
            queued: 0,
            gpu_layers: 32,
            all_layers_on_gpu: true,
            vram_bytes: vram,
            ram_bytes: ram,
            idle_for: None,
            unload_in: None,
            claimed: false,
            cpu_pinned: false,
            context: 8192,
            pool_tokens: 8192,
            pool_reserved_tokens: 0,
            pool_elastic: true,
            squeezed: false,
            stale: false,
            draft: None,
            draft_notice: None,
            crashed: false,
        }
    }

    fn stub(pid: u32) -> Option<(String, u64)> {
        Some(("llama-server.exe".into(), 1_000 * u64::from(pid)))
    }

    fn files_in(root: &Path) -> Vec<String> {
        let folder = root.join("v2").join("external");
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .map(|d| {
                d.filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn read(root: &Path, pid: u32) -> serde_json::Value {
        let text = std::fs::read_to_string(
            root.join("v2/external")
                .join(format!("imperium-{pid}.json")),
        )
        .expect("record");
        serde_json::from_str(&text).expect("json")
    }

    #[test]
    fn the_lock_folder_is_the_override_else_dot_claude_under_home() {
        assert_eq!(
            lock_root(Some("D:/locks".into()), Some("C:/Users/me".into())),
            Some(PathBuf::from("D:/locks"))
        );
        assert_eq!(
            lock_root(Some("".into()), Some("/home/me".into())),
            Some(Path::new("/home/me").join(".claude").join("hardware-lock"))
        );
        assert_eq!(lock_root(None, None), None);
        assert_eq!(lock_root(None, Some("".into())), None);
    }

    #[test]
    fn a_resident_model_gets_a_record_keyed_to_its_server_with_vram_and_ram_in_mib() {
        let root = tempfile::tempdir().expect("dir");
        let mut registrar = Registrar::with_identity(root.path().to_path_buf(), stub);
        registrar.sync(&[status("qwen3-coder-30b", Some(4242), 12 * GIB + 1, GIB / 2)]);
        assert_eq!(files_in(root.path()), ["imperium-4242.json"]);
        let r = read(root.path(), 4242);
        assert_eq!(r["v"], 1);
        assert_eq!(r["id"], "imperium-4242");
        assert_eq!(r["pid"], 4242);
        assert_eq!(r["hardware"], "imperium runtime: qwen3-coder-30b resident");
        assert_eq!(r["amounts"]["vram"], 12 * 1024 + 1);
        assert_eq!(r["amounts"]["ram"], 512);
        assert_eq!(r["image"], "llama-server.exe");
        assert_eq!(r["procStartedAt"], 4_242_000);
    }

    #[test]
    fn a_model_with_no_process_no_memory_or_a_dead_server_gets_no_record() {
        let root = tempfile::tempdir().expect("dir");
        let mut registrar = Registrar::with_identity(root.path().to_path_buf(), stub);
        let mut crashed = status("c", Some(3), GIB, 0);
        crashed.crashed = true;
        registrar.sync(&[
            status("no-pid", None, GIB, 0),
            status("empty", Some(2), 0, 0),
            crashed,
        ]);
        assert!(files_in(root.path()).is_empty());
    }

    #[test]
    fn a_changed_holding_is_rewritten_keeping_when_it_began_and_an_unloaded_model_loses_its_record()
    {
        let root = tempfile::tempdir().expect("dir");
        let mut registrar = Registrar::with_identity(root.path().to_path_buf(), stub);
        registrar.sync(&[status("m", Some(7), 4 * GIB, 0)]);
        let first = read(root.path(), 7);
        registrar.sync(&[status("m", Some(7), 5 * GIB, 0)]);
        let second = read(root.path(), 7);
        assert_eq!(second["amounts"]["vram"], 5 * 1024);
        assert_eq!(second["acquiredAt"], first["acquiredAt"]);
        registrar.sync(&[]);
        assert!(files_in(root.path()).is_empty());
    }

    #[test]
    fn an_unchanged_holding_is_not_written_again() {
        let loaded = [status("m", Some(7), 4 * GIB, 0)];
        let mut registrar = Registrar::with_identity(PathBuf::new(), stub);
        let wanted = holdings(&loaded);
        registrar.written.insert(
            7,
            Written {
                holding: wanted[&7].clone(),
                since_ms: 1,
            },
        );
        assert_eq!(
            changes(&registrar.written, &wanted),
            (Vec::new(), Vec::new())
        );
        let none = BTreeMap::new();
        let (write, remove) = changes(&registrar.written, &none);
        assert!(write.is_empty());
        assert_eq!(remove, [7]);
    }

    #[test]
    fn with_no_lock_folder_nothing_is_created_and_a_folder_that_goes_away_is_forgotten() {
        let parent = tempfile::tempdir().expect("dir");
        let root = parent.path().join("hardware-lock");
        let mut registrar = Registrar::with_identity(root.clone(), stub);
        registrar.sync(&[status("m", Some(7), GIB, 0)]);
        assert!(!root.exists());
        assert!(registrar.written.is_empty());
        std::fs::create_dir(&root).expect("folder");
        registrar.sync(&[status("m", Some(7), GIB, 0)]);
        assert_eq!(files_in(&root), ["imperium-7.json"]);
    }

    #[test]
    fn dropping_the_registrar_removes_its_records_and_a_control_character_never_reaches_the_label()
    {
        let root = tempfile::tempdir().expect("dir");
        {
            let mut registrar = Registrar::with_identity(root.path().to_path_buf(), stub);
            registrar.sync(&[status("a\nb\u{7}c", Some(9), GIB, 0)]);
            assert_eq!(
                read(root.path(), 9)["hardware"],
                "imperium runtime: abc resident"
            );
        }
        assert!(files_in(root.path()).is_empty());
    }

    #[test]
    fn records_an_earlier_daemon_left_are_cleared_once_and_a_pid_that_is_gone_gets_no_record() {
        let root = tempfile::tempdir().expect("dir");
        let folder = root.path().join("v2").join("external");
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("imperium-99.json"), "{}").expect("old");
        std::fs::write(folder.join("other-1.json"), "{}").expect("foreign");
        let mut registrar = Registrar::with_identity(root.path().to_path_buf(), |_| None);
        registrar.sync(&[]);
        assert!(!folder.join("imperium-99.json").exists());
        assert!(folder.join("other-1.json").exists());
        registrar.sync(&[status("m", Some(5), GIB, 0)]);
        assert!(!folder.join("imperium-5.json").exists());
    }
}
