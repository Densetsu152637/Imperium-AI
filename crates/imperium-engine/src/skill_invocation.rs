//! Skills invoked by name, and the tool limits a skill's `allowed-tools` brings.
//!
//! **Invocation.** The model loads a skill with `load_skill`; the user invokes one by typing
//! `/<skill> [arguments]` (or `/<plugin>:<skill>`) as a message that starts a turn. The message
//! becomes the skill's instructions with the arguments filled in
//! ([`skills::substitute_arguments`]). Only a message the user typed is read this way (a
//! `session.send` a client marks `typed`); text an agent or the daemon wrote, such as the brief
//! of a session an agent starts, reaches the model as written. `disable-model-invocation: true` keeps a skill out of the
//! model's index and refuses its `load_skill`, though the user may still invoke it;
//! `user-invocable: false` hides it from `/`, though the model may still load it. A slash command
//! built into Imperium's clients ([`BUILTIN_SLASH_COMMANDS`]) keeps its name: a skill with that
//! bare name is reached only as `/<plugin>:<skill>`.
//!
//! **MCP prompts.** A connected MCP server's prompts are slash commands too, as in Claude Code:
//! `/mcp__<server>__<prompt> [arguments]`. The words after the name fill the prompt's declared
//! arguments in order (quotes group words); a missing required argument, or more words than the
//! prompt declares, is refused with its usage before anything is sent. The server's `prompts/get`
//! reply becomes the user's turn, framed as untrusted server content (see
//! [`invoked_prompt`]), and never runs a tool by itself. As for a skill, only a message the user
//! typed invokes a prompt: from any other, `prompts/get` is never called. A built-in command and
//! a skill the user may invoke keep their names over a prompt of the same one.
//!
//! **Tool limits.** Claude Code is the reference for when a skill's `allowed-tools` applies:
//! from the moment the skill is invoked (by the user or the model) until the end of that turn.
//! Claude Code uses the list to pre-approve tools; Imperium uses it only to narrow them, because
//! a skill's own file never grants a permission: while the skill is active a tool it does not
//! list is refused, a tool it lists is still judged by the agent's permission profile, the
//! rules, the safety floor and approval like any other call, and when the turn ends every tool
//! is available again. Several skills active in one turn each narrow the list (a call must be
//! allowed by every one of them), so loading another skill never widens it. The limit belongs
//! to the agent that loaded the skill; a subagent it starts has its own tools. `load_skill`
//! itself is never refused, since it only reads instructions and can only narrow further.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use imperium_api::{PermissionRule, PromptInfo, RuleAction, ToolProvider, truncate_chars};
use imperium_extensions::agents::claude_tool_names;
use imperium_extensions::skills::{self, AllowedTool, Skill};
use imperium_policy::permissions::{self, COMMAND_TOOL, Target};
use imperium_protocol::session::{ExtensionKind, ROOT_AGENT, SessionEvent};

use crate::session::{Shared, lock};

/// Slash commands Imperium's clients (`imperium chat` and the desktop composer) run themselves.
/// They keep precedence over a skill of the same bare name, which is then invoked only as
/// `/<plugin>:<skill>`, and such a skill is not offered for `/` completion.
pub const BUILTIN_SLASH_COMMANDS: &[&str] = &[
    "agents",
    "ask",
    "branch",
    "code-review",
    "compact",
    "compare",
    "context",
    "diff",
    "dismiss",
    "download",
    "effort",
    "exit",
    "files",
    "init",
    "keep",
    "mode",
    "model",
    "never",
    "pick",
    "queue",
    "resume-agent",
    "retire",
    "rewind",
    "security-review",
    "steer",
];

/// What a skill's limits never refuse: reading another skill's instructions, which can only
/// narrow the limits further.
const ALWAYS_ALLOWED: &[&str] = &["load_skill"];

/// The built-in tools whose calls name a command or a path, so an entry with a specifier
/// (`Bash(git diff *)`, `Read(./src/**)`) is checked against the call when it runs.
const TARGETED: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "glob",
    "grep",
    COMMAND_TOOL,
    "command_output",
    "command_stop",
];

/// Tools that act on a command already started: a `Bash(...)` entry allows them whatever its
/// pattern, since the command they reach passed the pattern when it started.
const STARTED_COMMAND_TOOLS: &[&str] = &["command_output", "command_stop"];

/// Claude Code tool names beside those agent files map
/// ([`claude_tool_names`](imperium_extensions::agents::claude_tool_names)).
fn more_claude_names(name: &str) -> &'static [&'static str] {
    match name {
        "TodoWrite" => &["update_plan"],
        "AskUserQuestion" => &["ask_user"],
        "Skill" => &["load_skill"],
        _ => &[],
    }
}

/// One skill's `allowed-tools`, resolved to Imperium's tool names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Limit {
    skill: String,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// As the skill wrote it, for the refusal.
    written: String,
    /// Imperium's names for a Claude Code tool name; empty when the entry is Imperium's own
    /// name or a pattern of names (`mcp__docs_*`), matched as written.
    mapped: Vec<&'static str>,
    tool: String,
    specifier: Option<String>,
}

impl Entry {
    fn new(allowed: &AllowedTool) -> Entry {
        let mapped: Vec<&'static str> = claude_tool_names(&allowed.tool)
            .iter()
            .chain(more_claude_names(&allowed.tool))
            .copied()
            .collect();
        Entry {
            written: match &allowed.specifier {
                Some(specifier) => format!("{}({specifier})", allowed.tool),
                None => allowed.tool.clone(),
            },
            mapped,
            tool: allowed.tool.clone(),
            specifier: allowed.specifier.clone(),
        }
    }

    fn names(&self, tool: &str) -> bool {
        if self.mapped.is_empty() {
            self.tool == tool
                || (self.tool.contains('*') && imperium_api::glob::exact(&self.tool, tool, false))
        } else {
            self.mapped.contains(&tool)
        }
    }

    /// Whether this entry's specifier allows a call of `tool` on `target`.
    fn allows(&self, tool: &str, target: &Target) -> bool {
        let Some(specifier) = &self.specifier else {
            return true;
        };
        if STARTED_COMMAND_TOOLS.contains(&tool) {
            return true;
        }
        match target {
            Target::Command(line) => command_matches(specifier, line),
            Target::Path { .. } => {
                let rule = PermissionRule {
                    tool: tool.to_string(),
                    pattern: specifier.clone(),
                    action: RuleAction::Allow,
                };
                permissions::evaluate(std::slice::from_ref(&rule), &[], tool, target)
                    == Some(RuleAction::Allow)
            }
            // Nothing in the call to check a pattern against: not allowed by a pattern.
            Target::Other => false,
        }
    }
}

/// Whether every command of `line` matches a skill's command pattern, as Claude Code matches
/// `Bash(...)`: `*` stands for any text, a pattern ending in ` *` also matches its prefix alone,
/// and the older `git diff:*` is `git diff *`. The line is split and judged as the permission
/// rules split and judge it ([`permissions::split_command`], [`permissions::risky`]): each
/// command of a compound line (`;`, `&&`, `||`, `|`, `&`) must match, and a line with command
/// substitution or output redirection into a file matches nothing; only a redirect that merges
/// or discards output and stands as a whole token (`2>&1`, `>/dev/null`, `>nul`) is ignored, so
/// `>nul.txt` still counts as writing a file. This only narrows: the call is still judged by
/// the permission rules afterwards.
fn command_matches(specifier: &str, line: &str) -> bool {
    let normal = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let pattern = match specifier.strip_suffix(":*") {
        Some(prefix) => format!("{} *", normal(prefix)),
        None => normal(specifier),
    };
    if permissions::risky(line) {
        return false;
    }
    let commands: Vec<String> = permissions::split_command(line)
        .iter()
        .map(String::as_str)
        .map(normal)
        .collect();
    !commands.is_empty()
        && commands.iter().all(|command| {
            wildcard(&pattern, command)
                || pattern
                    .strip_suffix(" *")
                    .is_some_and(|prefix| prefix == command)
        })
}

/// `*` in `pattern` matches any run of characters (`/` and spaces too); everything else matches
/// itself.
fn wildcard(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    // The last `*` seen, and where in `text` its match currently ends.
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, t));
            p += 1;
        } else if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if let Some((at, end)) = star {
            p = at + 1;
            t = end + 1;
            star = Some((at, end + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

impl Limit {
    /// The limit `skill` brings while it is active; `None` when it lists no tools.
    pub(crate) fn of(skill: &Skill) -> Option<Limit> {
        let allowed = skill.allowed_tools.as_ref()?;
        Some(Limit {
            skill: skill.full_name(),
            entries: allowed.iter().map(Entry::new).collect(),
        })
    }

    /// Whether some entry may allow a call of `tool` (an entry with a specifier counts only for
    /// a tool whose calls it can be checked against when they run).
    fn allows_name(&self, tool: &str) -> bool {
        self.entries.iter().any(|entry| {
            entry.names(tool) && (entry.specifier.is_none() || TARGETED.contains(&tool))
        })
    }

    fn allows_call(&self, tool: &str, target: &Target) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.names(tool) && entry.allows(tool, target))
    }

    fn refusal(&self, tool: &str) -> String {
        let listed: Vec<&str> = self.entries.iter().map(|e| e.written.as_str()).collect();
        format!(
            "error: {tool} is not allowed while the skill {} is active (its allowed-tools: {}); \
             it was not run. Every tool is available again when this turn ends.",
            self.skill,
            listed.join(", ")
        )
    }
}

/// The tool limits of the skills active in each agent's current turn, and the limit a
/// `/<skill>` message brings to the root agent's turn for it.
#[derive(Debug, Default)]
pub(crate) struct SkillLimits {
    active: Mutex<HashMap<String, Vec<Limit>>>,
    /// The limit of a `/<skill>` message, with the id of the message: it applies when the root
    /// agent's turn for that message begins, and is dropped by any other turn.
    staged: Mutex<Option<(Option<String>, Limit)>>,
}

impl SkillLimits {
    /// A turn of `agent` begins (answering `message`, for the root agent): the limits of an
    /// earlier turn are gone, and a `/<skill>` message's limit applies.
    pub(crate) fn begin_turn(&self, agent: &str, message: Option<&str>) {
        let staged = if agent == ROOT_AGENT {
            lock(&self.staged).take()
        } else {
            None
        };
        let mut active = lock(&self.active);
        match staged.filter(|(id, _)| id.as_deref() == message) {
            Some((_, limit)) => {
                active.insert(agent.to_string(), vec![limit]);
            }
            None => {
                active.remove(agent);
            }
        }
    }

    /// The turn of `agent` ended: every tool is available again.
    /// Whether a skill limits `agent`'s tools now.
    pub(crate) fn is_limited(&self, agent: &str) -> bool {
        lock(&self.active)
            .get(agent)
            .is_some_and(|limits| !limits.is_empty())
    }

    pub(crate) fn end_turn(&self, agent: &str) {
        lock(&self.active).remove(agent);
    }

    /// `agent` invoked a skill with this limit: it applies until the turn ends.
    pub(crate) fn activate(&self, agent: &str, limit: Limit) {
        let mut active = lock(&self.active);
        let limits = active.entry(agent.to_string()).or_default();
        if !limits.contains(&limit) {
            limits.push(limit);
        }
    }

    /// A `/<skill>` message (`message` is its id) brings this limit to its turn.
    pub(crate) fn stage(&self, message: Option<String>, limit: Limit) {
        *lock(&self.staged) = Some((message, limit));
    }

    /// Why `agent` may not call `tool` at all while its skills are active; `None` when some
    /// call of it may be allowed (a specifier is checked by [`call_refusal`](Self::call_refusal)
    /// when the call runs).
    pub(crate) fn refusal(&self, agent: &str, tool: &str) -> Option<String> {
        if ALWAYS_ALLOWED.contains(&tool) {
            return None;
        }
        let active = lock(&self.active);
        active
            .get(agent)?
            .iter()
            .find(|limit| !limit.allows_name(tool))
            .map(|limit| limit.refusal(tool))
    }

    /// Why `agent` may not make this call of a built-in tool (on `target`) while its skills are
    /// active.
    pub(crate) fn call_refusal(&self, agent: &str, tool: &str, target: &Target) -> Option<String> {
        if ALWAYS_ALLOWED.contains(&tool) {
            return None;
        }
        let active = lock(&self.active);
        active
            .get(agent)?
            .iter()
            .find(|limit| !limit.allows_call(tool, target))
            .map(|limit| limit.refusal(tool))
    }
}

/// An agent's turn, for its skills' limits: they start clean (with a `/<skill>` message's limit
/// for the root agent's turn answering it) and are gone when it is dropped, however the turn
/// ends.
pub(crate) struct SkillTurn {
    shared: Arc<Shared>,
    agent: String,
}

impl SkillTurn {
    pub(crate) fn begin(shared: &Arc<Shared>, agent: &str) -> SkillTurn {
        let message = if agent == ROOT_AGENT {
            shared.controls.turn_message()
        } else {
            None
        };
        shared.skill_limits.begin_turn(agent, message.as_deref());
        SkillTurn {
            shared: Arc::clone(shared),
            agent: agent.to_string(),
        }
    }
}

impl Drop for SkillTurn {
    fn drop(&mut self) {
        self.shared.skill_limits.end_turn(&self.agent);
    }
}

/// Loads a plugin skill via its registered workflow pack when it belongs to one.
pub(crate) fn load(
    context: Option<&imperium_workflow::ContextIndex>,
    role: &str,
    skill: &Skill,
    file: Option<&str>,
) -> Result<String, String> {
    if let Some(index) = context
        && let Some(reference) = index.pack_skill(&skill.full_name(), &skill.dir)
    {
        let reference = match file {
            Some(file) => format!("{reference}/{file}"),
            None => reference,
        };
        return index
            .load_as(role, &reference)
            .map_err(|error| error.to_string());
    }
    skills::load(skill, file)
}

/// A message that invokes a skill (`/<skill> [arguments]`).
#[derive(Debug)]
pub(crate) struct Invoked {
    /// What the model reads as the user's message.
    pub(crate) prompt: String,
    skill: String,
    limit: Option<Limit>,
}

/// What `text` invokes: `None` when it is not `/<name>` for a skill the user may invoke (it is
/// then sent as written, or a command file expands it); `Err` when it names a skill but cannot
/// invoke it (an ambiguous bare name, an unreadable file).
pub(crate) fn invoked(
    all: &[Skill],
    text: &str,
    load: impl FnOnce(&Skill) -> Result<String, String>,
) -> Option<Result<Invoked, String>> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, arguments) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, ""), |(name, arguments)| (name, arguments.trim()));
    if name.is_empty() || (!name.contains(':') && BUILTIN_SLASH_COMMANDS.contains(&name)) {
        return None;
    }
    let skill = match skills::find(all, name) {
        Ok(skill) => skill,
        // Several skills have this bare name: say which to use.
        Err(error) if all.iter().any(|skill| skill.name == name) => {
            return Some(Err(format!("/{name}: {error}")));
        }
        Err(_) => return None,
    };
    if !skill.user_invocable {
        return None;
    }
    let full = skill.full_name();
    Some(
        load(skill)
            .map(|instructions| {
                let line = format!("/{full} {arguments}");
                Invoked {
                    prompt: format!(
                        "{}\n\nThe user invoked the skill {full}. Follow its instructions.\n\n{}",
                        line.trim_end(),
                        skills::substitute_arguments(&instructions, arguments)
                    ),
                    skill: full.clone(),
                    limit: Limit::of(skill),
                }
            })
            .map_err(|error| format!("/{full}: {error}")),
    )
}

/// A `load_skill` call of `agent` naming `skill` (`key` is the agent and the skill's full name,
/// as `loaded_skills` holds them). A skill only the user may invoke is refused unless the user
/// already invoked it in this conversation; otherwise its limit applies until the turn ends (an
/// eager skill, always in the prompt, was never invoked and limits nothing).
pub(crate) fn model_loads(
    shared: &Shared,
    agent: &str,
    skill: &Skill,
    key: &(String, String),
) -> Result<(), String> {
    if !skill.model_invocable && !lock(&shared.loaded_skills).contains(key) {
        let name = skill.full_name();
        return Err(format!(
            "the skill {name} is invoked only by the user (as /{name}); it was not loaded"
        ));
    }
    if !skill.eager
        && let Some(limit) = Limit::of(skill)
    {
        shared.skill_limits.activate(agent, limit);
    }
    Ok(())
}

/// The skills the user may invoke as `/<skill>` among `all`, for completion: not those hidden
/// with `user-invocable: false`, nor one whose bare name a built-in command takes (unless it is
/// namespaced, `/<plugin>:<skill>`).
pub(crate) fn slash_skills(all: &[Skill]) -> Vec<Skill> {
    all.iter()
        .filter(|skill| skill.user_invocable)
        .filter(|skill| {
            skill.prefix.is_some() || !BUILTIN_SLASH_COMMANDS.contains(&skill.name.as_str())
        })
        .cloned()
        .collect()
}

/// Most characters of one argument of an MCP prompt.
const MAX_PROMPT_ARGUMENT_CHARS: usize = 10_000;

/// The MCP prompts the user may invoke as slash commands, for completion: not one whose name a
/// built-in command or a skill the user may invoke already has (those keep it), and only the
/// first of several with one name ([`invoked_prompt`] runs that one).
pub(crate) fn slash_prompts(tools: &[Arc<dyn ToolProvider>], all: &[Skill]) -> Vec<PromptInfo> {
    let mut seen = std::collections::HashSet::new();
    tools
        .iter()
        .flat_map(|provider| provider.prompts())
        .filter(|prompt| !name_taken(all, &prompt.command))
        .filter(|prompt| seen.insert(prompt.command.clone()))
        .collect()
}

/// Whether a built-in command or a skill the user may invoke has `name`. A skill hidden from
/// `/` (`user-invocable: false`) does not take the name: [`invoked`] passes over it, so the
/// prompt is what `/<name>` runs.
fn name_taken(all: &[Skill], name: &str) -> bool {
    BUILTIN_SLASH_COMMANDS.contains(&name)
        || all
            .iter()
            .any(|skill| skill.user_invocable && (skill.name == name || skill.full_name() == name))
}

/// What the words after `/<prompt>` give the prompt's declared arguments, in order. A required
/// argument with no word, more words than arguments, and an argument over the size limit are
/// refused with the prompt's usage.
pub(crate) fn prompt_arguments(
    prompt: &PromptInfo,
    arguments: &str,
) -> Result<Vec<(String, String)>, String> {
    let words = skills::split_arguments(arguments);
    let usage = {
        let declared: Vec<String> = prompt
            .arguments
            .iter()
            .map(|argument| {
                if argument.required {
                    format!("<{}>", argument.name)
                } else {
                    format!("[{}]", argument.name)
                }
            })
            .collect();
        format!("/{} {}", prompt.command, declared.join(" "))
            .trim_end()
            .to_string()
    };
    if words.len() > prompt.arguments.len() {
        return Err(format!(
            "/{} takes {} argument(s) but got {}; usage: {usage}",
            prompt.command,
            prompt.arguments.len(),
            words.len()
        ));
    }
    if let Some(missing) = prompt
        .arguments
        .iter()
        .skip(words.len())
        .find(|a| a.required)
    {
        return Err(format!(
            "/{} needs the argument `{}`; usage: {usage}",
            prompt.command, missing.name
        ));
    }
    if words
        .iter()
        .any(|word| word.chars().count() > MAX_PROMPT_ARGUMENT_CHARS)
    {
        return Err(format!(
            "/{}: an argument is over {MAX_PROMPT_ARGUMENT_CHARS} characters",
            prompt.command
        ));
    }
    Ok(prompt
        .arguments
        .iter()
        .zip(words)
        .map(|(argument, word)| (argument.name.clone(), word))
        .collect())
}

/// What `text` invokes among the MCP prompts: `None` when it is not `/mcp__<server>__<prompt>`
/// for a listed prompt (it is then sent as written), a skill or built-in command of that name
/// comes first, and `Err` when the arguments are wrong or the server refuses. The turn is the
/// line the user typed, then the server's messages framed as untrusted content: the server's
/// text describes the task, but cannot approve a tool, widen a permission or speak as the user,
/// and it is size-limited. Nothing in it runs.
pub(crate) async fn invoked_prompt(
    tools: &[Arc<dyn ToolProvider>],
    all: &[Skill],
    text: &str,
) -> Option<Result<String, String>> {
    let rest = text.trim_start().strip_prefix('/')?;
    let (name, arguments) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, ""), |(name, arguments)| (name, arguments.trim()));
    if !name.starts_with("mcp__") || name_taken(all, name) {
        return None;
    }
    let (provider, prompt) = tools.iter().find_map(|provider| {
        let prompt = provider
            .prompts()
            .into_iter()
            .find(|prompt| prompt.command == name)?;
        Some((provider, prompt))
    })?;
    let given = match prompt_arguments(&prompt, arguments) {
        Ok(given) => given,
        Err(error) => return Some(Err(error)),
    };
    Some(
        provider
            .get_prompt(name, given)
            .await
            .map(|framed| format!("{}\n\n{framed}", format!("/{name} {arguments}").trim_end()))
            // The server's error text is its own: cut it so it cannot flood the notice.
            .map_err(|error| {
                format!(
                    "/{name}: {}",
                    truncate_chars(&error, MAX_PROMPT_ERROR_CHARS)
                )
            }),
    )
}

/// Most characters of an MCP server's error shown in the notice of a prompt it refused.
const MAX_PROMPT_ERROR_CHARS: usize = 500;

impl Shared {
    /// The user's `/<skill>` message is about to start the root agent's turn: its instructions
    /// count as loaded in the root's conversation, and its limit applies to that turn.
    pub(crate) fn apply_invocation(&self, invoked: Invoked) {
        lock(&self.loaded_skills).insert((ROOT_AGENT.to_string(), invoked.skill.clone()));
        self.emitter.emit(
            ROOT_AGENT,
            SessionEvent::ExtensionLoaded {
                kind: ExtensionKind::Skill,
                name: invoked.skill,
                tools: Vec::new(),
            },
        );
        if let Some(limit) = invoked.limit {
            self.skill_limits.stage(self.controls.turn_message(), limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str, front: &str) -> (tempfile::TempDir, Vec<Skill>) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: A skill\n{front}---\nCheck $0 then $1.\n"),
        )
        .unwrap();
        let (found, _) = skills::discover(&[(root.path().to_path_buf(), "user".into())]);
        (root, found)
    }

    fn limit(tools: &str) -> Limit {
        let (_root, found) = skill("s", &format!("allowed-tools: {tools}\n"));
        Limit::of(&found[0]).unwrap()
    }

    fn command(line: &str) -> Target {
        Target::Command(line.into())
    }

    #[test]
    fn claude_names_map_to_imperium_tools_and_unlisted_ones_are_refused() {
        let limits = SkillLimits::default();
        limits.activate("root", limit("Read, Grep, mcp__docs_*"));
        assert_eq!(limits.refusal("root", "read_file"), None);
        assert_eq!(limits.refusal("root", "grep"), None);
        assert_eq!(limits.refusal("root", "mcp__docs_site__search"), None);
        assert_eq!(limits.refusal("root", "load_skill"), None);
        let refused = limits.refusal("root", "write_file").unwrap();
        assert!(refused.contains("while the skill s is active"), "{refused}");
        assert!(refused.contains("Read, Grep, mcp__docs_*"), "{refused}");
        // Another agent is not limited.
        assert_eq!(limits.refusal("a1", "write_file"), None);
        // The turn ends: everything is allowed again.
        limits.end_turn("root");
        assert_eq!(limits.refusal("root", "write_file"), None);
    }

    #[test]
    fn command_patterns_are_checked_when_the_command_runs() {
        let limits = SkillLimits::default();
        limits.activate("root", limit("Bash(git diff:*) Bash(git status *)"));
        assert_eq!(limits.refusal("root", COMMAND_TOOL), None);
        assert_eq!(limits.refusal("root", "command_output"), None);
        let ok = |line: &str| {
            limits
                .call_refusal("root", COMMAND_TOOL, &command(line))
                .is_none()
        };
        assert!(ok("git diff HEAD~1"));
        assert!(ok("git status --short"));
        assert!(!ok("git push"));
        assert!(ok("git diff src/lib.rs 2>&1"));
        assert!(
            ok("git status"),
            "a pattern ending in ` *` matches its prefix alone"
        );
        assert!(
            !ok("git diff && rm -rf build"),
            "every part of a compound command must match"
        );
        assert!(!ok("git diff $(rm -rf build)"));
        assert!(!ok("git diff > patch.txt"));
        // A redirect that discards output is ignored only as a whole token; one that goes on
        // into a file name writes that file.
        assert!(ok("git status >nul"));
        assert!(ok("git status 2> /dev/null"));
        assert!(!ok("git status >nul.txt"));
        assert!(!ok("git status >/dev/null/../x"));
        assert!(!ok("git status 2>&1out"));
        // A specifier on a tool whose calls carry nothing to check is not a permission.
        let web = SkillLimits::default();
        web.activate("root", limit("WebFetch(domain:example.com)"));
        assert!(web.refusal("root", "web_fetch").is_some());
    }

    #[test]
    fn path_patterns_are_checked_against_the_file_a_call_names() {
        let limits = SkillLimits::default();
        limits.activate("root", limit("Read(./src/**)"));
        assert_eq!(limits.refusal("root", "read_file"), None);
        assert!(limits.refusal("root", "write_file").is_some());
        let path = |relative: Option<&str>, absolute: &str| Target::Path {
            absolute: absolute.into(),
            relative: relative.map(str::to_string),
        };
        let ok = |target: &Target| limits.call_refusal("root", "read_file", target).is_none();
        assert!(ok(&path(Some("src/lib.rs"), "/p/src/lib.rs")));
        assert!(ok(&path(Some("src/a/b.rs"), "/p/src/a/b.rs")));
        assert!(!ok(&path(Some("docs/notes.md"), "/p/docs/notes.md")));
        // A file outside the working directory has no relative path to match.
        assert!(!ok(&path(None, "/elsewhere/src/lib.rs")));
    }

    #[test]
    fn several_active_skills_each_narrow_and_a_new_turn_starts_clean() {
        let limits = SkillLimits::default();
        limits.activate("root", limit("Read, Bash"));
        limits.activate("root", limit("Read, Grep"));
        assert_eq!(limits.refusal("root", "read_file"), None);
        assert!(limits.refusal("root", "grep").is_some());
        assert!(limits.refusal("root", COMMAND_TOOL).is_some());
        limits.begin_turn("root", Some("m1"));
        assert_eq!(limits.refusal("root", COMMAND_TOOL), None);
        // A staged limit applies to its own message's turn only.
        limits.stage(Some("m2".into()), limit("Read"));
        limits.begin_turn("root", Some("m3"));
        assert_eq!(limits.refusal("root", "grep"), None);
        limits.stage(Some("m4".into()), limit("Read"));
        limits.begin_turn("root", Some("m4"));
        assert!(limits.refusal("root", "grep").is_some());
    }

    fn prompt(arguments: &[(&str, bool)]) -> PromptInfo {
        PromptInfo {
            command: "mcp__docs__review".into(),
            server: "docs".into(),
            name: "review".into(),
            description: String::new(),
            arguments: arguments
                .iter()
                .map(|(name, required)| imperium_api::PromptArgument {
                    name: name.to_string(),
                    description: String::new(),
                    required: *required,
                })
                .collect(),
        }
    }

    #[test]
    fn prompt_words_fill_declared_arguments_in_order() {
        let review = prompt(&[("path", true), ("depth", false)]);
        assert_eq!(
            prompt_arguments(&review, "\"src/my file.rs\" deep").unwrap(),
            [
                ("path".to_string(), "src/my file.rs".to_string()),
                ("depth".to_string(), "deep".to_string())
            ]
        );
        assert_eq!(prompt_arguments(&review, "a.rs").unwrap().len(), 1);
        let missing = prompt_arguments(&review, "").unwrap_err();
        assert!(missing.contains("needs the argument `path`"), "{missing}");
        assert!(missing.contains("usage: /mcp__docs__review <path> [depth]"));
        let extra = prompt_arguments(&review, "a b c").unwrap_err();
        assert!(extra.contains("takes 2 argument(s) but got 3"), "{extra}");
        let long = "x".repeat(MAX_PROMPT_ARGUMENT_CHARS + 1);
        assert!(prompt_arguments(&review, &long).is_err());
        assert!(prompt_arguments(&prompt(&[]), "").unwrap().is_empty());
    }

    #[test]
    fn a_skill_or_built_in_keeps_its_name_over_a_prompt() {
        let (_root, found) = skill("mcp__docs__review", "");
        assert!(name_taken(&found, "mcp__docs__review"));
        assert!(!name_taken(&found, "mcp__docs__other"));
        assert!(name_taken(&[], "init"));
        // A skill hidden from `/` leaves the name to the prompt.
        let (_hidden_root, hidden) = skill("mcp__docs__review", "user-invocable: false\n");
        assert!(!name_taken(&hidden, "mcp__docs__review"));
    }

    #[test]
    fn a_slash_message_invokes_a_user_invocable_skill_with_its_arguments() {
        let (_root, found) = skill("migrate", "argument-hint: \"[from] [to]\"\n");
        let load = |skill: &Skill| skills::load(skill, None);
        let call = invoked(&found, "/migrate SearchBar \"Type Script\"", load)
            .unwrap()
            .unwrap();
        assert!(
            call.prompt
                .starts_with("/migrate SearchBar \"Type Script\"\n\n")
        );
        assert!(call.prompt.contains("Check SearchBar then Type Script."));
        assert_eq!(call.limit, None);
        assert!(invoked(&found, "/unknown x", load).is_none());
        assert!(invoked(&found, "migrate x", load).is_none());
        let (_hidden, hidden) = skill("background", "user-invocable: false\n");
        assert!(invoked(&hidden, "/background", load).is_none());
        assert!(slash_skills(&hidden).is_empty());
        // A built-in command keeps its name.
        let (_init, init) = skill("init", "");
        assert!(invoked(&init, "/init", load).is_none());
        assert!(slash_skills(&init).is_empty());
    }
}
