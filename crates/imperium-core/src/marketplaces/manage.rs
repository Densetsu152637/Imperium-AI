//! Adding, listing, refreshing and removing marketplaces.

use super::*;

pub(super) fn hashes(market: &Marketplace) -> BTreeMap<String, String> {
    market
        .plugins
        .iter()
        .map(|entry| {
            (
                entry.name.clone(),
                hex(&Sha256::digest(entry.canonical_json().as_bytes())),
            )
        })
        .collect()
}

/// A marketplace as clients see it. Reads no network; a folder is read where it lies.
pub(super) fn info(name: &str, config: &MarketplaceSettings, store: &Store) -> MarketplaceInfo {
    let mut problems = Vec::new();
    let resolved = resolve(&config.source, None);
    let kind = match &resolved {
        Ok(resolved) => resolved.kind,
        Err(error) => {
            problems.push(error.clone());
            MarketplaceKind::Git
        }
    };
    let mut commit = None;
    let mut refreshed = None;
    let mut count = None;
    match resolved {
        Ok(Resolved {
            place: Place::Folder(folder),
            ..
        }) => match marketplace::read(&folder) {
            Ok(market) => {
                count = u32::try_from(market.plugins.len()).ok();
                problems.extend(market.problems);
            }
            Err(error) => problems.push(error),
        },
        _ => {
            if let Some(record) = store.get(name) {
                commit.clone_from(&record.commit);
                refreshed = Some(record.read_unix_ms);
                count = u32::try_from(record.plugins.len()).ok();
                problems.extend(record.problems.iter().cloned());
            }
        }
    }
    MarketplaceInfo {
        name: name.to_string(),
        source: config.source.clone(),
        revision: config.revision.clone(),
        kind,
        built_in: name == OFFICIAL_MARKETPLACE
            && same_marketplace_source(&config.source, OFFICIAL_MARKETPLACE_SOURCE),
        enabled: config.enabled,
        commit,
        refreshed_unix_ms: refreshed,
        plugin_count: count,
        problems,
    }
}

/// `plugins.marketplace_list`.
pub(crate) fn list(state: &DaemonState) -> Result<PluginsMarketplaceListResult, String> {
    let settings = current_settings(state)?;
    let store = load_store(state);
    Ok(PluginsMarketplaceListResult {
        marketplaces: settings
            .plugins
            .marketplaces
            .iter()
            .map(|(name, config)| info(name, config, &store))
            .collect(),
    })
}

/// `plugins.marketplace_add`.
pub(crate) async fn add(
    state: &DaemonState,
    params: PluginsMarketplaceAddParams,
) -> Result<MarketplaceInfo, String> {
    let base = std::env::current_dir().ok();
    add_with_base(state, params, base.as_deref()).await
}

/// [`add`], with the folder that relative sources are looked for in.
pub(super) async fn add_with_base(
    state: &DaemonState,
    params: PluginsMarketplaceAddParams,
    base: Option<&Path>,
) -> Result<MarketplaceInfo, String> {
    let _operation = OPERATIONS.lock().await;
    let settings = current_settings(state)?;
    let source = params.source.trim().to_string();
    if source.is_empty() {
        return Err("source is empty".into());
    }
    let resolved = resolve(&source, base)?;
    let revision = params
        .revision
        .map(|revision| revision.trim().to_string())
        .filter(|revision| !revision.is_empty());
    let staging = Staging::new(state.paths().data_dir())?;
    let (root, commit, configured) =
        fetch_source(&staging, &resolved, &source, revision.as_deref()).await?;
    let market = marketplace::read(&root).map_err(|error| {
        format!("{source} is not a plugin marketplace (it needs .claude-plugin/marketplace.json): {error}")
    })?;
    let name = market.name.clone();
    check_name(&settings, &name, &configured, &source)?;
    if commit.is_some() {
        install_clone(state, &name, &root)?;
    }
    let written = match save_marketplace(state, &name, &configured, revision.as_deref()) {
        Ok(written) => written,
        Err(error) => {
            if commit.is_some() {
                remove_tree(&clone_dir(state, &name));
            }
            return Err(error);
        }
    };
    let record = Record {
        commit,
        read_unix_ms: unix_ms(),
        plugins: hashes(&market),
        problems: market.problems.clone(),
    };
    update_store(state, |store| {
        store.insert(name.clone(), record);
    })?;
    tracing::info!(marketplace = %name, "a client added a plugin marketplace");
    Ok(info(&name, &written, &load_store(state)))
}

/// Brings the source to a folder to read: a git source is cloned (at the revision, if given)
/// into the staging area, and a folder is read where it is. Gives the folder, the commit a git
/// source was at and the source as it is written in the settings.
async fn fetch_source(
    staging: &Staging,
    resolved: &Resolved,
    source: &str,
    revision: Option<&str>,
) -> Result<(PathBuf, Option<String>, String), String> {
    match &resolved.place {
        Place::Git(url) => {
            let dest = staging.path().join("clone");
            let commit = extension_install::git_fetch(url, revision, &dest).await?;
            Ok((dest, Some(commit), source.to_string()))
        }
        Place::Folder(folder) => {
            if revision.is_some() {
                return Err("a revision applies to a git source, not to a folder".into());
            }
            Ok((folder.clone(), None, display_path(folder)))
        }
    }
}

/// Refuses a marketplace name that is not usable, is reserved for the official marketplace
/// (in any letter case) unless it is that marketplace's source, or is already added.
pub(super) fn check_name(
    settings: &imperium_config::Settings,
    name: &str,
    configured: &str,
    source: &str,
) -> Result<(), String> {
    if !imperium_config::valid_marketplace_name(name) {
        return Err(format!(
            "the marketplace name {name:?} is not usable: use 1-64 letters, digits, '.', '_' or              '-', not starting or ending with a dot"
        ));
    }
    if name != OFFICIAL_MARKETPLACE && name.eq_ignore_ascii_case(OFFICIAL_MARKETPLACE) {
        return Err(format!(
            "the name {name} is reserved for the official marketplace, in any letter case"
        ));
    }
    if name == OFFICIAL_MARKETPLACE {
        if !same_marketplace_source(configured, OFFICIAL_MARKETPLACE_SOURCE) {
            return Err(format!(
                "the name {name} is reserved for {OFFICIAL_MARKETPLACE_SOURCE}; {source} cannot                  take it"
            ));
        }
        if settings
            .plugins
            .marketplaces
            .get(name)
            .is_some_and(|official| official.enabled)
        {
            return Err(format!("{name} is already added (it is built in)"));
        }
    } else if settings
        .plugins
        .marketplaces
        .keys()
        .any(|existing| existing.eq_ignore_ascii_case(name))
    {
        return Err(format!(
            "a marketplace named {name} is already added; remove it first to add another"
        ));
    }
    Ok(())
}

/// Writes the marketplace to the user's config: the official one is switched on, any other
/// is saved with its source and revision.
fn save_marketplace(
    state: &DaemonState,
    name: &str,
    configured: &str,
    revision: Option<&str>,
) -> Result<MarketplaceSettings, String> {
    let written = if name == OFFICIAL_MARKETPLACE {
        imperium_config::set_marketplace_enabled(state.paths(), name, true, std::env::vars())
    } else {
        imperium_config::save_marketplace(
            state.paths(),
            name,
            configured,
            revision,
            std::env::vars(),
        )
    };
    written.map_err(|error| error.to_string())
}

/// Puts the clone made in `from` in place as `<data>/marketplaces/<name>`, replacing a copy that
/// is there so that a failure leaves the old one.
pub(super) fn install_clone(state: &DaemonState, name: &str, from: &Path) -> Result<(), String> {
    let dir = clone_dir(state, name);
    let parent = clones_dir(state);
    std::fs::create_dir_all(&parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    if !dir.exists() {
        return move_tree(from, &dir);
    }
    let old = parent.join(format!(".old-{}-{}", clone_key(name), std::process::id()));
    remove_tree(&old);
    std::fs::rename(&dir, &old).map_err(|error| format!("{}: {error}", dir.display()))?;
    if let Err(error) = move_tree(from, &dir) {
        remove_tree(&dir);
        let _ = std::fs::rename(&old, &dir);
        return Err(error);
    }
    remove_tree(&old);
    Ok(())
}

/// `plugins.marketplace_refresh`.
pub(crate) async fn refresh(
    state: &DaemonState,
    params: PluginsMarketplaceRefreshParams,
) -> Result<PluginsMarketplaceRefreshResult, String> {
    let _operation = OPERATIONS.lock().await;
    let settings = current_settings(state)?;
    let names: Vec<String> = match params.name {
        Some(name) => {
            let config = settings
                .plugins
                .marketplaces
                .get(&name)
                .ok_or_else(|| format!("no marketplace named {name}"))?;
            if !config.enabled {
                return Err(format!("{name} is turned off"));
            }
            vec![name]
        }
        None => settings
            .plugins
            .marketplaces
            .iter()
            .filter(|(_, config)| config.enabled)
            .map(|(name, _)| name.clone())
            .collect(),
    };
    let mut refreshed = Vec::new();
    for name in names {
        let mut result = MarketplaceRefresh {
            name: name.clone(),
            commit_before: None,
            commit_after: None,
            added: Vec::new(),
            removed: Vec::new(),
            changed: Vec::new(),
            problems: Vec::new(),
            error: None,
        };
        if let Err(error) = read_again(
            state,
            &name,
            &settings.plugins.marketplaces[&name],
            &mut result,
        )
        .await
        {
            result.error = Some(error);
        }
        refreshed.push(result);
    }
    Ok(PluginsMarketplaceRefreshResult { refreshed })
}

/// Fetches (or re-reads) one marketplace, records it, and fills `result` with what changed. The
/// clone in place is replaced only when the new one reads as a marketplace.
pub(super) async fn read_again(
    state: &DaemonState,
    name: &str,
    config: &MarketplaceSettings,
    result: &mut MarketplaceRefresh,
) -> Result<Marketplace, String> {
    let before = load_store(state).remove(name);
    result.commit_before = before.as_ref().and_then(|record| record.commit.clone());
    let (market, commit) = match resolve(&config.source, None)?.place {
        Place::Folder(folder) => (marketplace::read(&folder)?, None),
        Place::Git(url) => {
            let staging = Staging::new(state.paths().data_dir())?;
            let dest = staging.path().join("clone");
            let commit =
                extension_install::git_fetch(&url, config.revision.as_deref(), &dest).await?;
            let current = clone_dir(state, name);
            let have_clone = current.join(marketplace::MARKETPLACE_FILE).is_file();
            if have_clone && result.commit_before.as_deref() == Some(commit.as_str()) {
                // Nothing new: keep the copy that is there.
                (marketplace::read(&current)?, Some(commit))
            } else {
                let market = marketplace::read(&dest)?;
                install_clone(state, name, &dest)?;
                (market, Some(commit))
            }
        }
    };
    let now = hashes(&market);
    let old = before.map(|record| record.plugins).unwrap_or_default();
    result.added = now
        .keys()
        .filter(|key| !old.contains_key(*key))
        .cloned()
        .collect();
    result.removed = old
        .keys()
        .filter(|key| !now.contains_key(*key))
        .cloned()
        .collect();
    result.changed = now
        .iter()
        .filter(|(key, hash)| old.get(*key).is_some_and(|before| before != *hash))
        .map(|(key, _)| key.clone())
        .collect();
    result.commit_after.clone_from(&commit);
    result.problems.clone_from(&market.problems);
    let record = Record {
        commit,
        read_unix_ms: unix_ms(),
        plugins: now,
        problems: market.problems.clone(),
    };
    update_store(state, |store| {
        store.insert(name.to_string(), record);
    })?;
    Ok(market)
}

/// `plugins.marketplace_remove`.
pub(crate) async fn remove(
    state: &DaemonState,
    params: PluginsMarketplaceRemoveParams,
) -> Result<PluginsMarketplaceRemoveResult, String> {
    // Not while a clone or refresh of it is under way.
    let _operation = OPERATIONS.lock().await;
    let name = params.name;
    let settings = current_settings(state)?;
    if !settings.plugins.marketplaces.contains_key(&name) {
        return Err(format!("no marketplace named {name}"));
    }
    let disabled = name == OFFICIAL_MARKETPLACE;
    if disabled {
        imperium_config::set_marketplace_enabled(state.paths(), &name, false, std::env::vars())
            .map_err(|error| error.to_string())?;
    } else if !imperium_config::remove_marketplace(state.paths(), &name, std::env::vars())
        .map_err(|error| error.to_string())?
    {
        return Err(format!(
            "{name} is not in your config file (an environment variable may define it)"
        ));
    }
    remove_tree(&clone_dir(state, &name));
    update_store(state, |store| {
        store.remove(&name);
    })?;
    Ok(PluginsMarketplaceRemoveResult { name, disabled })
}
