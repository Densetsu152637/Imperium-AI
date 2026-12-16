use super::*;

/// The elevated run (`imperium-core runtime-promote --release ... --pack ... --to ...
/// --archives ...`): reads the release from GitHub itself and [`promote`]s it into this
/// machine's machine-wide folder ([`imperium_config::system_machine_dir`]; `--to` must name
/// exactly that). Returns the exit code: 0 when the build is in place, else
/// [`PromoteError::exit_code`].
pub fn run_helper(args: Vec<OsString>) -> i32 {
    match helper(
        args,
        imperium_config::system_machine_dir(),
        &fetch_from_github,
        secure_machine_folder,
    ) {
        Ok(server) => {
            println!("{}", server.display());
            0
        }
        Err(error) => {
            eprintln!("imperium-core {HELPER_ARG}: {error}");
            error.exit_code()
        }
    }
}

/// The release `tag` as GitHub's API lists it, read over TLS from [`GITHUB_API`] (never from an
/// address the caller names) with [`helper_client`].
pub(super) fn fetch_from_github(tag: &str) -> Result<Release, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let http = helper_client()?;
        fetch_release(&http, GITHUB_API, tag)
            .await
            .map_err(|error| error.to_string())
    })
}

/// The only host the elevated run talks to: GitHub's API ([`GITHUB_API`]), which lists the
/// release and its digests. It downloads nothing else; the archives are the user's downloads,
/// checked against those digests.
pub(super) const HELPER_HOSTS: &[&str] = &["api.github.com"];
/// How many redirects the elevated run follows (GitHub's API redirects a renamed repository).
pub(super) const HELPER_REDIRECTS: usize = 3;

/// Whether the elevated run follows a redirect to `url` after `previous` redirects: only to
/// `https` on [`HELPER_HOSTS`] (default port), and at most [`HELPER_REDIRECTS`] times.
pub(super) fn helper_redirect_ok(url: &reqwest::Url, previous: usize) -> Result<(), String> {
    if previous >= HELPER_REDIRECTS {
        return Err("too many redirects".into());
    }
    let host = url.host_str().unwrap_or_default();
    if url.scheme() != "https" || url.port().is_some() || !HELPER_HOSTS.contains(&host) {
        return Err(format!("redirected to {url}, which is not GitHub's API"));
    }
    Ok(())
}

/// The elevated run's HTTPS client. It runs as an administrator, but in the user's session and
/// with the user's environment and settings, which any program of that user can change; so it
/// takes nothing from them: no proxy (neither the `*_PROXY` variables nor the system setting),
/// only the certificate authorities built into the program (never the user's or the system's
/// certificate stores), `https` only, redirects only to [`HELPER_HOSTS`], and time limits.
pub(super) fn helper_client() -> Result<reqwest::Client, String> {
    let roots = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .map(|der| reqwest::Certificate::from_der(der.as_ref()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        match helper_redirect_ok(attempt.url(), attempt.previous().len()) {
            Ok(()) => attempt.follow(),
            Err(why) => attempt.error(why),
        }
    });
    reqwest::Client::builder()
        .no_proxy()
        .tls_backend_rustls()
        .tls_certs_only(roots)
        .https_only(true)
        .redirect(redirects)
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|error| error.to_string())
}

/// [`run_helper`] with its machine-wide folder, its way of reading a release and its [`Secure`]
/// given. Everything that decides what is installed comes from `fetch` and `machine_dir`; the
/// arguments only choose the release and build, and say where the archives are.
pub(super) fn helper(
    args: Vec<OsString>,
    machine_dir: Option<PathBuf>,
    fetch: &dyn Fn(&str) -> Result<Release, String>,
    secure: Secure,
) -> Result<PathBuf, PromoteError> {
    let promotion = Promotion::parse(args)?;
    let machine_dir = machine_dir
        .ok_or_else(|| PromoteError::Request("this machine has no machine-wide folder".into()))?;
    if promotion.to != machine_dir {
        return Err(PromoteError::Request(format!(
            "{} is not this machine's machine-wide folder ({})",
            promotion.to.display(),
            machine_dir.display()
        )));
    }
    if promotion.rollback {
        eprintln!(
            "imperium-core {HELPER_ARG}: rolling the machine-wide llama.cpp back to {} \
             ({ROLLBACK_ARG})",
            promotion.release
        );
    }
    let release = fetch(&promotion.release).map_err(PromoteError::Release)?;
    if release.tag_name != promotion.release {
        return Err(PromoteError::Release(format!(
            "GitHub returned {:?} for {}",
            release.tag_name, promotion.release
        )));
    }
    let selection = select(&release, &promotion.pack).ok_or_else(|| {
        PromoteError::Request(format!(
            "llama.cpp {} has no {} build",
            promotion.release, promotion.pack
        ))
    })?;
    // A release older than the one in use (a build with a known flaw, say) only with
    // `--rollback`, which the administrator prompt shows ([`promote`] refuses it otherwise).
    promote(
        &selection,
        &promotion.archives,
        &machine_dir,
        secure,
        promotion.rollback,
    )
}
