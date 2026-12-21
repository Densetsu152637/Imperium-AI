//! What a plugin's manifest and its marketplace entry say: author, declared components, and the
//! metadata fields.

use serde_json::Value;

/// Who wrote a plugin or owns a marketplace.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Author {
    /// The author's name.
    pub name: String,
    /// The author's email address.
    pub email: Option<String>,
    /// The author's web address.
    pub url: Option<String>,
}

impl Author {
    /// A string is a name; an object has `name`, `email` and `url`. `None` for anything else or
    /// when there is no name.
    pub fn from_value(value: &Value) -> Option<Author> {
        let author = match value {
            Value::String(name) => Author {
                name: name.clone(),
                ..Author::default()
            },
            Value::Object(object) => {
                let text = |key: &str| {
                    object
                        .get(key)
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(str::to_string)
                };
                Author {
                    name: text("name").unwrap_or_default(),
                    email: text("email"),
                    url: text("url"),
                }
            }
            _ => return None,
        };
        (!author.name.is_empty()).then_some(author)
    }
}

/// One declared `hooks` or `mcpServers` source.
#[derive(Debug, Clone, PartialEq)]
pub enum Declared {
    /// A path inside the plugin, as written.
    Path(String),
    /// The contents themselves.
    Inline(Value),
}

/// The components a manifest or marketplace entry names beyond the default folders.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Components {
    /// Command paths, as written.
    pub commands: Vec<String>,
    /// Agent paths, as written.
    pub agents: Vec<String>,
    /// Hook declarations.
    pub hooks: Vec<Declared>,
    /// MCP server declarations.
    pub mcp_servers: Vec<Declared>,
}

impl Components {
    pub(super) fn extend(&mut self, other: Components) {
        self.commands.extend(other.commands);
        self.agents.extend(other.agents);
        self.hooks.extend(other.hooks);
        self.mcp_servers.extend(other.mcp_servers);
    }
}

/// What a `plugin.json` or a marketplace entry says about a plugin. Unknown fields are ignored.
/// A component field (`commands`, `agents`, `hooks`, `mcpServers`) of the wrong type is reported
/// and left out; a metadata field of the wrong type is left out without a report.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Fields {
    /// The plugin's name, when it states one.
    pub name: Option<String>,
    /// What the plugin does; empty when it has no description.
    pub description: String,
    /// The plugin's version.
    pub version: Option<String>,
    /// The plugin's author.
    pub author: Option<Author>,
    /// The plugin's home page.
    pub homepage: Option<String>,
    /// The plugin's source repository.
    pub repository: Option<String>,
    /// The plugin's licence.
    pub license: Option<String>,
    /// Words the plugin is found by.
    pub keywords: Vec<String>,
    /// The names of the options in `userConfig`, which Imperium does not ask for.
    pub user_config: Vec<String>,
    /// The components named beyond the default folders.
    pub components: Components,
}

impl Fields {
    /// Reads the fields from `value`; what is wrong with a component field is added to `notes`.
    pub fn from_value(value: &Value, notes: &mut Vec<String>) -> Fields {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let repository = match value.get("repository") {
            // npm style: {"type": "git", "url": "..."}.
            Some(Value::Object(object)) => object
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => text("repository"),
        };
        Fields {
            name: text("name"),
            description: text("description").unwrap_or_default(),
            version: text("version"),
            author: value.get("author").and_then(Author::from_value),
            homepage: text("homepage"),
            repository,
            license: text("license"),
            keywords: value
                .get("keywords")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            user_config: value
                .get("userConfig")
                .and_then(Value::as_object)
                .map(|options| options.keys().cloned().collect())
                .unwrap_or_default(),
            components: Components {
                commands: paths(value, "commands", notes),
                agents: paths(value, "agents", notes),
                hooks: declared(value, "hooks", notes),
                mcp_servers: declared(value, "mcpServers", notes),
            },
        }
    }
}

/// `key` as a path or a list of paths.
fn paths(value: &Value, key: &str, notes: &mut Vec<String>) -> Vec<String> {
    let mut found = Vec::new();
    for item in declared(value, key, notes) {
        match item {
            Declared::Path(path) => found.push(path),
            Declared::Inline(_) => notes.push(format!("{key}: expected a path or a list of paths")),
        }
    }
    found
}

/// `key` as a path, an inline object, or a list of either.
fn declared(value: &Value, key: &str, notes: &mut Vec<String>) -> Vec<Declared> {
    let mut found = Vec::new();
    let mut add = |item: &Value, notes: &mut Vec<String>| match item {
        Value::String(path) if !path.is_empty() => found.push(Declared::Path(path.clone())),
        Value::Object(_) => found.push(Declared::Inline(item.clone())),
        _ => notes.push(format!("{key}: expected a path or an object")),
    };
    match value.get(key) {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => items.iter().for_each(|item| add(item, notes)),
        Some(item) => add(item, notes),
    }
    found
}
