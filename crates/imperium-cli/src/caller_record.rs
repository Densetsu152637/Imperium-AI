//! Who ran each command that only the user should: `commands-by-caller.jsonl` in the data
//! folder, one line of JSON a command, refused ones included. A line has the time, the caller
//! (`user`, `agent` or `unknown`), the command in words and whether it was allowed to go on. No
//! argument's value is written, so nothing secret and no path of the user's is in it. The file
//! only grows; it is the user's to read or delete.

use std::io::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context as _;
use imperium_local::caller::Verdict;
use serde::Serialize;

/// The record's file name, in the data folder.
pub const FILE: &str = "commands-by-caller.jsonl";

#[derive(Serialize)]
struct Line<'a> {
    /// Seconds since the Unix epoch.
    time: u64,
    caller: Verdict,
    command: &'a str,
    allowed: bool,
}

/// Adds one line under `data_dir`, on disk before this returns.
///
/// # Errors
/// When the file cannot be made, written or synced; the error names it.
pub fn append(
    data_dir: &Path,
    caller: Verdict,
    command: &str,
    allowed: bool,
) -> anyhow::Result<()> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let mut line = serde_json::to_string(&Line {
        time,
        caller,
        command,
        allowed,
    })?;
    line.push('\n');
    let path = data_dir.join(FILE);
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        file.write_all(line.as_bytes())?;
        file.sync_all()
    };
    write().with_context(|| format!("could not write {}", path.display()))
}
