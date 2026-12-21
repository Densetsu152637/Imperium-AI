use super::*;

pub(super) fn trusted(_: &Path) -> Result<(), String> {
    Ok(())
}

pub(super) fn elevation(run: fn(&Promotion) -> Result<(), String>) -> Elevation {
    Elevation {
        program_trusted: || Ok(()),
        run,
        secure: trusted,
    }
}

pub(super) fn panic_if_elevated(_: &Promotion) -> Result<(), String> {
    panic!("no elevation is needed where the machine-wide folder is writable")
}

pub(super) fn declined(_: &Promotion) -> Result<(), String> {
    Err("the administrator prompt was declined".into())
}

/// Claims success without copying anything.
pub(super) fn pretended(_: &Promotion) -> Result<(), String> {
    Ok(())
}

pub(super) const NEVER_ELEVATE: fn() -> Elevation = || elevation(panic_if_elevated);

pub(super) async fn install_machine_wide(
    roots: &Roots,
    tag: &str,
    marker: &str,
    elevate: Elevation,
) -> Placed {
    install_machine_wide_as(roots, tag, marker, elevate, false).await
}

/// [`install_machine_wide`], saying whether the user asked for a rollback.
pub(super) async fn install_machine_wide_as(
    roots: &Roots,
    tag: &str,
    marker: &str,
    elevate: Elevation,
    rollback: bool,
) -> Placed {
    let (_, release) = serve_cpu(tag, marker).await;
    install_for_machine(
        &reqwest::Client::new(),
        &release,
        roots,
        &cpu(),
        &accept_all,
        &|_, _, _| {},
        elevate,
        rollback,
    )
    .await
    .unwrap()
}

/// An older release goes machine-wide only when the user asked to roll the machine-wide
/// build back; otherwise it is installed for this user only and says why, and no
/// administrator is asked.
#[tokio::test]
pub(super) async fn an_older_release_goes_machine_wide_only_as_a_rollback_the_user_asked_for() {
    let data = tempfile::tempdir().unwrap();
    let machine = tempfile::tempdir().unwrap();
    let roots = Roots {
        shared: Some(machine.path().to_path_buf()),
        shared_trusted: true,
        user: data.path().to_path_buf(),
    };
    install_machine_wide(&roots, "b12900", "new", NEVER_ELEVATE()).await;
    let placed = install_machine_wide(&roots, "b12180", "old", NEVER_ELEVATE()).await;
    assert!(!placed.shared, "{}", placed.note);
    assert!(
        placed.note.contains("for this user only"),
        "{}",
        placed.note
    );
    assert!(
        placed.note.contains("machine-wide build b12900 is newer"),
        "{}",
        placed.note
    );
    assert!(placed.installed.server.starts_with(data.path()));
    assert_eq!(read_active(machine.path()).unwrap().release, "b12900");
    assert_eq!(read_active(data.path()).unwrap().release, "b12180");
    // Asked for, the machine-wide build is rolled back (here without a prompt: the folder
    // is writable).
    let placed = install_machine_wide_as(&roots, "b12180", "old", NEVER_ELEVATE(), true).await;
    assert!(placed.shared, "{}", placed.note);
    assert_eq!(read_active(machine.path()).unwrap().release, "b12180");
    assert_eq!(std::fs::read(&placed.installed.server).unwrap(), b"old");
}

pub(super) fn github_unreachable(_: &Promotion) -> Result<(), String> {
    Err(PromoteError::describe_exit(6))
}

/// When the elevated run cannot reach GitHub (a proxy, offline), the install says that it
/// contacts api.github.com directly, ignoring proxies, and that it stayed this user's.
#[tokio::test]
pub(super) async fn an_elevated_run_without_github_says_it_ignores_proxies() {
    let data = tempfile::tempdir().unwrap();
    let blocker = data.path().join("not-a-folder");
    std::fs::write(&blocker, "").unwrap();
    let roots = Roots {
        shared: Some(blocker.join("Imperium")),
        shared_trusted: false,
        user: data.path().to_path_buf(),
    };
    let placed =
        install_machine_wide(&roots, "b12900", "mine", elevation(github_unreachable)).await;
    assert!(!placed.shared);
    for said in ["api.github.com", "ignores proxies", "for this user only"] {
        assert!(placed.note.contains(said), "{said}: {}", placed.note);
    }
}

#[tokio::test]
pub(super) async fn an_install_goes_machine_wide_when_it_may_and_the_users_copy_stays() {
    let data = tempfile::tempdir().unwrap();
    let machine = tempfile::tempdir().unwrap();
    // The user's own copy from before the machine-wide install.
    let mine = install_managed(data.path(), "b12180", "mine").await;
    let roots = Roots {
        shared: Some(machine.path().to_path_buf()),
        shared_trusted: true,
        user: data.path().to_path_buf(),
    };
    let placed = install_machine_wide(&roots, "b12180", "shared", NEVER_ELEVATE()).await;
    assert!(placed.shared, "{}", placed.note);
    assert!(placed.installed.server.starts_with(machine.path()));
    assert_eq!(std::fs::read(&placed.installed.server).unwrap(), b"shared");
    assert_eq!(read_active(machine.path()).unwrap().release, "b12180");
    // The daemon now reads the machine-wide build; the user's copy is not removed.
    let found = crate::runtime::installed_server(&cpu(), &roots, false).unwrap();
    assert_eq!(
        (found.server, found.shared),
        (placed.installed.server.clone(), true)
    );
    assert_eq!(std::fs::read(&mine).unwrap(), b"mine");
    assert!(
        !data
            .path()
            .join("runtimes")
            .join("machine-staging")
            .exists()
    );
}

#[tokio::test]
pub(super) async fn without_elevation_the_install_stays_the_users_and_says_so() {
    let data = tempfile::tempdir().unwrap();
    // A machine-wide folder this process cannot create (under a file).
    let blocker = data.path().join("not-a-folder");
    std::fs::write(&blocker, "").unwrap();
    let roots = Roots {
        shared: Some(blocker.join("Imperium")),
        shared_trusted: false,
        user: data.path().to_path_buf(),
    };
    for elevate in [elevation(declined), elevation(pretended)] {
        let placed = install_machine_wide(&roots, "b12900", "mine", elevate).await;
        assert!(!placed.shared);
        assert!(
            placed.note.contains("for this user only"),
            "{}",
            placed.note
        );
        assert!(placed.installed.server.starts_with(data.path()));
        assert!(
            !placed
                .installed
                .server
                .starts_with(data.path().join("runtimes").join("machine-staging"))
        );
        assert_eq!(std::fs::read(&placed.installed.server).unwrap(), b"mine");
        assert_eq!(read_active(data.path()).unwrap().release, "b12900");
        assert!(
            !data
                .path()
                .join("runtimes")
                .join("machine-staging")
                .exists()
        );
    }
    let placed = install_machine_wide(&roots, "b12900", "mine", elevation(declined)).await;
    assert!(placed.note.contains("declined"), "{}", placed.note);
}

#[tokio::test]
pub(super) async fn a_failed_download_changes_neither_install() {
    let data = tempfile::tempdir().unwrap();
    let machine = tempfile::tempdir().unwrap();
    let roots = Roots {
        shared: Some(machine.path().to_path_buf()),
        shared_trusted: true,
        user: data.path().to_path_buf(),
    };
    let first = install_machine_wide(&roots, "b12180", "good", NEVER_ELEVATE()).await;
    let (_, tampered) = serve(
        "b12900",
        vec![(
            cpu_zip("b12900"),
            archive(&cpu_zip("b12900"), &[(&exe(), b"evil")]),
            Some(format!("sha256:{}", "0".repeat(64))),
        )],
    )
    .await;
    let error = install_for_machine(
        &reqwest::Client::new(),
        &tampered,
        &roots,
        &cpu(),
        &accept_all,
        &|_, _, _| {},
        NEVER_ELEVATE(),
        false,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::Checksum { .. }), "{error}");
    assert_eq!(read_active(machine.path()).unwrap().release, "b12180");
    assert_eq!(std::fs::read(&first.installed.server).unwrap(), b"good");
    assert!(installed_refs(data.path()).is_empty());
    assert!(
        !data
            .path()
            .join("runtimes")
            .join("machine-staging")
            .exists()
    );
}
