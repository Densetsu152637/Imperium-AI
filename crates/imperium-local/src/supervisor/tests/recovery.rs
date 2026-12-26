//! Device loss and bounded crash recovery, with no running model or GPU.

use super::*;

async fn retire(supervisor: &Supervisor) {
    supervisor
        .execute(Action::Unload { model: "a".into() }, Reason::Crashed)
        .await
        .unwrap();
}

async fn expect_paused(supervisor: &Supervisor, cause: &str) {
    for _ in 0..8 {
        let error = supervisor.acquire("a", "session/agent").await.unwrap_err();
        assert!(error.contains(cause), "{error}");
        assert!(error.contains("imperium models test"), "{error}");
    }
    assert_eq!(supervisor.availability("a"), Availability::Unavailable);
}

#[tokio::test(start_paused = true)]
async fn an_exit_reporting_device_loss_pauses_a_gguf_and_a_vllm_model() {
    for format in [Format::Gguf, Format::Safetensors] {
        let launcher = Arc::new(FakeLauncher::default());
        let supervisor = Supervisor::start(
            vec![LocalModel {
                format,
                ..model("a", 3)
            }],
            settings(),
            Runtimes {
                vllm_available: true,
                ..Runtimes::default()
            },
            &hardware(),
            launcher.clone(),
        );
        drop(supervisor.acquire("a", "session/agent").await.unwrap());
        *lock(&launcher.exit_reason) = Some("backend failed: VK_ERROR_DEVICE_LOST".into());
        retire(&supervisor).await;
        tokio::time::advance(Duration::from_secs(3600)).await;
        expect_paused(&supervisor, "graphics device loss").await;
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn device_loss_while_starting_prevents_the_quick_restart() {
    let launcher = Arc::new(FakeLauncher::default());
    *lock(&launcher.start_error) = Some("DXGI_ERROR_DEVICE_REMOVED".into());
    let supervisor = supervisor(launcher.clone());

    expect_paused(&supervisor, "graphics device loss").await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);

    let automatic = supervisor
        .execute(Action::Load { model: "a".into() }, Reason::Request)
        .await
        .unwrap_err();
    assert!(automatic.contains("graphics device loss"));
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);

    *lock(&launcher.start_error) = None;
    drop(
        supervisor
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert!(supervisor.recovery_problem("a").is_none());
    drop(supervisor.acquire("a", "session/agent").await.unwrap());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn an_inference_error_pauses_only_the_server_generation_that_reported_it() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(launcher.clone());
    let lease = supervisor.acquire("a", "session/agent").await.unwrap();
    let report = lease.failure_reporter.clone().unwrap();
    assert!(report("ordinary temporary overload").is_none());
    let reason = report("Device was lost. Extra server diagnostics.").unwrap();
    assert!(reason.contains("graphics device loss"));
    assert!(!reason.contains("Extra server diagnostics"));
    drop(lease);

    expect_paused(&supervisor, "graphics device loss").await;
    retire(&supervisor).await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    drop(
        supervisor
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert!(report("device lost").is_none());
    assert!(supervisor.recovery_problem("a").is_none());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn only_a_short_burst_of_gpu_crashes_pauses_automatic_loading() {
    for (use_gpu, delay, paused) in [(true, 0, true), (true, 31, false), (false, 0, false)] {
        let launcher = Arc::new(FakeLauncher::default());
        let mut hardware = hardware();
        if !use_gpu {
            hardware.gpus.clear();
            hardware.ram_available_bytes = 16 * GIB;
        }
        let supervisor = Supervisor::start(
            vec![model("a", 3)],
            settings(),
            Runtimes::default(),
            &hardware,
            launcher.clone(),
        );
        for _ in 0..3 {
            drop(supervisor.acquire("a", "session/agent").await.unwrap());
            *lock(&launcher.exit_reason) = Some("the process exited without a diagnosis".into());
            retire(&supervisor).await;
            *lock(&launcher.exit_reason) = None;
            tokio::time::advance(Duration::from_secs(delay)).await;
        }
        if paused {
            expect_paused(&supervisor, "three times within one minute").await;
            assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
        } else {
            drop(supervisor.acquire("a", "session/agent").await.unwrap());
            assert_eq!(launcher.launches.load(Ordering::SeqCst), 4);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn repeated_unexplained_startup_exits_count_each_gpu_launch() {
    let launcher = Arc::new(FakeLauncher::default());
    launcher.unexplained_start.store(true, Ordering::SeqCst);
    let supervisor = supervisor(launcher.clone());

    let first = supervisor.acquire("a", "session/agent").await.unwrap_err();
    assert!(first.contains("before it was ready"), "{first}");
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);

    expect_paused(&supervisor, "three times within one minute").await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);

    launcher.unexplained_start.store(false, Ordering::SeqCst);
    drop(
        supervisor
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 4);
}

#[tokio::test(start_paused = true)]
async fn ordinary_launcher_errors_and_cpu_startup_exits_keep_trying() {
    for use_gpu in [true, false] {
        let launcher = Arc::new(FakeLauncher::default());
        let mut hardware = hardware();
        if use_gpu {
            launcher.fail_all.store(true, Ordering::SeqCst);
        } else {
            hardware.gpus.clear();
            hardware.ram_available_bytes = 16 * GIB;
            launcher.unexplained_start.store(true, Ordering::SeqCst);
        }
        let supervisor = Supervisor::start(
            vec![model("a", 3)],
            settings(),
            Runtimes::default(),
            &hardware,
            launcher.clone(),
        );
        for _ in 0..3 {
            assert!(supervisor.acquire("a", "session/agent").await.is_err());
        }
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 6);
        assert!(supervisor.recovery_problem("a").is_none());
    }
}
