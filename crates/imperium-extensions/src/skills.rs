//! Agent Skills: folders with a `SKILL.md` (name and description in front matter, instructions
//! in the body) and optional resource files. Agents see only each skill's name, description,
//! and trigger hint (front matter `when_to_use`) up front, and load the instructions of the ones
//! they need with the `load_skill` tool; an eager skill's instructions are in the prompt from
//! the start. The user invokes a skill by name with `/<skill>` (the engine expands it, filling
//! in [`substitute_arguments`]); `disable-model-invocation`, `user-invocable` and
//! `allowed-tools` decide who may invoke it and which tools it leaves an agent.

use std::path::{Component, Path, PathBuf};

use imperium_api::markdown;

use crate::agents::text_front_matter;

/// Longest description shown in the skill index.
const DESCRIPTION_CHARS: usize = 300;
/// Longest trigger hint shown in the skill index.
const HINT_CHARS: usize = 150;
/// Most resource entries listed after a skill's instructions; the rest load by path all the same.
const RESOURCES_LISTED: usize = 60;
/// Folders below the skill folder that resource listing descends into.
const RESOURCE_DEPTH: usize = 3;
/// Entries resource listing collects before it stops looking, so a skill with a huge tree is not
/// walked in full for a list of [`RESOURCES_LISTED`].
const RESOURCES_SCANNED: usize = RESOURCES_LISTED * 10;
/// `SKILL.md` front matter fields Imperium reads (`name`, `description`, `when_to_use`,
/// `allowed-tools`, `disable-model-invocation`, `user-invocable`, `argument-hint`) or that only
/// describe the skill (`license`, `compatibility`, `metadata`, `version`). Any other field Claude
/// Code or the Agent Skills format defines (`model`, `context`, `agent`, `hooks`, ...) changes
/// nothing here and is reported.
const SUPPORTED_FIELDS: &[&str] = &[
    "name",
    "description",
    "when_to_use",
    "allowed-tools",
    "disable-model-invocation",
    "user-invocable",
    "argument-hint",
    "license",
    "compatibility",
    "metadata",
    "version",
];

/// A skill: instructions an agent loads by name when its task calls for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// The name in the skill's front matter (or its folder name): the bare name.
    pub name: String,
    /// The plugin or pack namespace: a skill with one is named `<prefix>:<name>` in the index
    /// and for `load_skill`, where the bare name also works while it is unique.
    pub prefix: Option<String>,
    /// What the skill is for, as its front matter says.
    pub description: String,
    /// The folder holding `SKILL.md` and its resources.
    pub dir: PathBuf,
    /// The plugin or pack folder the skill belongs to; `${CLAUDE_PLUGIN_ROOT}` in its text.
    pub root: Option<PathBuf>,
    /// Where it came from, such as `user`, `project`, `plugin:<name>` or `pack:<name>`.
    pub origin: String,
    /// When to use it (front matter `when_to_use`), shown in the index after the description.
    pub hint: Option<String>,
    /// Its instructions are in the prompt from the start rather than loaded on use.
    pub eager: bool,
    /// The tools front matter `allowed-tools` leaves an agent while the skill is active (the
    /// engine refuses every other one); `None` when the field is absent or lists nothing. It
    /// only ever narrows what the agent may use.
    pub allowed_tools: Option<Vec<AllowedTool>>,
    /// The model may load it (`load_skill`) and it is in the skill index; front matter
    /// `disable-model-invocation: true` makes it the user's alone (`/<skill>`).
    pub model_invocable: bool,
    /// The user may invoke it as `/<skill>`; front matter `user-invocable: false` hides it from
    /// slash commands, leaving it to the model.
    pub user_invocable: bool,
    /// What may follow `/<skill>` (front matter `argument-hint`), shown when completing it.
    pub argument_hint: Option<String>,
}

/// One entry of a skill's `allowed-tools`: a tool name, as Claude Code writes it (`Read`,
/// `Bash`) or as Imperium does (`read_file`, `mcp__<plugin>_<server>__<tool>`, with `*`
/// wildcards), and what is in its parentheses (`Bash(git diff *)`), if anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedTool {
    /// The tool's name.
    pub tool: String,
    /// A command pattern or a path pattern; `None` for the whole tool (`Bash`, `Bash()`,
    /// `Bash(*)`).
    pub specifier: Option<String>,
}

impl AllowedTool {
    fn parse(entry: &str) -> Option<AllowedTool> {
        let entry = entry.trim();
        if entry.is_empty() {
            return None;
        }
        let (tool, specifier) = match entry.split_once('(') {
            Some((tool, rest)) => {
                let inner = rest.strip_suffix(')').unwrap_or(rest).trim();
                let specifier = (!matches!(inner, "" | "*" | "**")).then(|| inner.to_string());
                (tool.trim(), specifier)
            }
            None => (entry, None),
        };
        (!tool.is_empty()).then(|| AllowedTool {
            tool: tool.to_string(),
            specifier,
        })
    }
}

/// The entries of an `allowed-tools` value, as Claude Code reads them: a YAML list (which the
/// front matter reader joins with `, `), or a string separated by commas or, when it has no
/// comma outside parentheses, by spaces. Spaces and commas inside parentheses belong to the
/// entry (`Bash(git add *)`).
pub fn parse_allowed_tools(text: &str) -> Vec<AllowedTool> {
    let mut depth = 0usize;
    let has_comma = text.chars().any(|c| {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == ',' && depth == 0
    });
    let mut entries = Vec::new();
    let mut current = String::new();
    depth = 0;
    for c in text.chars() {
        match c {
            '(' => {
                depth += 1;
                current.push(c);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(c);
            }
            ',' if depth == 0 && has_comma => entries.push(std::mem::take(&mut current)),
            c if c.is_whitespace() && depth == 0 && !has_comma => {
                entries.push(std::mem::take(&mut current));
            }
            c => current.push(c),
        }
    }
    entries.push(current);
    entries
        .into_iter()
        .filter_map(|entry| AllowedTool::parse(&entry))
        .collect()
}

impl Skill {
    /// `<prefix>:<name>` for a plugin or pack skill, else the bare name.
    pub fn full_name(&self) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}:{}", self.name),
            None => self.name.clone(),
        }
    }
}

/// A folder of skills, where it came from, and the namespace and root its skills have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSource {
    /// The folder holding the skills.
    pub folder: PathBuf,
    /// Where the folder came from, such as `user`, `project` or `plugin:<name>`.
    pub origin: String,
    /// Namespace of its skills (`<prefix>:<skill>`).
    pub prefix: Option<String>,
    /// The plugin or pack folder, for `${CLAUDE_PLUGIN_ROOT}`.
    pub root: Option<PathBuf>,
}

impl SkillSource {
    /// The source for `(folder, origin)`: an origin of `plugin:<name>` is namespaced `<name>`
    /// and its folder's parent is the plugin root; any other origin has no namespace.
    pub fn new(folder: PathBuf, origin: String) -> Self {
        let prefix = origin
            .strip_prefix("plugin:")
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        let root = prefix
            .as_ref()
            .and_then(|_| folder.parent().map(Path::to_path_buf));
        SkillSource {
            folder,
            origin,
            prefix,
            root,
        }
    }

    /// A pack's skills folder (origin `pack:<name>`), namespaced by the pack manifest's
    /// `skills_prefix` or, when it has none, by the name in the pack's
    /// `.claude-plugin/plugin.json`. A pack with neither has bare skill names. Nothing in the
    /// app registers a pack folder yet: the workflow pack loader that comes later calls this.
    pub fn pack(
        folder: PathBuf,
        pack_name: &str,
        pack_root: &Path,
        skills_prefix: Option<&str>,
    ) -> Self {
        let prefix = skills_prefix
            .map(str::trim)
            .filter(|prefix| !prefix.is_empty())
            .map(str::to_string)
            .or_else(|| manifest_name(pack_root));
        SkillSource {
            folder,
            origin: format!("pack:{pack_name}"),
            prefix,
            root: Some(pack_root.to_path_buf()),
        }
    }
}

/// The `name` in `<root>/.claude-plugin/plugin.json`.
fn manifest_name(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join(".claude-plugin/plugin.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Finds skills in each `(folder, origin)`: every subfolder with a `SKILL.md`. Earlier folders
/// win when names repeat. Returns problems found along the way.
pub fn discover(folders: &[(PathBuf, String)]) -> (Vec<Skill>, Vec<String>) {
    discover_gated(folders, &[], &[])
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// [`discover`], leaving out the skill folders in `skip` and in `last`, then adding those of
/// `last` (each a skill folder itself, origin `agent`) after every other skill, so a skill of
/// `last` never takes the name of one found in `folders`.
pub fn discover_gated(
    folders: &[(PathBuf, String)],
    skip: &[PathBuf],
    last: &[PathBuf],
) -> (Vec<Skill>, Vec<String>) {
    let sources: Vec<SkillSource> = folders
        .iter()
        .map(|(folder, origin)| SkillSource::new(folder.clone(), origin.clone()))
        .collect();
    discover_sources(&sources, skip, last)
}

/// [`discover_gated`] for sources that carry their own namespace and root: a plugin's, or a
/// pack's ([`SkillSource::pack`]). A skill of a namespaced source is `<prefix>:<name>`; two
/// skills clash only when those full names do. A skill of `last` also yields to any skill that
/// has its bare name.
pub fn discover_sources(
    sources: &[SkillSource],
    skip: &[PathBuf],
    last: &[PathBuf],
) -> (Vec<Skill>, Vec<String>) {
    let mut skills: Vec<Skill> = Vec::new();
    let mut problems = Vec::new();
    for source in sources {
        let Ok(entries) = std::fs::read_dir(&source.folder) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.join("SKILL.md").is_file())
            .filter(|path| {
                !skip
                    .iter()
                    .chain(last.iter())
                    .any(|held| same_folder(held, path))
            })
            .collect();
        dirs.sort();
        for dir in dirs {
            read_skill(dir, source, false, &mut skills, &mut problems);
        }
    }
    let agent = SkillSource {
        folder: PathBuf::new(),
        origin: "agent".to_string(),
        prefix: None,
        root: None,
    };
    for dir in last {
        if dir.join("SKILL.md").is_file() {
            read_skill(dir.clone(), &agent, true, &mut skills, &mut problems);
        }
    }
    (skills, problems)
}

/// A `SKILL.md`'s front matter fields and body. The YAML subset skills use is read as agents'
/// files are (block scalars such as `description: >-`, block and inline lists such as
/// `allowed-tools`, quoted text with escapes); a front matter that is not that subset is read
/// line by line as flat `key: value` pairs instead, so one odd line never drops a skill. A
/// `name`, `description` or `when_to_use` that starts with `[` is plain text in a skill (as in
/// `description: [WIP] foo [bar]`), not an inline list, so its flat reading is used.
fn read_front_matter(text: &str) -> (std::collections::BTreeMap<String, String>, &str) {
    let Ok((mut fields, body)) = text_front_matter(text) else {
        return markdown::front_matter(text);
    };
    let (flat, _) = markdown::front_matter(text);
    for key in ["name", "description", "when_to_use"] {
        if let Some(value) = flat.get(key).filter(|value| value.starts_with('[')) {
            fields.insert(key.to_string(), value.clone());
        }
    }
    (fields, body)
}

/// Refuses a path that is a symbolic link or that, once links are followed, is outside the
/// skill folder: a skill from a project or plugin must not read another file on the machine
/// through a link it ships.
fn refuse_links(dir: &Path, path: &Path) -> Result<(), String> {
    let linked = std::fs::symlink_metadata(path)
        .map_err(|error| error.to_string())?
        .file_type()
        .is_symlink();
    let inside = matches!(
        (path.canonicalize(), dir.canonicalize()),
        (Ok(path), Ok(dir)) if path.starts_with(&dir)
    );
    if linked || !inside {
        return Err(format!(
            "{} is a link or leaves the skill folder, so it is not read",
            path.display()
        ));
    }
    Ok(())
}

/// A true/false front matter field: its value (`default` when it is absent, empty or neither
/// `true` nor `false`) and, for the last case, the problem to report.
fn read_flag(
    fields: &std::collections::BTreeMap<String, String>,
    key: &str,
    default: bool,
    file: &Path,
) -> (bool, Option<String>) {
    match fields.get(key).map(|v| v.trim()) {
        None | Some("") => (default, None),
        Some(value) if value.eq_ignore_ascii_case("true") => (true, None),
        Some(value) if value.eq_ignore_ascii_case("false") => (false, None),
        Some(value) => (
            default,
            Some(format!(
                "{}: {key} is {value:?}, not true or false; {default} is used",
                file.display()
            )),
        ),
    }
}

/// The problem to report when `skill` is not loaded because its name is taken: the skill that
/// shadows it. The same folder reached through two sources is not a clash, so it reports nothing.
fn shadow_problem(
    skills: &[Skill],
    skill: &Skill,
    yields_to_bare: bool,
    file: &Path,
) -> Option<String> {
    let winner = skills
        .iter()
        .find(|other| other.full_name() == skill.full_name())
        .or_else(|| {
            skills
                .iter()
                .find(|other| yields_to_bare && other.name == skill.name)
        });
    winner
        .filter(|first| !same_folder(&first.dir, &skill.dir))
        .map(|first| {
            format!(
                "{}: the skill {} is shadowed by {} ({}) and is not loaded",
                file.display(),
                skill.full_name(),
                first.dir.display(),
                first.origin
            )
        })
}

/// The problem to report for front matter fields that are not supported and so ignored.
fn unsupported_fields_problem(
    fields: &std::collections::BTreeMap<String, String>,
    file: &Path,
) -> Option<String> {
    let unsupported: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|key| !SUPPORTED_FIELDS.contains(key))
        .collect();
    (!unsupported.is_empty()).then(|| {
        format!(
            "{}: front matter field(s) {} are not supported and ignored",
            file.display(),
            unsupported.join(", ")
        )
    })
}

/// Reads the skill in `dir` into `skills`, unless its name is taken.
fn read_skill(
    dir: PathBuf,
    source: &SkillSource,
    yields_to_bare: bool,
    skills: &mut Vec<Skill>,
    problems: &mut Vec<String>,
) {
    let file = dir.join("SKILL.md");
    let text = match refuse_links(&dir, &file)
        .and_then(|()| std::fs::read_to_string(&file).map_err(|error| error.to_string()))
    {
        Ok(text) => text,
        Err(error) => {
            problems.push(format!("{}: {error}", file.display()));
            return;
        }
    };
    let (fields, _) = read_front_matter(&text);
    let name = fields.get("name").cloned().unwrap_or_else(|| {
        dir.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let Some(description) = fields.get("description").filter(|d| !d.is_empty()) else {
        problems.push(format!(
            "{}: no description in front matter",
            file.display()
        ));
        return;
    };
    if source.prefix.is_none() && name.contains(':') {
        problems.push(format!(
            "{}: the skill name {name:?} holds a colon, which only a plugin or pack namespace may; the skill was not loaded",
            file.display()
        ));
        return;
    }
    // Reported only for a skill that is loaded, after the name check below.
    let (disabled, disabled_problem) = read_flag(&fields, "disable-model-invocation", false, &file);
    let (user_invocable, invocable_problem) = read_flag(&fields, "user-invocable", true, &file);
    let model_invocable = !disabled;
    let flag_problems: Vec<String> = [disabled_problem, invocable_problem]
        .into_iter()
        .flatten()
        .collect();
    let allowed_tools = fields
        .get("allowed-tools")
        .map(String::as_str)
        .map(parse_allowed_tools)
        .filter(|tools| !tools.is_empty());
    let skill = Skill {
        allowed_tools,
        model_invocable,
        user_invocable,
        argument_hint: fields
            .get("argument-hint")
            .map(|hint| hint.trim().to_string())
            .filter(|hint| !hint.is_empty())
            .map(|hint| hint.chars().take(HINT_CHARS).collect()),
        description: description.chars().take(DESCRIPTION_CHARS).collect(),
        hint: fields
            .get("when_to_use")
            .filter(|hint| !hint.is_empty())
            .map(|hint| hint.chars().take(HINT_CHARS).collect()),
        name,
        prefix: source.prefix.clone(),
        dir,
        root: source.root.clone(),
        origin: source.origin.clone(),
        eager: false,
    };
    let taken = skills.iter().any(|other| {
        other.full_name() == skill.full_name() || (yields_to_bare && other.name == skill.name)
    });
    if taken {
        problems.extend(shadow_problem(skills, &skill, yields_to_bare, &file));
        return;
    }
    problems.extend(flag_problems);
    problems.extend(unsupported_fields_problem(&fields, &file));
    skills.push(skill);
}

/// The skill called `name`: the full name (`<prefix>:<name>`, or the bare name of an
/// unnamespaced skill) first, then a bare name that only one skill has.
pub fn find<'a>(skills: &'a [Skill], name: &str) -> Result<&'a Skill, String> {
    if let Some(skill) = skills.iter().find(|skill| skill.full_name() == name) {
        return Ok(skill);
    }
    let bare: Vec<&Skill> = skills.iter().filter(|skill| skill.name == name).collect();
    match bare.as_slice() {
        [] => Err(format!("no skill named {name:?}")),
        [only] => Ok(only),
        several => Err(format!(
            "{name:?} names several skills; use one of: {}",
            several
                .iter()
                .map(|skill| skill.full_name())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// `text` with `${CLAUDE_SKILL_DIR}` (the skill's folder) and, for a plugin or pack skill,
/// `${CLAUDE_PLUGIN_ROOT}` (its root) replaced.
fn expand(skill: &Skill, text: &str) -> String {
    let text = text.replace("${CLAUDE_SKILL_DIR}", &skill.dir.display().to_string());
    match &skill.root {
        Some(root) => text.replace("${CLAUDE_PLUGIN_ROOT}", &root.display().to_string()),
        None => text,
    }
}

/// The index lines for the skills loaded on use: name, description, and trigger hint. A skill
/// only the user may invoke (`disable-model-invocation`) is left out, as Claude Code keeps its
/// description out of the model's context.
pub(crate) fn index_lines(skills: &[Skill]) -> String {
    skills
        .iter()
        .filter(|skill| !skill.eager && skill.model_invocable)
        .map(|skill| {
            let hint = skill
                .hint
                .as_ref()
                .map(|hint| format!(" (use when: {hint})"))
                .unwrap_or_default();
            format!("- {}: {}{hint}\n", skill.full_name(), skill.description)
        })
        .collect()
}

/// The eager skills' instructions, for the prompt; `None` when no skill is eager. A skill only
/// the user may invoke (`disable-model-invocation`) is left out even when eager: its text
/// reaches the model only when the user invokes it.
pub fn eager_instructions(skills: &[Skill]) -> Option<String> {
    eager_instructions_with(skills, |skill| load(skill, None))
}

/// Renders eager skills through the caller's skill loader.
pub fn eager_instructions_with(
    skills: &[Skill],
    load: impl Fn(&Skill) -> Result<String, String>,
) -> Option<String> {
    let loaded: Vec<String> = skills
        .iter()
        .filter(|skill| skill.eager && skill.model_invocable)
        .filter_map(|skill| match load(skill) {
            Ok(text) => Some(text),
            Err(error) => {
                tracing::warn!(skill = %skill.full_name(), %error, "could not read an eager skill");
                None
            }
        })
        .collect();
    (!loaded.is_empty()).then(|| {
        format!(
            "These skills are always loaded; follow each when its task comes up.\n\n{}",
            loaded.join("\n\n")
        )
    })
}

/// A skill's instructions, or one of its resource files (a path relative to the skill folder).
pub fn load(skill: &Skill, file: Option<&str>) -> Result<String, String> {
    let Some(file) = file.filter(|file| !file.is_empty()) else {
        let path = skill.dir.join("SKILL.md");
        refuse_links(&skill.dir, &path)?;
        let text = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
        let (_, body) = read_front_matter(&text);
        let resources = resources(&skill.dir);
        let mut out = format!("# Skill: {}\n\n{}", skill.full_name(), expand(skill, body));
        if !resources.is_empty() {
            out.push_str(&format!(
                "\n\nResource files (load with load_skill and file): {}",
                resources.join(", ")
            ));
        }
        return Ok(out);
    };
    let relative = Path::new(file);
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(format!("{file} must be a path inside the skill folder"));
    }
    let path = skill.dir.join(relative);
    refuse_links(&skill.dir, &path).map_err(|error| format!("{file}: {error}"))?;
    let bytes = std::fs::read(&path).map_err(|error| format!("{file}: {error}"))?;
    match String::from_utf8(bytes) {
        Ok(text) => Ok(expand(skill, &text)),
        Err(_) => Err(format!(
            "{file} is not a text file, so it cannot be loaded; a script or tool can use it at {}",
            path.display()
        )),
    }
}

/// `text` with the arguments of `/<skill> <arguments>` filled in, as Claude Code fills them:
/// `$ARGUMENTS` is everything after the name, `$ARGUMENTS[N]` and its shorthand `$N` the N-th
/// argument (from 0; quotes group words, as in a shell). An indexed placeholder with no argument
/// stays as written. When arguments were given and no placeholder took them,
/// `ARGUMENTS: <arguments>` is appended.
pub fn substitute_arguments(text: &str, arguments: &str) -> String {
    const NAME: &str = "ARGUMENTS";
    let arguments = arguments.trim();
    let words = split_arguments(arguments);
    let indexed = |digits: &str| digits.parse::<usize>().ok().and_then(|n| words.get(n));
    let mut out = String::with_capacity(text.len() + arguments.len());
    let mut used = false;
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(tail) = after.strip_prefix(NAME) {
            let index = tail.strip_prefix('[').and_then(|inner| {
                let close = inner.find(']')?;
                let digits = &inner[..close];
                (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
                    .then_some((digits, close))
            });
            if let Some((digits, close)) = index {
                // `$` + `ARGUMENTS` + `[` + digits + `]`.
                let length = 1 + NAME.len() + 1 + close + 1;
                match indexed(digits) {
                    Some(word) => {
                        out.push_str(word);
                        used = true;
                    }
                    None => out.push_str(&rest[at..at + length]),
                }
                rest = &rest[at + length..];
                continue;
            }
            out.push_str(arguments);
            used = true;
            rest = tail;
            continue;
        }
        let digits = after.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 {
            match indexed(&after[..digits]) {
                Some(word) => {
                    out.push_str(word);
                    used = true;
                }
                None => out.push_str(&rest[at..at + 1 + digits]),
            }
            rest = &after[digits..];
            continue;
        }
        out.push('$');
        rest = after;
    }
    out.push_str(rest);
    if !arguments.is_empty() && !used {
        out.push_str(&format!("\n\nARGUMENTS: {arguments}"));
    }
    out
}

/// `arguments` split into words as a shell would: on whitespace, with single or double quotes
/// grouping words (the quotes are dropped).
pub fn split_arguments(arguments: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in arguments.chars() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), c) => current.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            (None, c) => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(current);
    }
    words
}

/// Files in the skill folder other than `SKILL.md`, relative, up to [`RESOURCE_DEPTH`] folders
/// deep and [`RESOURCES_LISTED`] entries (a last entry says how many more there are, "or more"
/// once [`RESOURCES_SCANNED`] entries were seen and the walk stopped). Hidden
/// entries and symbolic links are left out.
fn resources(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, depth: usize, found: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if found.len() >= RESOURCES_SCANNED {
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let relative = format!("{prefix}{name}");
            if kind.is_dir() && depth > 0 {
                walk(&entry.path(), &format!("{relative}/"), depth - 1, found);
            } else if kind.is_file() && relative != "SKILL.md" {
                found.push(relative);
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, "", RESOURCE_DEPTH, &mut found);
    found.sort();
    if found.len() > RESOURCES_LISTED {
        let more = found.len() - RESOURCES_LISTED;
        let capped = found.len() >= RESOURCES_SCANNED;
        found.truncate(RESOURCES_LISTED);
        found.push(format!(
            "... and {more}{} more",
            if capped { " or" } else { "" }
        ));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, dir: &str, front: &str) {
        let dir = root.join(dir);
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\n{front}\n---\nDo the thing.\n"),
        )
        .unwrap();
        std::fs::write(dir.join("scripts/fill.py"), "print('hi')").unwrap();
    }

    #[test]
    fn skills_are_found_listed_and_loaded() {
        let user = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        write_skill(user.path(), "pdf", "name: pdf\ndescription: Fill PDF forms");
        write_skill(project.path(), "pdf", "name: pdf\ndescription: Shadowed");
        write_skill(project.path(), "notes", "description: Take notes");
        write_skill(project.path(), "broken", "name: broken");
        let (skills, problems) = discover(&[
            (user.path().to_path_buf(), "user".into()),
            (project.path().to_path_buf(), "project".into()),
        ]);
        let names: Vec<_> = skills
            .iter()
            .map(|s| (s.name.as_str(), s.origin.as_str()))
            .collect();
        assert_eq!(names, [("pdf", "user"), ("notes", "project")]);
        // The skill with no description, and the project's pdf that the user's pdf shadowed.
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("the skill pdf is shadowed by") && p.contains("(user)")),
            "{problems:?}"
        );
        assert!(index_lines(&skills).contains("- pdf: Fill PDF forms\n"));

        let loaded = load(&skills[0], None).unwrap();
        assert!(loaded.contains("Do the thing."), "{loaded}");
        assert!(loaded.contains("scripts/fill.py"), "{loaded}");
        assert_eq!(
            load(&skills[0], Some("scripts/fill.py")).unwrap(),
            "print('hi')"
        );
        assert!(load(&skills[0], Some("../notes/SKILL.md")).is_err());
    }

    #[test]
    fn a_namespaced_skill_loads_by_full_or_unique_bare_name_and_expands_its_paths() {
        let plugin = tempfile::tempdir().unwrap();
        let folder = plugin.path().join("skills");
        write_skill(&folder, "lint", "name: lint\ndescription: Lint it");
        std::fs::write(
            folder.join("lint/SKILL.md"),
            "---\nname: lint\ndescription: Lint it\nmodel: opus\n---\nRun ${CLAUDE_PLUGIN_ROOT}/bin and read ${CLAUDE_SKILL_DIR}/scripts.\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("lint/scripts/fill.py"),
            "root=${CLAUDE_PLUGIN_ROOT}",
        )
        .unwrap();
        let (skills, problems) = discover(&[(folder.clone(), "plugin:tools".into())]);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].full_name(), "tools:lint");
        assert_eq!(skills[0].root.as_deref(), Some(plugin.path()));
        assert!(index_lines(&skills).starts_with("- tools:lint: Lint it"));
        assert!(
            problems.iter().any(|p| p.contains("field(s) model")),
            "{problems:?}"
        );
        assert_eq!(find(&skills, "tools:lint").unwrap().name, "lint");
        assert_eq!(find(&skills, "lint").unwrap().name, "lint");
        assert!(find(&skills, "tools:other").is_err());
        let body = load(&skills[0], None).unwrap();
        let root = plugin.path().display().to_string();
        assert!(body.contains(&format!("Run {root}/bin")), "{body}");
        assert!(
            body.contains(&format!("{}/scripts", skills[0].dir.display())),
            "{body}"
        );
        let resource = load(&skills[0], Some("scripts/fill.py")).unwrap();
        assert_eq!(resource, format!("root={root}"));
    }

    #[test]
    fn a_pack_source_is_namespaced_by_skills_prefix_or_the_manifest_name() {
        let pack = tempfile::tempdir().unwrap();
        let folder = pack.path().join("skills");
        write_skill(&folder, "plan", "name: plan\ndescription: Plan it");
        let named = SkillSource::pack(folder.clone(), "mine", pack.path(), Some("custom"));
        let (found, _) = discover_sources(&[named], &[], &[]);
        assert_eq!(found[0].full_name(), "custom:plan");
        assert_eq!(found[0].origin, "pack:mine");
        // Without a prefix the manifest's name is used, and without either the bare name.
        let bare = SkillSource::pack(folder.clone(), "mine", pack.path(), None);
        assert_eq!(bare.prefix, None);
        std::fs::create_dir_all(pack.path().join(".claude-plugin")).unwrap();
        std::fs::write(
            pack.path().join(".claude-plugin/plugin.json"),
            r#"{"name": "doctrine"}"#,
        )
        .unwrap();
        let manifest = SkillSource::pack(folder, "mine", pack.path(), Some(" "));
        let (found, _) = discover_sources(&[manifest], &[], &[]);
        assert_eq!(found[0].full_name(), "doctrine:plan");
    }

    #[test]
    fn a_colon_in_an_unnamespaced_name_is_refused_and_a_shadowed_plugin_skill_reported() {
        let user = tempfile::tempdir().unwrap();
        write_skill(
            user.path(),
            "x",
            "name: a:b
description: Nope",
        );
        let (skills, problems) = discover(&[(user.path().to_path_buf(), "user".into())]);
        assert!(skills.is_empty());
        assert!(problems.iter().any(|p| p.contains("colon")), "{problems:?}");

        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        write_skill(
            one.path(),
            "lint",
            "name: lint
description: First",
        );
        write_skill(
            two.path(),
            "lint",
            "name: lint
description: Second",
        );
        let (skills, problems) = discover(&[
            (one.path().to_path_buf(), "plugin:tools".into()),
            (two.path().to_path_buf(), "plugin:tools".into()),
        ]);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].description, "First");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("tools:lint is shadowed by")),
            "{problems:?}"
        );
    }

    fn skill_text(root: &Path, dir: &str, text: &str) -> Skill {
        let folder = root.join(dir);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), text).unwrap();
        let (mut skills, problems) = discover(&[(root.to_path_buf(), "user".into())]);
        assert!(problems.iter().all(|p| !p.contains("no description")));
        skills.retain(|skill| skill.dir == folder);
        skills.remove(0)
    }

    #[test]
    fn a_block_scalar_description_and_a_list_field_are_read_like_claude_code_reads_them() {
        let root = tempfile::tempdir().unwrap();
        let folded = skill_text(
            root.path(),
            "folded",
            "---\nname: folded\ndescription: >-\n  Use when a form needs filling,\n  or a PDF needs reading.\nwhen_to_use: |\n  A PDF is open.\nallowed-tools:\n  - Read\n  - Bash(git:*)\n---\n\nBody.\n",
        );
        assert_eq!(
            folded.description,
            "Use when a form needs filling, or a PDF needs reading."
        );
        assert_eq!(folded.hint.as_deref(), Some("A PDF is open."));
        assert_eq!(
            load(&folded, None).unwrap().trim_end(),
            "# Skill: folded\n\nBody."
        );
        let quoted = skill_text(
            root.path(),
            "quoted",
            "---\r\ndescription: \"Say \\\"hi\\\" politely\"\r\n---\r\nBody.\r\n",
        );
        assert_eq!(quoted.description, "Say \"hi\" politely");
    }

    #[test]
    fn front_matter_that_is_not_the_yaml_subset_still_yields_the_skill() {
        let root = tempfile::tempdir().unwrap();
        // An unclosed inline list is not valid for the strict reader; the flat reader keeps the
        // skill and its description.
        let odd = skill_text(
            root.path(),
            "odd",
            "---\nname: odd\ndescription: [Draft] Do the thing\nallowed-tools: [Read\n---\nBody.\n",
        );
        assert_eq!(odd.name, "odd");
        assert_eq!(odd.description, "[Draft] Do the thing");
    }

    #[test]
    fn a_shadowed_skill_names_the_origin_that_won() {
        let user = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        write_skill(user.path(), "pdf", "name: pdf\ndescription: Mine");
        write_skill(project.path(), "pdf", "name: pdf\ndescription: Theirs");
        let (skills, problems) = discover(&[
            (user.path().to_path_buf(), "user".into()),
            (project.path().to_path_buf(), "project".into()),
        ]);
        assert_eq!(skills.len(), 1);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("pdf is shadowed by"), "{problems:?}");
        assert!(problems[0].contains("(user)"), "{problems:?}");
    }

    #[test]
    fn nested_resources_are_listed_with_a_cap_and_a_binary_file_says_why_it_is_not_loaded() {
        let root = tempfile::tempdir().unwrap();
        let skill = skill_text(root.path(), "deep", "---\ndescription: Deep\n---\nBody.\n");
        let nested = skill.dir.join("ooxml/scripts/validation");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("check.py"), "pass").unwrap();
        std::fs::create_dir_all(skill.dir.join(".git")).unwrap();
        std::fs::write(skill.dir.join(".git/config"), "x").unwrap();
        std::fs::write(skill.dir.join("logo.png"), [0x89, b'P', 0xff, 0xfe]).unwrap();
        let text = load(&skill, None).unwrap();
        assert!(text.contains("ooxml/scripts/validation/check.py"), "{text}");
        assert!(!text.contains(".git"), "{text}");
        assert_eq!(
            load(&skill, Some("ooxml/scripts/validation/check.py")).unwrap(),
            "pass"
        );
        let error = load(&skill, Some("logo.png")).unwrap_err();
        assert!(error.contains("not a text file"), "{error}");
        assert!(error.contains("logo.png"), "{error}");

        for index in 0..70 {
            std::fs::write(skill.dir.join(format!("ref-{index:02}.md")), "r").unwrap();
        }
        let listed = resources(&skill.dir);
        assert_eq!(listed.len(), RESOURCES_LISTED + 1, "{listed:?}");
        assert!(listed.last().unwrap().starts_with("... and "), "{listed:?}");
    }

    #[test]
    fn a_description_that_starts_with_a_bracket_is_text_not_a_list() {
        let root = tempfile::tempdir().unwrap();
        let wip = skill_text(
            root.path(),
            "wip",
            "---\nname: wip\ndescription: [WIP] foo [bar]\nallowed-tools:\n  - Read\n---\nBody.\n",
        );
        assert_eq!(wip.description, "[WIP] foo [bar]");
    }

    #[test]
    fn the_same_folder_reached_twice_is_not_a_shadowed_skill() {
        let root = tempfile::tempdir().unwrap();
        write_skill(root.path(), "pdf", "name: pdf\ndescription: Mine");
        let (skills, problems) = discover(&[
            (root.path().to_path_buf(), "user".into()),
            (root.path().to_path_buf(), "project".into()),
        ]);
        assert_eq!(skills.len(), 1);
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn a_huge_resource_tree_stops_being_walked_and_says_or_more() {
        let root = tempfile::tempdir().unwrap();
        let skill = skill_text(root.path(), "big", "---\ndescription: Big\n---\nBody.\n");
        for index in 0..(RESOURCES_SCANNED + 40) {
            std::fs::write(skill.dir.join(format!("r-{index:04}.md")), "r").unwrap();
        }
        let listed = resources(&skill.dir);
        assert_eq!(listed.len(), RESOURCES_LISTED + 1, "{listed:?}");
        let last = listed.last().unwrap();
        assert!(
            last.starts_with("... and ") && last.ends_with(" or more"),
            "{last}"
        );
    }

    /// A link (a junction on Windows) at `link` to the folder `target`; false if the machine
    /// will not make one.
    fn link_folder(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            let link: PathBuf = link.components().collect();
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(target)
                .output()
                .is_ok_and(|output| output.status.success())
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    fn tool(tool: &str, specifier: Option<&str>) -> AllowedTool {
        AllowedTool {
            tool: tool.into(),
            specifier: specifier.map(str::to_string),
        }
    }

    #[test]
    fn allowed_tools_split_like_claude_code_with_parentheses_kept_whole() {
        assert_eq!(
            parse_allowed_tools("Read, Grep, Bash(git diff:*)"),
            [
                tool("Read", None),
                tool("Grep", None),
                tool("Bash", Some("git diff:*"))
            ]
        );
        // With no comma outside parentheses, spaces separate; spaces inside stay.
        assert_eq!(
            parse_allowed_tools("Bash(git add *) Bash(git commit *)  Read"),
            [
                tool("Bash", Some("git add *")),
                tool("Bash", Some("git commit *")),
                tool("Read", None)
            ]
        );
        assert_eq!(
            parse_allowed_tools("Bash(a, b), Read"),
            [tool("Bash", Some("a, b")), tool("Read", None)]
        );
        // An empty or match-everything specifier is the whole tool.
        assert_eq!(
            parse_allowed_tools("Bash(), Bash(*), mcp__x_y__*"),
            [
                tool("Bash", None),
                tool("Bash", None),
                tool("mcp__x_y__*", None)
            ]
        );
        assert!(parse_allowed_tools("  ,  ").is_empty());
    }

    #[test]
    fn invocation_fields_are_read_and_a_user_only_skill_leaves_the_index() {
        let root = tempfile::tempdir().unwrap();
        let manual = skill_text(
            root.path(),
            "deploy",
            "---\ndescription: Deploy\ndisable-model-invocation: true\nargument-hint: \"[env]\"\nallowed-tools:\n  - Read\n  - Bash(git status)\n---\nDeploy $0.\n",
        );
        assert!(!manual.model_invocable);
        assert!(manual.user_invocable);
        assert_eq!(manual.argument_hint.as_deref(), Some("[env]"));
        assert_eq!(
            manual.allowed_tools,
            Some(vec![tool("Read", None), tool("Bash", Some("git status"))])
        );
        let background = skill_text(
            root.path(),
            "style",
            "---\ndescription: House style\nuser-invocable: false\nallowed-tools: \"\"\n---\nBe brief.\n",
        );
        assert!(background.model_invocable);
        assert!(!background.user_invocable);
        assert_eq!(background.allowed_tools, None);
        let index = index_lines(&[manual.clone(), background.clone()]);
        assert!(!index.contains("deploy"), "{index}");
        assert!(index.contains("- style: House style"), "{index}");
        // Eager (lazy loading off): a user-only skill's text stays out of the prompt as well.
        let eager: Vec<Skill> = [manual, background]
            .into_iter()
            .map(|mut skill| {
                skill.eager = true;
                skill
            })
            .collect();
        let always = eager_instructions(&eager).unwrap();
        assert!(always.contains("Be brief."), "{always}");
        assert!(!always.contains("Deploy $0"), "{always}");
        assert!(index_lines(&eager).is_empty());

        // A flag that is neither true nor false keeps its default and is reported.
        let folder = root.path().join("odd");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            "---\ndescription: Odd\nuser-invocable: maybe\n---\nBody.\n",
        )
        .unwrap();
        let (found, problems) = discover(&[(root.path().to_path_buf(), "user".into())]);
        let odd = found.iter().find(|skill| skill.name == "odd").unwrap();
        assert!(odd.user_invocable);
        assert!(
            problems
                .iter()
                .any(|p| p.contains("user-invocable is \"maybe\"")),
            "{problems:?}"
        );
        assert!(
            problems.iter().all(|p| !p.contains("not supported")),
            "{problems:?}"
        );
    }

    #[test]
    fn arguments_are_substituted_like_claude_code() {
        let text = "Migrate $0 from $1 to $2. All: $ARGUMENTS. First: $ARGUMENTS[0]. Missing: $5. Cost: $ $x";
        assert_eq!(
            substitute_arguments(text, r#" "Search Bar" JavaScript TypeScript "#),
            "Migrate Search Bar from JavaScript to TypeScript. All: \"Search Bar\" JavaScript TypeScript. First: Search Bar. Missing: $5. Cost: $ $x"
        );
        // No placeholder took them: they are appended.
        assert_eq!(
            substitute_arguments("Fix the bug.", "login fails"),
            "Fix the bug.\n\nARGUMENTS: login fails"
        );
        // No arguments: `$ARGUMENTS` is empty, indexed ones stay, nothing is appended.
        assert_eq!(
            substitute_arguments("[$ARGUMENTS] $0 $ARGUMENTS[1]", ""),
            "[] $0 $ARGUMENTS[1]"
        );
        // `$10` is the eleventh argument, not `$1` and a zero.
        assert_eq!(substitute_arguments("$10", "a b"), "$10\n\nARGUMENTS: a b");
    }

    #[test]
    fn a_linked_folder_inside_a_skill_is_not_read() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "private").unwrap();
        let skill = skill_text(root.path(), "linky", "---\ndescription: Link\n---\nBody.\n");
        if !link_folder(outside.path(), &skill.dir.join("out")) {
            return;
        }
        let error = load(&skill, Some("out/secret.txt")).unwrap_err();
        assert!(error.contains("not read"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_in_a_skill_is_not_read() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("id_rsa"), "private").unwrap();
        let skill = skill_text(root.path(), "linky", "---\ndescription: Link\n---\nBody.\n");
        std::os::unix::fs::symlink(outside.path().join("id_rsa"), skill.dir.join("link")).unwrap();
        let error = load(&skill, Some("link")).unwrap_err();
        assert!(error.contains("not read"), "{error}");
        assert!(!error.contains("private"), "{error}");
        // A SKILL.md that is a link is refused as well.
        std::fs::remove_file(skill.dir.join("SKILL.md")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("id_rsa"), skill.dir.join("SKILL.md"))
            .unwrap();
        assert!(load(&skill, None).is_err());
    }

    #[test]
    fn a_flag_reads_true_and_false_and_reports_anything_else() {
        let fields = |value: &str| {
            std::collections::BTreeMap::from([("flag".to_string(), value.to_string())])
        };
        let file = Path::new("SKILL.md");
        assert_eq!(
            read_flag(&fields("TRUE"), "flag", false, file),
            (true, None)
        );
        assert_eq!(
            read_flag(&fields(" false "), "flag", true, file),
            (false, None)
        );
        assert_eq!(read_flag(&fields(""), "flag", true, file), (true, None));
        assert_eq!(read_flag(&fields("x"), "other", true, file), (true, None));
        let (value, problem) = read_flag(&fields("maybe"), "flag", true, file);
        assert!(value);
        assert_eq!(
            problem.as_deref(),
            Some("SKILL.md: flag is \"maybe\", not true or false; true is used")
        );
    }
}
