/// The type of a setting's value, which decides how an app edits it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Integer,
    Number,
    String,
    /// A file or folder path, as a string.
    Path,
    PathList,
    StringList,
    /// One of the setting's `options`.
    Enum,
    /// The name of a keychain secret, written as `{ secret = "<name>" }`; never the secret.
    SecretRef,
}

impl SettingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SettingKind::Bool => "bool",
            SettingKind::Integer => "integer",
            SettingKind::Number => "number",
            SettingKind::String => "string",
            SettingKind::Path => "path",
            SettingKind::PathList => "path_list",
            SettingKind::StringList => "string_list",
            SettingKind::Enum => "enum",
            SettingKind::SecretRef => "secret_ref",
        }
    }
}

/// One user-settable key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingDef {
    /// Dotted path, such as `runtime.llamacpp.context`.
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: SettingKind,
    /// Allowed values of an [`SettingKind::Enum`].
    pub options: &'static [&'static str],
    /// Whether the daemon must restart before a change applies. The daemon reads its
    /// configuration once at start, so this is true for nearly every setting; the few it
    /// applies at once are marked with `live`.
    pub restart: bool,
}

impl SettingDef {
    /// The top-level table, for grouping.
    pub fn section(&self) -> &'static str {
        self.key.split('.').next().unwrap_or(self.key)
    }
}

pub(super) const fn def(
    key: &'static str,
    label: &'static str,
    kind: SettingKind,
    description: &'static str,
) -> SettingDef {
    SettingDef {
        key,
        label,
        description,
        kind,
        options: &[],
        restart: true,
    }
}

pub(super) const fn choice(
    key: &'static str,
    label: &'static str,
    options: &'static [&'static str],
    description: &'static str,
) -> SettingDef {
    SettingDef {
        key,
        label,
        description,
        kind: SettingKind::Enum,
        options,
        restart: true,
    }
}

/// A setting the running daemon applies at once, without a restart.
pub(super) const fn live(def: SettingDef) -> SettingDef {
    SettingDef {
        restart: false,
        ..def
    }
}
