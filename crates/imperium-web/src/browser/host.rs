//! One browser process: started through a [`Launcher`] with a profile folder, warmed up, made
//! to refuse downloads, and shared by every session whose context lives in it. The process ends
//! when the host is dropped.

use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::conn::Conn;
use super::{LOAD_TIMEOUT, REQUEST_TIMEOUT, log_tail, redact};
use crate::cdp::Pipe;
use crate::launch::{self, Process};
use crate::tabs;

/// From starting the browser to having a page to drive. The wait polls the debugger and ends
/// as soon as a page is listed (or the browser exits), so this is only a ceiling. A browser's
/// first start on a CI runner is cold (profile, disk cache, component registration) and took
/// more than 30 seconds once on Ubuntu, where the warm-up alone is allowed 90.
const START_TIMEOUT: Duration = Duration::from_secs(90);
/// Longest the browser may take to answer its first page load. Chrome holds that request back
/// until its own start-up work (a fresh profile registers dozens of components first) has
/// finished, which took 10 to 45 seconds on a Windows CI runner; it is waited out once, in
/// `start`, so no later page load pays for it.
const WARM_UP_TIMEOUT: Duration = Duration::from_secs(90);

/// How a browser process is started. The seam where a resource cap unit takes over: an
/// implementation starts the process however it must (inside a cap, say) and hands back what
/// [`DirectLauncher`] does, which it may wrap.
pub trait Launcher: Send + Sync + std::fmt::Debug {
    /// Starts `program` with `args` (which name `--remote-debugging-pipe`), its output going to
    /// `log`.
    fn launch(&self, program: &Path, args: &[OsString], log: File) -> std::io::Result<Launched>;
}

/// A started browser process and the daemon's ends of its debugging pipe.
pub struct Launched {
    process: Process,
    pipe: Pipe,
}

impl Launched {
    /// The browser process's id, for a launcher that puts it under a cap.
    pub fn process_id(&self) -> Option<u32> {
        self.process.id()
    }
}

impl std::fmt::Debug for Launched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launched").finish_non_exhaustive()
    }
}

/// Starts the browser as a child of the daemon, with only its debugging pipe inherited.
#[derive(Debug, Default, Clone, Copy)]
pub struct DirectLauncher;

impl Launcher for DirectLauncher {
    fn launch(&self, program: &Path, args: &[OsString], log: File) -> std::io::Result<Launched> {
        let (process, pipe) = launch::spawn(program, args, log)?;
        Ok(Launched { process, pipe })
    }
}

/// What the browser is started with: the debugger on its pipe, never a port; its own profile;
/// and WebRTC kept off the network except through a proxy, so a page cannot send UDP straight
/// out to probe the local network or learn the machine's local addresses. The sandbox is never
/// turned off.
pub(crate) fn launch_args(profile_dir: &Path, headless: bool) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(profile_dir.as_os_str());
    let mut args: Vec<OsString> = vec![
        "--remote-debugging-pipe".into(),
        user_data_dir,
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--window-size=1280,900".into(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into(),
    ];
    if headless {
        args.push("--headless=new".into());
    }
    args.push("about:blank".into());
    args
}

/// The page a browser opens by itself: never a tab of a session.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FirstPage {
    pub id: String,
    /// The browser context it is in: the profile's default one.
    pub context: String,
}

pub(crate) struct ProcessHost {
    process: Mutex<Option<Process>>,
    pub(crate) conn: Arc<Conn>,
    /// Pages the browser lists that are not tabs of any session: the one it opened by itself
    /// and the throwaway page of the start-up warm-up.
    pub(crate) ignored: Vec<String>,
    /// The profile's default browser context, where a `shared` session's tabs are.
    pub(crate) default_context: String,
    /// Whether the start-up warm-up opened its throwaway page. False when the browser would
    /// not open one (the first navigation then pays for the start-up work).
    pub(crate) warmed: bool,
    profile_dir: PathBuf,
    /// The profile folder is deleted with the process (a throwaway profile).
    remove_profile: bool,
}

impl std::fmt::Debug for ProcessHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessHost")
            .field("profile_dir", &self.profile_dir)
            .finish_non_exhaustive()
    }
}

impl Drop for ProcessHost {
    fn drop(&mut self) {
        self.kill();
        if self.remove_profile {
            // The browser may still be letting go of its files; what is left is under the data
            // folder, which the daemon cleans out on its own.
            let _ = std::fs::remove_dir_all(&self.profile_dir);
        }
    }
}

impl ProcessHost {
    /// Starts `program` with the profile in `profile_dir` and waits until it has finished
    /// starting and refuses downloads.
    pub(crate) async fn start(
        launcher: &dyn Launcher,
        program: &Path,
        profile_dir: &Path,
        headless: bool,
        remove_profile: bool,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(profile_dir).map_err(|error| error.to_string())?;
        // Defence in depth next to the debugger's refusal: should a download ever get through,
        // it lands in an empty folder of the browser's own profile, after a prompt nobody sees.
        if let Err(error) = set_download_prefs(profile_dir) {
            tracing::warn!(%error, "could not point the browser's downloads at an empty folder");
        }
        let log_path = profile_dir.join("imperium-browser.log");
        let log = File::create(&log_path).map_err(|error| error.to_string())?;
        let deadline = Instant::now() + START_TIMEOUT;
        let Launched { mut process, pipe } = launcher
            .launch(program, &launch_args(profile_dir, headless), log)
            .map_err(|error| format!("could not start {}: {error}", program.display()))?;
        let conn = Conn::new(pipe, log_path.clone());
        let waited = wait_for_page(&conn, deadline, || process.exited().is_some()).await;
        let first = match waited {
            Ok(first) => first,
            Err(reason) => {
                let status = match process.exited() {
                    Some(status) => format!("the browser exited ({status})"),
                    None => "the browser was still running".to_string(),
                };
                return Err(format!(
                    "{}; {status}; output: {}",
                    redact(&reason),
                    log_tail(&log_path)
                ));
            }
        };
        let mut host = ProcessHost::assemble(conn, Some(process), first, profile_dir);
        host.remove_profile = remove_profile;
        host.warm_up().await?;
        // After the warm-up, so the browser has finished starting. Failing to refuse downloads
        // fails the start: a browser that might save files by itself is not offered.
        host.refuse_downloads().await?;
        Ok(host)
    }

    /// A host whose browser has opened `first`.
    pub(crate) fn assemble(
        conn: Arc<Conn>,
        process: Option<Process>,
        first: FirstPage,
        profile_dir: &Path,
    ) -> Self {
        ProcessHost {
            process: Mutex::new(process),
            conn,
            ignored: vec![first.id],
            default_context: first.context,
            warmed: false,
            profile_dir: profile_dir.to_path_buf(),
            remove_profile: false,
        }
    }

    /// Ends the browser process now.
    pub(crate) fn kill(&self) {
        let process = self
            .process
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(process);
    }

    /// The browser's process id.
    pub(crate) fn process_id(&self) -> Option<u32> {
        self.process
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(Process::id)
    }

    pub(crate) fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    /// Whether the process is gone or its debugging pipe closed.
    pub(crate) fn is_dead(&self) -> bool {
        if self.conn.closed() {
            return true;
        }
        self.process
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
            .is_some_and(|process| process.exited().is_some())
    }

    /// Waits until the browser answers a first page load, for at most `WARM_UP_TIMEOUT` in
    /// all. A throwaway page loads an empty page the daemon serves on loopback for the moment
    /// (nothing leaves the machine); that load is held back by Chrome's start-up work in the
    /// same way as the first real one, so doing it here, with a long limit, keeps that wait out
    /// of the first real `Page.navigate`, whose limit is short.
    async fn warm_up(&mut self) -> Result<(), String> {
        self.warm_up_within(WARM_UP_TIMEOUT).await
    }

    /// `warm_up` with its limit chosen. The limit is on the whole wait; events the browser
    /// sends meanwhile do not extend it. Only a timeout or a closed browser fails the wait: any
    /// other answer (a navigation refused, a page replaced by another) means the request ended.
    pub(crate) async fn warm_up_within(&mut self, limit: Duration) -> Result<(), String> {
        let started = Instant::now();
        let outcome = tokio::time::timeout(limit, async {
            let opened = self.warm_up_navigations(limit).await?;
            self.warmed = opened.is_some();
            if let Some(throwaway) = opened {
                // The browser can keep listing it for a while; it is never a tab of ours.
                self.ignored.push(throwaway);
            }
            Ok::<(), String>(())
        })
        .await;
        let elapsed = started.elapsed();
        match outcome {
            Ok(Ok(())) => {
                tracing::info!(?elapsed, "the browser answered its first request");
                Ok(())
            }
            Ok(Err(error)) => {
                let error = redact(&error);
                tracing::warn!(?elapsed, %error, "the browser failed its first request");
                Err(format!("the browser did not finish starting: {error}"))
            }
            Err(_) => {
                tracing::warn!(
                    ?elapsed,
                    "the browser did not answer its first request in time"
                );
                Err(format!(
                    "the browser did not finish starting within {limit:?}; browser output: {}",
                    log_tail(self.conn.log_path())
                ))
            }
        }
    }

    /// Serves an empty page on loopback for the throwaway page, opens, loads and closes that
    /// page, and stops serving; the throwaway's target id when it was opened.
    async fn warm_up_navigations(&mut self, limit: Duration) -> Result<Option<String>, String> {
        let listener = match tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await
        {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(%error, "could not serve a page to warm the browser up");
                return Ok(None);
            }
        };
        let url = match listener.local_addr() {
            Ok(address) => format!("http://{address}/"),
            Err(error) => {
                tracing::warn!(%error, "could not serve a page to warm the browser up");
                return Ok(None);
            }
        };
        // Stopped however this ends, a warm-up cut off by its time limit included: the guard
        // goes with this future, and the page is served only for the moment of the warm-up.
        let _server = AbortOnDrop(tokio::spawn(serve_blank(listener)));
        self.throwaway(&url, limit).await
    }

    /// Opens a throwaway page, loads `url` in it and closes it again.
    async fn throwaway(&mut self, url: &str, limit: Duration) -> Result<Option<String>, String> {
        let created = match self
            .conn
            .call(
                limit,
                None,
                "Target.createTarget",
                json!({"url": "about:blank"}),
            )
            .await
        {
            Ok(created) => created,
            // Without a throwaway page there is nothing to wait on; the first navigation then
            // pays, as it did before.
            Err(error) if error.starts_with("Target.createTarget: ") => {
                tracing::warn!(%error, "could not open a page to warm the browser up");
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let Some(id) = created["targetId"]
            .as_str()
            .filter(|id| tabs::is_target_id(id))
            .map(str::to_string)
        else {
            tracing::warn!("the browser opened a page without an id");
            return Ok(None);
        };
        let outcome = self.navigate_throwaway(&id, url, limit).await;
        // Close it whatever happened (failing to is harmless) and wait until it is gone.
        self.close_target(&id).await;
        for _ in 0..30 {
            let present = self
                .conn
                .call(REQUEST_TIMEOUT, None, "Target.getTargets", json!({}))
                .await
                .is_ok_and(|reply| {
                    tabs::listed(&reply["targetInfos"])
                        .iter()
                        .any(|target| target.id == id)
                });
            if !present {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        outcome.map(|()| Some(id))
    }

    async fn navigate_throwaway(
        &mut self,
        id: &str,
        url: &str,
        limit: Duration,
    ) -> Result<(), String> {
        let attached = match self
            .conn
            .call(
                limit,
                None,
                "Target.attachToTarget",
                json!({"targetId": id, "flatten": true}),
            )
            .await
        {
            Ok(attached) => attached,
            Err(error) if error.starts_with("Target.attachToTarget: ") => {
                tracing::debug!(%error, "the browser refused to attach to the warm-up page");
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let Some(session) = attached["sessionId"].as_str() else {
            return Ok(());
        };
        match self
            .conn
            .call(limit, Some(session), "Page.navigate", json!({"url": url}))
            .await
        {
            Err(error) if !error.starts_with("Page.navigate: ") => Err(error),
            Err(error) => {
                tracing::debug!(%error, "the browser refused the warm-up navigation");
                Ok(())
            }
            Ok(_) => Ok(()),
        }
    }

    /// Asks the browser to close a page (failing to is harmless).
    async fn close_target(&self, target: &str) {
        if tabs::is_target_id(target) {
            let _ = self
                .conn
                .call(
                    REQUEST_TIMEOUT,
                    None,
                    "Target.closeTarget",
                    json!({"targetId": target}),
                )
                .await;
        }
    }

    /// Tells the browser to refuse every download of the profile's default context and to
    /// report each one it refuses. The setting lasts while the debugging pipe is open, which
    /// is the browser's whole life. (Another context is told so when it is made.)
    pub(crate) async fn refuse_downloads(&self) -> Result<(), String> {
        refuse_downloads_in(&self.conn, None).await
    }
}

/// Tells the browser to refuse every download of a browser context (the default one when
/// `context` is `None`).
pub(crate) async fn refuse_downloads_in(
    conn: &Conn,
    context: Option<&str>,
) -> Result<(), String> {
    let mut params = json!({"behavior": "deny", "eventsEnabled": true});
    if let Some(context) = context {
        params["browserContextId"] = json!(context);
    }
    conn.call(LOAD_TIMEOUT, None, "Browser.setDownloadBehavior", params)
        .await
        .map_err(|error| format!("could not make the browser refuse downloads: {error}"))?;
    Ok(())
}

/// Sets the profile's download preferences (`Default/Preferences`) so that a download the
/// debugger's refusal missed would go to an empty folder under the profile, and only after a
/// prompt. Existing preferences are kept.
pub(crate) fn set_download_prefs(profile_dir: &Path) -> Result<(), String> {
    let folder = profile_dir.join("blocked-downloads");
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let default = profile_dir.join("Default");
    std::fs::create_dir_all(&default).map_err(|error| error.to_string())?;
    let path = default.join("Preferences");
    let mut prefs: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    for section in ["download", "savefile"] {
        if !prefs[section].is_object() {
            prefs[section] = json!({});
        }
    }
    let folder = folder.display().to_string();
    prefs["download"]["default_directory"] = json!(folder);
    prefs["download"]["prompt_for_download"] = json!(true);
    prefs["download"]["directory_upgrade"] = json!(true);
    prefs["savefile"]["default_directory"] = json!(folder);
    std::fs::write(&path, prefs.to_string()).map_err(|error| error.to_string())
}

/// Answers every request with an empty page, for the warm-up's throwaway page; ends when the
/// task is aborted. Each request is read up to its blank line, for at most 5 s.
async fn serve_blank(listener: tokio::net::TcpListener) {
    // The connections' tasks are this task's: aborting it ends them with the listener.
    let mut connections = tokio::task::JoinSet::new();
    while let Ok((mut stream, _)) = listener.accept().await {
        // Finished connections are let go of as new ones come.
        while connections.try_join_next().is_some() {}
        connections.spawn(async move {
            let mut head = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !head.windows(4).any(|window| window == b"\r\n\r\n") && head.len() < 16 * 1024 {
                match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
                    Ok(Ok(read)) if read > 0 => head.extend_from_slice(&chunk[..read]),
                    _ => return,
                }
            }
            let _ = stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\
                      Connection: close\r\n\r\n",
                )
                .await;
        });
    }
}

/// A task that is aborted when this is dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Waits for the browser to list its first page and returns that page. The debugger can answer
/// after the process starts, and the page after the debugger (slow starts, notably Edge on
/// Windows), so an unanswered request or an empty list is retried until `deadline`, unless
/// `exited` reports the browser is gone or it closes its pipe.
pub(crate) async fn wait_for_page(
    conn: &Conn,
    deadline: Instant,
    mut exited: impl FnMut() -> bool,
) -> Result<FirstPage, String> {
    let mut last_error = "the browser has no page to drive".to_string();
    while Instant::now() < deadline {
        if exited() {
            return Err(format!(
                "the browser exited before it answered on its debugging pipe ({last_error})"
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        match conn
            .call(
                REQUEST_TIMEOUT.min(remaining),
                None,
                "Target.getTargets",
                json!({}),
            )
            .await
        {
            Ok(reply) => {
                if let Some(page) = tabs::listed(&reply["targetInfos"]).into_iter().next() {
                    let context = reply["targetInfos"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|info| info["targetId"].as_str() == Some(page.id.as_str()))
                        .and_then(|info| info["browserContextId"].as_str())
                        .unwrap_or_default()
                        .to_string();
                    return Ok(FirstPage {
                        id: page.id,
                        context,
                    });
                }
            }
            Err(_) if conn.closed() => {
                return Err("the browser closed its debugging pipe while starting".into());
            }
            Err(error) => last_error = error,
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!(
        "the browser did not answer on its debugging pipe ({last_error})"
    ))
}
