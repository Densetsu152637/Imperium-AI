//! The Local models panel's downloads and its choice of `llama-server` (`runtime.install`,
//! `runtime.update`, `runtime.set_server`) go through the app's own connection to the daemon on
//! its local socket, not through the webview's own: the daemon answers those three methods only
//! to a process of the user's own on that socket (not an agent's shell, a mod, a phone, or
//! anything over TCP). Only the main window and the detached panels may call this command,
//! and only for those three methods; the panel shows what will be downloaded (source, size and
//! SHA-256 digests) before it calls.

use std::time::Duration;

use serde_json::Value;
use tauri::{AppHandle, Runtime, WebviewWindow};

use crate::plugin_approval::{Guard, connect, own_window};

/// The daemon methods this command makes.
const METHODS: [&str; 3] = ["runtime.install", "runtime.update", "runtime.set_server"];
/// How long the daemon may take to answer (it starts the work and answers at once).
const LIMIT: Duration = Duration::from_secs(60);

/// Whether `method` is one this command may make.
fn allowed(method: &str) -> bool {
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
        return Err("runtime downloads are started only from the app's own windows".into());
    }
    if let Some(variable) = guard.refused() {
        return Err(format!(
            "{variable} is set in this app's environment, which could change what the app loads: \
             start Imperium without it. Nothing was sent."
        ));
    }
    if !allowed(&method) {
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
    fn only_the_three_runtime_calls_are_made() {
        for method in ["runtime.install", "runtime.update", "runtime.set_server"] {
            assert!(allowed(method), "{method}");
        }
        for method in [
            "runtime.status",
            "config.set",
            "models.download",
            "plugins.approve",
            "runtime.update_external",
            "",
        ] {
            assert!(!allowed(method), "{method}");
        }
    }
}
