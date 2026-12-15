//! What is set up, and removing it.

use super::plan::{Mode, valid_image, valid_version};
use super::record::{
    Managed, managed, read_record, root, state_path, venv_dir, venv_program, wsl_record_valid,
    wsl_version_dir,
};
use super::runner::{RunResult, Runner};
use super::setup::Event;
use super::wsl_setup::remove_wsl_dir;
use std::path::Path;
use std::path::PathBuf;

/// Most files counted when measuring the environment's size.
pub(super) const MAX_SIZE_ENTRIES: usize = 500_000;

/// What is set up now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub managed: Option<Managed>,
    /// The environment's executable exists (venv mode); Docker mode cannot be checked without
    /// asking Docker, which status does not do.
    pub present: bool,
    /// The virtual environment's size on disk.
    pub size_bytes: Option<u64>,
    pub path: Option<PathBuf>,
}

pub fn status(data_dir: &Path) -> Status {
    let Some(record) = managed(data_dir) else {
        return Status {
            managed: None,
            present: false,
            size_bytes: None,
            path: None,
        };
    };
    if record.mode == Mode::Venv {
        let venv = venv_dir(data_dir, &record.version);
        Status {
            present: venv_program(&venv, "vllm").is_file(),
            size_bytes: Some(dir_size(&venv)),
            path: Some(venv),
            managed: Some(record),
        }
    } else if record.mode == Mode::Wsl {
        // Inside the distribution: [`status_checked`] asks it.
        Status {
            present: true,
            size_bytes: None,
            path: record.venv.as_deref().map(PathBuf::from),
            managed: Some(record),
        }
    } else {
        Status {
            present: true,
            size_bytes: None,
            path: None,
            managed: Some(record),
        }
    }
}

/// [`status`], and in WSL mode whether the environment's `vllm` is there, asked of the distribution
/// (which starts it if it is stopped).
pub fn status_checked(runner: &dyn Runner, data_dir: &Path) -> Status {
    let mut status = status(data_dir);
    if let Some(Managed {
        mode: Mode::Wsl,
        distro: Some(distro),
        venv: Some(venv),
        ..
    }) = &status.managed
    {
        let exe = format!("{venv}/bin/vllm");
        let args = crate::wsl::exec_args(distro, &["test", "-x", &exe]);
        status.present = runner.run(crate::wsl::WSL_EXE, &args, &mut |_| {}) == RunResult::Ok;
    }
    status
}

/// Bytes of the files under `dir`, counting at most [`MAX_SIZE_ENTRIES`] of them.
pub(super) fn dir_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            seen += 1;
            if seen > MAX_SIZE_ENTRIES {
                return total;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                total = total.saturating_add(entry.metadata().map_or(0, |meta| meta.len()));
            }
        }
    }
    total
}

/// Removes the managed environment: the virtual environment's folder, or the Docker image, and
/// the record. Nothing else is touched.
pub fn remove(
    runner: &dyn Runner,
    data_dir: &Path,
    on: &mut dyn FnMut(Event),
) -> Result<Option<Managed>, String> {
    let Some(record) = read_record(data_dir) else {
        return Ok(None);
    };
    // The record is a file anyone with access to the data folder could edit: what it names is
    // checked before anything is deleted or run.
    valid_version(&record.version).map_err(|error| {
        format!(
            "{error}; {} was not written by setup, so nothing was removed (delete it by hand if it is wrong)",
            state_path(data_dir).display()
        )
    })?;
    if let Some(image) = &record.image {
        valid_image(image).map_err(|error| {
            format!(
                "{error}; {} was not written by setup, so nothing was removed",
                state_path(data_dir).display()
            )
        })?;
    }
    if record.mode == Mode::Wsl && !wsl_record_valid(&record) {
        return Err(format!(
            "the WSL distribution or environment path in {} was not written by setup, so \
             nothing was removed (delete it by hand if it is wrong)",
            state_path(data_dir).display()
        ));
    }
    match record.mode {
        Mode::Wsl => {
            if let (Some(distro), Some(venv)) = (&record.distro, &record.venv) {
                let dir = wsl_version_dir(venv);
                on(Event::Step(format!("removing {dir} in {distro}")));
                if !remove_wsl_dir(runner, distro, dir) {
                    on(Event::Warning(format!(
                        "could not remove {dir} in {distro} (is the distribution still installed?); \
                         remove it there with `rm -rf {dir}`"
                    )));
                }
            }
        }
        Mode::Venv => {
            let version_dir = root(data_dir).join(&record.version);
            on(Event::Step(format!("removing {}", version_dir.display())));
            if version_dir.exists() {
                std::fs::remove_dir_all(&version_dir).map_err(|error| {
                    format!("could not remove {}: {error}", version_dir.display())
                })?;
            }
        }
        Mode::Docker => {
            if let Some(image) = record.image.as_deref() {
                on(Event::Step(format!("removing the image {image}")));
                let outcome =
                    runner.run("docker", &["rmi".into(), image.to_string()], &mut |line| {
                        on(Event::Output(line.to_string()));
                    });
                if outcome != RunResult::Ok {
                    on(Event::Warning(format!(
                        "docker could not remove {image} ({outcome:?}); remove it with `docker rmi {image}`"
                    )));
                }
            }
        }
    }
    std::fs::remove_file(state_path(data_dir))
        .map_err(|error| format!("could not remove the record: {error}"))?;
    Ok(Some(record))
}
