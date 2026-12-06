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

use super::host::{DirectLauncher, Launcher, ProcessHost, remove_profile_dir};
use super::session::Browser;
use super::tools::{BrowserSetup, Takeover};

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
    /// A browser the user has taken over is in use, whatever its clock says.
    takeover: Weak<Takeover>,
}

struct Inner {
    config: BrowserConfig,
    /// The program and window mode in force: `config`'s, until the settings change them.
    settings: Mutex<(PathBuf, bool)>,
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
            .field("program", &self.program())
            .finish_non_exhaustive()
    }
}

impl BrowserService {
    /// A service with nothing running yet. Inside a Tokio runtime it also closes the contexts
    /// of sessions idle for [`Bounds::idle_close`].
    pub fn new(config: BrowserConfig) -> Arc<Self> {
        migrate_legacy_profile(&config.root);
        let inner = Arc::new(Inner {
            settings: Mutex::new((config.program.clone(), config.headless)),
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
    pub fn program(&self) -> PathBuf {
        locked(&self.inner.settings).0.clone()
    }

    pub fn headless(&self) -> bool {
        locked(&self.inner.settings).1
    }

    /// The settings now name this program and window mode. When they differ from the ones in
    /// force, every browser is ended and waited for (a process still holding the profile would
    /// block the next one), and each session's browser starts again, under the new settings, on
    /// its next use. True when anything changed.
    pub fn reconfigure(&self, program: PathBuf, headless: bool) -> bool {
        {
            let mut settings = locked(&self.inner.settings);
            if settings.0 == program && settings.1 == headless {
                return false;
            }
            *settings = (program, headless);
        }
        self.shutdown();
        true
    }

    /// Closes every session's browser and ends every browser process, waiting for each to be
    /// gone. The service starts browsers again on the next `open`.
    pub fn shutdown(&self) {
        // One at a time with placing a session, so none is placed on a process being ended.
        let _placing = self.inner.launching.try_lock().ok();
        let instances: Vec<_> = locked(&self.inner.slots)
            .iter()
            .filter_map(|slot| slot.instance.upgrade())
            .collect();
        for instance in instances {
            // A call in flight holds the browser; its next call finds the process gone and
            // starts a new one.
            if let Ok(mut guard) = instance.try_lock()
                && let Some(mut browser) = guard.take()
            {
                browser.close_now();
            }
        }
        for entry in std::mem::take(&mut *locked(&self.inner.hosts)) {
            entry.host.kill();
            if matches!(entry.key, HostKey::Overflow(_)) {
                remove_profile_dir(entry.host.profile_dir());
            }
        }
    }

    /// Removes the profile folders nobody can be using: a throwaway one left by a daemon that
    /// stopped, and a per-session one for a session `exists` says is gone.
    pub fn remove_orphans(&self, exists: &dyn Fn(&str) -> bool) {
        let root = &self.inner.config.root;
        let running: Vec<PathBuf> = locked(&self.inner.hosts)
            .iter()
            .map(|entry| entry.host.profile_dir().to_path_buf())
            .collect();
        let mut stale: Vec<PathBuf> = Vec::new();
        for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("off-") && entry.path().is_dir() {
                stale.push(entry.path());
            }
        }
        let sessions = root.join("sessions");
        for entry in std::fs::read_dir(&sessions).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() && !exists(&name) {
                stale.push(entry.path());
            }
        }
        for folder in stale {
            if !running.contains(&folder) {
                remove_profile_dir(&folder);
            }
        }
    }

    /// A session's handle to the service; its browser starts on first use.
    pub fn session(self: &Arc<Self>, session_id: &str, mode: ProfileMode) -> BrowserSetup {
        let setup = BrowserSetup::new(Arc::clone(self), session_id, mode);
        let mut slots = locked(&self.inner.slots);
        slots.retain(|slot| slot.instance.strong_count() > 0);
        slots.push(Slot {
            session: session_id.to_string(),
            instance: Arc::downgrade(&setup.instance),
            takeover: Arc::downgrade(&setup.takeover),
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
        // The process, helpers included, is gone when `kill` returns, so nothing refills the
        // folder: it is removed here, never by something that outlives this call.
        for entry in removed {
            entry.host.kill();
        }
        // Not while a session is being placed (it may be this one starting again), and not if a
        // process of that profile is running again: its folder is then in use.
        if delete_profile
            && valid_session_id(session_id)
            && self.inner.launching.try_lock().is_ok_and(|_placing| {
                !locked(&self.inner.hosts)
                    .iter()
                    .any(|entry| entry.key == own)
            })
        {
            remove_profile_dir(&self.inner.profile_dir(&own));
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

/// Whether `id` can be a folder's name under the profiles folder: letters, digits, `-` and `_`.
fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Before the service, the one profile lived straight under `root`. If it is there and the
/// shared profile is not, everything in `root` that is not another profile moves into
/// `root/shared`, so the sign-ins it holds are kept.
fn migrate_legacy_profile(root: &std::path::Path) {
    let shared = root.join("shared");
    if shared.exists() || !(root.join("Local State").exists() || root.join("Default").exists()) {
        return;
    }
    if let Err(error) = std::fs::create_dir_all(&shared) {
        tracing::warn!(%error, "could not make the shared browser profile's folder");
        return;
    }
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if text == "shared" || text == "sessions" || text.starts_with("off-") {
            continue;
        }
        if let Err(error) = std::fs::rename(entry.path(), shared.join(&name)) {
            tracing::warn!(%error, file = %text, "could not move a file into the shared browser profile");
            return;
        }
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
    async fn host_for(
        &self,
        mode: ProfileMode,
        session_id: &str,
    ) -> Result<Arc<ProcessHost>, String> {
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
                if !valid_session_id(session_id) {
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
        let (program, headless) = locked(&self.settings).clone();
        let host = ProcessHost::start(
            self.config.launcher.as_ref(),
            &program,
            &dir,
            headless,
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
                // A browser the user has taken over is in use, whatever its clock says.
                .filter(|slot| {
                    !slot
                        .takeover
                        .upgrade()
                        .is_some_and(|takeover| takeover.user_driving())
                })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::browser_for_tests;
    use crate::browser::testing::process_exists;
    use axum::Router;
    use axum::response::Html;
    use axum::routing::get;

    /// A site with a few pages: `/a`, `/b`, `/c` have titles, `/a` links to `/c` in a new
    /// window, `/set` sets a cookie, and `/show` writes the cookies the page can see.
    async fn site() -> String {
        let page = |title: &'static str, body: &'static str| {
            get(move || async move {
                Html(format!(
                    "<html><head><title>{title}</title></head><body>{body}</body></html>"
                ))
            })
        };
        let app = Router::new()
            .route(
                "/a",
                page("Page A", r#"<a id="pop" target="_blank" href="/c">pop</a>"#),
            )
            .route("/b", page("Page B", "second"))
            .route("/c", page("Page C", "popup"))
            .route(
                "/frame",
                page("Frame", r#"<iframe src="/file.bin"></iframe>"#),
            )
            .route(
                "/link",
                page(
                    "Link",
                    r#"<a id="dl" href="/file.bin" download="report.bin">get</a>"#,
                ),
            )
            .route(
                "/file.bin",
                get(|| async {
                    (
                        [
                            ("content-type", "application/octet-stream"),
                            ("content-disposition", "attachment; filename=\"report.bin\""),
                        ],
                        vec![1u8; 64],
                    )
                }),
            )
            .route(
                "/set",
                get(|| async {
                    (
                        [("set-cookie", "sentinel=1; Path=/")],
                        Html("<html><head><title>Set</title></head><body>set</body></html>"),
                    )
                }),
            )
            .route(
                "/show",
                page(
                    "Show",
                    "<script>document.write('cookies=[' + document.cookie + ']')</script>",
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        base
    }

    fn service(program: PathBuf, root: &std::path::Path, bounds: Bounds) -> Arc<BrowserService> {
        let mut config = BrowserConfig::new(program, root.to_path_buf(), true);
        config.bounds = bounds;
        BrowserService::new(config)
    }

    #[tokio::test]
    async fn a_browser_that_cannot_start_says_so_and_a_bad_session_id_names_no_profile() {
        let root = tempfile::tempdir().unwrap();
        let service = service(
            PathBuf::from("imperium-no-such-browser"),
            root.path(),
            Bounds::default(),
        );
        let error = service.open(ProfileMode::Shared, "s").await.unwrap_err();
        assert!(error.contains("could not start"), "{error}");
        for id in ["", "..", "a/b", "a\\b", "x y"] {
            let error = service.open(ProfileMode::PerSession, id).await.unwrap_err();
            assert!(
                error.contains("cannot name a browser profile"),
                "{id}: {error}"
            );
        }
        assert!(
            !root.path().join("sessions").exists(),
            "no profile folder was made for a bad id"
        );
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn two_sessions_use_the_browser_at_once_and_each_sees_only_its_own_tabs() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let base = site().await;
        let root = tempfile::tempdir().unwrap();
        let service = service(program, root.path(), Bounds::default());
        let (first, second) = tokio::join!(
            service.open(ProfileMode::Shared, "first"),
            service.open(ProfileMode::Shared, "second"),
        );
        let (mut first, mut second) = (first.unwrap(), second.unwrap());
        // One process holds both.
        assert_eq!(service.process_ids().len(), 1);
        // They work at the same time: each opens pages while the other does.
        let url = |path: &str| format!("{base}/{path}");
        let (url_a, url_c) = (url("a"), url("c"));
        let (a, c) = tokio::join!(first.open(&url_a, false), second.open(&url_c, false));
        assert!(a.unwrap().starts_with("Page A"));
        assert!(c.unwrap().starts_with("Page C"));
        first.open(&url("b"), true).await.unwrap();
        let tabs = first.tabs().await.unwrap();
        assert_eq!(
            tabs.iter()
                .map(|tab| tab.title.as_str())
                .collect::<Vec<_>>(),
            ["Page A", "Page B"]
        );
        let tabs = second.tabs().await.unwrap();
        assert_eq!(
            tabs.iter()
                .map(|tab| (tab.id.as_str(), tab.title.as_str()))
                .collect::<Vec<_>>(),
            [("1", "Page C")],
            "the second session sees none of the first's tabs"
        );
        // A page of the first that opens a window gives the first a tab, and the second nothing.
        first.switch_tab("1").await.unwrap();
        first.click("#pop").await.unwrap();
        let notices = first.notices().await;
        assert!(
            notices.iter().any(|line| line.contains("opened tab 3")),
            "{notices:?}"
        );
        assert_eq!(first.tabs().await.unwrap().len(), 3);
        assert!(second.notices().await.is_empty());
        assert_eq!(second.tabs().await.unwrap().len(), 1);
        // Tab ids are per session: the second cannot name the first's tab 2, and closing its
        // own last tab is refused whatever the first has.
        assert!(
            second
                .switch_tab("2")
                .await
                .unwrap_err()
                .contains("there is no tab")
        );
        assert!(
            second
                .close_tab("1")
                .await
                .unwrap_err()
                .contains("last tab")
        );
        // Ending the first leaves the second's page where it was.
        drop(first);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(second.read().await.unwrap().contains("Page C"));
        assert_eq!(second.tabs().await.unwrap().len(), 1);
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn off_mode_leaves_no_cookie_behind_after_the_context_closes() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let base = site().await;
        let root = tempfile::tempdir().unwrap();
        let service = service(program, root.path(), Bounds::default());
        let cookies = |text: String| text.contains("cookies=[sentinel=1]");

        let mut one = service.open(ProfileMode::Off, "one").await.unwrap();
        assert!(one.isolated());
        one.open(&format!("{base}/set"), false).await.unwrap();
        // Positive control: the page that set it sees it, in the same context.
        assert!(cookies(
            one.open(&format!("{base}/show"), false).await.unwrap()
        ));
        // Another context open at the same time does not.
        let mut other = service.open(ProfileMode::Off, "other").await.unwrap();
        assert!(!cookies(
            other.open(&format!("{base}/show"), false).await.unwrap()
        ));
        // The profile's own context does not either.
        let mut shared = service.open(ProfileMode::Shared, "shared").await.unwrap();
        assert!(!shared.isolated());
        assert!(!cookies(
            shared.open(&format!("{base}/show"), false).await.unwrap()
        ));

        // The context closes, and a new one finds no cookie.
        drop(one);
        let mut again = service.open(ProfileMode::Off, "again").await.unwrap();
        let text = again.open(&format!("{base}/show"), false).await.unwrap();
        assert!(text.contains("cookies=[]"), "{text}");
        // Nothing of it was written into the profile either.
        let on_disk = std::fs::read_dir(root.path().join("shared").join("Default"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|entry| entry.file_name() == "Cookies")
            })
            .unwrap_or(false);
        if on_disk {
            let bytes = std::fs::read(root.path().join("shared").join("Default").join("Cookies"))
                .unwrap_or_default();
            assert!(
                !bytes.windows(8).any(|window| window == b"sentinel"),
                "the cookie reached the profile"
            );
        }
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_second_process_on_one_profile_cannot_start() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        // This is why one process serves a profile and sessions get contexts in it: before the
        // service, every session started a process of its own on the same folder.
        let profile = tempfile::tempdir().unwrap();
        let first = ProcessHost::start(&DirectLauncher, &program, profile.path(), true, false)
            .await
            .expect("the first process starts");
        assert!(!first.is_dead());
        let second =
            ProcessHost::start(&DirectLauncher, &program, profile.path(), true, false).await;
        let error = second.expect_err("the second process on the same profile must not start");
        eprintln!("second process on one profile: {error}");
        assert!(!first.is_dead(), "the first one was not disturbed");
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn the_bounds_hold_and_an_off_session_goes_to_a_throwaway_process_when_the_shared_one_is_full()
     {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let service = service(
            program,
            root.path(),
            Bounds {
                sessions_per_process: 1,
                processes: 2,
                idle_close: Duration::from_secs(600),
            },
        );
        let one = service.open(ProfileMode::Shared, "one").await.unwrap();
        // The shared process is full: another shared session is refused, not squeezed in.
        let error = service.open(ProfileMode::Shared, "two").await.unwrap_err();
        assert!(error.contains("at its limit"), "{error}");
        // An off session keeps nothing, so it gets a throwaway process of its own.
        let off = service.open(ProfileMode::Off, "off").await.unwrap();
        assert_eq!(service.process_ids().len(), 2);
        // Both processes are at their limit and so are the processes: refused.
        let error = service.open(ProfileMode::Off, "more").await.unwrap_err();
        assert!(error.contains("at its limit"), "{error}");
        // Room made by ending a session is used again.
        drop(off);
        service.close_idle();
        let again = service.open(ProfileMode::Off, "again").await.unwrap();
        drop((one, again));
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_browser_idle_for_too_long_is_closed_and_one_in_use_is_not() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let service = service(
            program,
            root.path(),
            Bounds {
                idle_close: Duration::from_millis(1500),
                ..Bounds::default()
            },
        );
        let setup = service.session("idle", ProfileMode::Off);
        {
            let mut guard = setup.instance.lock().await;
            let mut browser = service.open(ProfileMode::Off, "idle").await.unwrap();
            // Idle counts from the last use, not from when starting it began.
            browser.touch();
            *guard = Some(browser);
        }
        // Not yet idle.
        service.close_idle();
        assert!(setup.instance.lock().await.is_some());
        // Idle for longer than the bound, but a call holds it: left alone.
        let held = setup.instance.lock().await;
        tokio::time::sleep(Duration::from_millis(1800)).await;
        service.close_idle();
        assert!(held.is_some());
        // A user driving it keeps it open however long it has been idle.
        setup.takeover.set_user(true);
        drop(held);
        service.close_idle();
        assert!(setup.instance.lock().await.is_some());
        setup.takeover.set_user(false);
        // The service's own sweep closes it; the next tool call would start a new one.
        for _ in 0..50 {
            if setup.instance.lock().await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(setup.instance.lock().await.is_none());
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_per_session_profile_has_a_process_and_a_folder_of_its_own_that_end_with_the_session()
    {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let service = service(program, root.path(), Bounds::default());
        let mine = service.open(ProfileMode::PerSession, "mine").await.unwrap();
        let theirs = service
            .open(ProfileMode::PerSession, "theirs")
            .await
            .unwrap();
        assert_eq!(service.process_ids().len(), 2);
        let folder = root.path().join("sessions").join("mine");
        assert!(folder.is_dir());
        drop((mine, theirs));
        // Ending the session ends its browser and waits for it, so the folder is gone when the
        // call returns: nothing is left to refill it.
        service.end_session("mine", true);
        assert_eq!(service.process_ids().len(), 1);
        assert!(!folder.exists(), "the folder ends with the session");
        // The folder goes whether or not a process of it was running.
        std::fs::create_dir_all(root.path().join("sessions").join("gone")).unwrap();
        service.end_session("gone", true);
        assert!(!root.path().join("sessions").join("gone").exists());
        // Ending without deleting keeps it, for the session's resume.
        service.end_session("theirs", false);
        assert!(root.path().join("sessions").join("theirs").is_dir());
        assert!(root.path().join("sessions").join("theirs").is_dir());
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn dropping_the_service_leaves_no_browser_process_behind() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let service = service(program, root.path(), Bounds::default());
        let browser = service.open(ProfileMode::Off, "s").await.unwrap();
        let pids = service.process_ids();
        assert_eq!(pids.len(), 1);
        assert!(process_exists(pids[0]));
        // Even a session's browser that outlives the service does not keep the process.
        drop(service);
        let mut gone = false;
        for _ in 0..100 {
            if !process_exists(pids[0]) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "the browser process {} is still running", pids[0]);
        drop(browser);
    }

    #[test]
    fn a_profile_straight_under_the_folder_moves_into_the_shared_one() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        std::fs::create_dir_all(path.join("Default")).unwrap();
        std::fs::write(path.join("Default").join("Cookies"), "c").unwrap();
        std::fs::write(path.join("Local State"), "s").unwrap();
        std::fs::create_dir_all(path.join("sessions").join("one")).unwrap();
        std::fs::create_dir_all(path.join("off-1")).unwrap();
        migrate_legacy_profile(path);
        assert_eq!(
            std::fs::read_to_string(path.join("shared").join("Default").join("Cookies")).unwrap(),
            "c"
        );
        assert!(path.join("shared").join("Local State").is_file());
        assert!(!path.join("Default").exists() && !path.join("Local State").exists());
        // The other profiles stay where they are.
        assert!(path.join("sessions").join("one").is_dir() && path.join("off-1").is_dir());
        // Once the shared profile exists nothing moves again.
        std::fs::write(path.join("Local State"), "new").unwrap();
        migrate_legacy_profile(path);
        assert!(path.join("Local State").is_file());
        // A folder that never held a profile gets none made.
        let empty = tempfile::tempdir().unwrap();
        migrate_legacy_profile(empty.path());
        assert!(!empty.path().join("shared").exists());
    }

    #[test]
    fn profiles_nobody_can_be_using_are_removed_at_start() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        for folder in ["sessions/alive", "sessions/ended", "off-3", "shared"] {
            std::fs::create_dir_all(path.join(folder)).unwrap();
        }
        let service = service(PathBuf::from("chrome"), path, Bounds::default());
        service.remove_orphans(&|id| id == "alive");
        assert!(path.join("sessions").join("alive").is_dir());
        assert!(!path.join("sessions").join("ended").exists());
        assert!(!path.join("off-3").exists());
        assert!(path.join("shared").is_dir());
    }

    #[tokio::test]
    async fn new_settings_replace_the_programs_in_force_and_a_bogus_one_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let service = service(PathBuf::from("a-browser"), root.path(), Bounds::default());
        assert!(!service.reconfigure(PathBuf::from("a-browser"), true));
        assert!(service.reconfigure(PathBuf::from("another"), true));
        assert_eq!(service.program(), PathBuf::from("another"));
        assert!(service.reconfigure(PathBuf::from("another"), false));
        assert!(!service.headless());
        let error = service.open(ProfileMode::Shared, "s").await.unwrap_err();
        assert!(error.contains("another"), "{error}");
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn shutting_the_service_down_ends_its_browsers_so_the_profile_can_be_used_again() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let service = service(program, root.path(), Bounds::default());
        let setup = service.session("s", ProfileMode::Shared);
        let browser = service.open(ProfileMode::Shared, "s").await.unwrap();
        let first = service.process_ids();
        assert_eq!(first.len(), 1);
        *setup.instance.lock().await = Some(browser);
        service.shutdown();
        // Gone when `shutdown` returns, not some time after.
        assert!(
            !process_exists(first[0]),
            "the browser outlived the shutdown"
        );
        assert!(service.process_ids().is_empty());
        assert!(setup.instance.lock().await.is_none());
        // The same profile starts again: a process still holding it would have blocked this.
        let mut again = service.open(ProfileMode::Shared, "s").await.unwrap();
        let base = site().await;
        assert!(
            again
                .open(&format!("{base}/a"), false)
                .await
                .unwrap()
                .starts_with("Page A")
        );
        assert_ne!(service.process_ids(), first);
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_download_is_told_to_the_session_it_belongs_to_and_to_no_other() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let base = site().await;
        let root = tempfile::tempdir().unwrap();
        let service = service(program, root.path(), Bounds::default());
        let mut a = service.open(ProfileMode::Shared, "a").await.unwrap();
        let mut b = service.open(ProfileMode::Shared, "b").await.unwrap();
        a.open(&format!("{base}/a"), false).await.unwrap();
        // A frame inside B's page downloads a file, and then B ends.
        b.open(&format!("{base}/frame"), false).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(a.notices().await.is_empty(), "A was told of B's download");
        drop(b);
        assert!(
            a.notices().await.is_empty(),
            "A was told of an ended session's"
        );
        // Positive control: a download A's own page starts is A's.
        a.open(&format!("{base}/link"), false).await.unwrap();
        a.click("#dl").await.unwrap();
        let notices = a.notices().await;
        assert!(
            notices
                .iter()
                .any(|line| line.contains("refused it") && line.contains("/file.bin")),
            "{notices:?}"
        );
    }
}
