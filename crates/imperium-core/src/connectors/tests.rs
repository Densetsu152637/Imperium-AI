use super::catalog::CatalogFile;
use super::list::agent_folders;
use super::*;

fn built_in() -> Vec<CatalogServer> {
    serde_json::from_str::<CatalogFile>(BUILT_IN)
        .unwrap()
        .entries
}

#[test]
fn agents_of_disabled_plugins_are_not_listed() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["on", "off"] {
        let root = dir.path().join(name);
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::write(
            root.join(".claude-plugin/plugin.json"),
            format!(r#"{{"name": "{name}"}}"#),
        )
        .unwrap();
    }
    let (plugins, problems) = imperium_extensions::plugins::discover(
        &[dir.path().to_path_buf()],
        Duration::from_secs(5),
        &[],
    );
    assert!(problems.is_empty(), "{problems:?}");
    let folders = agent_folders(&plugins, &["off".to_string()], Path::new("config"));
    let origins: Vec<&str> = folders
        .iter()
        .map(|folder| folder.origin.as_str())
        .collect();
    assert_eq!(origins, ["plugin:on", "user"]);
}

#[test]
fn the_built_in_catalogue_is_valid() {
    let entries = built_in();
    assert!(entries.len() >= 8);
    let mut ids = std::collections::BTreeSet::new();
    for entry in &entries {
        assert!(ids.insert(&entry.id), "{} twice", entry.id);
        assert!(
            imperium_config::valid_server_name(&entry.id),
            "{}",
            entry.id
        );
        assert!(
            entry.command.is_some() != entry.url.is_some(),
            "{}: one of command or url",
            entry.id
        );
        for field in &entry.fields {
            assert!(
                ["text", "secret", "path", "path_list", "url"].contains(&field.kind.as_str()),
                "{}.{}",
                entry.id,
                field.id
            );
        }
        // Every entry expands with placeholder values for its required fields.
        let values = entry
            .fields
            .iter()
            .map(|field| (field.id.clone(), "x".to_string()))
            .collect();
        expand(entry, &entry.id, &values).unwrap_or_else(|error| panic!("{error}"));
    }
    for wanted in [
        "filesystem",
        "git",
        "github",
        "fetch",
        "memory",
        "postgres",
        "slack",
        "brave-search",
    ] {
        assert!(ids.contains(&wanted.to_string()), "{wanted}");
    }
}

#[test]
fn expansion_fills_templates_and_moves_secrets_to_references() {
    let entries = built_in();
    let get = |id: &str| entries.iter().find(|entry| entry.id == id).unwrap();

    let values = BTreeMap::from([("folders".to_string(), "C:/a\n\n C:/b ".to_string())]);
    let (config, secrets) = expand(get("filesystem"), "files", &values).unwrap();
    assert_eq!(
        config.args,
        [
            "-y",
            "@modelcontextprotocol/server-filesystem",
            "C:/a",
            "C:/b"
        ]
    );
    assert!(secrets.is_empty());
    assert_eq!(config.catalog.as_deref(), Some("filesystem"));

    let values = BTreeMap::from([
        ("bot_token".to_string(), "xoxb-1".to_string()),
        ("team_id".to_string(), "T1".to_string()),
    ]);
    let (config, secrets) = expand(get("slack"), "slack", &values).unwrap();
    assert_eq!(
        config.env,
        BTreeMap::from([("SLACK_TEAM_ID".into(), "T1".into())])
    );
    assert_eq!(
        config.secret_env,
        BTreeMap::from([("SLACK_BOT_TOKEN".into(), "mcp.slack.bot-token".into())])
    );
    assert_eq!(
        secrets,
        BTreeMap::from([("mcp.slack.bot-token".into(), "xoxb-1".into())])
    );

    let values = BTreeMap::from([("token".to_string(), "pat".to_string())]);
    let (config, secrets) = expand(get("github"), "gh", &values).unwrap();
    assert_eq!(config.bearer_secret.as_deref(), Some("mcp.gh.token"));
    assert!(config.url.is_some() && config.command.is_none());
    assert_eq!(secrets["mcp.gh.token"], "pat");

    // Optional empty fields are left out; required ones are refused.
    let (config, _) = expand(get("memory"), "memory", &BTreeMap::new()).unwrap();
    assert!(config.env.is_empty());
    let error = expand(get("slack"), "slack", &BTreeMap::new()).unwrap_err();
    assert!(error.contains("required"), "{error}");
}

#[test]
fn saving_from_the_form_keeps_the_files_sampling_and_new_servers_start_without_it() {
    use imperium_config::{Config, Layer};
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let home = tempfile::tempdir().unwrap();
    let state = DaemonState::new(Paths::under(home.path()), settings, None);
    let by_hand = McpServerSettings {
        command: Some("docs".into()),
        sampling: true,
        ..McpServerSettings::default()
    };
    imperium_config::save_mcp_server(&Paths::under(home.path()), "docs", &by_hand, []).unwrap();
    let params = |name: &str, create: bool| McpSaveParams {
        name: name.into(),
        config: McpServerConfig {
            command: Some("docs-v2".into()),
            args: Vec::new(),
            env: BTreeMap::new(),
            secret_env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            bearer_secret: None,
            allow: Vec::new(),
            enabled: true,
            timeout_s: None,
            catalog: None,
        },
        secrets: BTreeMap::new(),
        create,
    };
    save(&state, params("docs", false)).unwrap();
    let servers = current(&state).unwrap().mcp.servers;
    assert_eq!(servers["docs"].command.as_deref(), Some("docs-v2"));
    assert!(servers["docs"].sampling, "the form does not switch it off");
    save(&state, params("fresh", true)).unwrap();
    assert!(!current(&state).unwrap().mcp.servers["fresh"].sampling);
}

#[test]
fn skills_list_loaded_first_then_withheld_with_their_reason() {
    use super::list::skill_infos;
    let skill = |name: &str| imperium_extensions::Skill {
        name: name.into(),
        prefix: None,
        description: format!("about {name}"),
        dir: std::path::PathBuf::from(format!("/skills/{name}")),
        root: None,
        origin: "user".into(),
        hint: None,
        eager: false,
        allowed_tools: None,
        model_invocable: true,
        user_invocable: true,
        argument_hint: None,
    };
    let rows = skill_infos(
        vec![skill("a"), skill("b")],
        vec![(skill("held"), "not approved".into())],
    );
    let listed: Vec<_> = rows
        .iter()
        .map(|row| (row.name.as_str(), row.withheld_reason.as_deref()))
        .collect();
    assert_eq!(
        listed,
        [("a", None), ("b", None), ("held", Some("not approved"))]
    );
    assert_eq!(rows[0].description, "about a");
    assert_eq!(rows[0].origin, "user");
}
