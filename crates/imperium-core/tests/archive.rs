//! Archiving sessions: by hand (kept across restarts, undone by unarchiving), once a watched pull
//! request merges, and after days without activity, never touching sessions that are busy,
//! waiting, pinned, or project agents.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::routing::post;
use imperium_core::{DaemonState, SessionOptions};
use imperium_engine::{LaunchFuture, SessionLauncher};
use imperium_github::{FailingPr, GhFuture, GitHub, PrStatus};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent, SessionStatus};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn settings(extra: &str) -> imperium_config::Settings {
    imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            format!(
                "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n{extra}"
            )
            .parse()
            .unwrap(),
        ),
    ])
    .settings()
    .unwrap()
}

fn daemon(home: &std::path::Path, extra: &str) -> Arc<DaemonState> {
    DaemonState::new(imperium_config::Paths::under(home), settings(extra), None)
}

#[tokio::test]
async fn archived_sessions_stay_archived_across_restarts_until_unarchived() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let first = daemon(home.path(), "");
    let (session, _) = first
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    drop(session);

    let archived = first.archive(&id).unwrap();
    assert!(archived.archived);
    assert!(archived.archived_at.is_some());
    assert!(
        first.session(&id).is_none(),
        "an archived session stops running"
    );
    assert_eq!(first.archived_sessions().len(), 1);
    // Its journal is kept, so its history can still be read.
    assert!(first.archived_history(&id).is_some());
    // Archiving twice changes nothing.
    assert_eq!(
        first.archive(&id).unwrap().archived_at,
        archived.archived_at
    );
    drop(first);

    // After a restart it is listed as archived and not resumed.
    let second = daemon(home.path(), "");
    assert_eq!(second.resume_sessions(), 0);
    let listed = second.archived_sessions();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].session_id, id);
    assert_eq!(listed[0].archived_at, archived.archived_at);

    // Unarchiving resumes it; the next restart continues it as usual.
    let unarchived = second.unarchive(&id).unwrap();
    assert!(!unarchived.archived);
    assert!(second.session(&id).is_some());
    assert!(second.archived_sessions().is_empty());
    drop(second);
    let third = daemon(home.path(), "");
    assert_eq!(third.resume_sessions(), 1);
    assert!(third.archived_sessions().is_empty());

    assert!(third.unarchive("nope").is_err());
    assert!(third.archive("nope").is_err());
}

#[tokio::test]
async fn an_archived_session_keeps_its_ejected_scopes_and_deleting_it_removes_them() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    drop(session);
    let sessions = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions");
    let scopes = sessions.join(format!("{id}.scopes"));
    std::fs::create_dir_all(&scopes).unwrap();
    std::fs::write(scopes.join("1.json"), "the whole scope").unwrap();

    state.archive(&id).unwrap();
    assert_eq!(
        std::fs::read_to_string(scopes.join("1.json")).unwrap(),
        "the whole scope",
        "archiving keeps the store, as it keeps the saved results"
    );
    state.delete_session(&id, false).unwrap();
    assert!(!scopes.exists(), "deleting the session deletes the store");
}

#[derive(Debug)]
struct NoLauncher;

impl SessionLauncher for NoLauncher {
    fn launch<'a>(&'a self, _brief: &'a str, _model: Option<&'a str>) -> LaunchFuture<'a> {
        Box::pin(async { Err("not in this test".to_string()) })
    }
}

#[tokio::test]
async fn idle_sessions_are_archived_after_the_set_days_but_not_pinned_busy_or_persistent_ones() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().display().to_string();
    let state = daemon(home.path(), "[sessions]\nauto_archive_after_days = 7");
    let (idle, _) = state.create_session(&dir, None).unwrap();
    let (pinned, _) = state.create_session(&dir, None).unwrap();
    state.set_pinned(&pinned, true).unwrap();
    let (agent, _) = state
        .create_session_with(
            &dir,
            None,
            SessionOptions {
                launcher: Some(Arc::new(NoLauncher)),
                ..SessionOptions::default()
            },
        )
        .unwrap();
    // An environment's persistent agent.
    let (persistent, _) = state
        .create_session_with(
            &dir,
            None,
            SessionOptions {
                persistent: true,
                ..SessionOptions::default()
            },
        )
        .unwrap();
    // A turn against an endpoint that is not there fails and leaves the session needing
    // attention: it waits on the user.
    let (waiting, _) = state.create_session(&dir, None).unwrap();
    waiting.send("hello".into()).unwrap();
    for _ in 0..200 {
        if waiting.status().0 == SessionStatus::NeedsAttention {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(waiting.status().0, SessionStatus::NeedsAttention);
    // A session the user stopped is paused, not idle-done: only the idle check archives it.
    let (stopped, _) = state.create_session(&dir, None).unwrap();
    stopped.stop();
    assert_eq!(stopped.status().0, SessionStatus::Paused);
    assert!(!state.may_auto_archive(&stopped));

    let now = SystemTime::now();
    // Not idle long enough yet.
    assert!(state.archive_idle_sessions(now + DAY * 6).is_empty());
    let mut archived = state.archive_idle_sessions(now + DAY * 8);
    archived.sort();
    let mut expected = vec![idle.id().to_string(), stopped.id().to_string()];
    expected.sort();
    assert_eq!(archived, expected);
    for kept in [&pinned, &agent, &persistent, &waiting] {
        assert!(
            state.session(kept.id()).is_some(),
            "{} was archived",
            kept.id()
        );
    }
    // Agents are not archived by hand either.
    assert!(state.archive(agent.id()).is_err());
    assert!(state.archive(persistent.id()).is_err());
}

#[tokio::test]
async fn inactivity_archiving_is_off_by_default() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    assert!(
        state
            .archive_idle_sessions(SystemTime::now() + DAY * 365)
            .is_empty()
    );
}

#[derive(Debug, Default)]
struct FakeGitHub {
    merged: AtomicBool,
}

impl GitHub for FakeGitHub {
    fn failing_prs<'a>(&'a self, _repo: &'a str) -> GhFuture<'a, Vec<FailingPr>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn failure_log<'a>(&'a self, _repo: &'a str, _url: &'a str) -> GhFuture<'a, String> {
        Box::pin(async { Ok(String::new()) })
    }

    fn pr_state<'a>(&'a self, _repo: &'a str, _number: u64) -> GhFuture<'a, String> {
        let merged = self.merged.load(Ordering::SeqCst);
        Box::pin(async move { Ok(if merged { "MERGED" } else { "OPEN" }.to_string()) })
    }

    fn pr_status<'a>(&'a self, _repo: &'a str, number: u64) -> GhFuture<'a, PrStatus> {
        let merged = self.merged.load(Ordering::SeqCst);
        Box::pin(async move {
            Ok(PrStatus {
                node_id: String::new(),
                number,
                title: "A change".into(),
                url: String::new(),
                state: if merged { "MERGED" } else { "OPEN" }.into(),
                is_draft: false,
                head_ref: "feature".into(),
                head_sha: "abc".into(),
                base_ref: "main".into(),
                is_in_merge_queue: false,
                review_decision: None,
                mergeable: "MERGEABLE".into(),
                merge_state: "CLEAN".into(),
                auto_merge: None,
                checks: Vec::new(),
            })
        })
    }
}

async fn watch_until_merged(extra: &str) -> (Arc<DaemonState>, String, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), extra);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    state.watch(&session, Some(("owner/repo".into(), 7)));
    let github = Arc::new(FakeGitHub::default());
    state
        .pr_monitor()
        .start(&state, github.clone(), Duration::from_millis(30));
    github.merged.store(true, Ordering::SeqCst);
    for _ in 0..100 {
        if session.status().0 == SessionStatus::Merged {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(session.status().0, SessionStatus::Merged);
    // Give the watcher a moment past the merge.
    tokio::time::sleep(Duration::from_millis(100)).await;
    (state, session.id().to_string(), home)
}

#[tokio::test]
async fn a_merged_pull_request_archives_its_session() {
    let (state, id, _home) = watch_until_merged("").await;
    assert!(state.session(&id).is_none());
    let archived = state.archived_sessions();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].session_id, id);
    assert_eq!(archived[0].status, SessionStatus::Merged);
}

#[tokio::test]
async fn archiving_on_merge_can_be_turned_off() {
    let (state, id, _home) =
        watch_until_merged("[sessions]\nauto_archive_on_pr_close = false").await;
    assert!(state.session(&id).is_some());
    assert!(state.archived_sessions().is_empty());
}

/// The settings of a second endpoint, `live`, for the tests whose turns reach a model.
fn live(url: &str) -> String {
    format!("[endpoints.live]\nbase_url = \"{url}\"\n[permissions]\nmode = \"ask\"")
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

struct CountDrop(Arc<AtomicUsize>);

impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Waits up to 15 s for `done`.
async fn eventually(what: &str, done: impl Fn() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what}: not within 15 s");
}

/// Whether the archived session's journal holds an event `wanted` picks.
fn journalled(state: &DaemonState, id: &str, wanted: impl Fn(&SessionEvent) -> bool) -> bool {
    state
        .archived_history(id)
        .expect("archived")
        .iter()
        .any(|event| wanted(&event.event))
}

#[tokio::test]
async fn archiving_a_session_with_a_running_turn_stops_it_and_gives_up_its_call() {
    let (sent, dropped) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
    let (calls, ends) = (Arc::clone(&sent), Arc::clone(&dropped));
    // A model that never answers.
    let url = serve(Router::new().route(
        "/v1/chat/completions",
        // Takes the body: the server does not see that a client left while one is unread.
        post(move |_: String| {
            let held = CountDrop(Arc::clone(&ends));
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                let _held = held;
                std::future::pending::<String>().await
            }
        }),
    ))
    .await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &live(&url));
    let (session, _) = state
        .create_session(&project.path().display().to_string(), Some("live:m"))
        .unwrap();
    let id = session.id().to_string();
    session.send("work".into()).unwrap();
    drop(session);
    eventually("the model call", || sent.load(Ordering::SeqCst) == 1).await;

    let archived = state.archive(&id).unwrap();
    assert!(archived.archived);
    assert_eq!(archived.status, SessionStatus::Idle);
    assert!(state.session(&id).is_none());
    assert!(journalled(&state, &id, |event| matches!(
        event,
        SessionEvent::WorkStopped {}
    )));
    eventually("the call given up", || dropped.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(sent.load(Ordering::SeqCst), 1, "no call after the archive");
    drop(state);

    // A restart keeps it archived. Unarchived, it is ready for work, not stopped.
    let second = daemon(home.path(), &live(&url));
    assert_eq!(second.resume_sessions(), 0);
    assert_eq!(second.archived_sessions().len(), 1);
    second.unarchive(&id).unwrap();
    assert!(!second.session(&id).unwrap().is_stopped());
}

/// A model whose every answer is a call that writes `b.txt`.
async fn serve_a_write() -> String {
    serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let arguments = serde_json::json!({"path": "b.txt", "content": "x"}).to_string();
            let chunk = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": "w",
                "function": {"name": "write_file", "arguments": arguments}}]}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }),
    ))
    .await
}

#[tokio::test]
async fn archiving_a_session_that_waits_on_a_permission_takes_the_request_back() {
    let url = serve_a_write().await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &live(&url));
    let (session, _) = state
        .create_session(&project.path().display().to_string(), Some("live:m"))
        .unwrap();
    let id = session.id().to_string();
    session.send("write".into()).unwrap();
    eventually("the permission request", || session.is_asking()).await;
    drop(session);

    assert!(state.archive(&id).unwrap().archived);
    eventually("the request taken back", || {
        journalled(&state, &id, |event| {
            matches!(event, SessionEvent::PermissionWithdrawn { .. })
        })
    })
    .await;
    assert!(state.session(&id).is_none());
    assert!(!project.path().join("b.txt").exists());
}

/// Archives an unattended session (as a scheduled run starts it) while the approval card of its
/// write waits: the card goes, the run ends, and nothing keeps the session.
async fn archive_with_a_card_waiting(stopped_by_the_user: bool) {
    let url = serve_a_write().await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &live(&url));
    let (running, dir) = (Arc::clone(&state), project.path().display().to_string());
    let run = tokio::spawn(async move {
        running
            .run_prompt(
                &dir,
                Some("live:m"),
                "write".into(),
                SessionOptions::default(),
                Duration::from_secs(600),
            )
            .await
    });
    eventually("the approval card", || state.approvals().list().len() == 1).await;
    let session = state.sessions().pop().unwrap();
    let id = session.id().to_string();
    if stopped_by_the_user {
        session.stop();
    }
    let kept = Arc::downgrade(&session);
    drop(session);

    assert!(state.archive(&id).unwrap().archived);
    assert!(state.approvals().list().is_empty(), "a stale card was left");
    let (ok, message, _) = tokio::time::timeout(Duration::from_secs(15), run)
        .await
        .expect("the run ends with the archive")
        .unwrap();
    assert!(!ok);
    assert_eq!(message, "the session was archived");
    eventually("the session let go", || kept.upgrade().is_none()).await;
    assert!(!project.path().join("b.txt").exists());
}

#[tokio::test]
async fn archiving_a_scheduled_run_takes_its_approval_card_back_and_ends_the_run() {
    archive_with_a_card_waiting(false).await;
}

#[tokio::test]
async fn archiving_a_run_the_user_had_stopped_takes_its_approval_card_back() {
    archive_with_a_card_waiting(true).await;
}

#[tokio::test]
async fn a_request_that_arrives_after_the_archive_queues_no_card() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let dir = project.path().display().to_string();
    let (session, _) = state.create_session(&dir, None).unwrap();
    let (other, _) = state.create_session(&dir, None).unwrap();
    state.bridge_permission(&other, "task-1", 1, "write_file", "b.txt".into());
    state.archive(session.id()).unwrap();
    state.bridge_permission(&session, ROOT_AGENT, 1, "write_file", "b.txt".into());
    // Only the card of the session that still runs.
    let cards = state.approvals().list();
    assert_eq!(cards.len(), 1);
    assert!(cards[0].summary.contains(other.id()));
    // It names the agent that asks, which may not be the session's main one.
    assert_eq!(cards[0].session_id.as_deref(), Some(other.id()));
    assert_eq!(cards[0].agent_id.as_deref(), Some("task-1"));
}

#[tokio::test]
async fn archiving_an_idle_session_records_no_stop() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    drop(session);
    state.archive(&id).unwrap();
    assert!(!journalled(&state, &id, |event| matches!(
        event,
        SessionEvent::WorkStopped {} | SessionEvent::WorkResumed {}
    )));
}
