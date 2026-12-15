//! Browsing the plugins a marketplace lists.

use super::*;

/// `plugins.browse`.
pub(crate) async fn browse(
    state: &DaemonState,
    params: PluginsBrowseParams,
) -> Result<PluginsBrowseResult, String> {
    let _operation = OPERATIONS.lock().await;
    let settings = current_settings(state)?;
    let names: Vec<String> = match &params.marketplace {
        Some(name) => {
            let config = settings
                .plugins
                .marketplaces
                .get(name)
                .ok_or_else(|| format!("no marketplace named {name}"))?;
            if !config.enabled {
                return Err(format!("{name} is turned off"));
            }
            vec![name.clone()]
        }
        None => settings
            .plugins
            .marketplaces
            .iter()
            .filter(|(_, config)| config.enabled)
            .map(|(name, _)| name.clone())
            .collect(),
    };
    let words: Vec<String> = params
        .query
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let mut plugins = Vec::new();
    let mut problems = Vec::new();
    for name in names {
        match opened(state, &name, &settings.plugins.marketplaces[&name]).await {
            Ok((root, market)) => {
                problems.extend(
                    market
                        .problems
                        .iter()
                        .map(|problem| format!("{name}: {problem}")),
                );
                for entry in &market.plugins {
                    let listing = listing(&name, &root, entry);
                    if matches(&listing, &words) {
                        plugins.push(listing);
                    }
                }
            }
            Err(error) if params.marketplace.is_some() => return Err(error),
            Err(error) => problems.push(format!("{name}: {error}")),
        }
    }
    plugins.sort_by(|a, b| (&a.marketplace, &a.name).cmp(&(&b.marketplace, &b.name)));
    Ok(PluginsBrowseResult { plugins, problems })
}

/// One plugin of a marketplace, with where its marketplace stands.
pub(crate) struct Located {
    /// The marketplace's name as configured.
    pub(crate) marketplace: String,
    /// Its source as configured.
    pub(crate) source: String,
    /// The folder its plugins are read from: the cached clone, or the folder itself.
    pub(crate) root: PathBuf,
    /// The commit of the clone; none for a folder.
    pub(crate) commit: Option<String>,
    pub(crate) entry: Entry,
}

/// The entry `plugin` of the marketplace `marketplace` (matched ignoring letter case). The
/// caller holds [`lock`].
pub(crate) async fn locate(
    state: &DaemonState,
    marketplace: &str,
    plugin: &str,
) -> Result<Located, String> {
    let settings = current_settings(state)?;
    let (name, config) = settings
        .plugins
        .marketplaces
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(marketplace))
        .ok_or_else(|| format!("no marketplace named {marketplace}"))?;
    if !config.enabled {
        return Err(format!("{name} is turned off"));
    }
    let (root, market) = opened(state, name, config).await?;
    let entry = market
        .plugin(plugin)
        .cloned()
        .ok_or_else(|| format!("{name} lists no plugin named {plugin}"))?;
    Ok(Located {
        marketplace: name.clone(),
        source: config.source.clone(),
        commit: load_store(state)
            .remove(name.as_str())
            .and_then(|record| record.commit),
        root,
        entry,
    })
}

/// The marketplace's folder and what it lists: the cached clone, made now when there is none.
async fn opened(
    state: &DaemonState,
    name: &str,
    config: &MarketplaceSettings,
) -> Result<(PathBuf, Marketplace), String> {
    if let Place::Folder(folder) = resolve(&config.source, None)?.place {
        let market = marketplace::read(&folder)?;
        return Ok((folder, market));
    }
    let dir = clone_dir(state, name);
    if !dir.join(marketplace::MARKETPLACE_FILE).is_file() {
        let mut ignored = MarketplaceRefresh {
            name: name.to_string(),
            commit_before: None,
            commit_after: None,
            added: Vec::new(),
            removed: Vec::new(),
            changed: Vec::new(),
            problems: Vec::new(),
            error: None,
        };
        read_again(state, name, config, &mut ignored).await?;
    }
    let market = marketplace::read(&dir)?;
    Ok((dir, market))
}

fn matches(listing: &PluginListing, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let text = [
        listing.name.as_str(),
        listing.description.as_str(),
        listing.category.as_deref().unwrap_or_default(),
    ]
    .into_iter()
    .chain(listing.keywords.iter().map(String::as_str))
    .chain(listing.tags.iter().map(String::as_str))
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase();
    words.iter().all(|word| text.contains(word.as_str()))
}

pub(super) fn listing(marketplace: &str, root: &Path, entry: &Entry) -> PluginListing {
    let (source_kind, source, components) = match &entry.source {
        PluginSource::Path(path) => (
            "path",
            if path.is_empty() {
                ".".to_string()
            } else {
                path.clone()
            },
            components(root, path, entry),
        ),
        PluginSource::Github { repo, .. } => ("github", repo.clone(), None),
        PluginSource::Url { url, .. } => ("url", url.clone(), None),
        PluginSource::GitSubdir { url, path, .. } => {
            ("git-subdir", format!("{url} ({path})"), None)
        }
        PluginSource::Unsupported(kind) => ("unsupported", kind.clone(), None),
    };
    PluginListing {
        id: format!("{}@{marketplace}", entry.name),
        name: entry.name.clone(),
        marketplace: marketplace.to_string(),
        description: entry.fields.description.clone(),
        version: entry.fields.version.clone(),
        author: entry
            .fields
            .author
            .as_ref()
            .map(|author| author.name.clone()),
        homepage: entry.fields.homepage.clone(),
        license: entry.fields.license.clone(),
        category: entry.category.clone(),
        keywords: entry.fields.keywords.clone(),
        tags: entry.tags.clone(),
        source_kind: source_kind.to_string(),
        source,
        components,
    }
}

/// What the plugin at `rel` inside the marketplace's own copy holds, read from folder and file
/// names and two small JSON files. `None` when the folder is not there or is reached through a
/// link; nothing in it runs.
fn components(root: &Path, rel: &str, entry: &Entry) -> Option<PluginComponents> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        inside(root, rel).ok()?
    };
    if !dir.is_dir() {
        return None;
    }
    let folder = |name: &str| inside(&dir, name).ok().filter(|path| path.is_dir());
    let json = |name: &str| {
        inside(&dir, name)
            .ok()
            .filter(|path| path.is_file())
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    };
    let mut skills = folder("skills")
        .map(|skills| skill_names(&skills))
        .unwrap_or_default();
    skills.sort();
    let mut hooks = json("hooks/hooks.json").map_or(0, |value| count_hooks(&value));
    let mut servers = json(".mcp.json")
        .map(|value| server_names(&value))
        .unwrap_or_default();
    for declared in &entry.fields.components.hooks {
        if let Declared::Inline(value) = declared {
            hooks += count_hooks(value);
        }
    }
    for declared in &entry.fields.components.mcp_servers {
        if let Declared::Inline(value) = declared {
            servers.extend(server_names(value));
        }
    }
    servers.sort();
    servers.dedup();
    Some(PluginComponents {
        skills,
        commands: folder("commands")
            .map(|path| markdown_names(&path))
            .unwrap_or_default(),
        agents: folder("agents")
            .map(|path| markdown_names(&path))
            .unwrap_or_default(),
        hooks,
        mcp_servers: servers,
    })
}

/// The names of the skill folders (those holding a `SKILL.md`) in `folder`.
pub(crate) fn skill_names(folder: &Path) -> Vec<String> {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| entry.path().join("SKILL.md").is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

/// The names of the markdown files in `folder`, without the extension, sorted.
pub(crate) fn markdown_names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().is_some_and(|ext| ext == "md"))
                .then(|| {
                    path.file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                })
                .flatten()
        })
        .collect();
    names.sort();
    names
}

/// Hook commands in a `hooks.json` (with or without its outer `hooks` key).
pub(super) fn count_hooks(value: &Value) -> u32 {
    let map = value
        .get("hooks")
        .and_then(Value::as_object)
        .or_else(|| value.as_object());
    let total: usize = map
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(Value::as_array)
        .flatten()
        .map(|group| {
            group
                .get("hooks")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        })
        .sum();
    u32::try_from(total).unwrap_or(u32::MAX)
}

/// Server names in a `.mcp.json` (with or without its outer `mcpServers` key).
pub(super) fn server_names(value: &Value) -> Vec<String> {
    value
        .get("mcpServers")
        .and_then(Value::as_object)
        .or_else(|| value.as_object())
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}
