//! Setting the environment up inside a WSL2 distribution.

use super::plan::{Mode, Plan};
use super::record::{Managed, managed, write_managed, wsl_venv_path};
use super::runner::{RunResult, Runner};
use super::setup::{Event, SetupError, setup_error, step, step_lines};
use std::path::Path;

pub(super) const WSL_MISSING: &str =
    "wsl.exe is not installed; install WSL with `wsl --install` and run this again";

/// Runs each of `candidates` (a program inside `distro`) with `args` until one succeeds, and
/// returns it. `Err(None)` when none did; `Err(Some(_))` when `wsl.exe` itself is missing.
pub(super) fn first_that_runs(
    runner: &dyn Runner,
    on: &mut dyn FnMut(Event),
    title: &str,
    distro: &str,
    candidates: &[String],
    args: &[&str],
) -> Result<String, Option<SetupError>> {
    for candidate in candidates {
        let command: Vec<&str> = std::iter::once(candidate.as_str())
            .chain(args.iter().copied())
            .collect();
        let wsl_args = crate::wsl::exec_args(distro, &command);
        match step(
            runner,
            on,
            title,
            crate::wsl::WSL_EXE,
            &wsl_args,
            WSL_MISSING,
        ) {
            Ok(()) => return Ok(candidate.clone()),
            Err(error) if error.message == WSL_MISSING => return Err(Some(error)),
            Err(_) => {}
        }
    }
    Err(None)
}

/// Removes `dir` inside `distro`; whether it worked.
pub(super) fn remove_wsl_dir(runner: &dyn Runner, distro: &str, dir: &str) -> bool {
    let args = crate::wsl::exec_args(distro, &["rm", "-rf", "--", dir]);
    runner.run(crate::wsl::WSL_EXE, &args, &mut |_| {}) == RunResult::Ok
}

/// The distribution the plan names, checked for a name that is safe on a command line.
fn chosen_distro(plan: &Plan) -> Result<String, SetupError> {
    let distro = plan.distro.clone().ok_or_else(|| {
        setup_error(
            "choosing the distribution",
            "no WSL distribution was chosen; set runtime.vllm.wsl_distro",
        )
    })?;
    crate::wsl::valid_distro(&distro)
        .map_err(|message| setup_error("choosing the distribution", message))?;
    Ok(distro)
}

/// The distribution answers, and where its user's home is: `--exec` has no `~`.
fn distro_home(
    runner: &dyn Runner,
    on: &mut dyn FnMut(Event),
    distro: &str,
) -> Result<String, SetupError> {
    Ok(step_lines(
        runner,
        on,
        "checking the WSL distribution",
        crate::wsl::WSL_EXE,
        &crate::wsl::exec_args(distro, &["printenv", "HOME"]),
        WSL_MISSING,
    )
    .map_err(|mut error| {
        if error.message != WSL_MISSING {
            error.message = format!(
                "{} (is {distro} an installed WSL2 distribution? see `wsl.exe -l -v`)",
                error.message
            );
        }
        error
    })?
    .into_iter()
    .find(|line| line.trim().starts_with('/'))
    .unwrap_or_default())
}

/// `uv` is looked for where its installer puts it as well as on the PATH `--exec` has, which
/// is not a login shell's. Imperium does not install it.
fn find_uv(
    runner: &dyn Runner,
    on: &mut dyn FnMut(Event),
    distro: &str,
    home: &str,
) -> Result<String, SetupError> {
    first_that_runs(
        runner,
        on,
        "checking uv",
        distro,
        &[
            "uv".to_string(),
            format!("{home}/.local/bin/uv"),
            format!("{home}/.cargo/bin/uv"),
        ],
        &["--version"],
    )
    .map_err(|error| {
        error.unwrap_or_else(|| {
            setup_error(
                "checking uv",
                format!(
                    "uv is not installed in {distro}; install it there yourself (inside the \
                     distribution run `curl -LsSf https://astral.sh/uv/install.sh | sh`, see \
                     https://docs.astral.sh/uv/) and run this again; Imperium does not install it"
                ),
            )
        })
    })
}

/// An NVIDIA GPU is visible inside the distribution.
fn check_gpu(
    runner: &dyn Runner,
    on: &mut dyn FnMut(Event),
    distro: &str,
) -> Result<String, SetupError> {
    first_that_runs(
        runner,
        on,
        "checking the GPU",
        distro,
        &[
            "nvidia-smi".to_string(),
            "/usr/lib/wsl/lib/nvidia-smi".to_string(),
        ],
        &["-L"],
    )
    .map_err(|error| {
        error.unwrap_or_else(|| {
            setup_error(
                "checking the GPU",
                format!(
                    "no NVIDIA GPU is visible inside {distro}: vLLM needs WSL2 and an NVIDIA \
                     driver for Windows that supports WSL (do not install a Linux display driver \
                     inside WSL); `nvidia-smi` must work inside the distribution"
                ),
            )
        })
    })
}

/// Makes the environment: a fresh venv, vLLM installed into it, and `vllm --version` checked.
fn build_venv(
    runner: &dyn Runner,
    on: &mut dyn FnMut(Event),
    distro: &str,
    venv: &str,
    uv: &str,
    plan: &Plan,
) -> Result<(), SetupError> {
    let wsl = crate::wsl::WSL_EXE;
    // A leftover of an earlier failed run is made fresh.
    remove_wsl_dir(runner, distro, venv);
    step(
        runner,
        on,
        "creating the environment",
        wsl,
        &crate::wsl::exec_args(distro, &[uv, "venv", "--python", &plan.python, venv]),
        WSL_MISSING,
    )?;
    let python = format!("{venv}/bin/python");
    let requirement = format!("vllm=={}", plan.version);
    step(
        runner,
        on,
        "installing vLLM (this downloads several GiB and can take a while)",
        wsl,
        &crate::wsl::exec_args(
            distro,
            &[uv, "pip", "install", "--python", &python, &requirement],
        ),
        WSL_MISSING,
    )?;
    step(
        runner,
        on,
        "checking vLLM",
        wsl,
        &crate::wsl::exec_args(distro, &[&format!("{venv}/bin/vllm"), "--version"]),
        WSL_MISSING,
    )?;
    Ok(())
}

pub(super) fn setup_wsl(
    runner: &dyn Runner,
    data_dir: &Path,
    plan: &Plan,
    on: &mut dyn FnMut(Event),
) -> Result<Managed, SetupError> {
    let distro = chosen_distro(plan)?;
    let home = distro_home(runner, on, &distro)?;
    let venv = wsl_venv_path(&home, &plan.version)
        .map_err(|message| setup_error("checking the WSL distribution", message))?;
    let home = home.trim().trim_end_matches('/').to_string();
    let record = Managed {
        mode: Mode::Wsl,
        version: plan.version.clone(),
        image: None,
        distro: Some(distro.clone()),
        venv: Some(venv.clone()),
    };
    let exe = format!("{venv}/bin/vllm");
    if managed(data_dir).as_ref() == Some(&record)
        && runner.run(
            crate::wsl::WSL_EXE,
            &crate::wsl::exec_args(&distro, &["test", "-x", &exe]),
            &mut |_| {},
        ) == RunResult::Ok
    {
        on(Event::Step(format!(
            "vLLM {} is already set up at {venv} in {distro}",
            plan.version
        )));
        return Ok(record);
    }
    let uv = find_uv(runner, on, &distro, &home)?;
    check_gpu(runner, on, &distro)?;
    let built = build_venv(runner, on, &distro, &venv, &uv, plan).and_then(|()| {
        write_managed(data_dir, &record)
            .map_err(|message| setup_error("recording the environment", message))
    });
    match built {
        Ok(()) => Ok(record),
        Err(error) => {
            if remove_wsl_dir(runner, &distro, &venv) {
                on(Event::Warning("removed the unfinished environment".into()));
            }
            Err(error)
        }
    }
}
