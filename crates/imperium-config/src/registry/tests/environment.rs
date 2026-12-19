use super::*;

/// Server mode is read only from the environment: a user file turning it on is ignored (and
/// named in the warnings), `config.set` of it is refused, and the environment still turns it
/// on whatever the file says.
#[test]
fn server_mode_is_read_only_from_the_environment() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[daemon]
server = true
",
    )
    .unwrap();
    let config = load(&paths, None, owned(&[])).unwrap();
    assert!(!config.settings().unwrap().daemon.server);
    assert!(
        config
            .warnings()
            .iter()
            .any(|warning| warning.contains("daemon.server") && warning.contains("environment")),
        "{:?}",
        config.warnings()
    );
    let refused = set_user_setting(&paths, "daemon.server", &Json::from(true), []).unwrap_err();
    assert!(refused.to_string().contains("environment"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(paths.user_config_file()).unwrap(),
        "[daemon]
server = true
"
    );
    let config = load(&paths, None, owned(&[("IMPERIUM_DAEMON__SERVER", "true")])).unwrap();
    assert!(config.settings().unwrap().daemon.server);
}

/// Where secrets are kept is read only from the user's own `config.toml` and the environment:
/// the app settings file ignores it with a warning, and a project's `.imperium/config.toml`
/// is not a layer at all.
#[test]
fn the_secret_store_is_chosen_only_by_the_user_file_and_the_environment() {
    use crate::{GithubTokenSource, SecretsStore};
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    let config = load(&paths, None, owned(&[])).unwrap();
    let defaults = config.settings().unwrap();
    assert_eq!(defaults.secrets.store, SecretsStore::Auto);
    assert_eq!(
        defaults.secrets.directory,
        std::path::PathBuf::from("/run/secrets")
    );
    assert_eq!(defaults.github.token_source, GithubTokenSource::Gh);
    assert_eq!(defaults.daemon.socket_dir, None);

    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join(".imperium")).unwrap();
    std::fs::write(
        project.path().join(".imperium").join("config.toml"),
        "[secrets]
store = \"directory\"
directory = \"/tmp/planted\"
[github]
token_source = \"secret\"
",
    )
    .unwrap();
    std::fs::write(
        paths.app_models_file(),
        "[secrets]
store = \"directory\"
directory = \"/tmp/planted\"
[github]
token_source = \"secret\"
[daemon]
socket_dir = \"/tmp/planted-socket\"
",
    )
    .unwrap();
    let config = load(&paths, Some(project.path()), owned(&[])).unwrap();
    assert_eq!(config.settings().unwrap(), defaults);
    for key in [
        "secrets.store",
        "secrets.directory",
        "github.token_source",
        "daemon.socket_dir",
    ] {
        assert!(
            config
                .warnings()
                .iter()
                .any(|warning| warning.contains(key)),
            "{key}: {:?}",
            config.warnings()
        );
    }

    std::fs::write(
        paths.user_config_file(),
        "[secrets]
store = \"directory\"
directory = \"/srv/secrets\"
[github]
token_source = \"secret\"
[daemon]
socket_dir = \"/run/imperium\"
",
    )
    .unwrap();
    let settings = load(&paths, Some(project.path()), owned(&[]))
        .unwrap()
        .settings()
        .unwrap();
    assert_eq!(settings.secrets.store, SecretsStore::Directory);
    assert_eq!(
        settings.secrets.directory,
        std::path::PathBuf::from("/srv/secrets")
    );
    assert_eq!(settings.github.token_source, GithubTokenSource::Secret);
    assert_eq!(
        settings.daemon.socket_dir,
        Some(std::path::PathBuf::from("/run/imperium"))
    );

    let from_env = load(
        &paths,
        None,
        owned(&[
            ("IMPERIUM_SECRETS__STORE", "auto"),
            ("IMPERIUM_GITHUB__TOKEN_SOURCE", "gh"),
            ("IMPERIUM_DAEMON__SOCKET_DIR", "/srv/run"),
        ]),
    )
    .unwrap()
    .settings()
    .unwrap();
    assert_eq!(from_env.secrets.store, SecretsStore::Auto);
    assert_eq!(from_env.github.token_source, GithubTokenSource::Gh);
    assert_eq!(
        from_env.daemon.socket_dir,
        Some(std::path::PathBuf::from("/srv/run"))
    );
}

/// The remote TLS listener is configured only by the user's own `config.toml` and the
/// environment: the app settings file and a process an agent started cannot turn it on or
/// name its token.
#[test]
fn the_remote_listener_is_configured_only_by_the_user_file_and_the_environment() {
    let (_home, paths) = home();
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    let planted = "[remote.tls]
listen = \"0.0.0.0:7443\"
allow_non_loopback = true
token_secret = \"planted\"
";
    std::fs::write(paths.app_models_file(), planted).unwrap();
    let config = load(&paths, None, owned(&[])).unwrap();
    let settings = config.settings().unwrap();
    assert_eq!(settings.remote.tls, crate::RemoteTlsSettings::default());
    assert!(
        config
            .warnings()
            .iter()
            .any(|warning| warning.contains("remote.tls")),
        "{:?}",
        config.warnings()
    );

    // A process the daemon started for an agent carries the spawn mark: its variables are
    // ignored for the listener.
    let spawned = load(
        &paths,
        None,
        owned(&[
            ("IMPERIUM_SPAWNED_BY_DAEMON", "1"),
            ("IMPERIUM_REMOTE__TLS__LISTEN", "0.0.0.0:7443"),
        ]),
    )
    .unwrap()
    .settings()
    .unwrap();
    assert_eq!(spawned.remote.tls.listen, None);

    std::fs::write(paths.user_config_file(), planted).unwrap();
    let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
    assert_eq!(settings.remote.tls.listen.as_deref(), Some("0.0.0.0:7443"));
    assert!(settings.remote.tls.allow_non_loopback);
    let from_env = load(
        &paths,
        None,
        owned(&[("IMPERIUM_REMOTE__TLS__LISTEN", "127.0.0.1:7443")]),
    )
    .unwrap()
    .settings()
    .unwrap();
    assert_eq!(
        from_env.remote.tls.listen.as_deref(),
        Some("127.0.0.1:7443")
    );
}
