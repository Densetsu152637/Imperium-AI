use super::browse::count_hooks;
use super::browse::listing;
use super::browse::server_names;
use super::manage::add_with_base;
use super::store::store_path;
use std::process::Command;
use std::sync::Arc;

use imperium_config::{Config, Layer, Paths};

use super::*;

fn state(home: &Path) -> Arc<DaemonState> {
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    DaemonState::new(Paths::under(home), settings, None)
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A marketplace named `name` listing `plugins` (name, source JSON, description), with a
/// plugin folder `p1` that holds a hook which would write `RAN` if anything ran it.
fn write_market(dir: &Path, name: &str, plugins: &[(&str, &str, &str)]) {
    let entries: Vec<String> = plugins
        .iter()
        .map(|(plugin, source, description)| {
            format!(r#"{{"name": "{plugin}", "source": {source}, "description": "{description}"}}"#)
        })
        .collect();
    std::fs::create_dir_all(dir.join(".claude-plugin")).unwrap();
    std::fs::write(
        dir.join(".claude-plugin/marketplace.json"),
        format!(
            r#"{{"name": "{name}", "owner": {{"name": "Owner"}}, "plugins": [{}]}}"#,
            entries.join(",")
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("p1/hooks")).unwrap();
    std::fs::create_dir_all(dir.join("p1/commands")).unwrap();
    std::fs::create_dir_all(dir.join("p1/skills/review")).unwrap();
    std::fs::write(dir.join("p1/commands/fix.md"), "Fix it").unwrap();
    std::fs::write(
        dir.join("p1/skills/review/SKILL.md"),
        "---\nname: review\n---\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("p1/hooks/hooks.json"),
        r#"{"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "echo RAN > ran.marker"}]}]}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("p1/.mcp.json"),
        r#"{"mcpServers": {"srv": {"command": "touch", "args": ["server.marker"]}}}"#,
    )
    .unwrap();
}

fn commit_repo(dir: &Path) {
    if !dir.join(".git").exists() {
        git(dir, &["init", "-q", "-b", "main"]);
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "update"]);
}

fn file_url(dir: &Path) -> String {
    let text = dir.display().to_string().replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

/// No hook ran and no server started anywhere under `dir`.
fn assert_nothing_ran(dir: &Path) {
    for entry in walk(dir) {
        let name = entry.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name != "ran.marker" && name != "server.marker",
            "{} was written",
            entry.display()
        );
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}

fn add_params(source: &str) -> PluginsMarketplaceAddParams {
    PluginsMarketplaceAddParams {
        source: source.to_string(),
        revision: None,
    }
}

#[test]
fn the_built_in_marketplace_is_listed_without_a_fetch() {
    let home = tempfile::tempdir().unwrap();
    let state = state(home.path());
    let listed = list(&state).unwrap().marketplaces;
    assert_eq!(listed.len(), 1);
    let official = &listed[0];
    assert_eq!(official.name, OFFICIAL_MARKETPLACE);
    assert_eq!(official.source, OFFICIAL_MARKETPLACE_SOURCE);
    assert!(official.built_in && official.enabled);
    assert_eq!(official.kind, MarketplaceKind::Github);
    assert_eq!(official.commit, None);
    assert_eq!(official.plugin_count, None);
    assert!(official.problems.is_empty());
    // Nothing was cloned or written: no data folder content at all.
    assert!(!clones_dir(&state).exists());
    assert!(!store_path(&state).exists());
}

#[test]
fn sources_resolve_to_github_git_or_a_folder() {
    let base = tempfile::tempdir().unwrap();
    let github = resolve("acme/plugins", Some(base.path())).unwrap();
    assert_eq!(github.kind, MarketplaceKind::Github);
    assert_eq!(
        github.place,
        Place::Git("https://github.com/acme/plugins.git".into())
    );
    let url = resolve("https://example.test/m.git", Some(base.path())).unwrap();
    assert_eq!(url.kind, MarketplaceKind::Git);
    // A folder that exists wins over owner/repo, and the result says so.
    std::fs::create_dir_all(base.path().join("acme/plugins")).unwrap();
    let folder = resolve("acme/plugins", Some(base.path())).unwrap();
    assert_eq!(folder.kind, MarketplaceKind::Folder);
    // A configured source is never re-read as a folder.
    assert_eq!(
        resolve("acme/plugins", None).unwrap().kind,
        MarketplaceKind::Github
    );
    assert!(resolve("not a source", Some(base.path())).is_err());
    assert!(resolve("ext::sh -c evil", Some(base.path())).is_err());
}

#[test]
fn a_git_subdir_plugin_is_listed_with_its_repository_and_folder() {
    let market = marketplace::parse(
        r#"{"name": "m", "plugins": [{"name": "p", "source":
                {"source": "git-subdir", "url": "https://x.test/r.git", "path": "plugins/p"}}]}"#,
    )
    .unwrap();
    let listed = listing("m", Path::new("unused"), &market.plugins[0]);
    assert_eq!(listed.source_kind, "git-subdir");
    assert_eq!(listed.source, "https://x.test/r.git (plugins/p)");
    assert!(listed.components.is_none());
}

#[tokio::test]
async fn a_folder_marketplace_is_added_listed_browsed_and_removed() {
    let home = tempfile::tempdir().unwrap();
    let market = tempfile::tempdir().unwrap();
    write_market(
        market.path(),
        "local-market",
        &[
            ("fmt", r#""./p1""#, "Formats code"),
            (
                "far",
                r#"{"source": "github", "repo": "acme/far"}"#,
                "A far plugin",
            ),
            (
                "npm-one",
                r#"{"source": "npm", "package": "x"}"#,
                "From npm",
            ),
        ],
    );
    let state = state(home.path());
    let params = add_params(&market.path().display().to_string());
    let added = add_with_base(&state, params.clone(), Some(Path::new("")))
        .await
        .unwrap();
    assert_eq!(added.name, "local-market");
    assert_eq!(added.kind, MarketplaceKind::Folder);
    assert!(!added.built_in && added.enabled);
    assert_eq!(added.plugin_count, Some(3));
    // The same name again is refused.
    let again = add_with_base(&state, params, Some(Path::new(""))).await;
    assert!(again.unwrap_err().contains("already added"));

    let listed = list(&state).unwrap().marketplaces;
    assert_eq!(listed.len(), 2);
    assert!(
        listed
            .iter()
            .any(|m| m.name == "local-market" && m.plugin_count == Some(3))
    );

    let browsed = browse(
        &state,
        PluginsBrowseParams {
            marketplace: Some("local-market".into()),
            query: None,
        },
    )
    .await
    .unwrap();
    let by_name = |name: &str| browsed.plugins.iter().find(|p| p.name == name).unwrap();
    assert_eq!(browsed.plugins.len(), 3);
    let fmt = by_name("fmt");
    assert_eq!(fmt.id, "fmt@local-market");
    assert_eq!(fmt.source_kind, "path");
    let components = fmt.components.as_ref().unwrap();
    assert_eq!(components.skills, ["review"]);
    assert_eq!(components.commands, ["fix"]);
    assert_eq!(components.hooks, 1);
    assert_eq!(components.mcp_servers, ["srv"]);
    assert_eq!(by_name("far").source_kind, "github");
    assert!(by_name("far").components.is_none());
    assert_eq!(by_name("npm-one").source_kind, "unsupported");
    assert!(by_name("npm-one").components.is_none());

    let found = browse(
        &state,
        PluginsBrowseParams {
            marketplace: Some("local-market".into()),
            query: Some("FORMATS code".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(found.plugins.len(), 1);
    assert_eq!(found.plugins[0].name, "fmt");

    // Nothing ran, in the marketplace or anywhere under the daemon's folders.
    assert_nothing_ran(market.path());
    assert_nothing_ran(home.path());

    let removed = remove(
        &state,
        PluginsMarketplaceRemoveParams {
            name: "local-market".into(),
        },
    )
    .await
    .unwrap();
    assert!(!removed.disabled);
    assert_eq!(list(&state).unwrap().marketplaces.len(), 1);
    assert!(
        remove(
            &state,
            PluginsMarketplaceRemoveParams {
                name: "local-market".into()
            }
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn a_git_marketplace_is_cloned_refreshed_and_removed() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    write_market(
        repo.path(),
        "git-market",
        &[("fmt", r#""./p1""#, "Formats")],
    );
    commit_repo(repo.path());
    let state = state(home.path());
    let url = file_url(repo.path());
    let added = add_with_base(&state, add_params(&url), Some(Path::new("")))
        .await
        .unwrap();
    assert_eq!(added.name, "git-market");
    assert_eq!(added.kind, MarketplaceKind::Git);
    let first = added.commit.clone().unwrap();
    assert_eq!(added.plugin_count, Some(1));
    assert!(
        clone_dir(&state, "git-market")
            .join(".claude-plugin/marketplace.json")
            .is_file()
    );

    // No new commit: nothing is reported as changed.
    let same = refresh(
        &state,
        PluginsMarketplaceRefreshParams {
            name: Some("git-market".into()),
        },
    )
    .await
    .unwrap();
    let same = &same.refreshed[0];
    assert_eq!(same.error, None);
    assert_eq!(same.commit_before.as_deref(), Some(first.as_str()));
    assert_eq!(same.commit_after.as_deref(), Some(first.as_str()));
    assert!(same.added.is_empty() && same.removed.is_empty() && same.changed.is_empty());

    // A new commit that changes one entry, adds one and keeps none out.
    write_market(
        repo.path(),
        "git-market",
        &[
            ("fmt", r#""./p1""#, "Formats better"),
            ("new", r#""./p1""#, "New one"),
        ],
    );
    commit_repo(repo.path());
    let result = refresh(
        &state,
        PluginsMarketplaceRefreshParams {
            name: Some("git-market".into()),
        },
    )
    .await
    .unwrap();
    let changed = &result.refreshed[0];
    assert_eq!(changed.error, None);
    assert_ne!(changed.commit_after.as_deref(), Some(first.as_str()));
    assert_eq!(changed.changed, ["fmt"]);
    assert_eq!(changed.added, ["new"]);
    assert!(changed.removed.is_empty());
    let listed = list(&state).unwrap().marketplaces;
    let info = listed.iter().find(|m| m.name == "git-market").unwrap();
    assert_eq!(info.plugin_count, Some(2));
    assert_eq!(info.commit, changed.commit_after);

    // The clone's own files were never run.
    assert_nothing_ran(&clones_dir(&state));
    assert_nothing_ran(repo.path());

    remove(
        &state,
        PluginsMarketplaceRemoveParams {
            name: "git-market".into(),
        },
    )
    .await
    .unwrap();
    assert!(!clone_dir(&state, "git-market").exists());
    assert!(!load_store(&state).contains_key("git-market"));
}

#[tokio::test]
async fn a_malformed_marketplace_lists_its_problems_and_a_bad_source_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let market = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(market.path().join(".claude-plugin")).unwrap();
    std::fs::write(
        market.path().join(".claude-plugin/marketplace.json"),
        r#"{"name": "messy", "plugins": [{"name": "ok", "source": "./ok"},
                {"name": "../evil", "source": "./x"}, {"name": "far", "source": "../outside"}]}"#,
    )
    .unwrap();
    let state = state(home.path());
    let added = add_with_base(
        &state,
        add_params(&market.path().display().to_string()),
        Some(Path::new("")),
    )
    .await
    .unwrap();
    assert_eq!(added.plugin_count, Some(1));
    assert_eq!(added.problems.len(), 2, "{:?}", added.problems);

    let empty = tempfile::tempdir().unwrap();
    let error = add_with_base(
        &state,
        add_params(&empty.path().display().to_string()),
        Some(Path::new("")),
    )
    .await
    .unwrap_err();
    assert!(error.contains("marketplace.json"), "{error}");
    let revision = add_with_base(
        &state,
        PluginsMarketplaceAddParams {
            source: market.path().display().to_string(),
            revision: Some("main".into()),
        },
        Some(Path::new("")),
    )
    .await
    .unwrap_err();
    assert!(revision.contains("git source"), "{revision}");
}

#[tokio::test]
async fn the_official_name_is_reserved_and_removing_it_turns_it_off() {
    let home = tempfile::tempdir().unwrap();
    let impostor = tempfile::tempdir().unwrap();
    write_market(
        impostor.path(),
        OFFICIAL_MARKETPLACE,
        &[("x", r#""./p1""#, "x")],
    );
    let state = state(home.path());
    let params = add_params(&impostor.path().display().to_string());
    let on = add_with_base(&state, params.clone(), Some(Path::new("")))
        .await
        .unwrap_err();
    assert!(on.contains("reserved"), "{on}");

    let removed = remove(
        &state,
        PluginsMarketplaceRemoveParams {
            name: OFFICIAL_MARKETPLACE.into(),
        },
    )
    .await
    .unwrap();
    assert!(removed.disabled);
    let text = std::fs::read_to_string(state.paths().user_config_file()).unwrap();
    assert!(text.contains("enabled = false"), "{text}");
    let listed = list(&state).unwrap().marketplaces;
    assert!(!listed[0].enabled && listed[0].built_in);

    // Still reserved while off.
    let off = add_with_base(&state, params, Some(Path::new("")))
        .await
        .unwrap_err();
    assert!(off.contains("reserved"), "{off}");
    // Turned off, it is skipped by refresh and refused by name.
    assert!(
        refresh(
            &state,
            PluginsMarketplaceRefreshParams {
                name: Some(OFFICIAL_MARKETPLACE.into())
            }
        )
        .await
        .unwrap_err()
        .contains("turned off")
    );
    assert!(
        refresh(&state, PluginsMarketplaceRefreshParams::default())
            .await
            .unwrap()
            .refreshed
            .is_empty()
    );
}

#[tokio::test]
async fn the_pinned_source_under_another_name_is_not_built_in() {
    let home = tempfile::tempdir().unwrap();
    let state = state(home.path());
    imperium_config::save_marketplace(
        state.paths(),
        "mirror",
        "https://github.com/Anthropics/claude-plugins-official.git",
        None,
        [],
    )
    .unwrap();
    let listed = list(&state).unwrap().marketplaces;
    let mirror = listed.iter().find(|m| m.name == "mirror").unwrap();
    assert!(!mirror.built_in);
    assert!(
        listed
            .iter()
            .find(|m| m.name == OFFICIAL_MARKETPLACE)
            .unwrap()
            .built_in
    );
}

#[test]
fn counting_hooks_and_servers_reads_either_shape() {
    let hooks: Value = serde_json::from_str(
        r#"{"hooks": {"PreToolUse": [{"hooks": [{}, {}]}], "Stop": [{"hooks": [{}]}]}}"#,
    )
    .unwrap();
    assert_eq!(count_hooks(&hooks), 3);
    let bare: Value = serde_json::from_str(r#"{"Stop": [{"hooks": [{}]}]}"#).unwrap();
    assert_eq!(count_hooks(&bare), 1);
    let servers: Value = serde_json::from_str(r#"{"mcpServers": {"b": {}, "a": {}}}"#).unwrap();
    assert_eq!(server_names(&servers), ["a", "b"]);
}

#[tokio::test]
async fn a_name_that_differs_only_by_case_or_a_dot_cannot_take_another_ones_folder() {
    let home = tempfile::tempdir().unwrap();
    let state = state(home.path());
    // The official marketplace's clone, as a first browse would have made it.
    let official = clone_dir(&state, OFFICIAL_MARKETPLACE);
    std::fs::create_dir_all(&official).unwrap();
    std::fs::write(official.join("marker"), "official").unwrap();
    for name in [
        "Claude-Plugins-Official",
        "CLAUDE-PLUGINS-OFFICIAL",
        "claude-plugins-official.",
    ] {
        let impostor = tempfile::tempdir().unwrap();
        write_market(impostor.path(), name, &[("x", r#""./p1""#, "x")]);
        let error = add_with_base(
            &state,
            add_params(&impostor.path().display().to_string()),
            Some(Path::new("")),
        )
        .await
        .unwrap_err();
        assert!(
            error.contains("reserved")
                || error.contains("not usable")
                || error.contains("not valid"),
            "{name}: {error}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(official.join("marker")).unwrap(),
        "official"
    );
    assert!(!state.paths().user_config_file().exists());

    // acme and ACME are one name.
    let lower = tempfile::tempdir().unwrap();
    write_market(lower.path(), "acme", &[("x", r#""./p1""#, "x")]);
    add_with_base(
        &state,
        add_params(&lower.path().display().to_string()),
        Some(Path::new("")),
    )
    .await
    .unwrap();
    let upper = tempfile::tempdir().unwrap();
    write_market(upper.path(), "ACME", &[("y", r#""./p1""#, "y")]);
    let error = add_with_base(
        &state,
        add_params(&upper.path().display().to_string()),
        Some(Path::new("")),
    )
    .await
    .unwrap_err();
    assert!(error.contains("already added"), "{error}");
    // A trailing dot is not a usable name.
    let dotted = tempfile::tempdir().unwrap();
    write_market(dotted.path(), "acme2.", &[("y", r#""./p1""#, "y")]);
    assert!(
        add_with_base(
            &state,
            add_params(&dotted.path().display().to_string()),
            Some(Path::new("")),
        )
        .await
        .is_err()
    );
}

#[test]
fn a_clone_folder_never_leaves_the_clones_folder_and_ignores_case() {
    let home = tempfile::tempdir().unwrap();
    let state = state(home.path());
    for name in ["../../..", "a/b", "..", "x.", "", "C:\\x"] {
        let dir = clone_dir(&state, name);
        assert_eq!(dir.parent(), Some(clones_dir(&state).as_path()), "{name:?}");
        assert!(
            dir.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("invalid-"),
            "{name:?}"
        );
    }
    assert_eq!(clone_dir(&state, "Acme"), clone_dir(&state, "acme"));
}

#[tokio::test]
async fn the_first_browse_of_a_git_marketplace_clones_it_and_leaves_no_staging() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    write_market(repo.path(), "lazy", &[("fmt", r#""./p1""#, "Formats")]);
    commit_repo(repo.path());
    let state = state(home.path());
    add_with_base(
        &state,
        add_params(&file_url(repo.path())),
        Some(Path::new("")),
    )
    .await
    .unwrap();
    // As for the built-in marketplace before its first browse: no clone yet.
    remove_tree(&clone_dir(&state, "lazy"));
    assert!(!clone_dir(&state, "lazy").exists());
    let browsed = browse(
        &state,
        PluginsBrowseParams {
            marketplace: Some("lazy".into()),
            query: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(browsed.plugins.len(), 1);
    assert_eq!(browsed.plugins[0].components.as_ref().unwrap().hooks, 1);
    assert!(
        clone_dir(&state, "lazy")
            .join(".claude-plugin/marketplace.json")
            .is_file()
    );
    assert_nothing_ran(&clones_dir(&state));
    assert_nothing_ran(repo.path());
    assert_nothing_ran(home.path());
    assert!(!state.paths().data_dir().join(".staging").exists());
    assert!(!state.paths().config_dir().join(".staging").exists());
}

#[test]
fn a_marketplace_name_must_be_usable_unreserved_and_new() {
    use super::manage::check_name;
    use imperium_config::{Config, Layer, Source};
    let settings = |extra: &str| {
        Config::from_layers([
            Layer::defaults(),
            Layer::new(Source::User("u".into()), extra.parse().unwrap()),
        ])
        .settings()
        .unwrap()
    };
    let none = settings("");
    let with_mine = settings(
        "[plugins.marketplaces.Mine]
source = \"o/mine\"
",
    );
    let refused = |settings: &imperium_config::Settings, name: &str| {
        check_name(settings, name, "o/r", "o/r").unwrap_err()
    };
    assert!(refused(&none, ".bad").starts_with("the marketplace name \".bad\" is not usable"));
    let upper = OFFICIAL_MARKETPLACE.to_uppercase();
    assert_eq!(
        refused(&none, &upper),
        format!("the name {upper} is reserved for the official marketplace, in any letter case")
    );
    assert!(
        refused(&none, OFFICIAL_MARKETPLACE)
            .starts_with(&format!("the name {OFFICIAL_MARKETPLACE} is reserved for"))
    );
    assert!(check_name(&none, "mine", "o/r", "o/r").is_ok());
    assert_eq!(
        refused(&with_mine, "mine"),
        "a marketplace named mine is already added; remove it first to add another"
    );
}
