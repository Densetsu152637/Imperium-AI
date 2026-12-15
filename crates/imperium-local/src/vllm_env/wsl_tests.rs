use super::plan::{Mode, Plan};
use super::record::{Managed, managed, state_path, venv_dir, write_managed};
use super::resolve::{Launch, resolve, resolve_for};
use super::runner::{RunResult, Runner, emit};
use super::setup::{Event, check_existing, setup};
use super::status::{remove, status_checked};
use imperium_config::VllmSettings;
use std::path::Path;
use std::path::PathBuf;

use std::cell::RefCell;

const HOME: &str = "/home/tester";

/// A runner that answers as `wsl.exe` would, from a script, and records every command line.
struct WslFake {
    calls: RefCell<Vec<String>>,
    /// A command line containing one of these fails.
    fail: Vec<&'static str>,
    /// `wsl.exe` is not installed.
    no_wsl: bool,
    /// Whether `test -x` finds the environment's `vllm`; set by the install.
    installed: RefCell<bool>,
    data_dir: PathBuf,
    /// Whether `managed.json` existed when `vllm --version` ran.
    record_at_check: RefCell<Option<bool>>,
}

impl WslFake {
    fn new(data_dir: &Path) -> Self {
        WslFake {
            calls: RefCell::new(Vec::new()),
            fail: Vec::new(),
            no_wsl: false,
            installed: RefCell::new(false),
            data_dir: data_dir.to_path_buf(),
            record_at_check: RefCell::new(None),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
}

impl Runner for WslFake {
    fn run(&self, program: &str, args: &[String], on_line: &mut dyn FnMut(&str)) -> RunResult {
        let line = format!("{program} {}", args.join(" "));
        self.calls.borrow_mut().push(line.clone());
        if self.no_wsl {
            return RunResult::Missing;
        }
        let failing = self.fail.iter().any(|f| line.contains(f));
        if line.ends_with("--exec printenv HOME") && !failing {
            // `wsl.exe` can print a warning (UTF-16 read as bytes) before the output.
            on_line("wsl: Failed to translate '\u{fffd}C:/x\u{fffd}'");
            on_line("");
            on_line(HOME);
            return RunResult::Ok;
        }
        if failing {
            on_line("error: boom");
            return RunResult::Failed("exited with code 1".into());
        }
        if line.contains("--exec test -x") && !*self.installed.borrow() {
            return RunResult::Failed("exited with code 1".into());
        }
        if line.contains("uv pip install") {
            *self.installed.borrow_mut() = true;
        }
        if line.ends_with("bin/vllm --version") {
            *self.record_at_check.borrow_mut() = Some(state_path(&self.data_dir).exists());
        }
        on_line("ok");
        RunResult::Ok
    }
}

fn settings(distro: &str) -> VllmSettings {
    VllmSettings {
        wsl_distro: distro.into(),
        ..VllmSettings::default()
    }
}

fn plan() -> Plan {
    Plan::new(Mode::Wsl, &settings("Ubuntu"), None).unwrap()
}

fn venv_of(plan: &Plan) -> String {
    format!(
        "{HOME}/.local/share/imperium/runtimes/vllm/{}/venv",
        plan.version
    )
}

fn events(on: &RefCell<Vec<Event>>) -> impl FnMut(Event) + '_ {
    move |event| on.borrow_mut().push(event)
}

fn wsl(rest: &str) -> String {
    format!("wsl.exe -d Ubuntu --exec {rest}")
}

#[test]
fn the_plan_takes_the_distro_from_the_setting_in_wsl_mode_only() {
    assert_eq!(plan().distro.as_deref(), Some("Ubuntu"));
    assert_eq!(
        Plan::new(Mode::Wsl, &settings(" "), None).unwrap().distro,
        None
    );
    assert_eq!(
        Plan::new(Mode::Venv, &settings("Ubuntu"), None)
            .unwrap()
            .distro,
        None
    );
    assert!(Plan::new(Mode::Wsl, &settings("-d"), None).is_err());
    let needs = plan().requirements().join("\n");
    assert!(needs.contains("WSL2") && needs.contains("Imperium does not install it"));
}

#[test]
fn setup_runs_the_commands_in_order_and_records_last() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan();
    let venv = venv_of(&plan);
    let fake = WslFake::new(dir.path());
    let log = RefCell::new(Vec::new());
    let record = setup(&fake, dir.path(), &plan, &mut events(&log)).unwrap();
    assert_eq!(
        fake.calls(),
        vec![
            wsl("printenv HOME"),
            wsl("uv --version"),
            wsl("nvidia-smi -L"),
            wsl(&format!("rm -rf -- {venv}")),
            wsl(&format!("uv venv --python 3.12 {venv}")),
            wsl(&format!(
                "uv pip install --python {venv}/bin/python vllm=={}",
                plan.version
            )),
            wsl(&format!("{venv}/bin/vllm --version")),
        ]
    );
    assert_eq!(
        *fake.record_at_check.borrow(),
        Some(false),
        "recorded after the check"
    );
    assert_eq!(record.mode, Mode::Wsl);
    assert_eq!(managed(dir.path()), Some(record.clone()));
    assert_eq!(record.distro.as_deref(), Some("Ubuntu"));
    assert_eq!(record.venv.as_deref(), Some(venv.as_str()));
    // Nothing was made on the Windows side but the record.
    assert!(!venv_dir(dir.path(), &plan.version).exists());
    let text = std::fs::read_to_string(state_path(dir.path())).unwrap();
    assert!(text.contains("\"mode\": \"wsl\""), "{text}");
    assert!(text.contains("\"distro\": \"Ubuntu\""), "{text}");
}

#[test]
fn uv_is_found_where_its_installer_puts_it() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan();
    let mut fake = WslFake::new(dir.path());
    fake.fail = vec!["--exec uv --version"];
    setup(&fake, dir.path(), &plan, &mut |_| {}).unwrap();
    let calls = fake.calls();
    assert!(calls.contains(&wsl(&format!("{HOME}/.local/bin/uv --version"))));
    assert!(
        calls
            .iter()
            .any(|call| call.contains(&format!("--exec {HOME}/.local/bin/uv venv"))),
        "{calls:?}"
    );
}

#[test]
fn a_missing_uv_says_how_to_install_it_and_installs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = WslFake::new(dir.path());
    fake.fail = vec!["uv --version"];
    let error = setup(&fake, dir.path(), &plan(), &mut |_| {}).unwrap_err();
    assert_eq!(error.step, "checking uv");
    assert!(error.message.contains("astral.sh/uv/install.sh"), "{error}");
    assert!(error.message.contains("does not install it"), "{error}");
    let calls = fake.calls().join("\n");
    assert!(!calls.contains("curl") && !calls.contains("uv venv") && !calls.contains("rm -rf"));
    assert_eq!(managed(dir.path()), None);
}

#[test]
fn no_cuda_driver_in_wsl_stops_setup_before_anything_is_made() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = WslFake::new(dir.path());
    fake.fail = vec!["nvidia-smi"];
    let error = setup(&fake, dir.path(), &plan(), &mut |_| {}).unwrap_err();
    assert_eq!(error.step, "checking the GPU");
    assert!(
        error
            .message
            .contains("no NVIDIA GPU is visible inside Ubuntu"),
        "{error}"
    );
    let calls = fake.calls();
    assert!(
        calls.contains(&wsl("/usr/lib/wsl/lib/nvidia-smi -L")),
        "{calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| c.contains("uv venv") || c.contains("rm -rf"))
    );
    assert_eq!(managed(dir.path()), None);
}

#[test]
fn a_failure_removes_the_unfinished_environment_and_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan();
    let venv = venv_of(&plan);
    let mut fake = WslFake::new(dir.path());
    fake.fail = vec!["uv pip install"];
    let log = RefCell::new(Vec::new());
    let error = setup(&fake, dir.path(), &plan, &mut events(&log)).unwrap_err();
    assert!(error.step.contains("installing vLLM"), "{error}");
    assert!(
        error.tail.iter().any(|line| line.contains("boom")),
        "{error:?}"
    );
    let calls = fake.calls();
    assert_eq!(
        calls.last().unwrap(),
        &wsl(&format!("rm -rf -- {venv}")),
        "{calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| c.ends_with("--version") && c.contains("bin/vllm"))
    );
    assert!(
        log.borrow()
            .iter()
            .any(|e| matches!(e, Event::Warning(w) if w.contains("unfinished")))
    );
    assert_eq!(managed(dir.path()), None);
}

#[test]
fn a_missing_distro_or_wsl_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = WslFake::new(dir.path());
    fake.fail = vec!["printenv HOME"];
    let error = setup(&fake, dir.path(), &plan(), &mut |_| {}).unwrap_err();
    assert!(error.message.contains("wsl.exe -l -v"), "{error}");
    let mut absent = WslFake::new(dir.path());
    absent.no_wsl = true;
    let error = setup(&absent, dir.path(), &plan(), &mut |_| {}).unwrap_err();
    assert!(error.message.contains("wsl --install"), "{error}");
    // No distribution chosen is refused before WSL is asked.
    let none = Plan::new(Mode::Wsl, &settings(""), None).unwrap();
    let untouched = WslFake::new(dir.path());
    assert!(setup(&untouched, dir.path(), &none, &mut |_| {}).is_err());
    assert!(untouched.calls().is_empty());
}

#[test]
fn setting_up_what_is_there_changes_nothing_and_another_distro_needs_remove() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan();
    let fake = WslFake::new(dir.path());
    setup(&fake, dir.path(), &plan, &mut |_| {}).unwrap();
    let before = fake.calls().len();
    setup(&fake, dir.path(), &plan, &mut |_| {}).unwrap();
    let again: Vec<String> = fake.calls()[before..].to_vec();
    assert_eq!(
        again,
        vec![
            wsl("printenv HOME"),
            wsl(&format!("test -x {}/bin/vllm", venv_of(&plan)))
        ]
    );
    let other = Plan::new(Mode::Wsl, &settings("Debian"), None).unwrap();
    let error = setup(&fake, dir.path(), &other, &mut |_| {}).unwrap_err();
    assert!(error.message.contains("already set up"), "{error}");
    assert!(error.message.contains("Ubuntu"), "{error}");
    // A venv setup is another mode.
    let venv = Plan::new(Mode::Venv, &VllmSettings::default(), None).unwrap();
    assert!(check_existing(dir.path(), &venv).is_err());
}

#[test]
fn status_and_remove_work_inside_the_distro() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan();
    let venv = venv_of(&plan);
    let fake = WslFake::new(dir.path());
    setup(&fake, dir.path(), &plan, &mut |_| {}).unwrap();

    let status = status_checked(&fake, dir.path());
    assert!(status.present);
    assert_eq!(status.path, Some(PathBuf::from(&venv)));
    assert_eq!(status.managed.as_ref().map(|m| m.mode), Some(Mode::Wsl));
    // Its files gone from the distro: not present.
    *fake.installed.borrow_mut() = false;
    assert!(!status_checked(&fake, dir.path()).present);

    let before = fake.calls().len();
    let log = RefCell::new(Vec::new());
    let removed = remove(&fake, dir.path(), &mut events(&log)).unwrap();
    assert_eq!(removed.map(|m| m.mode), Some(Mode::Wsl));
    let version_dir = format!(
        "{HOME}/.local/share/imperium/runtimes/vllm/{}",
        plan.version
    );
    assert_eq!(
        fake.calls()[before..].to_vec(),
        vec![wsl(&format!("rm -rf -- {version_dir}"))]
    );
    assert_eq!(managed(dir.path()), None);
    assert!(!state_path(dir.path()).exists());
}

#[test]
fn remove_still_drops_the_record_when_the_distro_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let plan = plan();
    let setup_fake = WslFake::new(dir.path());
    setup(&setup_fake, dir.path(), &plan, &mut |_| {}).unwrap();
    let mut fake = WslFake::new(dir.path());
    fake.fail = vec!["rm -rf"];
    let log = RefCell::new(Vec::new());
    remove(&fake, dir.path(), &mut events(&log)).unwrap();
    assert!(
        log.borrow()
            .iter()
            .any(|e| matches!(e, Event::Warning(w) if w.contains("rm -rf")))
    );
    assert_eq!(managed(dir.path()), None);
}

#[test]
fn a_record_edited_to_point_elsewhere_is_ignored_and_never_acted_on() {
    for (distro, venv) in [
        ("Ubuntu", "/etc"),
        (
            "Ubuntu",
            "/home/x/../../etc/.local/share/imperium/runtimes/vllm/0.11.0/venv",
        ),
        ("Ubuntu", "/.local/share/imperium/runtimes/vllm/0.11.0/venv"),
        (
            "-d",
            "/home/x/.local/share/imperium/runtimes/vllm/0.11.0/venv",
        ),
        (
            "Ubuntu",
            "/home/x/.local/share/imperium/runtimes/vllm/0.9.0/venv",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write_managed(
            dir.path(),
            &Managed {
                mode: Mode::Wsl,
                version: "0.11.0".into(),
                image: None,
                distro: Some(distro.into()),
                venv: Some(venv.into()),
            },
        )
        .unwrap();
        assert_eq!(managed(dir.path()), None, "{distro} {venv}");
        let fake = WslFake::new(dir.path());
        assert!(remove(&fake, dir.path(), &mut |_| {}).is_err(), "{venv}");
        assert!(fake.calls().is_empty(), "{venv}");
        assert!(state_path(dir.path()).exists());
    }
    // A WSL record with no distro is no record either.
    let dir = tempfile::tempdir().unwrap();
    write_managed(
        dir.path(),
        &Managed {
            mode: Mode::Wsl,
            version: "0.11.0".into(),
            image: None,
            distro: None,
            venv: None,
        },
    )
    .unwrap();
    assert_eq!(managed(dir.path()), None);
}

fn recorded(dir: &Path) -> Managed {
    let fake = WslFake::new(dir);
    setup(&fake, dir, &plan(), &mut |_| {}).unwrap()
}

#[test]
fn windows_uses_wsl_mode_when_the_record_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let record = recorded(dir.path());
    let none = || -> Option<String> { None };
    let launch = resolve_for(dir.path(), &VllmSettings::default(), true, &none);
    assert_eq!(
        launch,
        Launch::Wsl {
            wsl: PathBuf::from("wsl.exe"),
            distro: "Ubuntu".into(),
            program: format!("{}/bin/vllm", record.venv.unwrap()),
        }
    );
    // Off Windows the record is not used, and `resolve` is unchanged.
    assert_eq!(
        resolve_for(dir.path(), &VllmSettings::default(), false, &none),
        Launch::Command(PathBuf::from("vllm"))
    );
    assert_eq!(
        resolve(dir.path(), ""),
        Launch::Command(PathBuf::from("vllm"))
    );
}

#[test]
fn windows_without_a_wsl_record_or_command_has_no_wsl_launch() {
    let dir = tempfile::tempdir().unwrap();
    let default = || Some("Ubuntu".to_string());
    assert_eq!(
        resolve_for(dir.path(), &VllmSettings::default(), true, &default),
        Launch::Command(PathBuf::from("vllm"))
    );
    for command in ["vllm", r"C:\tools\vllm.exe", r"\\nas\share\vllm"] {
        let settings = VllmSettings {
            command: command.into(),
            ..VllmSettings::default()
        };
        assert_eq!(
            resolve_for(dir.path(), &settings, true, &default),
            Launch::Command(PathBuf::from(command)),
            "{command}"
        );
    }
}

#[test]
fn a_command_into_wsl_picks_its_distro_from_the_path_the_setting_or_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let default = || Some("Debian".to_string());
    let wsl_launch = |distro: &str, program: &str| Launch::Wsl {
        wsl: PathBuf::from("wsl.exe"),
        distro: distro.into(),
        program: program.into(),
    };
    let with = |command: &str, distro: &str| VllmSettings {
        command: command.into(),
        wsl_distro: distro.into(),
        ..VllmSettings::default()
    };
    assert_eq!(
        resolve_for(dir.path(), &with("/opt/venv/bin/vllm", ""), true, &default),
        wsl_launch("Debian", "/opt/venv/bin/vllm")
    );
    assert_eq!(
        resolve_for(
            dir.path(),
            &with("/opt/venv/bin/vllm", "Ubuntu"),
            true,
            &default
        ),
        wsl_launch("Ubuntu", "/opt/venv/bin/vllm")
    );
    assert_eq!(
        resolve_for(
            dir.path(),
            &with(r"\\wsl$\Fedora\opt\venv\bin\vllm", "Ubuntu"),
            true,
            &default
        ),
        wsl_launch("Fedora", "/opt/venv/bin/vllm")
    );
    // No distro can be named: the command stays a (useless on Windows) command.
    let none = || -> Option<String> { None };
    assert_eq!(
        resolve_for(dir.path(), &with("/opt/vllm", ""), true, &none),
        Launch::Command(PathBuf::from("/opt/vllm"))
    );
    // The default distro is asked for only when needed.
    let never = || -> Option<String> { panic!("must not ask") };
    resolve_for(dir.path(), &with("/opt/vllm", "Ubuntu"), true, &never);
    resolve_for(dir.path(), &VllmSettings::default(), true, &never);
}

#[test]
fn output_with_nul_characters_from_wsl_is_cleaned() {
    let mut pending = b"T\0h\0e\0 \0e\0r\0r\0o\0r\0".to_vec();
    let mut lines = Vec::new();
    emit(&mut pending, &mut |line| lines.push(line.to_string()));
    assert_eq!(lines, vec!["The error".to_string()]);
}
