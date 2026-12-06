use std::time::Duration;

use tokio::process::Command;

use crate::{Sandbox, ToolError, Workspace, caps};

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

/// Runs a shell command in the workspace root under the workspace's isolation tier (`cmd /C`
/// on Windows, `sh -c` elsewhere, or inside the OS sandbox or container).
///
/// The command runs in a cap unit when the daemon has caps for commands: a cap that stops it is
/// told to the agent in the result, and on timeout the whole tree is stopped. Processes it left
/// running stay in the unit, still capped, until the session ends.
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
    let scope = workspace.cap_scope();
    // The container tier's memory is the container's own, not the unit's: its caps become
    // `docker run` flags and are counted against the session while it runs.
    let (container, reservation) = if matches!(workspace.sandbox(), Sandbox::Container { .. }) {
        caps::container_caps(scope, workspace.owner(), command)?
    } else {
        Default::default()
    };
    let process = Sandbox::workspace_command(workspace, command, None, &container.flags)?;
    let spec = caps::RunSpec {
        class: caps::CapClass::Command,
        label: command,
        scope,
        owner: workspace.owner(),
        hooked: matches!(workspace.sandbox(), Sandbox::OsLandlock { .. }),
    };
    let output = caps::run_with(process, spec, None, timeout, reservation).await?;
    if let Some(lingering) = output.lingering {
        workspace.processes().keep(lingering);
    }
    let status = match (&output.limited, output.code) {
        (Some(limited), _) => format!("stopped: {limited}"),
        (None, Some(code)) => format!("exit code {code}"),
        (None, None) => "terminated by a signal".into(),
    };
    let mut text = format!(
        "{status}
--- stdout ---
{}
--- stderr ---
{}",
        tail(&String::from_utf8_lossy(&output.stdout)),
        tail(&String::from_utf8_lossy(&output.stderr)),
    );
    if output.leftovers > 0 {
        text.push_str(&format!(
            "
{} process(es) it started are still running, still under the command cap; they              are stopped when the session ends. Start anything meant to outlive a command as a              background command.",
            output.leftovers
        ));
    }
    Ok(text)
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
}
