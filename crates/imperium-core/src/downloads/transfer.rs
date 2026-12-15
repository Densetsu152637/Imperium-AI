//! Download jobs: starting one, the background transfer and the disk-space check.

use super::*;

/// `models.download`: lists the repository, chooses the files, and starts a job downloading
/// them. Problems with the request (a token needed, no such quantisation) are reported here
/// rather than by the job.
pub(crate) async fn start(
    state: Arc<DaemonState>,
    params: ModelDownloadParams,
) -> Result<DownloadJob, ErrorObject> {
    crate::onboarding::require_local_on(&state, "downloading a model")?;
    let revision = params
        .revision
        .unwrap_or_else(|| DEFAULT_REVISION.to_string());
    let hub = state.hub();
    let files = hub
        .files(&params.repo, &revision)
        .await
        .map_err(rpc_error)?;
    let choice = Choice {
        quant: params.quant,
        file: params.file,
        mmproj: params.mmproj,
    };
    let variant = choose(&params.repo, &files, &choice).map_err(rpc_error)?;
    let dir = destination(&state, &params.repo);
    let need = still_to_download(&dir, &variant.files);
    let free = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || imperium_local::hardware::free_bytes_at(&dir))
            .await
            .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
    };
    let downloads = state.downloads();
    let job = {
        let mut jobs = downloads.lock();
        // Two jobs writing the same `.part` files would corrupt each other.
        if jobs
            .iter()
            .any(|entry| entry.job.repo == params.repo && entry.job.state == "running")
        {
            return Err(ErrorObject::new(
                codes::INVALID_PARAMS,
                format!("{} is already downloading", params.repo),
            ));
        }
        let coming: u64 = jobs
            .iter()
            .filter(|entry| entry.job.state == "running")
            .map(|entry| entry.job.total_bytes.saturating_sub(entry.job.done_bytes))
            .sum();
        check_space(free, need, coming, &dir)
            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
        let number = downloads.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let job = DownloadJob {
            job_id: format!("dl-{number}"),
            repo: params.repo.clone(),
            revision: revision.clone(),
            variant: variant.name.clone(),
            model: format!(
                "{}:{}",
                variant.weights.runtime(),
                variant.model_id(&params.repo)
            ),
            files: variant.files.iter().map(|file| file.path.clone()).collect(),
            dir: dir.display().to_string(),
            file: None,
            file_done_bytes: 0,
            file_total_bytes: 0,
            done_bytes: 0,
            total_bytes: variant.size_bytes(),
            state: "running".into(),
            message: None,
        };
        jobs.push(Entry {
            job: job.clone(),
            abort: None,
        });
        job
    };
    state.announce(MODEL_DOWNLOAD_PROGRESS, &job);
    let task = tokio::spawn(run(
        Arc::clone(&state),
        hub,
        job.clone(),
        variant.files,
        variant.weights,
    ));
    downloads.update(&job.job_id, |entry| match entry.job.state.as_str() {
        "running" => entry.abort = Some(task.abort_handle()),
        // Cancelled before the handle was stored.
        "cancelled" => task.abort(),
        _ => {}
    });
    Ok(job)
}

/// Downloads a job's files, reporting progress, then rescans the model folders.
pub(super) async fn run(
    state: Arc<DaemonState>,
    hub: Hub,
    job: DownloadJob,
    files: Vec<imperium_local::hf::RepoFile>,
    weights: Weights,
) {
    let downloads = state.downloads();
    let dir = std::path::PathBuf::from(&job.dir);
    let mut last_sent: Option<Instant> = None;
    let outcome = hub
        .download(&job.repo, &job.revision, &files, &dir, |progress| {
            let send = progress.file_done == progress.file_total
                || last_sent.is_none_or(|sent| sent.elapsed() >= PROGRESS_INTERVAL);
            // Called for every chunk, so the job is only copied when it is sent.
            let updated = downloads.update(&job.job_id, |entry| {
                let job = &mut entry.job;
                if job.file.as_deref() != Some(progress.file) {
                    job.file = Some(progress.file.to_string());
                }
                job.file_done_bytes = progress.file_done;
                job.file_total_bytes = progress.file_total;
                job.done_bytes = progress.done;
                job.total_bytes = progress.total;
                send.then(|| job.clone())
            });
            if let Some(updated) = updated.flatten() {
                last_sent = Some(Instant::now());
                state.announce(MODEL_DOWNLOAD_PROGRESS, updated);
            }
        })
        .await;
    let (state_name, message) = match outcome {
        Ok(_) => {
            tracing::info!(repo = %job.repo, variant = %job.variant, ?weights, "model downloaded");
            let recorded = Downloaded {
                model: job.model.clone(),
                repo: job.repo.clone(),
                variant: job.variant.clone(),
                dir: job.dir.clone(),
                files: job.files.clone(),
                size_bytes: files.iter().map(|file| file.size).sum(),
            };
            if let Err(error) = downloads.record(&state, recorded) {
                tracing::warn!(repo = %job.repo, %error, "could not record the download");
            }
            let rescanning = Arc::clone(&state);
            let rescanned =
                tokio::task::spawn_blocking(move || rescanning.rescan_local_models()).await;
            match rescanned {
                Ok(()) => ("done", None),
                Err(error) => ("failed", Some(format!("rescan failed: {error}"))),
            }
        }
        Err(error) => {
            tracing::warn!(repo = %job.repo, %error, "model download failed");
            ("failed", Some(error.to_string()))
        }
    };
    let ended = downloads.update(&job.job_id, |entry| {
        // A cancelled job has already said so.
        (entry.job.state == "running").then(|| {
            entry.abort = None;
            entry.job.state = state_name.into();
            entry.job.message = message;
            entry.job.file = None;
            entry.job.clone()
        })
    });
    if let Some(job) = ended.flatten() {
        state.announce(MODEL_DOWNLOAD_PROGRESS, job);
    }
}

/// Bytes still to fetch for `files` into `dir`: a file already there whole counts nothing, a
/// `.part` left by an interrupted download counts what it lacks.
pub(super) fn still_to_download(dir: &std::path::Path, files: &[RepoFile]) -> u64 {
    files
        .iter()
        .map(|file| {
            let target = dir.join(&file.path);
            if std::fs::metadata(&target)
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size)
            {
                return 0;
            }
            let mut part = target.into_os_string();
            part.push(".part");
            let have = std::fs::metadata(&part).map_or(0, |meta| meta.len());
            file.size
                .saturating_sub(if have > file.size { 0 } else { have })
        })
        .sum()
}

/// Refuses a download of `need` more bytes when, with `coming` bytes still due to running
/// downloads, it would leave less than [`DISK_MARGIN_BYTES`] free. Free space that could not be
/// read lets it through.
pub(super) fn check_space(
    free: Option<u64>,
    need: u64,
    coming: u64,
    dir: &std::path::Path,
) -> Result<(), String> {
    let Some(free) = free else {
        return Ok(());
    };
    let wanted = need.saturating_add(coming);
    if wanted.saturating_add(DISK_MARGIN_BYTES) <= free {
        return Ok(());
    }
    let gib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let pending = if coming > 0 {
        format!(" (and {:.1} GiB for downloads still running)", gib(coming))
    } else {
        String::new()
    };
    Err(format!(
        "not enough disk space: the download needs {:.1} GiB{pending} but the drive holding {} \
         has {:.1} GiB free, and {:.0} GiB is kept spare; free some space or set \
         models.download_dir to another drive",
        gib(need),
        dir.display(),
        gib(free),
        gib(DISK_MARGIN_BYTES)
    ))
}
