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
    let filled = Filled::new(entry, values)?;
    let mut secrets = BTreeMap::new();
    let args = expand_args(&filled)?;
    let (env, secret_env) = expand_env(&filled, name, &mut secrets)?;
    let headers = expand_headers(&filled)?;
    let bearer_secret = expand_bearer(&filled, name, &mut secrets)?;
    let url = entry
        .url
        .as_deref()
        .map(|url| filled.substitute(url))
        .transpose()?;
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

/// An entry's fields with their values: the user's, else the default; a required one must
/// have a value.
struct Filled<'a> {
    entry: &'a CatalogServer,
    /// Field id to its kind and value.
    fields: BTreeMap<&'a str, (&'a str, String)>,
}

impl<'a> Filled<'a> {
    fn new(entry: &'a CatalogServer, values: &BTreeMap<String, String>) -> Result<Self, String> {
        let mut fields = BTreeMap::new();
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
            fields.insert(field.id.as_str(), (field.kind.as_str(), value));
        }
        Ok(Filled { entry, fields })
    }

    /// A whole-value `{{field}}` reference, if `text` is one.
    fn whole(&self, text: &str) -> Option<(&'a str, &(&'a str, String))> {
        let id = text.strip_prefix("{{")?.strip_suffix("}}")?.trim();
        self.fields
            .get_key_value(id)
            .map(|(id, field)| (*id, field))
    }

    /// `text` with every `{{field}}` replaced by its value; a secret field may not be part of
    /// a longer text.
    fn substitute(&self, text: &str) -> Result<String, String> {
        let mut out = text.to_string();
        for (id, (kind, value)) in &self.fields {
            let pattern = format!("{{{{{id}}}}}");
            if out.contains(&pattern) {
                if *kind == "secret" {
                    return Err(format!(
                        "catalogue entry {}: secret field {id} must be a whole env value or bearer",
                        self.entry.id
                    ));
                }
                out = out.replace(&pattern, value);
            }
        }
        Ok(out)
    }
}

/// Names the secret a field's value is stored under and records the value for storing.
fn secret_name(
    name: &str,
    secrets: &mut BTreeMap<String, String>,
    id: &str,
    value: &str,
) -> Result<String, String> {
    let secret = format!("mcp.{name}.{id}").replace('_', "-");
    secret
        .parse::<SecretName>()
        .map_err(|error| error.to_string())?;
    secrets.insert(secret.clone(), value.to_string());
    Ok(secret)
}

/// The command's arguments: a path list field becomes one argument per line, an empty field
/// leaves its argument out, and a secret may not be an argument.
fn expand_args(filled: &Filled<'_>) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    for arg in &filled.entry.args {
        match filled.whole(arg) {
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
                    filled.entry.id
                ));
            }
            Some((_, (_, value))) if value.is_empty() => {}
            _ => args.push(filled.substitute(arg)?),
        }
    }
    Ok(args)
}

/// A server's plain environment values, and its secret ones as the names of the secrets
/// holding them.
type Environment = (BTreeMap<String, String>, BTreeMap<String, String>);

/// The environment: plain values, and the names of the secrets that hold the secret ones.
fn expand_env(
    filled: &Filled<'_>,
    name: &str,
    secrets: &mut BTreeMap<String, String>,
) -> Result<Environment, String> {
    let mut env = BTreeMap::new();
    let mut secret_env = BTreeMap::new();
    for (key, template) in &filled.entry.env {
        match filled.whole(template) {
            Some((id, ("secret", value))) => {
                if !value.is_empty() {
                    secret_env.insert(key.clone(), secret_name(name, secrets, id, value)?);
                }
            }
            _ => {
                let value = filled.substitute(template)?;
                if !value.is_empty() {
                    env.insert(key.clone(), value);
                }
            }
        }
    }
    Ok((env, secret_env))
}

/// The headers whose filled value is not empty.
fn expand_headers(filled: &Filled<'_>) -> Result<BTreeMap<String, String>, String> {
    let mut headers = BTreeMap::new();
    for (key, template) in &filled.entry.headers {
        let value = filled.substitute(template)?;
        if !value.is_empty() {
            headers.insert(key.clone(), value);
        }
    }
    Ok(headers)
}

/// The secret that holds the bearer token, which must be a whole secret field; none while its
/// value is empty.
fn expand_bearer(
    filled: &Filled<'_>,
    name: &str,
    secrets: &mut BTreeMap<String, String>,
) -> Result<Option<String>, String> {
    match filled
        .entry
        .bearer
        .as_deref()
        .map(|bearer| (bearer, filled.whole(bearer)))
    {
        None => Ok(None),
        Some((_, Some((id, ("secret", value))))) => (!value.is_empty())
            .then(|| secret_name(name, secrets, id, value))
            .transpose(),
        Some((bearer, _)) => Err(format!(
            "catalogue entry {}: bearer {bearer:?} must name a secret field",
            filled.entry.id
        )),
    }
}
