//! The daemon's browser service: which browser process a session's context goes in, and the
//! bounds on them.
//!
//! One process runs per profile. The `shared` profile is persistent (`<root>/shared`); a
//! `per_session` profile is persistent too, in a folder of its own (`<root>/sessions/<id>`)
//! that ends with the session; the `off` mode keeps nothing, so its sessions get a context in
//! memory that is disposed with the session. Every session has a [`Browser`] of its own in the
//! process: its tabs are its own, and no session sees another's.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use super::host::{DirectLauncher, Launcher, ProcessHost};
use super::session::Browser;
use super::tools::BrowserSetup;

/// Where a session's cookies and sign-ins live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileMode {
    /// The profile's own default context, shared with the other sessions that use the profile.
    #[default]
    Shared,
    /// A profile of the session's own, kept until the session ends.
    PerSession,
    /// A disposable context in memory: no cookie outlives the session.
    Off,
}

/// How much browser a daemon will run. Only the user raises these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// Sessions with a live context in one process.
    pub sessions_per_process: usize,
    /// Browser processes at once.
    pub processes: usize,
    /// How long a session's browser may sit unused before its context is closed.
    pub idle_close: Duration,
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds {
            sessions_per_process: 4,
            processes: 2,
            idle_close: Duration::from_secs(600),
        }
    }
}

/// What a [`BrowserService`] runs.
#[derive(Debug, Clone)]
pub struct BrowserConfig {
    pub program: PathBuf,
    /// The folder every profile lives under (`<data>/browser`).
    pub root: PathBuf,
    pub headless: bool,
    pub bounds: Bounds,
    /// How a process is started; the seam where a resource cap unit takes over.
    pub launcher: Arc<dyn Launcher>,
}

impl BrowserConfig {
    /// `program` with profiles under `root`, the default bounds and the direct launcher.
    pub fn new(program: PathBuf, root: PathBuf, headless: bool) -> Self {
        BrowserConfig {
            program,
            root,
            headless,
            bounds: Bounds::default(),
            launcher: Arc::new(DirectLauncher),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HostKey {
    Shared,
    Session(String),
    /// A throwaway profile for `off` sessions once the shared process is full.
    Overflow(u32),
}

#[derive(Debug)]
struct Entry {
    key: HostKey,
    host: Arc<ProcessHost>,
}

/// A session's browser slot, as the service sweeps it for idleness.
struct Slot {
    session: String,
    instance: Weak<tokio::sync::Mutex<Option<Browser>>>,
}

struct Inner {
    config: BrowserConfig,
    hosts: Mutex<Vec<Entry>>,
    /// Starting a process or choosing one happens one session at a time, so two sessions never
    /// both start the process one of them could use, and the bounds hold.
    launching: tokio::sync::Mutex<()>,
    slots: Mutex<Vec<Slot>>,
    overflow: AtomicU32,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Inner {
    fn drop(&mut self) {
        // No browser outlives the service, whoever still holds a handle to its process.
        for entry in locked(&self.hosts).drain(..) {
            entry.host.kill();
        }
    }
}

/// The browser service: owned by the daemon, shared by every session.
pub struct BrowserService {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for BrowserService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserService")
            .field("program", &self.inner.config.program)
            .finish_non_exhaustive()
    }
}

impl BrowserService {
    /// A service with nothing running yet. Inside a Tokio runtime it also closes the contexts
    /// of sessions idle for [`Bounds::idle_close`].
    pub fn new(config: BrowserConfig) -> Arc<Self> {
        let inner = Arc::new(Inner {
            config,
            hosts: Mutex::new(Vec::new()),
            launching: tokio::sync::Mutex::new(()),
            slots: Mutex::new(Vec::new()),
            overflow: AtomicU32::new(1),
        });
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let every = (inner.config.bounds.idle_close / 4)
                .clamp(Duration::from_millis(50), Duration::from_secs(60));
            let weak = Arc::downgrade(&inner);
            runtime.spawn(async move {
                loop {
                    tokio::time::sleep(every).await;
                    let Some(inner) = weak.upgrade() else { break };
                    inner.sweep();
                }
            });
        }
        Arc::new(BrowserService { inner })
    }

    /// The browser program this service starts.
    pub fn program(&self) -> &std::path::Path {
        &self.inner.config.program
    }

    pub fn headless(&self) -> bool {
        self.inner.config.headless
    }

    /// A session's handle to the service; its browser starts on first use.
    pub fn session(self: &Arc<Self>, session_id: &str, mode: ProfileMode) -> BrowserSetup {
        let setup = BrowserSetup::new(Arc::clone(self), session_id, mode);
        let mut slots = locked(&self.inner.slots);
        slots.retain(|slot| slot.instance.strong_count() > 0);
        slots.push(Slot {
            session: session_id.to_string(),
            instance: Arc::downgrade(&setup.instance),
        });
        setup
    }

    /// Starts a session's browser: a context of its own in a process that has room (the process
    /// is started first if need be), with one blank tab.
    pub async fn open(&self, mode: ProfileMode, session_id: &str) -> Result<Browser, String> {
        let (host, live) = {
            let _one_at_a_time = self.inner.launching.lock().await;
            let host = self.inner.host_for(mode, session_id).await?;
            let live = host.conn.enter();
            (host, live)
        };
        Browser::start(host, mode == ProfileMode::Off, live).await
    }

    /// A session ended: its browser closes, and so does the process of its own profile. With
    /// `delete_profile`, the profile's folder is removed too (the session is gone for good).
    pub fn end_session(&self, session_id: &str, delete_profile: bool) {
        let instances: Vec<_> = locked(&self.inner.slots)
            .iter()
            .filter(|slot| slot.session == session_id)
            .filter_map(|slot| slot.instance.upgrade())
            .collect();
        for instance in instances {
            // A call in flight holds the browser; it closes when the session's tools are dropped.
            if let Ok(mut guard) = instance.try_lock()
                && let Some(mut browser) = guard.take()
            {
                browser.close_now();
            }
        }
        let own = HostKey::Session(session_id.to_string());
        let removed: Vec<Entry> = {
            let mut hosts = locked(&self.inner.hosts);
            let (gone, kept) = std::mem::take(&mut *hosts)
                .into_iter()
                .partition(|entry| entry.key == own);
            *hosts = kept;
            gone
        };
        for entry in removed {
            entry.host.kill();
            if delete_profile {
                let _ = std::fs::remove_dir_all(entry.host.profile_dir());
            }
        }
    }

    /// Closes the contexts that have been idle for the bound's time, now.
    pub fn close_idle(&self) {
        self.inner.sweep();
    }

    /// The ids of the browser processes running, for the tests that look at what the operating
    /// system sees.
    #[doc(hidden)]
    pub fn process_ids(&self) -> Vec<u32> {
        locked(&self.inner.hosts)
            .iter()
            .filter_map(|entry| entry.host.process_id())
            .collect()
    }
}

impl Inner {
    /// Where the profile of `key` lives.
    fn profile_dir(&self, key: &HostKey) -> PathBuf {
        let root = &self.config.root;
        match key {
            HostKey::Shared => root.join("shared"),
            HostKey::Session(id) => root.join("sessions").join(id),
            HostKey::Overflow(n) => root.join(format!("off-{n}")),
        }
    }

    /// The process for a session's context: one that has room, started if there is none and
    /// the bounds allow another.
    async fn host_for(&self, mode: ProfileMode, session_id: &str) -> Result<Arc<ProcessHost>, String> {
        let bounds = self.config.bounds;
        let full = |what: &str| {
            format!(
                "the browser is at its limit ({what}); a session's browser closes after {} \
                 minutes unused, or end a session that uses it",
                (bounds.idle_close.as_secs() / 60).max(1)
            )
        };
        let (existing, count) = {
            let mut hosts = locked(&self.hosts);
            // A browser that died is replaced, not reused.
            hosts.retain(|entry| !entry.host.is_dead());
            let has_room = |entry: &Entry| entry.host.conn.live() < bounds.sessions_per_process;
            let wanted = |key: &HostKey| match mode {
                ProfileMode::Shared | ProfileMode::Off => *key == HostKey::Shared,
                ProfileMode::PerSession => *key == HostKey::Session(session_id.to_string()),
            };
            let primary = hosts.iter().find(|entry| wanted(&entry.key));
            let pick = match primary {
                Some(entry) if has_room(entry) => Some(entry),
                Some(_) if mode != ProfileMode::Off => {
                    return Err(full(&format!(
                        "{} sessions are using it",
                        bounds.sessions_per_process
                    )));
                }
                // An `off` session keeps nothing, so any process with room will do; if none
                // has, a throwaway one is started below when the bounds allow.
                _ if mode == ProfileMode::Off => hosts
                    .iter()
                    .find(|entry| matches!(entry.key, HostKey::Overflow(_)) && has_room(entry)),
                _ => None,
            };
            (pick.map(|entry| Arc::clone(&entry.host)), hosts.len())
        };
        if let Some(host) = existing {
            return Ok(host);
        }
        if count >= bounds.processes {
            return Err(full(&format!("{} browsers are running", bounds.processes)));
        }
        let key = match mode {
            ProfileMode::PerSession => {
                if session_id.is_empty()
                    || session_id.len() > 128
                    || !session_id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    return Err("this session's id cannot name a browser profile".into());
                }
                HostKey::Session(session_id.to_string())
            }
            _ if locked(&self.hosts)
                .iter()
                .any(|entry| entry.key == HostKey::Shared) =>
            {
                HostKey::Overflow(self.overflow.fetch_add(1, Ordering::SeqCst))
            }
            _ => HostKey::Shared,
        };
        let dir = self.profile_dir(&key);
        let host = ProcessHost::start(
            self.config.launcher.as_ref(),
            &self.config.program,
            &dir,
            self.config.headless,
            matches!(key, HostKey::Overflow(_)),
        )
        .await?;
        let host = Arc::new(host);
        locked(&self.hosts).push(Entry {
            key,
            host: Arc::clone(&host),
        });
        Ok(host)
    }

    /// Closes the browsers idle for too long, and the processes of throwaway or per-session
    /// profiles nobody uses.
    fn sweep(&self) {
        let idle = self.config.bounds.idle_close;
        let instances: Vec<_> = {
            let mut slots = locked(&self.slots);
            slots.retain(|slot| slot.instance.strong_count() > 0);
            slots
                .iter()
                .filter_map(|slot| slot.instance.upgrade())
                .collect()
        };
        for instance in instances {
            // A browser a call holds is in use, whatever its clock says.
            let Ok(mut guard) = instance.try_lock() else {
                continue;
            };
            if guard
                .as_ref()
                .is_some_and(|browser| browser.last_used().elapsed() >= idle)
                && let Some(mut browser) = guard.take()
            {
                browser.close_now();
            }
        }
        // Not while a session is being placed.
        if let Ok(_launching) = self.launching.try_lock() {
            locked(&self.hosts)
                .retain(|entry| entry.key == HostKey::Shared || entry.host.conn.live() > 0);
        }
    }
}
