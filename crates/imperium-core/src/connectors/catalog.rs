//! `mcp.catalog`: the built-in entries merged with the user's file.

use super::*;

#[derive(Deserialize)]
pub(super) struct CatalogFile {
    pub(super) entries: Vec<CatalogServer>,
}

/// `mcp.catalog`: the built-in entries, then the user's file (same id replaces, new ids add).
pub(crate) fn catalog(state: &DaemonState) -> McpCatalogResult {
    let file = state.paths().config_dir().join("connectors.json");
    let mut problems = Vec::new();
    let mut entries = serde_json::from_str::<CatalogFile>(BUILT_IN)
        .expect("the built-in catalogue is valid (covered by tests)")
        .entries;
    match std::fs::read_to_string(&file) {
        Ok(text) => match serde_json::from_str::<CatalogFile>(&text) {
            Ok(extra) => {
                for entry in extra.entries {
                    match entries.iter_mut().find(|existing| existing.id == entry.id) {
                        Some(existing) => *existing = entry,
                        None => entries.push(entry),
                    }
                }
            }
            Err(error) => problems.push(format!("{}: {error}", file.display())),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => problems.push(format!("{}: {error}", file.display())),
    }
    McpCatalogResult {
        entries,
        override_file: file.display().to_string(),
        problems,
    }
}

/// Fills a catalogue entry's templates with `values`, giving the server's settings and the
/// secrets to store (secret name to value).
pub(super) fn expand(
    entry: &CatalogServer,
    name: &str,
    values: &BTreeMap<String, String>,
) -> Result<(McpServerConfig, BTreeMap<String, String>), String> {
    let mut filled = BTreeMap::new();
    for field in &entry.fields {
        let value = values
            .get(&field.id)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| field.default.clone())
            .unwrap_or_default();
        if field.required && value.is_empty() {
            return Err(format!("{} is required", field.label));
        }
        filled.insert(field.id.as_str(), (field.kind.as_str(), value));
    }
    // A whole-value `{{field}}` reference, if `text` is one.
    let whole = |text: &str| {
        let id = text.strip_prefix("{{")?.strip_suffix("}}")?.trim();
        filled.get_key_value(id).map(|(id, field)| (*id, field))
    };
    let substitute = |text: &str| -> Result<String, String> {
        let mut out = text.to_string();
        for (id, (kind, value)) in &filled {
            let pattern = format!("{{{{{id}}}}}");
            if out.contains(&pattern) {
                if *kind == "secret" {
                    return Err(format!(
                        "catalogue entry {}: secret field {id} must be a whole env value or bearer",
                        entry.id
                    ));
                }
                out = out.replace(&pattern, value);
            }
        }
        Ok(out)
    };
    let mut secrets = BTreeMap::new();
    let mut secret_name = |id: &str, value: &str| -> Result<String, String> {
        let secret = format!("mcp.{name}.{id}").replace('_', "-");
        secret
            .parse::<SecretName>()
            .map_err(|error| error.to_string())?;
        secrets.insert(secret.clone(), value.to_string());
        Ok(secret)
    };

    let mut args = Vec::new();
    for arg in &entry.args {
        match whole(arg) {
            Some((_, ("path_list", value))) => {
                args.extend(
                    value
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(str::to_string),
                );
            }
            Some((id, ("secret", _))) => {
                return Err(format!(
                    "catalogue entry {}: secret field {id} cannot be an argument",
                    entry.id
                ));
            }
            Some((_, (_, value))) if value.is_empty() => {}
            _ => args.push(substitute(arg)?),
        }
    }
    let mut env = BTreeMap::new();
    let mut secret_env = BTreeMap::new();
    for (key, template) in &entry.env {
        match whole(template) {
            Some((id, ("secret", value))) => {
                if !value.is_empty() {
                    secret_env.insert(key.clone(), secret_name(id, value)?);
                }
            }
            _ => {
                let value = substitute(template)?;
                if !value.is_empty() {
                    env.insert(key.clone(), value);
                }
            }
        }
    }
    let mut headers = BTreeMap::new();
    for (key, template) in &entry.headers {
        let value = substitute(template)?;
        if !value.is_empty() {
            headers.insert(key.clone(), value);
        }
    }
    let bearer_secret = match entry
        .bearer
        .as_deref()
        .map(|bearer| (bearer, whole(bearer)))
    {
        None => None,
        Some((_, Some((id, ("secret", value))))) => (!value.is_empty())
            .then(|| secret_name(id, value))
            .transpose()?,
        Some((bearer, _)) => {
            return Err(format!(
                "catalogue entry {}: bearer {bearer:?} must name a secret field",
                entry.id
            ));
        }
    };
    let url = entry.url.as_deref().map(substitute).transpose()?;
    Ok((
        McpServerConfig {
            command: entry.command.clone(),
            args,
            env,
            secret_env,
            url,
            headers,
            bearer_secret,
            allow: Vec::new(),
            enabled: true,
            timeout_s: None,
            catalog: Some(entry.id.clone()),
        },
        secrets,
    ))
}
