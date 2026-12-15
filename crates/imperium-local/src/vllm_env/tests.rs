#![cfg_attr(not(unix), allow(unused_imports))]
use super::containers::{
    container_name, container_owner, fresh_container_name, scope, sweep_stale_containers,
    valid_scope,
};
use super::docker::docker_run_args;
use super::plan::{
    Mode, Plan, pinned_image, pinned_python, pinned_version, valid_image, valid_version,
};
use super::record::{Managed, managed, root, state_path, venv_dir, venv_program, write_managed};
use super::resolve::{Launch, resolve};
use super::runner::{MAX_LINE, RunResult, Runner, SystemRunner, redact};
use super::setup::{Event, check_existing, setup, step};
use super::status::{remove, status};
use imperium_config::VllmSettings;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use std::time::Instant;

use std::cell::RefCell;

#[test]
fn a_server_refuses_docker_mode_and_nothing_else() {
    let error = Mode::Docker.allowed(true).unwrap_err();
    assert!(error.contains("server"), "{error}");
    assert!(Mode::Docker.allowed(false).is_ok());
    assert!(Mode::Venv.allowed(true).is_ok());
    assert!(Mode::Wsl.allowed(true).is_ok());
}

/// A runner that records what it was asked and answers from a script; it can make the files
/// a real `uv` would.
struct Fake {
    calls: RefCell<Vec<String>>,
    /// `(program, first argument)` that fails, or is missing.
    fail: Option<(&'static str, &'static str)>,
    missing: Option<&'static str>,
    venv: PathBuf,
}

impl Fake {
    fn new(venv: PathBuf) -> Self {
        Fake {
            calls: RefCell::new(Vec::new()),
            fail: None,
            missing: None,
            venv,
        }
    }
}

impl Runner for Fake {
    fn run(&self, program: &str, args: &[String], on_line: &mut dyn FnMut(&str)) -> RunResult {
        self.calls
            .borrow_mut()
            .push(format!("{program} {}", args.join(" ")));
        if self.missing == Some(program) {
            return RunResult::Missing;
        }
        let first = args.first().map(String::as_str).unwrap_or("");
        on_line(&format!("{program} {first} output"));
        if self.fail == Some((program_name(program), first)) {
            on_line("error: no matching distribution");
            return RunResult::Failed("exited with code 1".into());
        }
        if program == "uv" && first == "venv" {
            std::fs::create_dir_all(venv_program(&self.venv, "python").parent().unwrap()).unwrap();
        }
        if program == "uv" && first == "pip" {
            std::fs::write(venv_program(&self.venv, "vllm"), "").unwrap();
        }
        RunResult::Ok
    }
}

fn program_name(program: &str) -> &str {
    if program.ends_with("vllm") || program.ends_with("vllm.exe") {
        "vllm"
    } else {
        program
    }
}

fn plan(mode: Mode) -> Plan {
    Plan::new(mode, &VllmSettings::default(), None).unwrap()
}

fn events(on: &RefCell<Vec<Event>>) -> impl FnMut(Event) + '_ {
    move |event| on.borrow_mut().push(event)
}

#[test]
fn the_pins_are_read() {
    assert!(pinned_version().chars().next().unwrap().is_ascii_digit());
    assert!(pinned_image().contains(pinned_version()));
    assert_eq!(pinned_python(), "3.12");
    let plan = plan(Mode::Venv);
    assert_eq!(plan.version, pinned_version());
    assert_eq!(plan.image, pinned_image());
}

#[test]
fn settings_and_a_flag_override_the_pins_and_bad_values_are_refused() {
    let settings = VllmSettings {
        version: "0.10.2".into(),
        docker_image: "registry.example/vllm:rocm".into(),
        ..VllmSettings::default()
    };
    let plan = Plan::new(Mode::Venv, &settings, None).unwrap();
    assert_eq!(plan.version, "0.10.2");
    assert_eq!(plan.image, "registry.example/vllm:rocm");
    let flagged = Plan::new(Mode::Venv, &settings, Some("0.9.0")).unwrap();
    assert_eq!(flagged.version, "0.9.0");
    for bad in ["--upgrade", "0.1 && rm", "", "a b", ".x"] {
        assert!(
            Plan::new(Mode::Venv, &settings, Some(bad)).is_err() || bad.is_empty(),
            "{bad}"
        );
    }
    let bad_image = VllmSettings {
        docker_image: "-v /:/host".into(),
        ..VllmSettings::default()
    };
    assert!(Plan::new(Mode::Docker, &bad_image, None).is_err());
}

#[test]
fn requirements_name_disk_and_gpu() {
    let venv = plan(Mode::Venv).requirements().join("\n");
    assert!(
        venv.contains("GiB") && venv.contains("NVIDIA") && venv.contains("uv"),
        "{venv}"
    );
    let docker = plan(Mode::Docker).requirements().join("\n");
    assert!(
        docker.contains(pinned_image()) && docker.contains("Container Toolkit"),
        "{docker}"
    );
}

#[test]
fn setup_makes_the_environment_with_uv_and_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan(Mode::Venv);
    let venv = venv_dir(dir.path(), &plan.version);
    let fake = Fake::new(venv.clone());
    let log = RefCell::new(Vec::new());
    let record = setup(&fake, dir.path(), &plan, &mut events(&log)).unwrap();
    assert_eq!(record.mode, Mode::Venv);
    let calls = fake.calls.borrow();
    assert_eq!(calls[0], "uv --version");
    assert!(
        calls[1].starts_with("uv venv --python 3.12 "),
        "{}",
        calls[1]
    );
    assert!(
        calls[2].starts_with("uv pip install --python "),
        "{}",
        calls[2]
    );
    assert!(
        calls[2].ends_with(&format!("vllm=={}", plan.version)),
        "{}",
        calls[2]
    );
    assert!(calls[3].ends_with("--version"), "{}", calls[3]);
    assert_eq!(calls.len(), 4);
    // The record and the executable are there, and resolve picks them.
    assert_eq!(managed(dir.path()), Some(record));
    assert_eq!(
        resolve(dir.path(), ""),
        Launch::Command(venv_program(&venv, "vllm"))
    );
    // A command the user chose wins over the managed environment.
    assert_eq!(
        resolve(dir.path(), "/opt/vllm"),
        Launch::Command(PathBuf::from("/opt/vllm"))
    );
    assert!(log.borrow().iter().any(|e| matches!(e, Event::Output(_))));
    let status = status(dir.path());
    assert!(status.present);
    assert_eq!(status.managed.unwrap().version, plan.version);
    // Running it again changes nothing and runs nothing.
    let again = Fake::new(venv);
    setup(&again, dir.path(), &plan, &mut |_| {}).unwrap();
    assert!(again.calls.borrow().is_empty());
}

#[test]
fn a_failed_install_cleans_up_and_shows_the_end_of_the_output() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan(Mode::Venv);
    let venv = venv_dir(dir.path(), &plan.version);
    let mut fake = Fake::new(venv.clone());
    fake.fail = Some(("uv", "pip"));
    let log = RefCell::new(Vec::new());
    let error = setup(&fake, dir.path(), &plan, &mut events(&log)).unwrap_err();
    assert!(error.step.contains("installing vLLM"), "{error}");
    assert!(
        error
            .tail
            .iter()
            .any(|l| l.contains("no matching distribution")),
        "{error:?}"
    );
    assert!(!venv.exists(), "the unfinished environment is removed");
    assert_eq!(managed(dir.path()), None);
    assert!(log.borrow().iter().any(|e| matches!(e, Event::Warning(_))));
    // Nothing is recorded, so resolve keeps using `vllm` on PATH.
    assert_eq!(
        resolve(dir.path(), ""),
        Launch::Command(PathBuf::from("vllm"))
    );
}

#[test]
fn a_missing_uv_says_how_to_get_it_and_makes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan(Mode::Venv);
    let mut fake = Fake::new(venv_dir(dir.path(), &plan.version));
    fake.missing = Some("uv");
    let error = setup(&fake, dir.path(), &plan, &mut |_| {}).unwrap_err();
    assert!(error.message.contains("docs.astral.sh/uv"), "{error}");
    assert!(!root(dir.path()).exists());
}

#[test]
fn docker_mode_pulls_the_image_and_remove_takes_it_away() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan(Mode::Docker);
    let fake = Fake::new(dir.path().join("unused"));
    let record = setup(&fake, dir.path(), &plan, &mut |_| {}).unwrap();
    assert_eq!(record.image.as_deref(), Some(pinned_image()));
    assert_eq!(
        *fake.calls.borrow(),
        vec![
            "docker --version".to_string(),
            format!("docker pull {}", pinned_image())
        ]
    );
    assert_eq!(
        resolve(dir.path(), ""),
        Launch::Docker {
            docker: PathBuf::from("docker"),
            image: pinned_image().into()
        }
    );
    let removal = Fake::new(dir.path().join("unused"));
    let removed = remove(&removal, dir.path(), &mut |_| {}).unwrap();
    assert_eq!(removed, Some(record));
    assert_eq!(
        *removal.calls.borrow(),
        vec![format!("docker rmi {}", pinned_image())]
    );
    assert_eq!(managed(dir.path()), None);
    // Nothing left to remove.
    assert_eq!(remove(&removal, dir.path(), &mut |_| {}).unwrap(), None);
}

#[test]
fn remove_deletes_the_environment_and_only_that() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan(Mode::Venv);
    let fake = Fake::new(venv_dir(dir.path(), &plan.version));
    setup(&fake, dir.path(), &plan, &mut |_| {}).unwrap();
    let other = dir.path().join("runtimes").join("llama.cpp");
    std::fs::create_dir_all(&other).unwrap();
    let removal = Fake::new(dir.path().join("unused"));
    remove(&removal, dir.path(), &mut |_| {}).unwrap();
    assert!(
        removal.calls.borrow().is_empty(),
        "venv removal runs no command"
    );
    assert!(!root(dir.path()).join(&plan.version).exists());
    assert!(other.exists());
    assert!(!status(dir.path()).present);
}

#[test]
fn a_record_with_a_missing_executable_resolves_to_path() {
    let dir = tempfile::tempdir().unwrap();
    write_managed(
        dir.path(),
        &Managed {
            mode: Mode::Venv,
            version: "0.11.0".into(),
            image: None,
            distro: None,
            venv: None,
        },
    )
    .unwrap();
    assert_eq!(
        resolve(dir.path(), ""),
        Launch::Command(PathBuf::from("vllm"))
    );
    assert!(!status(dir.path()).present);
    // An unreadable record is no record.
    std::fs::write(state_path(dir.path()), "{ not json").unwrap();
    assert_eq!(managed(dir.path()), None);
    // A record naming an image that could be an option is not used.
    write_managed(
        dir.path(),
        &Managed {
            mode: Mode::Docker,
            version: "x".into(),
            image: Some("--privileged".into()),
            distro: None,
            venv: None,
        },
    )
    .unwrap();
    assert_eq!(
        resolve(dir.path(), ""),
        Launch::Command(PathBuf::from("vllm"))
    );
}

#[test]
fn credentials_and_tokens_are_masked() {
    assert_eq!(
        redact("Downloading https://user:s3cret@pypi.example/simple/vllm/"),
        "Downloading https://***@pypi.example/simple/vllm/"
    );
    assert_eq!(
        redact("using https://pypi.org/simple and https://a:b@x.y/z?token=1"),
        "using https://pypi.org/simple and https://***@x.y/z?token=1"
    );
    assert_eq!(
        redact("Authorization: Bearer hf_abcdefghijklmnopqrstuvwxyz0123"),
        "Authorization: Bearer hf_***"
    );
    // Words that merely contain hf_ are not tokens.
    assert_eq!(redact("shelf_life hf_x"), "shelf_life hf_x");
    assert_eq!(redact("plain line"), "plain line");
    assert_eq!(redact("://@"), "://***@");
}

#[test]
fn the_container_command_mounts_the_model_read_only_and_listens_inside() {
    let serve: Vec<String> = [
        "serve",
        "/home/u/models/Qwen3-8B",
        "--host",
        "127.0.0.1",
        "--served-model-name",
        "q",
        "--max-model-len",
        "8192",
    ]
    .map(String::from)
    .to_vec();
    let args = docker_run_args(
        "vllm/vllm-openai:v0.11.0",
        &container_name(77, 3, 8123),
        8123,
        "host-1:0123456789ab",
        &serve,
    )
    .unwrap();
    let text = args.join(" ");
    let expected = format!(
        "run --rm --pull=never --name imperium-vllm-77-3-8123 --gpus all --ipc=host --security-opt no-new-privileges -e VLLM_NO_USAGE_STATS=1 -e DO_NOT_TRACK=1 --label imperium.scope=host-1:0123456789ab --label imperium.pid={} -p 127.0.0.1:8123:8123 ",
        std::process::id()
    );
    assert!(text.starts_with(&expected), "{text}");
    assert!(
        text.contains(
            "--mount type=bind,source=/home/u/models/Qwen3-8B,target=/models/model,readonly"
        ),
        "{text}"
    );
    assert!(text.contains("--entrypoint vllm vllm/vllm-openai:v0.11.0 serve /models/model --host 0.0.0.0 --served-model-name q"), "{text}");
    assert!(text.ends_with("--max-model-len 8192 --port 8123"), "{text}");
    assert!(
        !text.contains("127.0.0.1 "),
        "the host inside is opened: {text}"
    );
    // Refusals.
    assert!(docker_run_args("--privileged", "n", 1, "s", &serve).is_err());
    assert!(docker_run_args("img", "n", 1, "s", &[]).is_err());
    assert!(docker_run_args("img", "n", 1, "bad scope", &serve).is_err());
    assert!(docker_run_args("img", "n", 1, "", &serve).is_err());
    let comma: Vec<String> = ["serve", "/a,b"].map(String::from).to_vec();
    assert!(docker_run_args("img", "n", 1, "s", &comma).is_err());
}

#[cfg(unix)]
#[test]
fn the_real_runner_reads_a_commands_output_in_lines_and_tells_failure_and_absence() {
    let runner = SystemRunner::default();
    let mut lines = Vec::new();
    let args = [
        "-c".to_string(),
        "echo one; echo two 1>&2; printf 'a\\rb\\n'".to_string(),
    ];
    assert_eq!(
        runner.run("sh", &args, &mut |l| lines.push(l.to_string())),
        RunResult::Ok
    );
    assert!(
        lines.contains(&"one".to_string()) && lines.contains(&"two".to_string()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"a".to_string()) && lines.contains(&"b".to_string()),
        "{lines:?}"
    );
    let failing = ["-c".to_string(), "exit 3".to_string()];
    assert!(matches!(
        runner.run("sh", &failing, &mut |_| {}),
        RunResult::Failed(_)
    ));
    assert_eq!(
        runner.run("imperium-no-such-program", &[], &mut |_| {}),
        RunResult::Missing
    );
    // A long line is cut.
    let long = [
        "-c".to_string(),
        "head -c 5000 /dev/zero | tr '\\0' x; echo".to_string(),
    ];
    let mut seen = Vec::new();
    runner.run("sh", &long, &mut |l| seen.push(l.to_string()));
    assert!(
        seen.iter().all(|l| l.chars().count() <= MAX_LINE + 3),
        "{}",
        seen[0].len()
    );
}

#[test]
fn an_explicit_vllm_command_forces_the_one_on_path() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan(Mode::Venv);
    let fake = Fake::new(venv_dir(dir.path(), &plan.version));
    setup(&fake, dir.path(), &plan, &mut |_| {}).unwrap();
    // Unset: the managed environment. Set to `vllm`: the user asked for PATH.
    assert!(matches!(resolve(dir.path(), ""), Launch::Command(p) if p != Path::new("vllm")));
    assert_eq!(
        resolve(dir.path(), "vllm"),
        Launch::Command(PathBuf::from("vllm"))
    );
}

#[test]
fn a_record_edited_to_point_elsewhere_is_ignored_and_never_removed() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("runtimes").join("x");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep"), "").unwrap();
    for version in ["../x", "..", "a/b", "-rf", ""] {
        std::fs::create_dir_all(root(dir.path())).unwrap();
        std::fs::write(
            state_path(dir.path()),
            format!(r#"{{"mode":"venv","version":"{version}"}}"#),
        )
        .unwrap();
        assert_eq!(managed(dir.path()), None, "{version:?}");
        assert_eq!(
            resolve(dir.path(), ""),
            Launch::Command(PathBuf::from("vllm"))
        );
        assert!(!status(dir.path()).present);
        let runner = Fake::new(dir.path().join("unused"));
        let error = remove(&runner, dir.path(), &mut |_| {}).unwrap_err();
        assert!(error.contains("nothing was removed"), "{error}");
        assert!(runner.calls.borrow().is_empty());
        assert!(outside.join("keep").exists(), "{version:?}");
        assert!(
            state_path(dir.path()).exists(),
            "the record is left for the user"
        );
    }
    // An image that could be an option is refused too, and no `docker` runs.
    std::fs::write(
        state_path(dir.path()),
        r#"{"mode":"docker","version":"0.11.0","image":"--privileged"}"#,
    )
    .unwrap();
    let runner = Fake::new(dir.path().join("unused"));
    assert!(remove(&runner, dir.path(), &mut |_| {}).is_err());
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn image_references_are_checked() {
    let long_image = "a".repeat(201);
    let long_version = "1".repeat(65);
    for good in [
        "vllm/vllm-openai:v0.11.0",
        "vllm/vllm-openai",
        "registry.example.com:5000/team/vllm_rocm:6.4-rc1",
        "ghcr.io/org/img@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "a--b",
        "a__b",
    ] {
        assert!(valid_image(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "--",
        "-v",
        "--privileged",
        "a b",
        "img;rm",
        "img$(x)",
        "img\nx",
        "img`x`",
        "img'x",
        "img\"x",
        long_image.as_str(),
    ] {
        assert!(valid_image(bad).is_err(), "{bad:?}");
    }
    for good in ["0.11.0", "0.10.2.post1", "1.0.0rc1", "0.11.0+cu126"] {
        assert!(valid_version(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "-1",
        ".1",
        "1 2",
        "1/2",
        "1;2",
        "../x",
        long_version.as_str(),
    ] {
        assert!(valid_version(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn setting_up_something_else_needs_the_old_one_removed_first() {
    let dir = tempfile::tempdir().unwrap();
    let venv_plan = plan(Mode::Venv);
    let fake = Fake::new(venv_dir(dir.path(), &venv_plan.version));
    setup(&fake, dir.path(), &venv_plan, &mut |_| {}).unwrap();
    // The same one is fine; another version or mode is not, and nothing runs.
    assert!(check_existing(dir.path(), &venv_plan).is_ok());
    let settings = VllmSettings::default();
    let other = Plan::new(Mode::Venv, &settings, Some("0.9.0")).unwrap();
    let docker = plan(Mode::Docker);
    for plan in [&other, &docker] {
        let runner = Fake::new(dir.path().join("unused"));
        let error = setup(&runner, dir.path(), plan, &mut |_| {}).unwrap_err();
        assert!(error.message.contains("vllm remove"), "{error}");
        assert!(runner.calls.borrow().is_empty());
    }
    // A Docker setup with another image is refused the same way.
    let other_dir = tempfile::tempdir().unwrap();
    let runner = Fake::new(other_dir.path().join("unused"));
    setup(&runner, other_dir.path(), &docker, &mut |_| {}).unwrap();
    let rocm = VllmSettings {
        docker_image: "registry.example/vllm:rocm".into(),
        ..VllmSettings::default()
    };
    let changed = Plan::new(Mode::Docker, &rocm, None).unwrap();
    assert!(check_existing(other_dir.path(), &changed).is_err());
    // `--version` does not apply to Docker.
    let flagged = Plan::new(Mode::Docker, &settings, Some("0.9.0")).unwrap();
    assert_eq!(flagged.version, pinned_version());
    assert!(check_existing(other_dir.path(), &flagged).is_ok());
}

#[test]
fn container_names_are_unique_and_name_their_owner() {
    let a = fresh_container_name(8000);
    let b = fresh_container_name(8000);
    assert_ne!(a, b);
    assert_eq!(container_owner(&a), Some(std::process::id()));
    assert_eq!(container_name(7, 2, 9), "imperium-vllm-7-2-9");
    assert_eq!(container_owner("imperium-vllm-7-2-9"), Some(7));
    assert_eq!(container_owner("imperium-vllm-x-2-9"), None);
    assert_eq!(container_owner("other"), None);
}

/// A `docker` that appends the arguments of every call to `log` and lists the given names for
/// `ps`; with `hang` it then sleeps for a long time instead.
#[cfg(unix)]
fn fake_docker(dir: &Path, names: &[&str], log: &Path, hang: bool) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let listing: String = names.iter().map(|name| format!("echo {name}\n")).collect();
    let hang = if hang { "exec sleep 30\n" } else { "" };
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {}\n{hang}if [ \"$1\" = ps ]; then\n{listing}fi\nexit 0\n",
        log.display()
    );
    let path = dir.join("docker");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn only_containers_of_dead_daemons_are_swept() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let docker = fake_docker(
        dir.path(),
        &[
            "imperium-vllm-999999999-0-8000",
            "imperium-vllm-555-1-8001",
            "imperium-vllm-4242-0-8002",
            "imperium-vllm-x-1-1",
            "unrelated",
        ],
        &log,
        false,
    );
    // 555 is this process, 4242 is another daemon that is still running.
    let removed = sweep_stale_containers(
        &docker,
        SCOPE,
        555,
        &|pid| pid == 4242,
        false,
        Duration::from_secs(10),
    );
    assert_eq!(removed, vec!["imperium-vllm-999999999-0-8000".to_string()]);
    // Only this host and data folder's containers are listed, then the dead one removed.
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        calls,
        vec![
            format!(
                "ps -a --filter label=imperium.scope={SCOPE} --filter name=^imperium-vllm- --format {{{{.Names}}}}"
            ),
            "rm -f imperium-vllm-999999999-0-8000".to_string(),
        ]
    );
    // No Docker, nothing swept.
    assert!(
        sweep_stale_containers(
            &dir.path().join("none"),
            SCOPE,
            1,
            &|_| false,
            false,
            Duration::from_secs(10)
        )
        .is_empty()
    );
}

#[cfg(unix)]
const SCOPE: &str = "host-1:0123456789ab";

#[cfg(unix)]
#[test]
fn a_docker_host_means_nothing_is_swept_and_docker_is_not_called() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let docker = fake_docker(dir.path(), &["imperium-vllm-999999999-0-8000"], &log, false);
    let removed = sweep_stale_containers(
        &docker,
        SCOPE,
        555,
        &|_| false,
        true,
        Duration::from_secs(10),
    );
    assert!(removed.is_empty());
    assert!(!log.exists(), "docker was not run");
    // A scope that is not ours to filter by is refused too.
    assert!(
        sweep_stale_containers(&docker, "", 555, &|_| false, false, Duration::from_secs(10))
            .is_empty()
    );
    assert!(!log.exists());
}

#[cfg(unix)]
#[test]
fn a_hung_docker_is_given_up_on_after_the_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let docker = fake_docker(dir.path(), &["imperium-vllm-999999999-0-8000"], &log, true);
    let started = Instant::now();
    let removed = sweep_stale_containers(
        &docker,
        SCOPE,
        555,
        &|_| false,
        false,
        Duration::from_millis(300),
    );
    assert!(removed.is_empty());
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn the_scope_names_this_host_and_data_folder_in_command_line_safe_characters() {
    let a = scope(Path::new("/home/a/.local/share/imperium"));
    let b = scope(Path::new("/home/b/.local/share/imperium"));
    assert_ne!(a, b, "another data folder is another scope");
    assert_eq!(a, scope(Path::new("/home/a/.local/share/imperium")));
    assert!(valid_scope(&a).is_ok(), "{a}");
    let (host, hash) = a.rsplit_once(':').unwrap();
    assert!(!host.is_empty());
    assert_eq!(hash.len(), 12);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    for bad in ["", "a b", "a;b", "a=b", "x\ny"] {
        assert!(valid_scope(bad).is_err(), "{bad:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_command_over_its_timeout_is_killed() {
    let runner = SystemRunner {
        timeout: Duration::from_millis(300),
    };
    let args = ["-c".to_string(), "echo started; exec sleep 30".to_string()];
    let mut lines = Vec::new();
    let started = Instant::now();
    let result = runner.run("sh", &args, &mut |l| lines.push(l.to_string()));
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        matches!(&result, RunResult::Failed(why) if why.contains("timed out")),
        "{result:?}"
    );
    assert!(lines.contains(&"started".to_string()), "{lines:?}");
}
