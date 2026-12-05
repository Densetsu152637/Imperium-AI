//! `imperium limits status`: how the daemon caps the processes it starts, and the caps in force.
//!
//! Read from the files the daemon writes under its data folder (`limits-status.json` and
//! `limits-journal.json`), so it also says what the last daemon did when none is running.

use imperium_config::{LimitsStatus, Paths, limits_status_file};
use imperium_protocol::discovery::read_endpoint;

/// One journal line, as `limits-journal.json` holds it.
#[derive(serde::Deserialize)]
struct Entry {
    at_unix_ms: u64,
    kind: String,
    source: String,
    summary: String,
}

pub fn status(json: bool) -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let file = limits_status_file(paths.data_dir());
    let Ok(text) = std::fs::read_to_string(&file) else {
        anyhow::bail!(
            "no daemon has started with resource caps yet ({} does not exist); start one with `imperium daemon start`",
            file.display()
        );
    };
    let status: LimitsStatus = serde_json::from_str(&text)?;
    let running = read_endpoint(&paths.daemon_endpoint_file())
        .is_ok_and(|endpoint| endpoint.pid == status.pid);
    if json {
        println!(
            "{}",
            serde_json::json!({ "running": running, "status": status })
        );
        return Ok(());
    }
    print!("{}", status.render(running));
    let journal = paths.data_dir().join("limits-journal.json");
    let entries: Vec<Entry> = std::fs::read(&journal)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let raised: Vec<&Entry> = entries.iter().filter(|e| e.kind == "raised").collect();
    if !raised.is_empty() {
        println!("raised or changed (newest last):");
        for entry in raised.iter().rev().take(5).rev() {
            println!(
                "  {} ({}): {} [{}]",
                entry.at_unix_ms, entry.kind, entry.summary, entry.source
            );
        }
    }
    Ok(())
}
