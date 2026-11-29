//! The calls the daemon answers only to a process of the user's own on its local socket (not an
//! agent's shell, a mod, a phone, or anything over TCP) go through the app's own connection to
//! the daemon on that socket, not through the webview's own:
//!
//! - the Local models panel's downloads and its choice of `llama-server` (`runtime.install`,
//!   `runtime.update`, `runtime.set_server`); the panel shows what will be downloaded (source,
//!   size and SHA-256 digests) before it calls;
//! - Settings → API (`api.set`, `api.token`), which turns the OpenAI-compatible API on, chooses
//!   where it listens and which hosted models it serves, and shows or rotates its token;
//! - the Connectors window's changes (`mcp.save`, `mcp.install`, `mcp.set_enabled`, `mcp.remove`,
//!   `mcp.test`, `mcp.login`, `mcp.logout`): a connector is a command the daemon runs or a URL it
//!   sends a keychain secret to;
//! - a plugin's secrets (`plugins.set_secret`, `plugins.delete_secret`);
//! - `config.set` of a `phone.…`, `api.…` or `terminal.…` setting from the settings list, and of
//!   no other key.
//!
//! Only the main window and the detached panels may call this command, and only for those.

use std::time::Duration;

use serde_json::Value;
use tauri::{AppHandle, Runtime, WebviewWindow};

use crate::plugin_approval::{Guard, connect, own_window};

/// The daemon methods this command makes (and `config.set`, for [`user_only_setting`] keys).
const METHODS: [&str; 14] = [
    "runtime.install",
    "runtime.update",
    "runtime.set_server",
    "api.set",
    "api.token",
    "mcp.save",
    "mcp.install",
    "mcp.set_enabled",
    "mcp.remove",
    "mcp.test",
    "mcp.login",
    "mcp.logout",
    "plugins.set_secret",
    "plugins.delete_secret",
];
/// How long the daemon may take to answer (it starts the work and answers at once).
const LIMIT: Duration = Duration::from_secs(60);

/// Whether `key` is a setting the daemon lets only the user change: the phone listener and the
/// OpenAI-compatible API (`user_only_setting` in imperium-core's `rpc/access.rs`) and the
/// terminal settings (`is_terminal_setting` in its `rpc/config.rs`).
fn user_only_setting(key: &str) -> bool {
    ["phone", "api", "terminal"].iter().any(|group| {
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
    let mut client = connect(app.package_info().version.to_string()).await?;
    match tokio::time::timeout(LIMIT, client.call_value(&method, params)).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(format!("{method} did not answer in time")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "plugins.set_secret",
        ] {
            assert!(allowed(method, &serde_json::json!({})), "{method}");
        }
        for key in [
            "phone.bind",
            "api.openai_compatible.allow_lan",
            "terminal.shell",
        ] {
            let params = serde_json::json!({"key": key, "value": null});
            assert!(allowed("config.set", &params), "{key}");
        }
        for params in [
            serde_json::json!({"key": "terminals.x", "value": ["/tmp/x"]}),
            serde_json::json!({"key": "pets.fidget", "value": false}),
            serde_json::json!({"key": "phonebook", "value": 1}),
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
            "runtime.update_external",
            "",
        ] {
            assert!(!allowed(method, &serde_json::json!({})), "{method}");
        }
    }
}
