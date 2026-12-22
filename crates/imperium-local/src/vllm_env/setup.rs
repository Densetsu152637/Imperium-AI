//! Setting up the managed environment: progress events, errors and the venv install.

use super::docker::setup_docker;
use super::plan::{Mode, Plan};
use super::record::{Managed, managed, read_record, root, venv_dir, venv_program, write_managed};
use super::runner::{RunResult, Runner};
use super::wsl_setup::setup_wsl;
use std::path::Path;

/// What happens during setup or removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A step begins.
    Step(String),
    /// A line of a command's output (masked).
    Output(String),
    /// Something went wrong that did not stop the work.
    Warning(String),
}

/// Why setup stopped.
#[derive(Debug, thiserror::Error)]
#[error("{step}: {message}")]
pub struct SetupError {
    pub step: String,
    pub message: String,
    /// The last lines the failing command printed.
    pub tail: Vec<String>,
}

pub(super) const TAIL_LINES: usize = 12;
/// Most output lines [`step_lines`] hands back.
pub(super) const KEPT_LINES: usize = 64;

/// Runs one step, reporting it and keeping the output's last lines for a failure.
pub(super) fn step(
    runner: &dyn Runner,
    on: &mut dyn FnMut(Event),
    title: &str,
    program: &str,
    args: &[String],
    missing: &str,
) -> Result<(), SetupError> {
    step_lines(runner, on, title, program, args, missing).map(|_| ())
}

/// [`step`], returning the lines the command printed (the first [`KEPT_LINES`] of them).
pub(super) fn step_lines(
    runner: &dyn Runner,
    on: &mut dyn FnMut(Event),
    title: &str,
    program: &str,
    args: &[String],
    missing: &str,
) -> Result<Vec<String>, SetupError> {
    on(Event::Step(format!(
        "{title}: {} {}",
        program,
        args.join(" ")
    )));
    let mut tail: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let result = runner.run(program, args, &mut |line| {
        if tail.len() == TAIL_LINES {
            tail.remove(0);
        }
        tail.push(line.to_string());
        if kept.len() < KEPT_LINES {
            kept.push(line.to_string());
        }
        on(Event::Output(line.to_string()));
    });
    match result {
        RunResult::Ok => Ok(kept),
        RunResult::Missing => Err(SetupError {
            step: title.to_string(),
            message: missing.to_string(),
            tail: Vec::new(),
        }),
        RunResult::Failed(why) => Err(SetupError {
            step: title.to_string(),
            message: why,
            tail,
        }),
    }
}

/// Whether what is already set up stops `plan`: a different environment is made only after the
/// old one is removed, so none is left behind. The same one is not a conflict (setup then does
/// nothing).
pub fn check_existing(data_dir: &Path, plan: &Plan) -> Result<(), SetupError> {
    let Some(existing) = read_record(data_dir) else {
        return Ok(());
    };
    let same = existing.mode == plan.mode
        && match plan.mode {
            Mode::Venv => existing.version == plan.version,
            Mode::Docker => existing.image.as_deref() == Some(plan.image.as_str()),
            // Another distribution is another environment.
            Mode::Wsl => {
                existing.version == plan.version
                    && plan
                        .distro
                        .as_deref()
                        .is_none_or(|distro| existing.distro.as_deref() == Some(distro))
            }
        };
    if same {
        return Ok(());
    }
    Err(SetupError {
        step: "checking the existing environment".into(),
        message: format!(
            "vLLM {} ({}{}) is already set up; run `imperium runtime vllm remove` first to change it",
            existing.version,
            existing.mode.name(),
            existing
                .image
                .as_deref()
                .or(existing.distro.as_deref())
                .map(|detail| format!(", {detail}"))
                .unwrap_or_default()
        ),
        tail: Vec::new(),
    })
}

/// Sets up the environment of `plan` (the caller has shown [`Plan::requirements`] and asked).
/// An environment already set up at this version is left as it is. A failure removes what this
/// run made.
pub fn setup(
    runner: &dyn Runner,
    data_dir: &Path,
    plan: &Plan,
    on: &mut dyn FnMut(Event),
) -> Result<Managed, SetupError> {
    check_existing(data_dir, plan)?;
    match plan.mode {
        Mode::Venv => setup_venv(runner, data_dir, plan, on),
        Mode::Docker => setup_docker(runner, data_dir, plan, on),
        Mode::Wsl => setup_wsl(runner, data_dir, plan, on),
    }
}

pub(super) fn setup_venv(
    runner: &dyn Runner,
    data_dir: &Path,
    plan: &Plan,
    on: &mut dyn FnMut(Event),
) -> Result<Managed, SetupError> {
    let record = Managed {
        mode: Mode::Venv,
        version: plan.version.clone(),
        image: None,
        distro: None,
        venv: None,
    };
    let venv = venv_dir(data_dir, &plan.version);
    let exe = venv_program(&venv, "vllm");
    if managed(data_dir).as_ref() == Some(&record) && exe.is_file() {
        on(Event::Step(format!(
            "vLLM {} is already set up at {}",
            plan.version,
            venv.display()
        )));
        return Ok(record);
    }
    step(
        runner,
        on,
        "checking uv",
        "uv",
        &["--version".into()],
        "uv is not installed; install it from https://docs.astral.sh/uv/ and run this again",
    )?;
    let fail = |error: SetupError, venv: &Path, on: &mut dyn FnMut(Event)| {
        // Only what this run made, and only inside the managed folder.
        if venv.starts_with(root(data_dir)) && std::fs::remove_dir_all(venv).is_ok() {
            on(Event::Warning("removed the unfinished environment".into()));
        }
        error
    };
    // A leftover of an earlier failed run is made fresh.
    if venv.exists() {
        let _ = std::fs::remove_dir_all(&venv);
    }
    let created = step(
        runner,
        on,
        "creating the environment",
        "uv",
        &[
            "venv".into(),
            "--python".into(),
            plan.python.clone(),
            venv.display().to_string(),
        ],
        "uv is not installed",
    );
    if let Err(error) = created {
        return Err(fail(error, &venv, on));
    }
    let installed = step(
        runner,
        on,
        "installing vLLM (this downloads several GiB and can take a while)",
        "uv",
        &[
            "pip".into(),
            "install".into(),
            "--python".into(),
            venv_program(&venv, "python").display().to_string(),
            format!("vllm=={}", plan.version),
        ],
        "uv is not installed",
    );
    if let Err(error) = installed {
        return Err(fail(error, &venv, on));
    }
    let checked = step(
        runner,
        on,
        "checking vLLM",
        &exe.display().to_string(),
        &["--version".into()],
        "vLLM was not installed",
    );
    if let Err(error) = checked {
        return Err(fail(error, &venv, on));
    }
    if let Err(message) = write_managed(data_dir, &record) {
        return Err(fail(
            SetupError {
                step: "recording the environment".into(),
                message,
                tail: Vec::new(),
            },
            &venv,
            on,
        ));
    }
    Ok(record)
}

pub(super) fn setup_error(step: &str, message: impl Into<String>) -> SetupError {
    SetupError {
        step: step.to_string(),
        message: message.into(),
        tail: Vec::new(),
    }
}
