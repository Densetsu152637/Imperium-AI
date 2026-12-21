use super::*;

/// Whether an installed build is good enough to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// It runs and, where the machine has a GPU and the build is for one, sees it.
    Good,
    /// It runs but does not see the GPU; kept only if no later build does better.
    NoGpu(String),
    /// It does not run here.
    Broken(String),
}

/// The verdict on `pack` from its [`RuntimeCheck`].
pub fn verdict(pack: &str, check: &RuntimeCheck, hardware: &Hardware) -> Verdict {
    let why = || {
        check
            .problem
            .clone()
            .unwrap_or_else(|| check.summary.clone())
    };
    if !check.runs {
        return Verdict::Broken(why());
    }
    let has_gpu = !hardware.gpus.is_empty() || hardware.unified_memory;
    if pack.ends_with("-cpu") || !has_gpu || check.gpu_visible != Some(false) {
        Verdict::Good
    } else {
        Verdict::NoGpu(why())
    }
}

/// [`verdict`], and a build whose `--help` lacks a flag Imperium passes (`missing`) is
/// broken too, so it is removed and the build in use before stays: the install rolls back.
pub fn install_verdict(
    pack: &str,
    check: &RuntimeCheck,
    missing: Option<&[&str]>,
    hardware: &Hardware,
) -> Verdict {
    match missing {
        Some(missing) if !missing.is_empty() && check.runs => Verdict::Broken(format!(
            "llama-server lacks flags Imperium passes ({})",
            missing.join(", ")
        )),
        _ => verdict(pack, check, hardware),
    }
}

/// Checks an installed build: given the build and its `llama-server`.
pub type Verify<'a> =
    &'a (dyn Fn(String, PathBuf) -> Pin<Box<dyn Future<Output = Verdict> + Send>> + Send + Sync);

/// What [`install_first_working`] installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub pack: String,
    /// The release it belongs to, such as `b12900`.
    pub release: String,
    pub server: PathBuf,
    /// The builds passed over and why, in order.
    pub skipped: Vec<String>,
}

/// Installs the first of `packs` (best first) that `release` has and that `verify` accepts, under
/// `data_dir`. A build that does not run is removed and the next one tried; one that runs
/// without seeing the GPU is kept only when no later build does better. A failed download stops
/// at once.
pub async fn install_first_working(
    http: &reqwest::Client,
    release: &Release,
    data_dir: &Path,
    packs: &[String],
    verify: Verify<'_>,
    progress: Progress<'_>,
) -> Result<Installed, InstallError> {
    install_first_working_at(
        http,
        release,
        &Place::Managed(data_dir.to_path_buf()),
        packs,
        verify,
        progress,
    )
    .await
}

/// [`install_first_working`] at `place`. Beside the user's folders there is one folder for the
/// release, so the build that runs without the GPU is never kept while a later one is tried
/// (the update passes a strict [`smoke_test`], which refuses it).
pub async fn install_first_working_at(
    http: &reqwest::Client,
    release: &Release,
    place: &Place,
    packs: &[String],
    verify: Verify<'_>,
    progress: Progress<'_>,
) -> Result<Installed, InstallError> {
    let mut skipped = Vec::new();
    let mut fallback: Option<(String, PathBuf)> = None;
    let mut tried = false;
    let shared = matches!(place, Place::Beside(_));
    for pack in packs {
        let Some(selection) = select(release, pack) else {
            skipped.push(format!(
                "{pack}: llama.cpp {} has no such build",
                release.tag_name
            ));
            continue;
        };
        if shared && fallback.is_some() {
            // The folder of the earlier build that runs without the GPU is in the way.
            break;
        }
        tried = true;
        let server = install_selection(http, place, &selection, progress).await?;
        let target = place.target(&selection.release, pack);
        match verify(pack.clone(), server.clone()).await {
            Verdict::Good => {
                if let Some((earlier, _)) = fallback.take() {
                    let _ = std::fs::remove_dir_all(place.target(&selection.release, &earlier));
                }
                return Ok(Installed {
                    pack: pack.clone(),
                    release: selection.release,
                    server,
                    skipped,
                });
            }
            Verdict::NoGpu(why) => {
                skipped.push(format!("{pack}: {why}"));
                if fallback.is_none() {
                    fallback = Some((pack.clone(), server));
                } else {
                    let _ = std::fs::remove_dir_all(&target);
                    place.tidy(&selection.release);
                }
            }
            Verdict::Broken(why) => {
                skipped.push(format!("{pack}: {why}"));
                let _ = std::fs::remove_dir_all(&target);
                place.tidy(&selection.release);
            }
        }
    }
    match fallback {
        Some((pack, server)) => Ok(Installed {
            pack,
            release: if release.tag_name.is_empty() {
                llama_cpp_ref().to_string()
            } else {
                release.tag_name.clone()
            },
            server,
            skipped,
        }),
        None if !tried => Err(InstallError::NoBuild {
            release: release.tag_name.clone(),
            wanted: packs.join(", "),
        }),
        None => Err(InstallError::NothingWorks(skipped.join("; "))),
    }
}

/// The check of an installed build, for [`install_first_working`]: it starts and takes every
/// flag Imperium passes, and where this machine has a GPU and the build is for one, sees it.
/// With `strict` a build that runs without the GPU is refused (an update never switches a
/// machine's GPU build to one that does not use the GPU).
pub fn smoke_test(
    hardware: &Hardware,
    strict: bool,
) -> impl Fn(String, PathBuf) -> Pin<Box<dyn Future<Output = Verdict> + Send>> + Send + Sync + 'static
{
    let hardware = hardware.clone();
    move |pack: String, server: PathBuf| {
        let hardware = hardware.clone();
        Box::pin(async move {
            let check = runtime_check::check(&server, &hardware).await;
            let missing = if check.runs {
                runtime_check::missing_flags(&server).await
            } else {
                None
            };
            match install_verdict(&pack, &check, missing.as_deref(), &hardware) {
                Verdict::NoGpu(why) if strict => Verdict::Broken(why),
                verdict => verdict,
            }
        }) as Pin<Box<dyn Future<Output = Verdict> + Send>>
    }
}
