use std::path::Path;

/// Writes a session's `.meta.json` so a reader never sees it half written: the text goes to a
/// sibling file first and replaces the record in one rename. A plain `fs::write` truncates the
/// record before filling it, and a branch, fork or restart reading it in that window finds it
/// empty and reports the session as not recorded.
pub(super) fn write_meta(path: &Path, text: &str) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let staged = path.with_file_name(name);
    let written = std::fs::write(&staged, text).and_then(|()| rename_over(&staged, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    written
}

/// Replaces `to` with `from`. On Windows an antivirus scanner, indexer or editor holding the
/// record open makes the rename fail with a sharing violation or access denied for a moment,
/// so it is retried briefly; the old record stays intact throughout.
fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let mut tries = 0;
        loop {
            match std::fs::rename(from, to) {
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied && tries < 4 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    std::fs::rename(from, to)
}

/// How old a staged `.meta.json.*.tmp` file must be before it counts as left by a dead writer
/// rather than a write in flight.
pub(super) const STALE_META_TEMP: std::time::Duration = std::time::Duration::from_secs(3600);

/// Removes staged meta files in `dir` that a crashed write left behind.
pub(crate) fn sweep_stale_meta_temps(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !(name.contains(".meta.json.") && name.ends_with(".tmp")) {
            continue;
        }
        let age = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| std::time::SystemTime::now().duration_since(modified).ok());
        if age.is_some_and(|age| age >= STALE_META_TEMP) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
