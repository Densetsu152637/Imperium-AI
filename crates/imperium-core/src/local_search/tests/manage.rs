//! The settings file, the paused engines, and installing, switching and removing.

use std::sync::atomic::{AtomicUsize, Ordering};

use imperium_local::searxng_env::Event;
use imperium_protocol::methods::{LocalSearchEngine, LocalSearchStatusResult};

use super::super::suspensions::{Reason, Suspension};
use super::*;

const NOW: u64 = 1_800_000_000_000;
const HOUR: u64 = 3600 * 1000;

fn paused(reason: Reason, until_ms: u64) -> Suspensions {
    Suspensions::from([("google".into(), Suspension { reason, until_ms })])
}

fn yaml(wanted: &LocalSearchSettings, paused: &Suspensions) -> String {
    generated(wanted, paused, 4711).yaml().unwrap()
}

#[test]
fn the_settings_file_is_the_golden_one() {
    let wanted = LocalSearchSettings::default();
    let custom = LocalSearchSettings {
        engines: vec!["brave".into(), "duckduckgo".into()],
        safe_search: "strict".into(),
        timeout_s: 12,
        ..LocalSearchSettings::default()
    };
    let none = Suspensions::new();
    let walled = paused(Reason::Captcha, NOW + HOUR);
    assert_eq!(yaml(&wanted, &none), include_str!("golden/default.yml"));
    assert_eq!(yaml(&custom, &none), include_str!("golden/custom.yml"));
    assert_eq!(yaml(&wanted, &walled), include_str!("golden/suspended.yml"));
}

#[test]
fn an_engine_that_is_turned_off_is_dropped_and_a_refused_one_never_kept() {
    let defaults = LocalSearchSettings::default();
    assert_eq!(defaults.engines, searxng_env::default_engines());
    for off in &defaults.engines {
        let mut fewer = defaults.clone();
        fewer.engines.retain(|name| name != off);
        let text = yaml(&fewer, &Suspensions::new());
        assert!(!text.contains(&format!("\"{off}\"")), "{off}: {text}");
    }
    // As a hand-edited file could say it.
    let mut edited = defaults;
    edited.engines.extend(searxng_env::refused_engines());
    let text = yaml(&edited, &Suspensions::new());
    for refused in searxng_env::refused_engines() {
        assert!(!text.contains(&refused), "{refused}: {text}");
    }
}

#[test]
fn pauses_are_kept_until_they_are_over_and_never_longer_than_the_longest() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(searxng_env::run_dir(home.path())).unwrap();
    let report = serde_json::json!({
        "google": {"remaining_s": 400 * 24 * 3600, "reason": "x".repeat(5000)},
        "bing": {"remaining_s": 60, "reason": "SearxEngineTooManyRequestsException"},
        "brave": {"remaining_s": 0, "reason": "CAPTCHA"},
        "duckduckgo": "\u{7}",
        "not an engine": {"remaining_s": 60, "reason": "CAPTCHA"},
    });
    suspensions::keep(home.path(), suspensions::reported(&report, NOW), NOW).unwrap();
    let kept = suspensions::read(home.path(), NOW);
    let days_15 = 15 * 24 * HOUR;
    let expected = Suspensions::from([
        (
            "bing".into(),
            Suspension {
                reason: Reason::TooManyRequests,
                until_ms: NOW + 60_000,
            },
        ),
        (
            "google".into(),
            Suspension {
                reason: Reason::Other,
                until_ms: NOW + days_15,
            },
        ),
    ]);
    assert_eq!(kept, expected);
    assert_eq!(suspensions::read(home.path(), NOW + 60_000).len(), 1);
    assert!(suspensions::read(home.path(), NOW + days_15).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_engine_stays_off_after_a_restart_until_its_time_is_over() {
    let home = Home::new();
    let search = home.search("walled", &[], patient());
    let settings = searxng_env::run_dir(home.data()).join("settings.yml");
    let has_google = || {
        std::fs::read_to_string(&settings)
            .unwrap()
            .contains("\"google\"")
    };
    search.endpoint().await.unwrap();
    assert!(has_google());
    let status = search.status(true).await.unwrap();
    assert_eq!(status.state, "running");
    let google = engine(&status, "google");
    assert!(google.enabled);
    assert_eq!(google.suspended.as_deref(), Some("captcha"));
    assert!(google.suspended_until_ms.is_some());
    assert_eq!(engine(&status, "bing").suspended, None);

    // Other settings start it again between two searches, without the paused engine.
    let mut wanted = LocalSearchSettings {
        timeout_s: 5,
        ..LocalSearchSettings::default()
    };
    search.configure(wanted.clone());
    search.endpoint().await.unwrap();
    assert_eq!(home.starts().len(), 2);
    assert!(!has_google());

    // Nothing is started when every engine that is on is paused.
    wanted.engines = vec!["google".into()];
    search.configure(wanted);
    let error = search.endpoint().await.unwrap_err();
    assert!(error.contains("google: CAPTCHA, 24 h left"), "{error}");
    assert_eq!(home.starts().len(), 2);
    search.shutdown().await;
}

fn engine(status: &LocalSearchStatusResult, name: &str) -> LocalSearchEngine {
    let found = status.engines.iter().find(|engine| engine.name == name);
    found.unwrap_or_else(|| panic!("no {name}")).clone()
}

/// A search server whose installs are made up by `outcome`; how often one began.
fn installing(
    data_dir: &Path,
    outcome: Result<(), String>,
) -> (Arc<LocalSearch>, Arc<AtomicUsize>) {
    let begun = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&begun);
    let setup = Setup {
        install: Box::new(move |_, _, _, on_event| {
            count.fetch_add(1, Ordering::SeqCst);
            on_event(Event::Step("Installing the locked packages".into()));
            for line in 0..100 {
                on_event(Event::Output(format!("line {line}")));
            }
            outcome.clone()
        }),
        ..Setup::default()
    };
    let search = Arc::new(LocalSearch::new(data_dir.to_path_buf(), setup));
    (search, begun)
}

async fn finished(search: &LocalSearch) -> LocalSearchJob {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let job = search.status(true).await.unwrap().job.expect("a job");
        if job.state != "running" {
            return job;
        }
        assert!(Instant::now() < deadline, "the install never ended");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_installed_before_the_shown_commit_is_approved() {
    let home = tempfile::tempdir().unwrap();
    let (search, begun) = installing(home.path(), Ok(()));

    // Looking at the offer, however often, and searching.
    for _ in 0..2 {
        let status = search.status(true).await.unwrap();
        assert_eq!(status.state, "not_installed");
        assert_eq!(status.job, None);
        let offer = status.offer.expect("what it would download");
        assert_eq!(offer.commit, searxng_env::pinned_commit());
        assert!(offer.downloads.iter().all(|one| !one.from.is_empty()));
        assert!(offer.downloads.iter().any(|one| one.sha256.is_some()));
        assert!(status.licence.contains("AGPL"), "{}", status.licence);
        assert_eq!(search.endpoint().await.unwrap_err(), NOT_INSTALLED);
    }
    let other = "0".repeat(40);
    for commit in ["", "  ", &other, &searxng_env::pinned_commit()[..12]] {
        search.install(Action::Install, commit).unwrap_err();
    }
    let error = search
        .install(Action::Update, searxng_env::pinned_commit())
        .unwrap_err();
    assert!(error.contains("nothing to update"), "{error}");
    assert_eq!(begun.load(Ordering::SeqCst), 0);
    assert!(!searxng_env::root(home.path()).exists());

    let job = search
        .install(Action::Install, searxng_env::pinned_commit())
        .unwrap();
    assert_eq!(
        (job.state.as_str(), job.action.as_str()),
        ("running", "install")
    );
    assert_eq!(finished(&search).await.state, "done");
    assert_eq!(begun.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_install_says_why_with_the_end_of_its_output_and_can_be_tried_again() {
    let home = tempfile::tempdir().unwrap();
    let (search, begun) = installing(home.path(), Err("the digest is another".into()));
    for tried in 1..=2 {
        search
            .install(Action::Install, searxng_env::pinned_commit())
            .unwrap();
        let job = finished(&search).await;
        assert_eq!(job.state, "failed");
        assert_eq!(job.message.as_deref(), Some("the digest is another"));
        assert_eq!(job.step, "Installing the locked packages");
        assert_eq!(job.log.len(), 40);
        assert_eq!(job.log.last().map(String::as_str), Some("line 99"));
        // The job ends a moment before the next one may begin.
        drop(search.working.lock().await);
        assert_eq!(begun.load(Ordering::SeqCst), tried);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_kept_failing_starts_again_when_the_user_says_so_and_remove_deletes_it() {
    let home = Home::new();
    let search = home.search("serve", &[], patient());
    for _ in 0..MAX_FAILURES {
        let endpoint = search.endpoint().await.unwrap();
        crash(&search, &endpoint).await;
    }
    search.endpoint().await.unwrap_err();
    let status = search.status(true).await.unwrap();
    assert_eq!(status.state, "failed");
    let problem = status.problem.unwrap();
    assert!(problem.contains("the engines are on fire"), "{problem}");
    assert_eq!(status.offer, None, "the pinned one is installed");

    search.use_install(&"0".repeat(40)).await.unwrap_err();
    search
        .use_install(searxng_env::pinned_commit())
        .await
        .unwrap();
    let endpoint = search.endpoint().await.unwrap();
    assert_eq!(search.status(true).await.unwrap().state, "running");

    search.remove().await.unwrap();
    assert_eq!(get(&endpoint, "/search").await, "", "it was stopped");
    assert!(!searxng_env::root(home.data()).exists());
    assert_eq!(search.status(true).await.unwrap().state, "not_installed");
    assert_eq!(search.endpoint().await.unwrap_err(), NOT_INSTALLED);
}
