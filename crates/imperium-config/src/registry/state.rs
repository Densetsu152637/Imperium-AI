use super::*;

/// The setting with this dotted key.
pub fn setting(key: &str) -> Option<&'static SettingDef> {
    SETTINGS.iter().find(|def| def.key == key)
}

/// A setting with its default and effective values (JSON) and the layer that set it.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingState {
    pub def: &'static SettingDef,
    pub default: Json,
    /// The effective value; for a secret reference, the secret's name.
    pub value: Json,
    pub source: Source,
}

impl SettingState {
    /// Whether a layer above the user file (the app's model settings, a project, or an
    /// environment variable) sets it, so the user file's value does not apply.
    pub fn overridden(&self) -> bool {
        matches!(
            self.source,
            Source::App(_) | Source::Project(_) | Source::Environment(_)
        )
    }
}

/// Every setting's state in `config`.
pub fn describe(config: &Config) -> Vec<SettingState> {
    let defaults = default_values();
    SETTINGS
        .iter()
        .map(|def| state(def, config, &defaults))
        .collect()
}

/// One setting's state in `config`, or `None` for an unknown key.
pub fn describe_key(config: &Config, key: &str) -> Option<SettingState> {
    setting(key).map(|def| state(def, config, &default_values()))
}

pub(super) fn default_values() -> Json {
    let settings = Config::from_layers([Layer::defaults()])
        .settings()
        .expect("built-in defaults are valid (covered by tests)");
    serde_json::to_value(settings).expect("settings serialise to JSON")
}

pub(super) fn state(def: &'static SettingDef, config: &Config, defaults: &Json) -> SettingState {
    let default = lookup(defaults, def.key);
    let default = match def.kind {
        SettingKind::SecretRef => secret_name(&default),
        _ => default,
    };
    let leaf = match def.kind {
        SettingKind::SecretRef => format!("{}.secret", def.key),
        _ => def.key.to_string(),
    };
    let explained = config.explain(def.key);
    let source = config
        .explain(&leaf)
        .and_then(|explained| explained.source.cloned())
        .unwrap_or(Source::Default);
    let value = match explained {
        // Unset, `models.local.enabled` follows whether local models were set up before.
        None if def.key == "models.local.enabled" => config.settings().map_or_else(
            |_| default.clone(),
            |settings| Json::Bool(settings.models.local.enabled),
        ),
        Some(explained) => match def.kind {
            SettingKind::SecretRef => secret_name(&toml_to_json(explained.value)),
            _ => toml_to_json(explained.value),
        },
        None => default.clone(),
    };
    SettingState {
        def,
        default,
        value,
        source,
    }
}

pub(super) fn lookup(value: &Json, key: &str) -> Json {
    key.split('.')
        .try_fold(value, |value, part| value.get(part))
        .cloned()
        .unwrap_or(Json::Null)
}

fn secret_name(value: &Json) -> Json {
    match value {
        Json::Object(table) => table.get("secret").cloned().unwrap_or(Json::Null),
        other => other.clone(),
    }
}

fn toml_to_json(value: &toml::Value) -> Json {
    match value {
        toml::Value::String(text) => Json::String(text.clone()),
        toml::Value::Integer(number) => Json::from(*number),
        toml::Value::Float(number) => Json::from(*number),
        toml::Value::Boolean(flag) => Json::Bool(*flag),
        toml::Value::Datetime(datetime) => Json::String(datetime.to_string()),
        toml::Value::Array(items) => Json::Array(items.iter().map(toml_to_json).collect()),
        toml::Value::Table(table) => Json::Object(
            table
                .iter()
                .map(|(key, value)| (key.clone(), toml_to_json(value)))
                .collect(),
        ),
    }
}
