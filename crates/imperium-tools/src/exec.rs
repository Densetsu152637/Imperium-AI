use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::{Sandbox, ToolError, Workspace};

/// Longest stdout or stderr returned to the model, in characters; the tail is kept.
const MAX_STREAM_CHARS: usize = 30_000;
pub(crate) const DEFAULT_TIMEOUT_S: u64 = 120;

/// Set (to `1`) in the environment of every shell the daemon starts for a tool call or a hook,
/// and inherited by what that shell starts. The daemon reads it from a connecting process to
/// tell a command an agent ran from a person's own terminal (`imperium-core`'s peer check); it is
/// a mark, not a secret.
pub const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// A command line run through the platform shell: `sh -c`, or `cmd /C` on Windows, where the
/// line is passed verbatim because cmd does not understand the quoting other programs expect.
pub fn shell(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut process = Command::new("cmd");
        process.arg("/C").raw_arg(command).env(SPAWNED_MARK, "1");
        imperium_ipc::close_inherited_on_exec(process.as_std_mut());
        process
    }
    #[cfg(not(windows))]
    {
        let mut process = Command::new("sh");
        process.arg("-c").arg(command).env(SPAWNED_MARK, "1");
        // Only 0, 1 and 2 reach the command: not a descriptor another thread has not yet
        // marked close-on-exec, such as a terminal pane's pseudo terminal while it opens.
        imperium_ipc::close_inherited_on_exec(process.as_std_mut());
        process
    }
}

/// A program started directly with its arguments, with no shell between: each argument reaches
/// it as one argument, whatever characters it holds. Marked and descriptor-limited like
/// [`shell`].
pub fn program(program: &str, args: &[String]) -> Command {
    #[cfg(windows)]
    let resolved = resolve_in(
        program,
        &std::env::var_os("PATH").unwrap_or_default(),
        &std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()),
    );
    #[cfg(not(windows))]
    let resolved: Option<std::path::PathBuf> = None;
    let mut process = match resolved {
        Some(path) => Command::new(path),
        None => Command::new(program),
    };
    process.args(args).env(SPAWNED_MARK, "1");
    imperium_ipc::close_inherited_on_exec(process.as_std_mut());
    process
}

/// On Windows a program named without an extension (`npx`) is found through `PATHEXT` the way
/// the shell finds it (`npx.cmd`), which `CreateProcess` alone does not do. `None` when the name
/// has an extension or a folder part, or no `PATH` folder holds a match; the caller then starts
/// the name as given.
#[cfg(any(windows, test))]
fn resolve_in(program: &str, path: &std::ffi::OsStr, pathext: &str) -> Option<std::path::PathBuf> {
    let name = std::path::Path::new(program);
    if name.extension().is_some() || name.components().count() != 1 {
        return None;
    }
    let extensions: Vec<&str> = pathext.split(';').filter(|ext| !ext.is_empty()).collect();
    for dir in std::env::split_paths(path) {
        for ext in &extensions {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Runs a shell command in the workspace root under the workspace's isolation tier (`cmd /C`
/// on Windows, `sh -c` elsewhere, or inside the OS sandbox or container).
///
/// On timeout the shell is killed; processes it started may keep running until they exit
/// (in the container tier the container is removed with them).
pub(crate) async fn run_command(
    workspace: &Workspace,
    command: &str,
    timeout: Duration,
) -> Result<String, ToolError> {
    // A workspace without host processes runs no command at all, in a remote runtime neither
    // (its client is a process on this machine).
    workspace.check_host_processes()?;
    if workspace.runtime().is_some() {
        if workspace.is_read_only() {
            return Err(ToolError::Io(
                "this session's folders are a read-only mount, and a command in a remote runtime \
                 cannot be kept from writing there, so commands are refused"
                    .into(),
            ));
        }
        let output = crate::remote_files::command(workspace, command, timeout).await?;
        let status = match output.code {
            Some(code) => format!("exit code {code}"),
            None => "terminated by a signal".into(),
        };
        return Ok(format!(
            "{status}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            tail(&String::from_utf8_lossy(&output.stdout)),
            tail(&String::from_utf8_lossy(&output.stderr)),
        ));
    }
    let child = Sandbox::workspace_command(workspace, command, None)?
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| crate::sandbox::spawn_error(&error))?;
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| ToolError::Timeout(timeout.as_secs()))?
        .map_err(|error| ToolError::Io(format!("command failed: {error}")))?;

    let status = match output.status.code() {
        Some(code) => format!("exit code {code}"),
        None => "terminated by a signal".into(),
    };
    Ok(format!(
        "{status}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        tail(&String::from_utf8_lossy(&output.stdout)),
        tail(&String::from_utf8_lossy(&output.stderr)),
    ))
}

fn tail(text: &str) -> String {
    // Any Imperium key is masked before the cut, so the cut cannot leave part of one in the
    // clear.
    let text = imperium_api::mask_keys(text);
    let count = text.chars().count();
    if count <= MAX_STREAM_CHARS {
        return text.into_owned();
    }
    let kept: String = text.chars().skip(count - MAX_STREAM_CHARS).collect();
    format!(
        "[{} earlier characters omitted]\n{kept}",
        count - MAX_STREAM_CHARS
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_and_exit_code_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let output = run_command(&workspace, "echo hello && exit 3", Duration::from_secs(30))
            .await
            .unwrap();
        assert!(output.starts_with("exit code 3"), "{output}");
        assert!(output.contains("hello"), "{output}");
    }

    #[tokio::test]
    async fn quoted_arguments_reach_the_shell_intact() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        std::fs::write(dir.path().join("two words.txt"), "inside").unwrap();
        let read = if cfg!(windows) {
            r#"type "two words.txt""#
        } else {
            r#"cat "two words.txt""#
        };
        let output = run_command(&workspace, read, Duration::from_secs(30))
            .await
            .unwrap();
        assert!(output.contains("inside"), "{output}");
    }

    #[tokio::test]
    async fn commands_past_the_timeout_are_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let slow = if cfg!(windows) {
            "ping -n 4 127.0.0.1 > NUL"
        } else {
            "sleep 4"
        };
        assert!(matches!(
            run_command(&workspace, slow, Duration::from_millis(500)).await,
            Err(ToolError::Timeout(_))
        ));
    }

    #[test]
    fn long_output_keeps_the_tail() {
        let long = "a".repeat(MAX_STREAM_CHARS) + "END";
        let kept = tail(&long);
        assert!(kept.starts_with("[3 earlier characters omitted]"));
        assert!(kept.ends_with("END"));
    }

    #[test]
    fn a_bare_program_name_is_found_through_pathext() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(second.path().join("npx.cmd"), "").unwrap();
        std::fs::write(second.path().join("node.exe"), "").unwrap();
        let path = std::env::join_paths([first.path(), second.path()]).unwrap();
        let found = resolve_in("npx", &path, ".COM;.EXE;.BAT;.CMD").unwrap();
        assert_eq!(found, second.path().join("npx.cmd"));
        // The first extension in PATHEXT that exists wins, and a name with an extension or a
        // folder part is left alone.
        assert_eq!(
            resolve_in("node", &path, ".EXE;.CMD").unwrap(),
            second.path().join("node.exe")
        );
        assert!(resolve_in("npx.cmd", &path, ".CMD").is_none());
        assert!(resolve_in("dir/npx", &path, ".CMD").is_none());
        assert!(resolve_in("missing", &path, ".CMD").is_none());
    }
}
