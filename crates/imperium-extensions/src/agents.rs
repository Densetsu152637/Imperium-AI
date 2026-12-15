//! Named subagents: Markdown files with YAML front matter, in the Claude Code format, that a
//! plugin, the user or a project ships. The root agent delegates to one by name
//! (`spawn_agent`'s `agent` argument); the file's body is the subagent's instructions.
//!
//! ```text
//! ---
//! name: code-reviewer
//! description: Reviews a diff for bugs. Use after a change is written.
//! tools: read_file, grep        # or a YAML list; left out: the parent's tools
//! model: inherit                # or a model id or spec; left out: normal routing
//! ---
//! You review code. ...
//! ```
//!
//! Only each agent's name and description go in the root's prompt; the file's body is read into
//! the subagent when it starts. Sources, lowest precedence first, by name: plugins' `agents/`,
//! the user's `<config>/agents/`, the project's `.claude/agents/`, the project's
//! `.imperium/agents/`. A project's files are repository content, so they are read only for a
//! trusted project (the caller decides). A file can narrow what its agent may use and choose its
//! model; it never grants a permission: that is decided where tools run, not here.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Longest agent file read; a bigger one is repository noise, not instructions.
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Longest description kept.
const DESCRIPTION_CHARS: usize = 1_000;
/// Longest description line in the root's index.
const INDEX_CHARS: usize = 200;
/// Most agents listed in the root's index.
const INDEX_LIMIT: usize = 40;
/// How deep below an `agents/` folder files are looked for.
const MAX_DEPTH: usize = 3;
/// Longest `harness_settings` value: what `meta.setting` answers at most (RatioHost D8).
pub const MAX_HARNESS_SETTING_BYTES: usize = 4096;
/// Where the built-in profiles come from ([`builtin_profiles`]).
pub const BUILTIN_ORIGIN: &str = "builtin";

/// One named subagent, as its file defines it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDef {
    /// Kebab-case; what `spawn_agent`'s `agent` argument names.
    pub name: String,
    /// What the agent is for and when to use it.
    pub description: String,
    /// The tools the file lists, as written (Claude Code's names are mapped by [`resolve_tool`]);
    /// `None`: not narrowed, so the parent's tools.
    pub tools: Option<Vec<String>>,
    /// The file lists `tools` with nothing in the list. A subagent treats that as not narrowed
    /// (`tools` is then `None`); an agent run as the root of an evaluation has no tools.
    pub no_tools: bool,
    /// A model id or spec, or `inherit` (the delegating agent's model); `None`: the delegation's
    /// ordinary routing.
    pub model: Option<String>,
    /// Skills the agent starts with, as the file lists them under `skills` (a full name such as
    /// `doctrine:coding`, or a bare one). The engine loads each through the skill loader when
    /// the agent starts, so its text is in the agent's first request.
    pub skills: Vec<String>,
    /// The namespace of a pack's agents (the pack's `skills_prefix`): the agent is
    /// `<namespace>:<name>`. `None` for every other source, whose agents are bare.
    pub namespace: Option<String>,
    /// The agent's instructions: the file's body.
    pub prompt: String,
    /// `harness`: the loop the agent runs, `native` or `ratio:<package>` (a harness profile,
    /// RatioHost D8); `None`: native.
    pub harness: Option<String>,
    /// `harness_settings`: short text values merged into `[harness.settings."<package>"]` for
    /// this agent, and only when the profile is the user's own or built in.
    pub harness_settings: BTreeMap<String, String>,
    /// Where it came from: `plugin:<name>`, `user`, `project` or `builtin`.
    pub origin: String,
    /// The file.
    pub path: PathBuf,
}

impl AgentDef {
    /// `<namespace>:<name>` for a pack's agent, else the bare name.
    pub fn full_name(&self) -> String {
        match &self.namespace {
            Some(namespace) => format!("{namespace}:{}", self.name),
            None => self.name.clone(),
        }
    }
}

impl AgentDef {
    /// Appends the text of each skill the file lists to the agent's instructions, loaded with
    /// `load` (the skill loader: a skill's name to its text), so the agent starts with them. A
    /// skill that cannot be loaded is left out and reported in the returned notes.
    pub fn preload_skills(&mut self, load: &dyn Fn(&str) -> Result<String, String>) -> Vec<String> {
        let mut notes = Vec::new();
        for skill in self.skills.clone() {
            match load(&skill) {
                Ok(text) => self
                    .prompt
                    .push_str(&format!("

## Preloaded skill: {skill}

{text}")),
                Err(error) => notes.push(format!(
                    "the agent {}: the skill {skill} could not be preloaded ({error}), so it was                      left out",
                    self.full_name()
                )),
            }
        }
        notes
    }
}

/// The agent `name` names among `agents`: the full name first (so a user's `critic` and a
/// pack's `doctrine:critic` are each reached by their own), then a bare name that exactly one
/// agent has. A bare name several namespaced agents share finds none: use a full name.
pub fn find<'a>(agents: &'a [AgentDef], name: &str) -> Option<&'a AgentDef> {
    if let Some(agent) = agents.iter().find(|agent| agent.full_name() == name) {
        return Some(agent);
    }
    let mut bare = agents.iter().filter(|agent| agent.name == name);
    match (bare.next(), bare.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// An `agents/` folder to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFolder {
    /// The folder to read.
    pub dir: PathBuf,
    /// Where the folder came from, such as `user`, `project` or `plugin:<name>`.
    pub origin: String,
    /// The namespace of its agents (a pack's `skills_prefix`).
    pub namespace: Option<String>,
}

impl AgentFolder {
    /// A folder with no namespace.
    pub fn new(dir: PathBuf, origin: impl Into<String>) -> Self {
        AgentFolder {
            dir,
            origin: origin.into(),
            namespace: None,
        }
    }

    /// A pack's `agents/` folder (origin `pack:<name>`): its agents are `<prefix>:<name>` when
    /// the pack has a prefix, as its skills are.
    pub fn pack(dir: PathBuf, pack_name: &str, prefix: Option<&str>) -> Self {
        AgentFolder {
            dir,
            origin: format!("pack:{pack_name}"),
            namespace: prefix
                .map(str::trim)
                .filter(|prefix| !prefix.is_empty())
                .map(str::to_string),
        }
    }
}

/// A front matter value: text, a list of text, or (for `harness_settings` only) a table of
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    Text(String),
    List(Vec<String>),
    Map(Vec<(String, String)>),
}

/// The fields of a front matter, in file order.
type Fields = Vec<(String, Value)>;

/// Reads agent files from `folders`, lowest precedence first: an agent of the same full name in
/// a later folder replaces an earlier one. Returns the agents by name, and what to tell the user
/// (a file that could not be used, and the keys it has that are ignored).
pub fn discover(folders: &[AgentFolder]) -> (Vec<AgentDef>, Vec<String>) {
    let mut agents: BTreeMap<String, AgentDef> = BTreeMap::new();
    let mut notices = Vec::new();
    for folder in folders {
        let mut files = collect_files(&folder.dir, 0);
        files.sort();
        // Names seen in this folder, so two files of one source do not silently shadow.
        let mut here: BTreeMap<String, PathBuf> = BTreeMap::new();
        for file in files {
            let (agent, mut found) = read_file(&file, &folder.origin);
            notices.append(&mut found);
            let Some(mut agent) = agent else {
                continue;
            };
            agent.namespace = folder.namespace.clone();
            let full = agent.full_name();
            if let Some(first) = here.get(&full) {
                notices.push(format!(
                    "{}: the agent {} is already defined by {}, so this file was ignored",
                    file.display(),
                    full,
                    first.display()
                ));
                continue;
            }
            here.insert(full.clone(), file);
            agents.insert(full, agent);
        }
    }
    (agents.into_values().collect(), notices)
}

/// How many Markdown files a folder holds (what an untrusted project would have offered).
pub fn count_files(dir: &Path) -> usize {
    collect_files(dir, 0).len()
}

/// The Markdown files in `dir` and in its sub-folders down to [`MAX_DEPTH`], in directory order.
fn collect_files(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let kind = entry.file_type().ok()?;
            Some(if kind.is_dir() {
                if depth < MAX_DEPTH {
                    collect_files(&path, depth + 1)
                } else {
                    Vec::new()
                }
            } else if path.extension().is_some_and(|extension| extension == "md") {
                vec![path]
            } else {
                Vec::new()
            })
        })
        .flatten()
        .collect()
}

fn read_file(path: &Path, origin: &str) -> (Option<AgentDef>, Vec<String>) {
    let shown = path.display();
    // A symlink in a repository can point anywhere on the machine; its target is not
    // instructions someone chose to ship.
    if origin == "project"
        && std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return (
            None,
            vec![format!("{shown}: a symbolic link, so it was skipped")],
        );
    }
    // Regular files only (opening a FIFO would wait for a writer), and never more than the
    // limit is read, whatever the file grows to.
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => {
            return (
                None,
                vec![format!("{shown}: not a regular file, so it was skipped")],
            );
        }
        Ok(meta) if meta.len() > MAX_FILE_BYTES => return (None, too_big(path)),
        Err(error) => return (None, vec![format!("{shown}: {error}")]),
        Ok(_) => {}
    }
    let mut text = String::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_string(&mut text));
    if let Err(error) = read {
        return (None, vec![format!("{shown}: {error}")]);
    }
    if text.len() as u64 > MAX_FILE_BYTES {
        return (None, too_big(path));
    }
    match parse(&text, origin, path) {
        Ok((agent, ignored)) => {
            let notices = (!ignored.is_empty())
                .then(|| {
                    format!(
                        "{shown}: ignored the unsupported front matter key(s) {}",
                        ignored.join(", ")
                    )
                })
                .into_iter()
                .collect();
            (Some(agent), notices)
        }
        Err(error) => (None, vec![format!("{shown}: {error}, so it was skipped")]),
    }
}

fn too_big(path: &Path) -> Vec<String> {
    vec![format!(
        "{}: over {} KiB, so it was skipped",
        path.display(),
        MAX_FILE_BYTES / 1024
    )]
}

/// Whether `dir`, or a folder between it and `project`, is a symbolic link: a repository can
/// point such a folder anywhere on the machine.
pub fn is_linked_below(dir: &Path, project: &Path) -> bool {
    dir.ancestors()
        .take_while(|folder| *folder != project)
        .any(|folder| {
            std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.file_type().is_symlink())
        })
}

/// Parses one agent file. Returns the agent and the front matter keys that were ignored.
pub fn parse(text: &str, origin: &str, path: &Path) -> Result<(AgentDef, Vec<String>), String> {
    let (fields, body) = front_matter(text)?;
    let mut ignored = Vec::new();
    let mut name = None;
    let mut description = None;
    let mut tools = None;
    let mut model = None;
    let mut skills = Vec::new();
    let mut harness = None;
    let mut harness_settings = BTreeMap::new();
    for (key, value) in fields {
        match key.as_str() {
            "name" => name = Some(scalar(&key, value)?),
            "description" => description = Some(scalar(&key, value)?),
            "model" => model = Some(scalar(&key, value)?),
            // A repeated `skills` key adds to the earlier items (the YAML reader already folds
            // repeats, so this holds one value).
            "skills" => {
                let listed = list_field("skills", value)?;
                // Fold so duplicates within `listed` are dropped too, as the old loop did.
                skills = listed.into_iter().fold(skills, |mut acc, item| {
                    if !acc.contains(&item) {
                        acc.push(item);
                    }
                    acc
                });
            }
            "harness" => harness = Some(harness_field(scalar(&key, value)?)?),
            "harness_settings" => harness_settings = settings_field(value)?,
            "tools" => tools = Some(list_field("tools", value)?),
            _ => ignored.push(key.clone()),
        }
    }
    let name = name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .ok_or("the front matter has no name")?;
    if !is_kebab_case(&name) {
        return Err(format!(
            "the name {name:?} is not kebab-case (lowercase letters, digits and single hyphens)"
        ));
    }
    let description = description
        .map(|description| description.trim().to_string())
        .filter(|description| !description.is_empty())
        .ok_or("the front matter has no description")?;
    let prompt = body.trim().to_string();
    if prompt.is_empty() {
        return Err("it has no instructions (nothing after the front matter)".into());
    }
    let model = model
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    let agent = AgentDef {
        name,
        description: description.chars().take(DESCRIPTION_CHARS).collect(),
        // An empty list says nothing: the same as leaving `tools` out.
        no_tools: tools.as_ref().is_some_and(Vec::is_empty),
        tools: tools.filter(|tools| !tools.is_empty()),
        model,
        skills,
        namespace: None,
        prompt,
        harness,
        harness_settings,
        origin: origin.to_string(),
        path: path.to_path_buf(),
    };
    Ok((agent, ignored))
}

/// The items of a `skills` or `tools` value (comma-separated text or a list): trimmed, without
/// blanks, each kept once in first-seen order.
fn list_field(key: &str, value: Value) -> Result<Vec<String>, String> {
    let items: Vec<String> = match value {
        Value::Text(text) => text.split(',').map(str::to_string).collect(),
        Value::List(items) => items,
        Value::Map(_) => return Err(format!("{key} must be text or a list")),
    };
    Ok(items
        .into_iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .fold(Vec::new(), |mut listed, item| {
            if !listed.contains(&item) {
                listed.push(item);
            }
            listed
        }))
}

fn scalar(key: &str, value: Value) -> Result<String, String> {
    match value {
        Value::Text(text) => Ok(text),
        Value::List(_) => Err(format!("{key} must be text, not a list")),
        Value::Map(_) => Err(format!("{key} must be text, not a table")),
    }
}

/// `harness`: `native`, or `ratio:` and a package name (qualified or bare) or the absolute path
/// of a `.ratio` file. The package is resolved when the agent runs, never here.
fn harness_field(text: String) -> Result<String, String> {
    let text = text.trim();
    if text == "native" {
        return Ok(text.to_owned());
    }
    match text.strip_prefix("ratio:") {
        Some(package) if !package.trim().is_empty() => Ok(format!("ratio:{}", package.trim())),
        _ => Err(format!(
            "harness {text:?} is neither `native` nor `ratio:<package>`"
        )),
    }
}

/// `harness_settings`: a table of short text values, each key an identifier (ASCII letters,
/// digits and `_`, 1 to 64 characters) and each value at most
/// [`MAX_HARNESS_SETTING_BYTES`]. A file breaking either is refused when it loads.
fn settings_field(value: Value) -> Result<BTreeMap<String, String>, String> {
    let Value::Map(entries) = value else {
        return Err("harness_settings must be a table of `key: value` lines".into());
    };
    let mut out = BTreeMap::new();
    for (key, text) in entries {
        if key.is_empty()
            || key.len() > 64
            || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!("harness_settings key {key:?} is not an identifier"));
        }
        if text.len() > MAX_HARNESS_SETTING_BYTES {
            return Err(format!(
                "harness_settings.{key} is over {} KiB",
                MAX_HARNESS_SETTING_BYTES / 1024
            ));
        }
        out.insert(key, text);
    }
    Ok(out)
}

/// The built-in harness profiles: one per package Imperium ships (`emperor`, `consul`, ...),
/// named after it, whose `harness` is `ratio:user:<name>`. Their bodies are empty: a Ratio entry
/// reads the engine's own instructions through `context.system_default`.
pub fn builtin_profiles(packages: &[&str]) -> Vec<AgentDef> {
    packages
        .iter()
        .filter(|name| is_kebab_case(name))
        .map(|name| AgentDef {
            name: (*name).to_owned(),
            description: format!("Runs the {name} Ratio harness that Imperium ships."),
            tools: None,
            no_tools: false,
            model: None,
            skills: Vec::new(),
            namespace: None,
            prompt: String::new(),
            harness: Some(format!("ratio:user:{name}")),
            harness_settings: BTreeMap::new(),
            origin: BUILTIN_ORIGIN.to_owned(),
            path: PathBuf::new(),
        })
        .collect()
}

fn is_kebab_case(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The names of Imperium's tools that stand for one of Claude Code's tool names, so a file
/// written for Claude Code keeps working. Empty for any other name.
pub fn claude_tool_names(name: &str) -> &'static [&'static str] {
    match name {
        "Bash" => &["run_command", "command_output", "command_stop"],
        "Read" => &["read_file"],
        "Write" => &["write_file"],
        "Edit" | "MultiEdit" => &["edit_file"],
        "LS" => &["list_dir"],
        "Glob" => &["glob", "list_dir"],
        "Grep" => &["grep"],
        "WebFetch" => &["web_fetch"],
        "WebSearch" => &["web_search"],
        "Task" | "Agent" => &["spawn_agent"],
        _ => &[],
    }
}

/// What a tool name in an agent file stands for among `offered` (the tools the parent has):
/// the same name, or what Claude Code's name of that tool maps to. Empty when none of them is
/// offered.
pub fn resolve_tool<'a>(name: &str, offered: &'a [String]) -> Vec<&'a str> {
    if let Some(exact) = offered.iter().find(|offered| offered.as_str() == name) {
        return vec![exact.as_str()];
    }
    claude_tool_names(name)
        .iter()
        .filter_map(|mapped| {
            offered
                .iter()
                .find(|offered| offered.as_str() == *mapped)
                .map(String::as_str)
        })
        .collect()
}

/// The lines of the root's index: name, description (the first line, shortened) and source.
pub(crate) fn index_lines(agents: &[AgentDef]) -> String {
    let listed = agents.iter().take(INDEX_LIMIT).map(|agent| {
        let first = agent
            .description
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        let shown: String = first.chars().take(INDEX_CHARS).collect();
        let dots = if first.chars().count() > INDEX_CHARS {
            "..."
        } else {
            ""
        };
        format!("- {}: {shown}{dots}\n", agent.full_name())
    });
    let more = (agents.len() > INDEX_LIMIT)
        .then(|| format!("- ... and {} more\n", agents.len() - INDEX_LIMIT));
    listed.chain(more).collect()
}

// ---- Front matter: the YAML subset agent files use ----

/// Splits `text` into its front matter fields (in file order) and its body.
fn front_matter(text: &str) -> Result<(Fields, &str), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return Err("it has no front matter (the file must start with a --- line)".into());
    };
    let mut offset = 0;
    let mut closed = None;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            closed = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((yaml_end, body_start)) = closed else {
        return Err("the front matter is not closed by a --- line".into());
    };
    let fields = parse_yaml(&rest[..yaml_end])?;
    Ok((fields, &rest[body_start..]))
}

/// Front matter for files that are not agents (a skill's `SKILL.md`): the same YAML subset, with
/// every field as text (a list is joined with `, `, which is how `allowed-tools` is written
/// either way) and the body without its leading blank lines. An error means the front matter
/// is missing or is not the subset, and the caller may fall back to a lenient reading.
pub(crate) fn text_front_matter(text: &str) -> Result<(BTreeMap<String, String>, &str), String> {
    let (fields, body) = front_matter(text)?;
    let fields = fields
        .into_iter()
        .map(|(key, value)| match value {
            Value::Text(text) => (key, text.trim().to_string()),
            Value::List(items) => (key, items.join(", ")),
            Value::Map(entries) => (
                key,
                entries
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        })
        .collect();
    Ok((fields, body.trim_start_matches(['\r', '\n'])))
}

fn parse_yaml(yaml: &str) -> Result<Fields, String> {
    let lines: Vec<&str> = yaml.lines().collect();
    let mut fields: Fields = Vec::new();
    // Where each key is in `fields`, so a repeated key replaces its value in one step.
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let number = index + 1;
        index += 1;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            return Err(format!(
                "front matter line {number}: unexpected indentation"
            ));
        }
        let Some((key, rest)) = line.split_once(':') else {
            return Err(format!("front matter line {number}: expected `key: value`"));
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(format!("front matter line {number}: {key:?} is not a key"));
        }
        let rest = rest.trim();
        let value = if key == "harness_settings" {
            if !rest.is_empty() && rest != "{}" {
                return Err(format!(
                    "front matter line {number}: harness_settings takes indented `key: value` lines"
                ));
            }
            Value::Map(block_map(&lines, &mut index)?)
        } else if rest.is_empty() {
            block_value(&lines, &mut index)
        } else if rest.starts_with(['|', '>']) {
            Value::Text(block_scalar(&lines, &mut index, rest.starts_with('>')))
        } else if rest.starts_with('[') {
            Value::List(inline_list(rest).map_err(|e| format!("front matter line {number}: {e}"))?)
        } else if rest.starts_with(['"', '\'']) {
            Value::Text(
                quoted(rest, &lines, &mut index)
                    .map_err(|e| format!("front matter line {number}: {e}"))?,
            )
        } else {
            Value::Text(plain(rest, &lines, &mut index))
        };
        match positions.get(key) {
            Some(&at) => fields[at].1 = value,
            None => {
                positions.insert(key.to_string(), fields.len());
                fields.push((key.to_string(), value));
            }
        }
    }
    Ok(fields)
}

fn is_indented(line: &str) -> bool {
    line.starts_with([' ', '\t'])
}

/// The indented `key: value` lines after a key with nothing on its line; each value plain or
/// quoted text on its line.
fn block_map(lines: &[&str], index: &mut usize) -> Result<Vec<(String, String)>, String> {
    let mut entries = Vec::new();
    while *index < lines.len() && (is_indented(lines[*index]) || lines[*index].trim().is_empty()) {
        let number = *index + 1;
        let line = lines[*index].trim();
        *index += 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(format!("front matter line {number}: expected `key: value`"));
        };
        entries.push((key.trim().to_owned(), unquote(value.trim())));
    }
    Ok(entries)
}

/// The value after `key:` with nothing on the line: a list (indented or not), or an indented
/// plain text, or empty.
fn block_value(lines: &[&str], index: &mut usize) -> Value {
    let mut items = Vec::new();
    let mut cursor = *index;
    while cursor < lines.len() {
        let line = lines[cursor];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            cursor += 1;
            continue;
        }
        let Some(item) = trimmed.strip_prefix('-') else {
            break;
        };
        if !item.is_empty() && !item.starts_with([' ', '\t']) {
            break;
        }
        items.push(unquote(item.trim()));
        cursor += 1;
    }
    if !items.is_empty() {
        *index = cursor;
        return Value::List(items);
    }
    let mut parts = Vec::new();
    while *index < lines.len() && is_indented(lines[*index]) {
        let part = lines[*index].trim();
        if !part.is_empty() {
            parts.push(part);
        }
        *index += 1;
    }
    Value::Text(parts.join(" "))
}

/// A `|` (literal) or `>` (folded) block: the indented lines after the key.
fn block_scalar(lines: &[&str], index: &mut usize, folded: bool) -> String {
    let mut block: Vec<&str> = Vec::new();
    while *index < lines.len() && (is_indented(lines[*index]) || lines[*index].trim().is_empty()) {
        block.push(lines[*index]);
        *index += 1;
    }
    let indent = block
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    let dedented: Vec<&str> = block
        .iter()
        .map(|line| line.get(indent..).unwrap_or("").trim_end())
        .collect();
    let text = if folded {
        // Folded: lines join with a space, a blank line between them becomes a newline.
        dedented
            .iter()
            .fold((String::new(), false), |(mut out, break_pending), line| {
                if line.is_empty() {
                    return (out, true);
                }
                if !out.is_empty() {
                    out.push(if break_pending { '\n' } else { ' ' });
                }
                out.push_str(line);
                (out, false)
            })
            .0
    } else {
        dedented.join("\n")
    };
    text.trim_end().to_string()
}

/// `[a, b, "c"]` on one line.
fn inline_list(text: &str) -> Result<Vec<String>, String> {
    let inner = text
        .strip_prefix('[')
        .and_then(|rest| rest.trim_end().strip_suffix(']'))
        .ok_or("a list opened with [ is not closed by ] on the same line")?;
    Ok(inner
        .split(',')
        .map(|item| unquote(item.trim()))
        .filter(|item| !item.is_empty())
        .collect())
}

/// A quoted value, which may continue on the following indented lines. Each line is scanned
/// once.
fn quoted(first: &str, lines: &[&str], index: &mut usize) -> Result<String, String> {
    let quote = first.chars().next().unwrap_or('"');
    let mut text = first.to_string();
    let mut value = String::new();
    let mut from = quote.len_utf8();
    loop {
        if let Some(end) = scan_quote(&text, from, quote, &mut value) {
            let after = text[end..].trim();
            if !after.is_empty() && !after.starts_with('#') {
                return Err(format!("text after the closing {quote}"));
            }
            return Ok(value);
        }
        from = text.len();
        if *index < lines.len() && (is_indented(lines[*index]) || lines[*index].trim().is_empty()) {
            text.push(' ');
            text.push_str(lines[*index].trim());
            *index += 1;
        } else {
            return Err(format!("a value opened with {quote} is never closed"));
        }
    }
}

/// Reads the value of a quoted text from byte `from` of `text` into `value`: the index just past
/// the closing quote, or `None` when the text ends first (the caller continues from its end).
fn scan_quote(text: &str, from: usize, quote: char, value: &mut String) -> Option<usize> {
    let mut chars = text[from..].char_indices();
    while let Some((offset, c)) = chars.next() {
        let position = from + offset;
        if quote == '"' && c == '\\' {
            let Some((_, escaped)) = chars.next() else {
                break;
            };
            value.push(match escaped {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '0' => '\0',
                other => other,
            });
        } else if c == quote {
            if quote == '\'' && text[position + 1..].starts_with('\'') {
                value.push('\'');
                chars.next();
            } else {
                return Some(position + 1);
            }
        } else {
            value.push(c);
        }
    }
    None
}

/// A plain value, which may continue on the following indented lines.
fn plain(first: &str, lines: &[&str], index: &mut usize) -> String {
    let mut text = first.to_string();
    while *index < lines.len() && is_indented(lines[*index]) && !lines[*index].trim().is_empty() {
        text.push(' ');
        text.push_str(lines[*index].trim());
        *index += 1;
    }
    text
}

/// `"x"` or `'x'` without its quotes; anything else as it is.
fn unquote(text: &str) -> String {
    for quote in ['"', '\''] {
        if text.len() >= 2 && text.starts_with(quote) && text.ends_with(quote) {
            let mut value = String::new();
            if scan_quote(text, quote.len_utf8(), quote, &mut value) == Some(text.len()) {
                return value;
            }
        }
    }
    text.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A harness profile: `harness` names a Ratio package, and `harness_settings` is a table of
    /// short text values; a value over 4 KiB or a key that is not an identifier refuses the file.
    #[test]
    fn a_profile_names_its_harness_and_settings() {
        let text = [
            "---",
            "name: careful",
            "description: d",
            "harness: ratio:user:consul",
            "harness_settings:",
            "  methods: \"warrant,defeater\"",
            "  depth: 2",
            "---",
            "Body",
        ]
        .join("\n");
        let agent = parse_ok(&text);
        assert_eq!(agent.harness.as_deref(), Some("ratio:user:consul"));
        assert_eq!(
            agent.harness_settings.get("methods").map(String::as_str),
            Some("warrant,defeater")
        );
        assert_eq!(
            agent.harness_settings.get("depth").map(String::as_str),
            Some("2")
        );
        let file = |front: &str| format!("---\nname: a\ndescription: d\n{front}\n---\nB");
        let native = parse_ok(&file("harness: native"));
        assert_eq!(native.harness.as_deref(), Some("native"));
        let big = "x".repeat(MAX_HARNESS_SETTING_BYTES + 1);
        let error = parse_err(&file(&format!(
            "harness: ratio:consul\nharness_settings:\n  methods: {big}"
        )));
        assert!(error.contains("over 4 KiB"), "{error}");
        let error = parse_err(&file("harness: consul"));
        assert!(error.contains("ratio:<package>"), "{error}");
        let error = parse_err(&file("harness_settings:\n  bad-key: x"));
        assert!(error.contains("not an identifier"), "{error}");
    }

    #[test]
    fn the_builtin_profiles_name_the_shipped_packages() {
        let profiles = builtin_profiles(&["emperor", "consul"]);
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[1].name, "consul");
        assert_eq!(profiles[1].harness.as_deref(), Some("ratio:user:consul"));
        assert_eq!(profiles[1].origin, BUILTIN_ORIGIN);
    }

    fn parse_ok(text: &str) -> AgentDef {
        parse(text, "user", Path::new("a.md")).unwrap().0
    }

    fn list(items: &[&str]) -> Option<Vec<String>> {
        Some(items.iter().map(|item| item.to_string()).collect())
    }

    fn parse_err(text: &str) -> String {
        parse(text, "user", Path::new("a.md")).unwrap_err()
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn file(name: &str, description: &str, body: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\n{body}\n")
    }

    #[test]
    fn a_minimal_file_is_an_agent_that_inherits_everything() {
        let agent = parse_ok("---\nname: reviewer\ndescription: Reviews diffs\n---\nBe strict.\n");
        assert_eq!(agent.name, "reviewer");
        assert_eq!(agent.description, "Reviews diffs");
        assert_eq!(agent.prompt, "Be strict.");
        assert_eq!(agent.tools, None);
        assert_eq!(agent.model, None);
        assert_eq!(agent.origin, "user");
    }

    #[test]
    fn tools_are_a_comma_list_a_block_list_or_an_inline_list() {
        let comma = parse_ok("---\nname: a\ndescription: d\ntools: Read, Grep ,Bash\n---\nx");
        assert_eq!(comma.tools, list(&["Read", "Grep", "Bash"]));
        let block =
            parse_ok("---\nname: a\ndescription: d\ntools:\n  - Read\n  - \"Grep\"\n---\nx");
        assert_eq!(block.tools, list(&["Read", "Grep"]));
        let flush =
            parse_ok("---\nname: a\ndescription: d\ntools:\n- Read\n- grep\nmodel: m\n---\nx");
        assert_eq!(flush.tools, list(&["Read", "grep"]));
        assert_eq!(flush.model.as_deref(), Some("m"));
        let inline = parse_ok("---\nname: a\ndescription: d\ntools: [Read, 'Grep']\n---\nx");
        assert_eq!(inline.tools, list(&["Read", "Grep"]));
        // Nothing listed says nothing.
        for empty in ["tools:", "tools: ", "tools: []", "tools: \" \""] {
            let agent = parse_ok(&format!("---\nname: a\ndescription: d\n{empty}\n---\nx"));
            assert_eq!(agent.tools, None, "{empty}");
        }
    }

    #[test]
    fn descriptions_may_be_quoted_folded_or_blocks() {
        let quoted = parse_ok(
            "---\nname: a\ndescription: \"Use it when: x.\\n\\n<example>hi \\\"there\\\"</example>\"\n---\nx",
        );
        assert_eq!(
            quoted.description,
            "Use it when: x.\n\n<example>hi \"there\"</example>"
        );
        let single = parse_ok("---\nname: a\ndescription: 'it''s fine'\n---\nx");
        assert_eq!(single.description, "it's fine");
        let folded = parse_ok("---\nname: a\ndescription: >\n  one\n  two\n\n  three\n---\nx");
        assert_eq!(folded.description, "one two\nthree");
        let literal = parse_ok("---\nname: a\ndescription: |\n  one\n  two\n---\nx");
        assert_eq!(literal.description, "one\ntwo");
        let continued = parse_ok("---\nname: a\ndescription: starts here\n  and goes on\n---\nx");
        assert_eq!(continued.description, "starts here and goes on");
        let multi = parse_ok("---\nname: a\ndescription: \"first\n  second\"\n---\nx");
        assert_eq!(multi.description, "first second");
    }

    #[test]
    fn crlf_files_and_a_byte_order_mark_are_read() {
        let agent = parse_ok(
            "\u{feff}---\r\nname: a\r\ndescription: d\r\nmodel: inherit\r\n---\r\nBody\r\n",
        );
        assert_eq!(agent.name, "a");
        assert_eq!(agent.model.as_deref(), Some("inherit"));
        assert_eq!(agent.prompt, "Body");
    }

    #[test]
    fn unknown_keys_are_ignored_and_reported() {
        let (agent, ignored) = parse(
            "---\nname: a\ndescription: d\ncolor: blue\nhooks:\n  - x\nskills:\n  - x\n---\nBody",
            "user",
            Path::new("a.md"),
        )
        .unwrap();
        assert_eq!(agent.name, "a");
        // `skills` is honoured (preloaded at start), so it is not among the ignored keys.
        assert_eq!(ignored, vec!["color".to_string(), "hooks".to_string()]);
        assert_eq!(agent.skills, ["x"]);
    }

    #[test]
    fn a_file_that_cannot_be_an_agent_says_why() {
        assert!(parse_err("no front matter at all").contains("no front matter"));
        assert!(parse_err("---\nname: a\ndescription: d\nBody").contains("not closed"));
        assert!(parse_err("---\ndescription: d\n---\nBody").contains("no name"));
        assert!(parse_err("---\nname: a\n---\nBody").contains("no description"));
        assert!(parse_err("---\nname: a\ndescription: \"\"\n---\nBody").contains("no description"));
        assert!(
            parse_err("---\nname: Not Kebab\ndescription: d\n---\nBody").contains("kebab-case")
        );
        assert!(parse_err("---\nname: a--b\ndescription: d\n---\nBody").contains("kebab-case"));
        assert!(parse_err("---\nname: a\ndescription: d\n---\n\n  \n").contains("no instructions"));
        // Bad YAML: an unterminated quote, an unclosed list, a line that is not a key, stray
        // indentation, text after a closing quote, a list where text belongs.
        assert!(parse_err("---\nname: a\ndescription: \"open\n---\nBody").contains("never closed"));
        assert!(
            parse_err("---\nname: a\ndescription: d\ntools: [Read\n---\nBody")
                .contains("not closed")
        );
        assert!(
            parse_err("---\nname: a\ndescription: d\njust some words\n---\nBody")
                .contains("line 3")
        );
        assert!(parse_err("---\n  name: a\ndescription: d\n---\nBody").contains("indentation"));
        assert!(
            parse_err("---\nname: a\ndescription: \"x\" y\n---\nBody")
                .contains("after the closing")
        );
        assert!(parse_err("---\nname: a\ndescription:\n  - x\n---\nBody").contains("not a list"));
    }

    #[test]
    fn claude_code_tool_names_map_to_imperiums() {
        let offered: Vec<String> = ["read_file", "grep", "run_command", "web_fetch"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        assert_eq!(resolve_tool("Read", &offered), vec!["read_file"]);
        assert_eq!(resolve_tool("grep", &offered), vec!["grep"]);
        assert_eq!(resolve_tool("Bash", &offered), vec!["run_command"]);
        assert_eq!(resolve_tool("WebFetch", &offered), vec!["web_fetch"]);
        // Not offered, or not a tool at all.
        assert!(resolve_tool("Write", &offered).is_empty());
        assert!(resolve_tool("telepathy", &offered).is_empty());
    }

    #[test]
    fn a_later_source_replaces_an_earlier_one_by_name() {
        let root = tempfile::tempdir().unwrap();
        let plugin = root.path().join("plugin");
        let user = root.path().join("user");
        let claude = root.path().join("proj/.claude/agents");
        let imperium = root.path().join("proj/.imperium/agents");
        write(
            &plugin.join("a.md"),
            &file("shared", "from plugin", "plugin body"),
        );
        write(
            &plugin.join("only-plugin.md"),
            &file("only-plugin", "p", "b"),
        );
        write(
            &user.join("a.md"),
            &file("shared", "from user", "user body"),
        );
        write(
            &claude.join("a.md"),
            &file("shared", "from .claude", "claude body"),
        );
        write(
            &claude.join("b.md"),
            &file("both", "from .claude", "claude body"),
        );
        write(
            &imperium.join("b.md"),
            &file("both", "from .imperium", "imperium body"),
        );
        let (agents, notices) = discover(&[
            AgentFolder::new(plugin, "plugin:p"),
            AgentFolder::new(user, "user"),
            AgentFolder::new(claude, "project"),
            AgentFolder::new(imperium, "project"),
        ]);
        assert!(notices.is_empty(), "{notices:?}");
        let by_name = |name: &str| agents.iter().find(|agent| agent.name == name).unwrap();
        assert_eq!(by_name("shared").description, "from .claude");
        assert_eq!(by_name("shared").origin, "project");
        assert_eq!(by_name("both").description, "from .imperium");
        assert_eq!(by_name("only-plugin").origin, "plugin:p");
        assert_eq!(agents.len(), 3);
        // By name, in order.
        assert!(agents.windows(2).all(|pair| pair[0].name < pair[1].name));
    }

    #[test]
    fn a_bad_file_is_reported_and_does_not_hide_the_others() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("good.md"), &file("good", "d", "b"));
        write(&root.path().join("bad.md"), "---\nname: bad\n---\nb");
        write(&root.path().join("twin.md"), &file("good", "d2", "b2"));
        write(&root.path().join("notes.txt"), "not markdown");
        write(
            &root.path().join("sub/deep.md"),
            "---\nname: deep\ndescription: d\ncolor: red\n---\nb",
        );
        let (agents, notices) = discover(&[AgentFolder::new(root.path().to_path_buf(), "user")]);
        let names: Vec<&str> = agents.iter().map(|agent| agent.name.as_str()).collect();
        assert_eq!(names, ["deep", "good"]);
        assert_eq!(notices.len(), 3, "{notices:?}");
        assert!(
            notices
                .iter()
                .any(|n| n.contains("bad.md") && n.contains("no description"))
        );
        assert!(notices.iter().any(|n| n.contains("already defined")));
        assert!(
            notices
                .iter()
                .any(|n| n.contains("deep.md") && n.contains("color"))
        );
        // The first of two files in one folder (by path) wins.
        assert_eq!(agents[1].description, "d");
    }

    #[test]
    fn a_large_many_line_file_is_read_in_one_pass() {
        // A quoted description of thousands of lines, and as many repeated keys.
        let mut text = String::from("---\nname: big\ndescription: \"first");
        for line in 0..6000 {
            text.push_str(&format!("\n  line {line} of the description"));
        }
        text.push_str("\"\n");
        for _ in 0..6000 {
            text.push_str("color: red\n");
        }
        text.push_str("---\nBody\n");
        let (agent, ignored) = parse(&text, "user", Path::new("big.md")).unwrap();
        assert!(agent.description.starts_with("first line 0 of"));
        assert_eq!(agent.description.chars().count(), DESCRIPTION_CHARS);
        assert_eq!(ignored, vec!["color".to_string()]);
    }

    #[test]
    fn project_folders_that_are_links_are_found() {
        let root = tempfile::tempdir().unwrap();
        assert!(!is_linked_below(
            &root.path().join(".claude/agents"),
            root.path()
        ));
        #[cfg(unix)]
        {
            let elsewhere = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(elsewhere.path(), root.path().join(".claude")).unwrap();
            assert!(is_linked_below(
                &root.path().join(".claude/agents"),
                root.path()
            ));
        }
    }

    #[test]
    fn an_oversized_file_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        let big = "x".repeat(70 * 1024);
        write(&root.path().join("big.md"), &file("big", "d", &big));
        let (agents, notices) = discover(&[AgentFolder::new(root.path().to_path_buf(), "user")]);
        assert!(agents.is_empty());
        assert!(notices[0].contains("KiB"), "{notices:?}");
    }

    #[test]
    fn the_index_lists_names_and_first_lines_only() {
        let mut agent = parse_ok(&file("reviewer", "Reviews diffs.", "SECRET BODY"));
        agent.description = format!("{}\nsecond line", "a".repeat(250));
        let text = index_lines(&[agent]);
        assert!(text.starts_with("- reviewer: aaa"), "{text}");
        assert!(text.contains("...") && !text.contains("second line"));
        assert!(!text.contains("SECRET"));
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn a_list_field_is_trimmed_without_blanks_and_without_repeats() {
        let text = Value::Text(" read_file, grep ,, read_file ,grep".into());
        assert_eq!(list_field("tools", text).unwrap(), ["read_file", "grep"]);
        let list = Value::List(vec!["a".into(), " ".into(), "b".into(), "a".into()]);
        assert_eq!(list_field("skills", list).unwrap(), ["a", "b"]);
        let table = Value::Map(vec![("k".into(), "v".into())]);
        assert_eq!(
            list_field("skills", table).unwrap_err(),
            "skills must be text or a list"
        );
    }

    #[test]
    fn the_index_shortens_a_long_description_and_counts_the_agents_it_leaves_out() {
        let agent = |name: String, description: String| AgentDef {
            name,
            description,
            tools: None,
            no_tools: false,
            model: None,
            skills: Vec::new(),
            namespace: None,
            prompt: "p".into(),
            harness: None,
            harness_settings: BTreeMap::new(),
            origin: "user".into(),
            path: PathBuf::new(),
        };
        let long = "x".repeat(INDEX_CHARS + 5);
        let agents: Vec<AgentDef> = (0..INDEX_LIMIT + 2)
            .map(|n| agent(format!("a{n}"), format!("\n  {long}\nsecond line")))
            .collect();
        let text = index_lines(&agents);
        let expected_first = format!("- a0: {}...", "x".repeat(INDEX_CHARS));
        assert_eq!(text.lines().next(), Some(expected_first.as_str()));
        assert_eq!(text.lines().count(), INDEX_LIMIT + 1);
        assert_eq!(text.lines().last(), Some("- ... and 2 more"));
    }

    #[test]
    fn markdown_files_are_collected_down_to_the_depth_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut deep = dir.path().to_path_buf();
        for level in 0..=MAX_DEPTH + 1 {
            deep = deep.join(format!("d{level}"));
            std::fs::create_dir_all(&deep).unwrap();
            std::fs::write(deep.join("a.md"), "x").unwrap();
        }
        std::fs::write(dir.path().join("note.txt"), "x").unwrap();
        std::fs::write(dir.path().join("top.md"), "x").unwrap();
        // The top folder's file, and the `a.md` of each of the MAX_DEPTH folders below it.
        assert_eq!(count_files(dir.path()), 1 + MAX_DEPTH);
    }
}
