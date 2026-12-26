//! The checked-in CPU fixture is compiled and supplied by the NCM fixture workflow.

#[path = "fixtures/ncm_server/contract.rs"]
mod contract;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_local::backend::Ncm;
use imperium_local::caller::Verdict;
use imperium_local::ncm_runtime::{self, approve, copy_dir, exe_name, inspect};
use imperium_local::process::ProcessLauncher;
use imperium_local::scan::Format;
use imperium_local::supervisor::{LaunchSpec, Launcher};
use serde_json::Value;

const DEADLINE: Duration = Duration::from_secs(20);

#[tokio::test]
#[ignore = "requires the standalone ncm-server fixture built by NCM fixture CI"]
async fn an_approved_cpu_fixture_runs_one_chat_from_the_verified_copy() {
    let fixture = std::env::var_os("IMPERIUM_TEST_NCM_FIXTURE").expect("fixture path from CI");
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    fs::create_dir(&data).unwrap();
    let builds = root.path().join("source");
    fs::create_dir(&builds).unwrap();
    let source = builds.join(exe_name());
    fs::copy(fixture, &source).unwrap();
    let logs = root.path().join("logs");
    let launcher = ProcessLauncher::new(PathBuf::new(), PathBuf::new(), logs.clone())
        .with_ncm_data_dir(data.clone());
    let spec = launch_spec(root.path());

    let candidate = inspect(&source, &[]).unwrap();
    assert!(
        !data.join("runtimes").exists(),
        "inspection made an approval"
    );
    let no_approval = launch_error(&launcher, &spec).await;
    assert!(no_approval.contains(ncm_runtime::HOW_TO_INSTALL), "{no_approval}");
    assert!(!logs.exists(), "an unapproved server reached process setup");
    #[cfg(windows)]
    windows_controls(&source, root.path()).await;

    let approval = approve(
        &data,
        &candidate,
        1,
        Verdict::User,
        ncm_runtime::probe,
        |_| panic!("the fixture must report its CPU-only version"),
    )
    .unwrap();
    assert_eq!(approval.version.as_deref(), Some(contract::VERSION));
    assert!(!approval.cuda);
    assert_eq!(approval.sha256, candidate.sha256);
    let copy_dir = copy_dir(&data, &candidate.sha256);
    let copy = copy_dir.join(exe_name());
    assert_eq!(fs::read(&copy).unwrap(), fs::read(&source).unwrap());
    fs::write(&source, b"changed original").unwrap();

    let gpu = LaunchSpec {
        cpu_only: false,
        gpu_layers: 1,
        ..spec.clone()
    };
    let refused = launch_error(&launcher, &gpu).await;
    assert!(refused.contains("without CUDA"), "{refused}");
    assert!(!logs.exists(), "the GPU request reached process setup");

    assert_live_server(&launcher, &spec, &copy).await;

    let log = logs.join("ncm-fixture.log");
    let before = fs::read(&log).unwrap();
    fs::write(&copy, b"changed copy").unwrap();
    let refused = launch_error(&launcher, &spec).await;
    assert!(
        refused.contains("has changed since you approved it"),
        "{refused}"
    );
    assert_eq!(
        fs::read(log).unwrap(),
        before,
        "launch changed the process log"
    );
}

fn launch_spec(root: &Path) -> LaunchSpec {
    let model_path = root.join(contract::MODEL_FILE);
    fs::write(&model_path, contract::MODEL_CONTENTS).unwrap();
    LaunchSpec {
        backend: Arc::new(Ncm::default()),
        format: Format::NcmSafetensors,
        model_id: "fixture".into(),
        model_path,
        mmproj: None,
        context: 32,
        pool_tokens: 32,
        slots: 1,
        gpu_layers: 0,
        cpu_moe_layers: 0,
        cpu_only: true,
        cache_type_k: String::new(),
        cache_type_v: String::new(),
        flash_attn: String::new(),
        cache_ram_mb: 0,
        slot_save_path: None,
        gpu_memory_utilization: 0.0,
        draft: None,
        estimate_bytes: 0,
        extra_args: Vec::new(),
    }
}

async fn launch_error(launcher: &ProcessLauncher, spec: &LaunchSpec) -> String {
    tokio::time::timeout(DEADLINE, launcher.launch(spec))
        .await
        .expect("launch returned")
        .err()
        .expect("launch was refused")
        .message
}

async fn assert_live_server(launcher: &ProcessLauncher, spec: &LaunchSpec, copy: &Path) {
    let server = tokio::time::timeout(DEADLINE, launcher.launch(spec))
        .await
        .expect("fixture reached readiness")
        .unwrap();
    let observations = observe(server.base_url()).await;

    #[cfg(windows)]
    let blocked = {
        let replacement = spec.model_path.with_file_name("replacement.exe");
        fs::write(&replacement, b"replacement").unwrap();
        let overwrite = fs::OpenOptions::new().write(true).open(copy).is_err();
        let replace = fs::rename(&replacement, copy).is_err();
        let delete = fs::remove_file(copy).is_err();
        (replacement, (overwrite, replace, delete))
    };

    tokio::time::timeout(DEADLINE, server.stop())
        .await
        .expect("fixture stopped");
    drop(server);
    #[cfg(windows)]
    {
        let (replacement, refused) = blocked;
        assert_eq!(
            refused,
            (true, true, true),
            "the running copy could be changed"
        );
        // Move a different file into the tested path after the server releases its handle.
        fs::rename(replacement, copy).expect("copy replaceable after shutdown");
    }

    let (reported, chat) = observations.unwrap();
    let lines: Vec<_> = reported.lines().collect();
    let [program, cwd, loaded_library] = lines.as_slice() else {
        panic!("unexpected fixture health body: {reported}");
    };
    assert_eq!(
        dunce::canonicalize(program).unwrap(),
        dunce::canonicalize(copy).unwrap()
    );
    assert_eq!(
        dunce::canonicalize(cwd).unwrap(),
        dunce::canonicalize(copy.parent().unwrap()).unwrap()
    );
    assert_eq!(*loaded_library, "none");
    assert_eq!(chat["model"], "fixture");
    assert_eq!(chat["choices"][0]["message"]["content"], "Pong");
}

async fn observe(base: &str) -> Result<(String, Value), Box<dyn Error>> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(DEADLINE)
        .build()?;
    let root = base
        .strip_suffix("/v1")
        .ok_or("expected the fixture API base")?;
    let health = client
        .get(format!("{root}/health"))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let chat = client
        .post(format!("{base}/chat/completions"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(contract::CHAT_REQUEST)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok((health, chat))
}

#[cfg(windows)]
async fn windows_controls(source: &Path, root: &Path) {
    let link = root.join("server-link.exe");
    match std::os::windows::fs::symlink_file(source, &link) {
        Ok(()) => {
            let error = inspect(&link, &[]).unwrap_err();
            assert!(error.contains("symbolic link"), "{error}");
        }
        Err(error) if error.raw_os_error() == Some(1314) => {
            eprintln!("this runner lacks permission to create Windows file symlinks");
        }
        Err(error) => panic!("creating Windows file symlink: {error}"),
    }

    let system_root = PathBuf::from(std::env::var_os("SystemRoot").expect("Windows root"));
    let resources = system_root.join("System32").join("version.dll");
    let sentinel = source.with_file_name(contract::SENTINEL_DLL);
    fs::copy(resources, &sentinel).unwrap();
    let mut control = tokio::process::Command::new(source);
    control
        .arg("--sentinel-control")
        .current_dir(root)
        .env("PATH", system_root.join("System32"))
        .kill_on_drop(true);
    let output = tokio::time::timeout(DEADLINE, control.output())
        .await
        .expect("Windows loader control returned")
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        contract::SENTINEL_DLL
    );
}
