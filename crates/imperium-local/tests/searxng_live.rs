//! The real install of the pinned SearXNG, through the same code the daemon uses: uv, the
//! digest-checked source, the hashed wheels-only sync, and a start under each server in turn.
//! It needs the network (GitHub and PyPI only; it never reaches a search engine), so it is
//! ignored by default; the `searxng-live` workflow runs it on Linux, macOS and Windows.

use imperium_local::runtime::GITHUB_REFUSED;
use imperium_local::searxng_env::{
    HttpFetch, Plan, ProcessSmoke, SystemRunner, Tools, install, install_env, managed,
    pinned_commit, status,
};

/// How a failed real install is reported: a request GitHub refused leaves the installation
/// untested, which is not the same as a broken one. Both fail the run.
fn failure(error: &str) -> String {
    if error.contains(GITHUB_REFUSED) {
        format!(
            "LIVE_RESULT refused: the installation was not tested, because GitHub refused a \
             request from this address; run it again later. {error}"
        )
    } else {
        format!("LIVE_RESULT broken: the installation failed. {error}")
    }
}

#[test]
fn a_refused_request_is_told_apart_from_a_broken_installation() {
    let refused = failure(&format!(
        "{GITHUB_REFUSED} (403 Forbidden for https://api.github.com)"
    ));
    assert!(refused.starts_with("LIVE_RESULT refused:"), "{refused}");
    let broken = failure("the SearXNG archive has the wrong digest");
    assert!(broken.starts_with("LIVE_RESULT broken:"), "{broken}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "installs SearXNG from the network; run by the searxng-live workflow"]
async fn the_pinned_searxng_installs_and_starts() {
    let data = tempfile::tempdir().unwrap();
    let handle = tokio::runtime::Handle::current();
    let data_dir = data.path().to_path_buf();
    let outcome = tokio::task::spawn_blocking(move || {
        let env = install_env(
            std::env::vars(),
            &data_dir.join("cache").join("uv"),
            &data_dir.join("runtimes").join("uv").join("python"),
        );
        let fetch = HttpFetch::new(handle)?;
        let (runner, smoke) = (SystemRunner::default(), ProcessSmoke::default());
        let tools = Tools {
            runner: &runner,
            fetch: &fetch,
            smoke: &smoke,
        };
        let started = std::time::Instant::now();
        let record = install(&data_dir, &Plan::new(None)?, &env, &tools, &mut |event| {
            println!("{event:?}");
        })?;
        println!(
            "LIVE_RESULT install_s={:.1} serve={} uv={}",
            started.elapsed().as_secs_f32(),
            record.serve.name(),
            record.uv_source
        );
        Ok::<_, String>(record)
    })
    .await
    .unwrap();
    let record = outcome.unwrap_or_else(|error| panic!("{}", failure(&error)));
    assert_eq!(record.commit, pinned_commit());
    assert_eq!(managed(data.path()), Some(record));
    assert!(!status(data.path()).update_available);
}
