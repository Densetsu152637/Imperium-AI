//! The real install of the pinned SearXNG, through the same code the daemon uses: uv, the
//! digest-checked source, the hashed wheels-only sync, and a start under each server in turn.
//! It needs the network (GitHub and PyPI only; it never reaches a search engine), so it is
//! ignored by default; the `searxng-live` workflow runs it on Linux, macOS and Windows.

use imperium_local::searxng_env::{
    HttpFetch, Plan, ProcessSmoke, SystemRunner, Tools, install, install_env, managed,
    pinned_commit, status,
};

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
    let record = outcome.unwrap();
    assert_eq!(record.commit, pinned_commit());
    assert_eq!(managed(data.path()), Some(record));
    assert!(!status(data.path()).update_available);
}
