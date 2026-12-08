//! The calls the daemon answers only to a process of the user's own on its local socket (not an
//! agent's shell, a mod, a phone, or anything over TCP) go through the app's own connection to
//! the daemon on that socket, not through the webview's own:
//!
//! - the Local models panel's downloads, its choice of `llama-server` and a package manager's
//!   upgrade of the user's own (`runtime.install`, `runtime.update`, `runtime.set_server`,
//!   `runtime.update_external`); the panel shows what will be downloaded (source, size and
//!   SHA-256 digests) before it calls;
//! - the model dialog's save of a local model's `extra_args` (`models.set_config`), a command-line
//!   tail the daemon starts a model server with;
//! - Settings → API (`api.set`, `api.token`), which turns the OpenAI-compatible API on, chooses
//!   where it listens and which hosted models it serves, and shows or rotates its token;
//! - the Connectors window's changes (`mcp.save`, `mcp.install`, `mcp.set_enabled`, `mcp.remove`,
//!   `mcp.test`, `mcp.login`, `mcp.logout`): a connector is a command the daemon runs or a URL it
//!   sends a keychain secret to;
//! - the Connectors window's Agents tab saves and deletes (`agent_files.save`, `agent_files.delete`): an agent
//!   file shapes what a subagent is told and may use;
//! - a plugin's secrets (`plugins.set_secret`, `plugins.delete_secret`);
//! - the Mods install dialog's install (`mods.install`), whose approval counts as given at a
//!   prompt and whose trust raises the operating system's own confirmation in the daemon;
//! - every answer or change that approves, escalates or widens what agents may do: allowing a
//!   permission request (`session.respond`), answering an agent's questions (`session.answer`),
//!   approving a request (`approvals.respond`), a session's permission mode (`session.control`
//!   `set_permission_mode`), a session in an environment whose own permissions allow more
//!   (`session.create`), the permission rules (`permissions.set`, `permissions.add_rule`), the
//!   budgets (`budgets.set`), undoing an agent's change (`config.undo`), an environment's rules
//!   and its persistent agents (`environments.create`, `update`, `agent_create`, `agent_update`);
//! - starting or steering a turn in a session that reaches further than a plain one (a persistent
//!   or agent-started session, or one in an environment whose own permissions allow more:
//!   `session.send`, `session.builtin`, `session.agent_resume`, `session.agent_ask`,
//!   `session.compare`, `session.queue`), confirming a commit or a pull request the rules do not
//!   already allow (`session.review_commit`, `session.review_pull_request` with `confirmed`), and the
//!   triggers that run agents' work (`initiative.start`, `schedules.run`, `projects.message`);
//! - `config.set` of a `phone.…`, `api.…`, `terminal.…` or `runtime.…` setting or of
//!   `mcp.trusted_projects`, or of one that widens what agents may do (`permissions.…`,
//!   `isolation.…`, plugin folders and switched-off plugins, `web.allow_domains`, the GitHub
//!   auto-fix and auto-merge switches), and of no other key (the daemon still decides which
//!   `runtime.…` keys are the user's own: those that name a binary, a path, arguments, a version,
//!   an image or the update policy).
//!
//! Only the main window and the detached panels may call this command, and only for those.

use std::time::Duration;

use serde_json::Value;
use tauri::{AppHandle, Runtime, WebviewWindow};

use crate::plugin_approval::{Guard, connect, local_endpoint, own_window};

/// The daemon methods this command makes (and `config.set`, for [`user_only_setting`] keys).
<<<<<<< HEAD
const METHODS: [&str; 41] = [
=======
const METHODS: [&str; 42] = [
>>>>>>> origin/experimental
    "runtime.install",
    "runtime.update",
    "runtime.set_server",
    "runtime.update_external",
    "models.set_config",
    "api.set",
    "api.token",
    "mcp.save",
    "mcp.install",
    "mcp.set_enabled",
    "mcp.remove",
    "mcp.test",
    "mcp.login",
    "mcp.logout",
    "agent_files.save",
    "agent_files.delete",
    "plugins.set_secret",
    "plugins.delete_secret",
    "mods.install",
    "approvals.respond",
    "session.respond",
    "session.answer",
    "session.create",
    "session.control",
    "permissions.set",
    "permissions.add_rule",
    "budgets.set",
    "config.undo",
    "environments.create",
    "environments.update",
    "environments.agent_create",
    "environments.agent_update",
    "session.send",
    "session.builtin",
    "session.agent_resume",
    "session.agent_ask",
    "session.compare",
    "session.queue",
    "session.review_commit",
    "session.review_pull_request",
    "initiative.start",
    "schedules.run",
    "projects.message",
];
/// How long the daemon may take to answer (it starts the work and answers at once).
const LIMIT: Duration = Duration::from_secs(60);
/// How long a confirmed commit, or a push and `gh pr create`, may take: the daemon answers when
/// they are done. A mod install, which fetches the source and can wait on the operating system's
/// prompt, gets the same.
const REVIEW_LIMIT: Duration = Duration::from_secs(600);

/// How long `method` may take to answer.
fn limit(method: &str) -> Duration {
    if matches!(
        method,
        "session.review_commit" | "session.review_pull_request" | "mods.install"
    ) {
        REVIEW_LIMIT
    } else {
        LIMIT
    }
}

/// Whether `key` is a setting the daemon lets only the user change: the phone listener, the
/// OpenAI-compatible API and the widening settings (`ACCESS_SETTINGS` and `WIDENING_SETTINGS` in
/// imperium-core's `rpc/access.rs`), the terminal settings (`is_terminal_setting` in its
/// `rpc/config.rs`), the runtime settings (`runtime_binary_key` in imperium-policy decides which
/// of them) and `mcp.trusted_projects` (or the whole `mcp` table).
fn user_only_setting(key: &str) -> bool {
    key == "mcp"
        || [
            "phone",
            "api",
            "terminal",
            "runtime",
            "permissions",
            "isolation",
            "mcp.trusted_projects",
            "extensions.plugin_dirs",
            "extensions.disabled_plugins",
            "web.allow_domains",
            "github.autofix.push",
            "github.autofix.comment",
            "github.automerge.allowed",
            "github.session_gh",
            "ratio",
            "harness.select",
            "harness.offered",
            "harness.settings",
            "limits",
            "hardware.ram_mb",
            "worktrees",
            "sessions.worktree_dir",
        ]
        .iter()
        .any(|group| {
            key == *group
                || key
                    .strip_prefix(group)
                    .is_some_and(|rest| rest.starts_with('.'))
        })
}

/// Whether `method` with `params` is a call this command may make.
fn allowed(method: &str, params: &Value) -> bool {
    if method == "config.set" {
        return params
            .get("key")
            .and_then(Value::as_str)
            .is_some_and(user_only_setting)
            && params.is_object();
    }
    METHODS.contains(&method)
}

#[tauri::command]
pub async fn runtime_user_call<R: Runtime>(
    window: WebviewWindow<R>,
    app: AppHandle<R>,
    guard: tauri::State<'_, Guard>,
    method: String,
    params: Value,
    daemon: String,
) -> Result<Value, String> {
    if !own_window(window.label()) {
        return Err("these calls are made only from the app's own windows".into());
    }
    if let Some(variable) = guard.refused() {
        return Err(format!(
            "{variable} is set in this app's environment, which could change what the app loads: \
             start Imperium without it. Nothing was sent."
        ));
    }
    if !allowed(&method, &params) {
        return Err(format!("{method} is not a call the app makes this way"));
    }
    // The app's own connection is to the daemon on this computer's local socket; the webview
    // names the one it is attached to (its per-launch token), which may be another (a URL and
    // token typed in). A call meant for another daemon is refused, never made here: an approval
    // by number would answer an unrelated request.
    attached_daemon_is_local(&daemon)?;
    let mut client = connect(app.package_info().version.to_string()).await?;
    match tokio::time::timeout(limit(&method), client.call_value(&method, params)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(format!("{method} did not answer in time")),
    }
}

/// `Ok` when the daemon the webview is attached to (`daemon`, its per-launch token, which the
/// webview names on each call) is the one on this computer's local socket, the only one the app's
/// own connection reaches. Every own command that acts on the local daemon for the webview checks
/// it first (`runtime_user_call`, `session_erase`, `plugin_approve`, `auto_merge_enable`,
/// `browser_control`, `browser_act`, `mod_load_trusted`), so a session, plugin, pull request or
/// mod named for another daemon is never acted on here.
pub(crate) fn attached_daemon_is_local(daemon: &str) -> Result<(), String> {
    let local = local_endpoint()?;
    attached_to_local(daemon, &local.token)
}

/// `Ok` when the daemon the webview names (`attached`, its per-launch token) is the one on this
/// computer's local socket (`local`); compared in constant time.
fn attached_to_local(attached: &str, local: &str) -> Result<(), String> {
    let same = attached.len() == local.len()
        && attached
            .bytes()
            .zip(local.bytes())
            .fold(0u8, |differ, (a, b)| differ | (a ^ b))
            == 0;
    if same && !attached.is_empty() {
        Ok(())
    } else {
        Err("this window is attached to another imperium-core than the one on this computer's              local socket, and the app makes these calls only to its own: nothing was sent.              Make the change on the computer that daemon runs on"
            .into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A call is made only when the window is attached to the local daemon: another daemon's
    /// token, or none, is refused before anything is sent.
    #[test]
    fn a_call_for_another_daemon_is_refused() {
        assert!(attached_to_local("abc123", "abc123").is_ok());
        for (attached, local) in [
            ("abc124", "abc123"),
            ("abc12", "abc123"),
            ("", ""),
            ("", "x"),
        ] {
            let refused = attached_to_local(attached, local).unwrap_err();
            assert!(refused.contains("nothing was sent"), "{attached} {local}");
        }
    }

    /// The app's other own commands that act on the local daemon for the webview make the same
    /// attached-daemon check before they connect: each takes `daemon` and refuses another one's.
    #[test]
    fn every_own_command_checks_the_attached_daemon() {
        for (file, text, commands) in [
            ("session_erase.rs", include_str!("session_erase.rs"), 1),
            ("plugin_approval.rs", include_str!("plugin_approval.rs"), 1),
            ("auto_merge.rs", include_str!("auto_merge.rs"), 1),
            ("mod_frames.rs", include_str!("mod_frames.rs"), 1),
            (
                "browser_takeover.rs",
                include_str!("browser_takeover.rs"),
                2,
            ),
        ] {
            assert_eq!(
                text.matches("attached_daemon_is_local(&daemon)").count(),
                commands,
                "{file}"
            );
            assert_eq!(
                text.matches("    daemon: String,").count(),
                commands,
                "{file}"
            );
        }
    }

    /// Tauri's access control lets a page call a command only through a capability that names
    /// its window and, for anything but the app's own pages, its origin (`remote`). Every
    /// capability that grants this command names only the main window and the detached panels
    /// and no remote origin, so a page on the `imperium-mod:` protocol (a mod frame, which is
    /// also sandboxed to an opaque origin, without `allow-same-origin`) is refused; this test
    /// fails if a capability ever opens it to another window, a webview or an origin.
    #[test]
    fn a_mod_frame_cannot_reach_this_command() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
        let mut granting = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let capability: serde_json::Value = serde_json::from_str(&text).unwrap();
            let grants = capability["permissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|permission| permission.as_str() == Some("allow-runtime-user-call"));
            if !grants {
                continue;
            }
            granting += 1;
            let windows: Vec<&str> = capability["windows"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect();
            assert_eq!(windows, ["main", "panel-*"], "{}", path.display());
            assert!(capability.get("remote").is_none(), "{}", path.display());
            assert!(capability.get("webviews").is_none(), "{}", path.display());
            assert!(
                !text.contains(crate::mod_frames::SCHEME),
                "{}",
                path.display()
            );
        }
        assert_eq!(granting, 1);
        assert_eq!(crate::mod_frames::SCHEME, "imperium-mod");
        let frame = include_str!("../../src/mods/ModFrame.tsx");
        assert!(frame.contains(r#"sandbox="allow-scripts""#));
        assert!(!own_window("imperium-mod"));
    }

    #[test]
    fn only_the_user_only_calls_are_made() {
        for method in [
            "runtime.install",
            "runtime.update",
            "runtime.set_server",
            "api.set",
            "api.token",
            "mcp.save",
            "mcp.install",
            "mcp.test",
            "mcp.login",
            "agent_files.save",
            "agent_files.delete",
            "plugins.set_secret",
            "runtime.update_external",
            "models.set_config",
            "session.respond",
            "approvals.respond",
            "permissions.add_rule",
            "environments.agent_update",
            "session.compare",
            "session.queue",
            "session.review_commit",
            "session.review_pull_request",
            "mods.install",
        ] {
            assert!(allowed(method, &serde_json::json!({})), "{method}");
        }
        for key in [
            "phone.bind",
            "api.openai_compatible.allow_lan",
            "terminal.shell",
            "runtime.llamacpp.custom_path",
            "mcp.trusted_projects",
            "permissions.mode",
            "isolation.tier",
            "extensions.plugin_dirs",
        ] {
            let params = serde_json::json!({"key": key, "value": null});
            assert!(allowed("config.set", &params), "{key}");
        }
        for params in [
            serde_json::json!({"key": "terminals.x", "value": ["/tmp/x"]}),
            serde_json::json!({"key": "pets.fidget", "value": false}),
            serde_json::json!({"key": "phonebook", "value": 1}),
            serde_json::json!({"key": "runtimes.x", "value": 1}),
            serde_json::json!({"key": "mcp.servers", "value": 1}),
            serde_json::json!(["phone.bind", "0.0.0.0:1"]),
            serde_json::json!({}),
        ] {
            assert!(!allowed("config.set", &params), "{params}");
        }
        for method in [
            "runtime.status",
            "config.set",
            "models.download",
            "plugins.approve",
            "runtime.check_update",
            "mods.inspect",
            "mods.load_trusted",
            "",
        ] {
            assert!(!allowed(method, &serde_json::json!({})), "{method}");
        }
    }
}
