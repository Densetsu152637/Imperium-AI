use super::*;

/// What one elevated run puts machine-wide: `pack` of `release` into the machine-wide folder
/// `to`, from the downloaded archives in `archives`. This is the whole command line, so the
/// administrator prompt's details name the release and where it goes, and say `--rollback`
/// when the user asked to roll the machine-wide build back to the older `release` (an older
/// release is refused without it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Promotion {
    pub release: String,
    pub pack: String,
    pub to: PathBuf,
    pub archives: PathBuf,
    pub rollback: bool,
}

impl Promotion {
    /// The elevated run's arguments, after [`HELPER_ARG`].
    pub fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "--release".into(),
            self.release.clone().into(),
            "--pack".into(),
            self.pack.clone().into(),
            "--to".into(),
            self.to.clone().into(),
            "--archives".into(),
            self.archives.clone().into(),
        ];
        if self.rollback {
            args.push(ROLLBACK_ARG.into());
        }
        args
    }

    /// `--release <b...> --pack <pack> --to <folder> --archives <folder> [--rollback]`, in that
    /// order and nothing else.
    pub fn parse(mut args: Vec<OsString>) -> Result<Promotion, PromoteError> {
        let usage = || {
            PromoteError::Request(format!(
                "usage: {HELPER_ARG} --release <bNNNN> --pack <build> --to <machine folder> \
                 --archives <folder> [{ROLLBACK_ARG}]"
            ))
        };
        let rollback = args.len() == 9 && args.last().is_some_and(|last| last == ROLLBACK_ARG);
        if rollback {
            args.pop();
        }
        let [f1, release, f2, pack, f3, to, f4, archives]: [OsString; 8] =
            args.try_into().map_err(|_| usage())?;
        if f1 != "--release" || f2 != "--pack" || f3 != "--to" || f4 != "--archives" {
            return Err(usage());
        }
        let release = release.into_string().map_err(|_| usage())?;
        let pack = pack.into_string().map_err(|_| usage())?;
        if !valid_ref(&release) || !valid_pack(&pack) {
            return Err(usage());
        }
        Ok(Promotion {
            release,
            pack,
            to: to.into(),
            archives: archives.into(),
            rollback,
        })
    }
}

/// The elevated run's flag that allows a release older than the machine-wide build in use.
pub const ROLLBACK_ARG: &str = "--rollback";

/// The number of a `b<digits>` release ([`valid_ref`]), which orders releases.
pub(super) fn release_number(release: &str) -> Option<u64> {
    release.strip_prefix('b')?.parse().ok()
}

/// The machine-wide build in use when it is newer than `release`: installing `release` then
/// goes machine-wide only as a rollback the user asked for, else for this user only.
pub fn machine_wide_newer(roots: &Roots, release: &str) -> Option<String> {
    older_than_active(roots.readable_shared()?, release)
}

/// The machine-wide build in use in `machine_dir` when `release` is older than it.
pub(super) fn older_than_active(machine_dir: &Path, release: &str) -> Option<String> {
    let active = read_active(machine_dir)?;
    (release_number(release)? < release_number(&active.release)?).then_some(active.release)
}
