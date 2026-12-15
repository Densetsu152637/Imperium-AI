//! `models.remove`: deleting a downloaded model's files.

use super::*;

/// The model id without its `<runtime>:` prefix.
pub(super) fn bare_id(model: &str) -> &str {
    for runtime in ["llamacpp:", "vllm:", "ncm:"] {
        if let Some(id) = model.strip_prefix(runtime) {
            return id;
        }
    }
    model
}

/// `models.remove`: see the method's documentation. The checks run before anything is deleted,
/// on canonical paths, and refuse a link anywhere between the download folder and a file.
pub(crate) async fn remove(
    state: Arc<DaemonState>,
    params: ModelRemoveParams,
) -> Result<ModelRemoveResult, ErrorObject> {
    let wanted = params.model.trim();
    let id = bare_id(wanted);
    if id.is_empty() {
        return Err(invalid("model is required"));
    }
    let downloads = state.downloads();
    let recorded = downloads.recorded(&state);
    let entry = recorded_entry(&recorded, wanted, params.repo.as_deref()).map_err(invalid)?;
    let settings = state.settings();
    refuse_if_in_use(&state, &settings, &entry, id)?;
    let download_dir = settings.models.download_dir(state.data_dir());
    let expected = destination(&state, &entry.repo);
    let files = {
        // A file another recorded model in the same folder lists (a shared vision projector)
        // stays for that model.
        let mut entry = entry.clone();
        entry.files = exclusive_files(&entry, &recorded);
        tokio::task::spawn_blocking(move || removable(&download_dir, &expected, &entry))
            .await
            .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
            .map_err(invalid)?
    };
    let removing = files.clone();
    let freed = tokio::task::spawn_blocking(move || delete_files(&removing))
        .await
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
        .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
    // Empty folders left behind, up to (not including) the download folder.
    let canonical_root = std::fs::canonicalize(settings.models.download_dir(state.data_dir())).ok();
    remove_empty_folders(canonical_root.as_deref(), &files);
    if let Err(error) = downloads.forget(&state, &entry) {
        tracing::warn!(%error, "could not update the download record");
    }
    let rescanning = Arc::clone(&state);
    tokio::task::spawn_blocking(move || rescanning.rescan_local_models())
        .await
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?;
    Ok(ModelRemoveResult {
        model: entry.model,
        repo: entry.repo,
        files: files
            .iter()
            .map(|(path, _)| path.display().to_string())
            .collect(),
        freed_bytes: freed,
    })
}

/// Refuses a removal while the model is downloading, is the default model or is loaded or in
/// use.
fn refuse_if_in_use(
    state: &Arc<DaemonState>,
    settings: &imperium_config::Settings,
    entry: &Downloaded,
    id: &str,
) -> Result<(), ErrorObject> {
    if state
        .downloads()
        .list()
        .iter()
        .any(|job| job.repo == entry.repo && job.state == "running")
    {
        return Err(invalid(format!(
            "{} is still downloading; cancel the download first",
            entry.repo
        )));
    }
    if settings
        .models
        .default
        .as_deref()
        .is_some_and(|default| default == entry.model || bare_id(default) == id)
    {
        return Err(invalid(format!(
            "{} is the default model (models.default); choose another default first",
            entry.model
        )));
    }
    let listing = state.local_models();
    if let Some(row) = listing.models.iter().find(|row| row.id == id)
        && (row.loaded || row.slots_in_use > 0 || row.queued > 0)
    {
        return Err(invalid(format!(
            "{} is loaded or in use; unload it first (models.unload)",
            entry.model
        )));
    }
    Ok(())
}

/// Deletes the files, returning the bytes freed; one already gone counts for nothing, and any
/// other failure stops the deletion.
pub(super) fn delete_files(files: &[(std::path::PathBuf, u64)]) -> Result<u64, String> {
    let mut freed = 0;
    for (path, size) in files {
        match std::fs::remove_file(path) {
            Ok(()) => freed += size,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("could not delete {}: {error}", path.display())),
        }
    }
    Ok(freed)
}

/// Removes the empty folders the files were in, innermost first, up to but not including the
/// download folder; a folder outside it, or one that is not empty, ends the climb.
pub(super) fn remove_empty_folders(
    root: Option<&std::path::Path>,
    files: &[(std::path::PathBuf, u64)],
) {
    for (path, _) in files {
        let mut folder = path.parent();
        while let Some(dir) = folder {
            if root.is_none_or(|root| !dir.starts_with(root) || dir == root) {
                break;
            }
            if std::fs::remove_dir(dir).is_err() {
                break;
            }
            folder = dir.parent();
        }
    }
}

/// The recorded download `wanted` names, from `repo` when given. Model ids are file names, so
/// several repositories can share one: then `repo` must say which.
pub(super) fn recorded_entry(
    recorded: &[Downloaded],
    wanted: &str,
    repo: Option<&str>,
) -> Result<Downloaded, String> {
    let id = bare_id(wanted);
    let repo = repo.map(str::trim).filter(|repo| !repo.is_empty());
    let matching: Vec<&Downloaded> = recorded
        .iter()
        .filter(|entry| entry.model == wanted || bare_id(&entry.model) == id)
        .filter(|entry| repo.is_none_or(|repo| entry.repo == repo))
        .collect();
    let mut repos: Vec<&str> = matching.iter().map(|entry| entry.repo.as_str()).collect();
    repos.sort_unstable();
    repos.dedup();
    if repos.len() > 1 {
        return Err(format!(
            "{wanted} names models downloaded from several repositories ({}); pass repo to say \
             which",
            repos.join(", ")
        ));
    }
    matching
        .last()
        .map(|entry| (*entry).clone())
        .ok_or_else(|| {
            let from = repo.map(|repo| format!(" from {repo}")).unwrap_or_default();
            format!(
                "{wanted}{from} was not downloaded by Imperium (or was downloaded before downloads \
             were recorded), so it is not removed here; delete its files yourself"
            )
        })
}

/// The files of `entry` that no other recorded download in the same folder lists.
pub(super) fn exclusive_files(entry: &Downloaded, recorded: &[Downloaded]) -> Vec<String> {
    entry
        .files
        .iter()
        .filter(|file| {
            !recorded
                .iter()
                .any(|other| other != entry && other.dir == entry.dir && other.files.contains(file))
        })
        .cloned()
        .collect()
}

/// The files of a recorded download that may be deleted, with their sizes: the record's folder
/// must be where the download folder puts its repository, and every file must lie inside the
/// download folder with no link (or junction) on the way. Files already gone are left out.
pub(super) fn removable(
    download_dir: &std::path::Path,
    expected: &std::path::Path,
    entry: &Downloaded,
) -> Result<Vec<(std::path::PathBuf, u64)>, String> {
    let outside = || {
        format!(
            "{} is not inside the download folder {}; it is not removed",
            entry.dir,
            download_dir.display()
        )
    };
    if std::path::Path::new(&entry.dir) != expected {
        return Err(outside());
    }
    let root = std::fs::canonicalize(download_dir)
        .map_err(|error| format!("the download folder cannot be read: {error}"))?;
    let mut found = Vec::new();
    for file in &entry.files {
        let safe = !file.is_empty()
            && !file.contains(['\\', ':', '\0'])
            && file
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..");
        if !safe {
            return Err(format!(
                "the record names an unsafe path {file:?}; nothing removed"
            ));
        }
        let path = expected.join(file);
        // Every step below the download folder must be a plain folder or file, not a link.
        let mut step = download_dir.to_path_buf();
        let relative = path.strip_prefix(download_dir).map_err(|_| outside())?;
        let mut missing = false;
        for part in relative.components() {
            step.push(part);
            match std::fs::symlink_metadata(&step) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(format!("{} is a link; nothing removed", step.display()));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    missing = true;
                    break;
                }
                Err(error) => return Err(format!("{}: {error}", step.display())),
            }
        }
        if missing {
            continue;
        }
        let canonical = std::fs::canonicalize(&path).map_err(|error| format!("{file}: {error}"))?;
        if !canonical.starts_with(&root) || canonical == root {
            return Err(outside());
        }
        let meta = std::fs::metadata(&canonical).map_err(|error| format!("{file}: {error}"))?;
        if !meta.is_file() {
            return Err(format!("{file} is not a file; nothing removed"));
        }
        found.push((canonical, meta.len()));
    }
    Ok(found)
}
