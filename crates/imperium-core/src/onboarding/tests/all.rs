use super::*;

pub(super) fn plain_state(home: &std::path::Path) -> Arc<DaemonState> {
    DaemonState::new(
        imperium_config::Paths::under(home),
        imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap(),
        None,
    )
}

/// `runtime.set_server` and `config.set` of `runtime.llamacpp.custom_path` refuse the same
/// values with the same message: there is one check, made when the value is written.
#[tokio::test]
pub(super) async fn the_server_path_is_checked_the_same_through_both_routes() {
    let home = tempfile::tempdir().unwrap();
    let state = plain_state(home.path());
    let not_a_server = home
        .path()
        .join(format!("notes{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&not_a_server, b"x").unwrap();
    for path in [home.path().join("missing-llama-server"), not_a_server] {
        let path = path.display().to_string();
        let through_method = set_server(
            Arc::clone(&state),
            RuntimeSetServerParams {
                path: Some(path.clone()),
                build: None,
            },
        )
        .await
        .unwrap_err();
        let through_set = crate::config::set(
            &state,
            imperium_protocol::methods::ConfigSetParams {
                key: "runtime.llamacpp.custom_path".into(),
                value: Value::String(path.clone()),
            },
        )
        .unwrap_err();
        assert_eq!(through_method.message, through_set.message, "{path}");
        assert_eq!(through_method.code, through_set.code, "{path}");
        assert!(
            through_set.message.contains(&path),
            "{}",
            through_set.message
        );
    }
    assert!(
        !state.paths().user_config_file().exists()
            || !std::fs::read_to_string(state.paths().user_config_file())
                .unwrap()
                .contains("custom_path")
    );
}

/// The file check runs only when the path is written: once the chosen server is gone, the
/// daemon still loads and every other setting can still be changed.
#[test]
pub(super) fn a_missing_server_file_blocks_no_other_write() {
    let home = tempfile::tempdir().unwrap();
    let paths = imperium_config::Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    let gone = home
        .path()
        .join(format!("llama-server{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(
        paths.user_config_file(),
        format!(
            "[runtime.llamacpp]
custom_path = '{}'
",
            gone.display()
        ),
    )
    .unwrap();
    imperium_config::load(&paths, None, std::iter::empty())
        .unwrap()
        .settings()
        .unwrap();
    imperium_config::set_user_setting(
        &paths,
        "daemon.port",
        &Value::from(7001),
        std::iter::empty(),
    )
    .unwrap();
}

#[test]
pub(super) fn a_build_name_is_never_a_path() {
    for pack in [
        "windows-x64-vulkan",
        "linux-x64-cuda12",
        "macos-arm64-metal",
    ] {
        assert!(valid_pack(pack), "{pack}");
    }
    for pack in [
        "",
        "../x",
        "a/b",
        "a\\b",
        "-x",
        "x-",
        "Windows-x64",
        "x y",
        "x.y",
    ] {
        assert!(!valid_pack(pack), "{pack}");
    }
}

#[test]
pub(super) fn an_install_tries_exactly_the_builds_the_plan_shows() {
    let home = tempfile::tempdir().unwrap();
    let state = DaemonState::new(
        imperium_config::Paths::under(home.path()),
        imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap(),
        None,
    );
    let machine = Hardware {
        gpus: vec![imperium_local::hardware::Gpu {
            name: "RTX".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 12 << 30,
            vram_free_bytes: 12 << 30,
            driver: Some("581.57".into()),
        }],
        ram_total_bytes: 16 << 30,
        ram_available_bytes: 8 << 30,
        cpu_cores: 8,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    };
    let packs = install_packs(&state, &machine);
    // The plan the panel shows is made from the same list.
    let shown = imperium_local::runtime_release::update_packs(
        &state.settings().runtime.llamacpp.backend,
        &machine,
    );
    assert_eq!(packs, shown);
    if !cfg!(target_os = "macos") {
        assert!(!packs.is_empty());
        assert!(
            packs.iter().all(|pack| !pack.ends_with("-cpu")),
            "no CPU build is downloaded unshown on a GPU machine: {packs:?}"
        );
    }
    // Without a GPU the CPU build is the plan and the install.
    let cpu = Hardware {
        gpus: Vec::new(),
        ..machine
    };
    assert!(install_packs(&state, &cpu)[0].ends_with("-cpu"));
}

#[test]
pub(super) fn answers_are_read_with_the_servers_speed_and_thinking_as_a_fallback() {
    let llama = json!({
        "choices": [{"message": {"role": "assistant", "content": " Hello there! "}}],
        "usage": {"prompt_tokens": 12, "completion_tokens": 4},
        "timings": {"predicted_per_second": 87.5}
    });
    assert_eq!(
        read_answer(&llama),
        Answer {
            reply: "Hello there!".into(),
            completion_tokens: 4,
            tokens_per_s: Some(87.5)
        }
    );
    let thinking = json!({
        "choices": [{"message": {"content": "", "reasoning_content": "The user wants"}}],
        "usage": {"completion_tokens": 96}
    });
    let answer = read_answer(&thinking);
    assert_eq!(answer.reply, "(thinking) The user wants");
    assert_eq!(answer.tokens_per_s, None);
    assert_eq!(read_answer(&json!({})), Answer::default());
}

#[test]
pub(super) fn folders_compare_without_trailing_separators() {
    assert!(same_folder(Path::new("/m/models/"), Path::new("/m/models")));
    assert!(!same_folder(Path::new("/m/models"), Path::new("/m/other")));
    if cfg!(windows) {
        assert!(same_folder(
            Path::new("D:\\AI-Models"),
            Path::new("d:/ai-models")
        ));
    }
}
