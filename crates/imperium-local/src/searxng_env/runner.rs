//! Running a command of the install without a shell.

use crate::vllm_env::RunResult;
use crate::vllm_env::run_piped;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Runs a command without a shell, in exactly `env` and in the folder `dir`, handing its output
/// to `on_line`.
pub trait Runner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        dir: &Path,
        on_line: &mut dyn FnMut(&str),
    ) -> RunResult;
}

/// The real [`Runner`]. A command that runs longer than `timeout` is killed.
#[derive(Debug)]
pub struct SystemRunner {
    pub timeout: Duration,
}

impl Default for SystemRunner {
    fn default() -> Self {
        SystemRunner {
            timeout: Duration::from_secs(30 * 60),
        }
    }
}

impl Runner for SystemRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        dir: &Path,
        on_line: &mut dyn FnMut(&str),
    ) -> RunResult {
        let configure = |command: &mut Command| {
            command.current_dir(dir);
            command.env_clear();
            command.envs(
                env.iter()
                    .map(|(name, value)| (name.as_str(), value.as_str())),
            );
        };
        run_piped(program, args, &configure, self.timeout, on_line)
    }
}
