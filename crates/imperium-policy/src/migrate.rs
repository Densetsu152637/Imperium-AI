//! Moving saved permission rules to Claude Code's three lists, and the report of what changed.
//!
//! The older shape is `rules = [{ tool, pattern, action }]`; the newer is `allow`, `ask` and
//! `deny` lists of rule strings ([`crate::rules::Rule`]). [`convert_rules`] turns the first into
//! the second without changing what the user decided:
//!
//! - a rule that would allow **more** in the new grammar (a `*` inside a word crosses spaces; `?`
//!   is no wildcard), or that lets a command run any code (an interpreter, a shell, a wrapper, a
//!   runner, or every command), is not converted into `allow`: it is kept as a
//!   [`Review`] ("needs review, not applied") until the user accepts or narrows it;
//! - an allow rule is only ever built from the rule's own text, never from a normalised guess:
//!   anything this module cannot read with certainty is held, not allowed;
//! - a deny or ask rule that cannot be written exactly is widened to the whole tool (never
//!   dropped), and says so in [`Conversion::notes`].
//!
//! Nothing here decides a call: evaluation still uses the older engine.

use std::fmt::Write as _;

use imperium_api::{PermissionRule, RuleAction};

use crate::permissions::{glob, over_broad_command};
use crate::rules::{Canonical, Rule, RuleKind, canonical_tool};

/// Whose rules are being converted, which decides what a relative path pattern means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The user's own file: `/` is the config folder, so a relative path stays relative to the
    /// working directory.
    User,
    /// An environment's rules (`environments.json`): `/` is the environment's first folder, which
    /// is what a relative path meant.
    Environment,
}

/// An allow rule that is kept and not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// The rule as it would be written in the `allow` list.
    pub rule: String,
    /// The older rule it came from, as `allow run_command "cargo run"`.
    pub from: String,
    /// Why it is not applied.
    pub why: String,
}

/// The result of converting a list of older rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversion {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// Allow rules held back ("needs review, not applied").
    pub review: Vec<Review>,
    /// What changed meaning or shape without being held back: relative paths anchored, deny and
    /// ask rules widened.
    pub notes: Vec<String>,
}

/// One older rule being converted.
struct Source<'a> {
    rule: &'a PermissionRule,
    kind: RuleKind,
    scope: Scope,
    from: String,
}

/// The tools the older engine named, which a tool-name glob (`*_file`) can stand for.
const KNOWN_TOOLS: [&str; 10] = [
    "run_command",
    "read_file",
    "list_dir",
    "glob",
    "grep",
    "write_file",
    "edit_file",
    "web_fetch",
    "web_search",
    "spawn_agent",
];

/// What a `{ tool = "*", action = "allow" }` rule with no pattern allows, as bare tools. `Bash`
/// is left out on purpose: a rule that allows every command is held ([`convert_rules`]).
const WILDCARD_ALLOWS: [&str; 6] = [
    "Read",
    "Edit",
    "WebFetch",
    "WebSearch",
    "git_commit",
    "open_pull_request",
];

fn kind_of(action: RuleAction) -> RuleKind {
    match action {
        RuleAction::Allow => RuleKind::Allow,
        RuleAction::Ask => RuleKind::Ask,
        RuleAction::Deny => RuleKind::Deny,
    }
}

fn action_name(action: RuleAction) -> &'static str {
    match action {
        RuleAction::Allow => "allow",
        RuleAction::Ask => "ask",
        RuleAction::Deny => "deny",
    }
}

/// An older rule as the report shows it: `allow run_command "cargo test"`.
#[must_use]
pub fn describe(rule: &PermissionRule) -> String {
    let (tool, pattern) = (rule.tool.trim(), rule.pattern.trim());
    if pattern.is_empty() {
        format!("{} {tool}", action_name(rule.action))
    } else {
        format!("{} {tool} \"{pattern}\"", action_name(rule.action))
    }
}

fn patternless(pattern: &str) -> bool {
    matches!(pattern, "" | "*" | "**")
}

/// Converts older rules (in order) into the three lists. See the module comment for what is
/// held back and what is widened.
#[must_use]
pub fn convert_rules(rules: &[PermissionRule], scope: Scope) -> Conversion {
    let mut out = Conversion::default();
    for rule in rules {
        convert_one(rule, scope, &mut out);
    }
    out
}

fn convert_one(rule: &PermissionRule, scope: Scope, out: &mut Conversion) {
    let source = Source {
        rule,
        kind: kind_of(rule.action),
        scope,
        from: describe(rule),
    };
    let tool = rule.tool.trim();
    let pattern = rule.pattern.trim();
    if tool == "*" {
        return wildcard_tool(&source, pattern, out);
    }
    if tool.contains('*') {
        return tool_glob(&source, tool, pattern, out);
    }
    match canonical_tool(tool) {
        Some(Canonical::Bash) => command(&source, pattern, out),
        Some(Canonical::Read) => path_tool(&source, "Read", pattern, out),
        Some(Canonical::Edit) => path_tool(&source, "Edit", pattern, out),
        Some(Canonical::WebFetch) => web_fetch(&source, pattern, out),
        Some(Canonical::WebSearch) => with_argument(&source, "WebSearch", pattern, false, out),
        Some(Canonical::Agent) => with_argument(&source, "Agent", pattern, true, out),
        None => with_argument(&source, tool, pattern, !tool.starts_with("mcp__"), out),
    }
}

impl Conversion {
    fn list(&mut self, kind: RuleKind) -> &mut Vec<String> {
        match kind {
            RuleKind::Allow => &mut self.allow,
            RuleKind::Ask => &mut self.ask,
            RuleKind::Deny => &mut self.deny,
        }
    }

    fn push(&mut self, kind: RuleKind, text: String) {
        let list = self.list(kind);
        if !list.contains(&text) {
            list.push(text);
        }
    }

    fn hold(&mut self, source: &Source<'_>, rule: String, why: impl Into<String>) {
        if self.review.iter().any(|known| known.rule == rule) {
            return;
        }
        self.review.push(Review {
            rule,
            from: source.from.clone(),
            why: why.into(),
        });
    }

    /// Adds `text` to the rule's list when it parses there. An allow rule that does not parse is
    /// held; a deny or ask rule that does not parse is widened to `bare` (the whole tool), or to
    /// `*` when even that does not parse, so a restriction is never lost.
    fn emit(&mut self, source: &Source<'_>, text: String, bare: &str) {
        match Rule::parse(&text, source.kind) {
            Ok(_) => self.push(source.kind, text),
            Err(error) if source.kind == RuleKind::Allow => {
                self.hold(source, text, error.to_string());
            }
            Err(error) => {
                let fallback = if Rule::parse(bare, source.kind).is_ok() {
                    bare
                } else {
                    "*"
                };
                self.notes.push(format!(
                    "{}: `{text}` is not a rule Claude Code reads ({error}); it applies as \
                     `{fallback}`, which is wider",
                    source.from
                ));
                self.push(source.kind, fallback.to_string());
            }
        }
    }

    /// Writes a deny or ask rule for the whole tool because the original could not be written
    /// exactly, or holds an allow rule.
    fn inexact(&mut self, source: &Source<'_>, held: String, bare: &str, why: &str) {
        if source.kind == RuleKind::Allow {
            self.hold(source, held, why);
        } else {
            self.notes.push(format!(
                "{}: {why}; it applies to every use of `{bare}`, which is wider",
                source.from
            ));
            self.emit(source, bare.to_string(), "*");
        }
    }
}

// ---- `*` and tool-name globs ----

fn wildcard_tool(source: &Source<'_>, pattern: &str, out: &mut Conversion) {
    if patternless(pattern) {
        if source.kind == RuleKind::Allow {
            for tool in WILDCARD_ALLOWS {
                out.emit(source, tool.to_string(), tool);
            }
            out.hold(
                source,
                "Bash".to_string(),
                "it allows every command; full access mode is how to run commands unasked",
            );
            out.notes.push(format!(
                "{}: allows only the tools named; MCP servers need their own rules",
                source.from
            ));
        } else {
            out.emit(source, "*".to_string(), "*");
        }
        return;
    }
    if pattern.split_whitespace().nth(1).is_some() {
        return command(source, pattern, out);
    }
    // One word: a path glob for the file tools, and, where it narrows, a one-word command.
    path_tool(source, "Read", pattern, out);
    path_tool(source, "Edit", pattern, out);
    if source.kind != RuleKind::Allow && !pattern.contains('/') {
        command(source, pattern, out);
    }
}

fn tool_glob(source: &Source<'_>, tool: &str, pattern: &str, out: &mut Conversion) {
    let matched: Vec<&str> = KNOWN_TOOLS
        .into_iter()
        .filter(|known| glob(tool, known, false))
        .collect();
    for known in &matched {
        let rule = PermissionRule {
            tool: (*known).to_string(),
            pattern: pattern.to_string(),
            action: source.rule.action,
        };
        convert_one(&rule, source.scope, out);
    }
    // The glob itself covers tools the older engine named only by pattern (browser, MCP, ...).
    if source.kind == RuleKind::Allow {
        if matched.is_empty() || !patternless(pattern) || Rule::parse(tool, source.kind).is_err() {
            out.hold(
                source,
                tool.to_string(),
                "a tool-name glob allows only when it starts with a literal `mcp__<server>__`",
            );
        } else {
            out.emit(source, tool.to_string(), tool);
        }
    } else if patternless(pattern) || matched.is_empty() {
        if !patternless(pattern) {
            out.notes.push(format!(
                "{}: a tool-name glob with a pattern cannot be written exactly; it applies to \
                 every use of `{tool}`, which is wider",
                source.from
            ));
        }
        out.emit(source, tool.to_string(), "*");
    }
}

// ---- commands ----

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// A program word reduced to its file name without `.exe`, `.cmd` or `.bat`, as the older engine
/// compared programs.
fn program_name(word: &str) -> String {
    let word = word.trim_matches(|c| c == '"' || c == '\'');
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let lower = name.to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat"] {
        if lower.ends_with(suffix) {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    name.to_string()
}

fn command(source: &Source<'_>, pattern: &str, out: &mut Conversion) {
    let mut words: Vec<String> = pattern
        .split_whitespace()
        .skip_while(|word| is_assignment(word))
        .map(str::to_string)
        .collect();
    if words.is_empty() || patternless(pattern) {
        if source.kind == RuleKind::Allow {
            out.hold(
                source,
                "Bash".to_string(),
                "it allows every command; full access mode is how to run commands unasked",
            );
        } else {
            out.emit(source, "Bash".to_string(), "Bash");
        }
        return;
    }
    words[0] = program_name(&words[0]);
    let lone_star = words.last().is_some_and(|word| word == "*");
    let wild_word = words
        .iter()
        .enumerate()
        .any(|(index, word)| word.contains(['*', '?']) && !(lone_star && index == words.len() - 1));
    let question = words.iter().any(|word| word.contains('?'));
    if question && source.kind != RuleKind::Allow {
        // `?` is a literal in Claude Code's patterns; as one more `*` the rule still covers what
        // it covered.
        for word in &mut words {
            *word = word.replace('?', "*");
        }
    }
    let mut inner = words.join(" ");
    if !lone_star && !wild_word {
        inner.push_str(" *");
    }
    let text = format!("Bash({inner})");
    if source.kind == RuleKind::Allow {
        let why = if pattern.contains('\\') {
            Some("it holds a backslash, which Claude Code's patterns read as an escape".to_string())
        } else if let Some(why) = over_broad_command(pattern) {
            Some(format!("it would let a command run any code ({why})"))
        } else if question {
            Some("`?` is not a wildcard in Claude Code's patterns".to_string())
        } else if wild_word {
            Some(
                "a `*` inside a word crosses spaces in Claude Code's patterns, so the rule would \
                 allow more"
                    .to_string(),
            )
        } else {
            None
        };
        match why {
            Some(why) => out.hold(source, text, why),
            None => out.emit(source, text, "Bash"),
        }
        return;
    }
    if wild_word || question {
        out.notes.push(format!(
            "{}: `*` and `?` inside a word match differently in Claude Code, so `{text}` can match \
             more",
            source.from
        ));
    }
    out.emit(source, text, "Bash");
}

// ---- file tools ----

/// A path pattern in the new grammar, and what was done to it.
struct PathPattern {
    text: String,
    note: Option<String>,
}

fn path_tool(source: &Source<'_>, tool: &str, pattern: &str, out: &mut Conversion) {
    if patternless(pattern) {
        out.emit(source, tool.to_string(), tool);
        return;
    }
    match convert_path(pattern, source.scope) {
        Ok(converted) => {
            let text = format!("{tool}({})", converted.text);
            if source.kind == RuleKind::Allow && pattern.starts_with("\\\\") {
                out.hold(source, text, "no allow rule covers a network path");
                return;
            }
            if source.kind == RuleKind::Allow && !plain_allow_path(pattern) {
                out.hold(
                    source,
                    text,
                    "its pattern uses characters whose meaning differs between the two grammars",
                );
                return;
            }
            if let Some(note) = converted.note {
                out.notes.push(format!("{}: {note}", source.from));
            }
            out.emit(source, text, tool);
        }
        Err(why) => out.inexact(source, format!("{tool}({pattern})"), tool, &why),
    }
}

/// Whether an allow pattern holds only the characters both grammars read alike: letters, digits,
/// `/ \ . _ - + * ~ : @` and space, with no `..` segment.
fn plain_allow_path(pattern: &str) -> bool {
    pattern.chars().all(|c| {
        c.is_alphanumeric()
            || matches!(
                c,
                '/' | '\\' | '.' | '_' | '-' | '+' | '*' | '~' | ':' | '@' | ' '
            )
    }) && !pattern
        .replace('\\', "/")
        .split('/')
        .any(|segment| segment == "..")
}

/// Writes an older path pattern with Claude Code's anchors:
///
/// - a name without `/` and a pattern starting `**/` stay (they match at any depth);
/// - `~` stays;
/// - an absolute path gains `//` (`C:/x` becomes `//c/x`);
/// - a relative path with a `/` becomes `/path` in an environment's rules, whose `/` anchor is
///   the environment's first folder (what it meant), and stays relative in the user's, whose deny
///   and ask rules then also match below it (stricter only).
fn convert_path(pattern: &str, scope: Scope) -> Result<PathPattern, String> {
    let original = pattern;
    // A network path (`\\server\share`) is read by the rule grammar itself, as written.
    if pattern.starts_with("\\\\") {
        return Ok(PathPattern {
            text: pattern.to_string(),
            note: None,
        });
    }
    if pattern.starts_with("//") {
        return Err(format!(
            "`{original}` is a network path, which this conversion cannot write exactly"
        ));
    }
    let slashed = pattern.replace('\\', "/");
    let path = slashed.trim();
    if path.starts_with('~') && path != "~" && !path.starts_with("~/") {
        return Err(format!(
            "`{original}` names another user's home folder, which this conversion cannot write exactly"
        ));
    }
    let relative_form = path.strip_prefix("./").unwrap_or(path);
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if path == "~" || path.starts_with("~/") || path.starts_with("**/") || path == "**" {
        return Ok(PathPattern {
            text: path.to_string(),
            note: None,
        });
    }
    if drive {
        let letter = path[..1].to_ascii_lowercase();
        let rest = path[2..].trim_start_matches('/');
        let text = if rest.is_empty() {
            format!("//{letter}")
        } else {
            format!("//{letter}/{rest}")
        };
        let note = format!("`{original}` is written `{text}`");
        return Ok(PathPattern {
            text,
            note: Some(note),
        });
    }
    if path.starts_with('/') {
        return Ok(PathPattern {
            text: format!("/{path}"),
            note: None,
        });
    }
    if !relative_form.contains('/') {
        return Ok(PathPattern {
            text: relative_form.to_string(),
            note: None,
        });
    }
    match scope {
        Scope::Environment => Ok(PathPattern {
            text: format!("/{relative_form}"),
            note: Some(format!(
                "relative path `{original}` is anchored to the environment's first folder as \
                 `/{relative_form}`"
            )),
        }),
        Scope::User => Ok(PathPattern {
            text: relative_form.to_string(),
            note: Some(format!(
                "relative path `{original}` stays relative to the working directory; as a deny or \
                 ask rule it now also matches below it"
            )),
        }),
    }
}

// ---- other tools ----

fn web_fetch(source: &Source<'_>, pattern: &str, out: &mut Conversion) {
    if patternless(pattern) {
        out.emit(source, "WebFetch".to_string(), "WebFetch");
        return;
    }
    let host_like = pattern
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '*'));
    if host_like && source.kind != RuleKind::Allow {
        out.emit(source, format!("WebFetch(domain:{pattern})"), "WebFetch");
    } else {
        out.inexact(
            source,
            format!("WebFetch({pattern})"),
            "WebFetch",
            "a pattern on this tool matched no call before, so it is not applied as an allow",
        );
    }
}

/// A tool whose only specifier is a name: `Agent(reviewer)`, or any other tool's own name. A
/// pattern on a tool the older engine never matched by pattern is held as an allow; as a deny or
/// ask it is written when `specifier` is true and widened to the whole tool when it is false.
fn with_argument(
    source: &Source<'_>,
    tool: &str,
    pattern: &str,
    specifier: bool,
    out: &mut Conversion,
) {
    if patternless(pattern) {
        out.emit(source, tool.to_string(), tool);
        return;
    }
    if specifier && source.kind != RuleKind::Allow {
        out.emit(source, format!("{tool}({pattern})"), tool);
    } else {
        out.inexact(
            source,
            format!("{tool}({pattern})"),
            tool,
            "a pattern on this tool matched no call before, so it is not applied as an allow",
        );
    }
}

// ---- precedence ----

/// The pairs where an environment rule used to override a stricter global rule of equal
/// specificity and now loses to it (deny, then ask, then allow, across every scope). Only the
/// clearest case is found: the same tool and the same pattern. Two different patterns of equal
/// specificity can overlap too, which cannot be told without a call.
#[must_use]
pub fn precedence_changes(
    global: &[PermissionRule],
    environment: &[PermissionRule],
) -> Vec<String> {
    let same_tool = |a: &str, b: &str| {
        let (a, b) = (a.trim(), b.trim());
        a == b
            || matches!(
                (canonical_tool(a), canonical_tool(b)),
                (Some(x), Some(y)) if x == y
            )
    };
    let mut lines = Vec::new();
    for own in environment {
        for other in global {
            if own.action < other.action
                && same_tool(&own.tool, &other.tool)
                && own.pattern.trim() == other.pattern.trim()
            {
                let line = format!(
                    "your environment's `{}` used to override your global `{}`; the {} now wins",
                    describe(own),
                    describe(other),
                    action_name(other.action)
                );
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
        }
    }
    lines
}

// ---- the report ----

/// One scope's saved rules: the user's, or an environment's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeInput {
    /// How the report names the scope (`your rules`, `environment work`).
    pub label: String,
    pub scope: Scope,
    /// The older `rules`.
    pub legacy: Vec<PermissionRule>,
    /// Allow rules already kept for review in the file (`needs_review`).
    pub needs_review: Vec<String>,
}

/// What a repository's files hold, as `imperium-config` reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepositoryInput {
    /// How the report names the repository (the environment's name).
    pub label: String,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// Allow rules held until the user trusts the repository.
    pub held_allow: Vec<String>,
    /// What `.claude/settings.json` holds that is not used.
    pub ignored: Vec<String>,
    /// Files that were not valid and added nothing.
    pub malformed: Vec<String>,
}

/// Everything the report is made from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportInput {
    /// The user's scope first, then each environment's.
    pub scopes: Vec<ScopeInput>,
    pub repositories: Vec<RepositoryInput>,
    /// Whether the user's file sets `isolation.tier` itself.
    pub isolation_tier_set: bool,
}

/// The conversion of every scope, ready to print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    sections: Vec<(String, Vec<String>)>,
    /// How many rules await review or trust, and how many files were not valid: what a banner
    /// shows.
    pub needs_attention: usize,
}

/// The changes to what runs unasked, each with the setting that turns it on. The first three are
/// off until the user turns them on; the others take effect by their own rule.
const UNASKED_CHANGES: [&str; 6] = [
    "the read-only command set runs without a rule: off until you turn on permissions.read_only_commands",
    "a command with a redirect can match an allow rule: off until you turn on permissions.check_redirect_targets",
    "acceptEdits runs mkdir, touch, mv, cp, rm, rmdir and sed -i in scope: off until you turn on permissions.accept_edits_commands",
    "auto mode's built-in approvals: they apply in auto mode only, and narrow your allow rules there",
    "headless runs: every command runs only inside the throwaway sandbox and is denied without one",
    "the starting mode: a new attended session starts in auto once that lands and its conditions hold",
];

/// Builds the report. It lists, in order: each scope's conversion, the rules that await review,
/// precedence changes, each repository's rules, and every change to what runs unasked.
#[must_use]
pub fn report(input: &ReportInput) -> Report {
    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    let mut needs_attention = 0;
    let global = input
        .scopes
        .first()
        .filter(|scope| scope.scope == Scope::User)
        .map(|scope| scope.legacy.as_slice())
        .unwrap_or_default();
    for scope in &input.scopes {
        let conversion = convert_rules(&scope.legacy, scope.scope);
        let mut lines = Vec::new();
        for (name, list) in [
            ("allow", &conversion.allow),
            ("ask", &conversion.ask),
            ("deny", &conversion.deny),
        ] {
            for rule in list {
                lines.push(format!("{name} {rule}"));
            }
        }
        for rule in &scope.needs_review {
            needs_attention += 1;
            lines.push(format!(
                "needs review, not applied: {rule} (kept in your file for review)"
            ));
        }
        for review in &conversion.review {
            needs_attention += 1;
            lines.push(format!(
                "needs review, not applied: {} (from {}): {}",
                review.rule, review.from, review.why
            ));
        }
        for note in &conversion.notes {
            lines.push(format!("changed: {note}"));
        }
        if scope.scope == Scope::Environment {
            for line in precedence_changes(global, &scope.legacy) {
                lines.push(format!("changed: {line}"));
            }
        }
        if lines.is_empty() {
            lines.push("nothing to convert".to_string());
        }
        sections.push((scope.label.clone(), lines));
    }
    for repository in &input.repositories {
        let mut lines = Vec::new();
        for rule in &repository.ask {
            lines.push(format!("ask {rule}"));
        }
        for rule in &repository.deny {
            lines.push(format!("deny {rule}"));
        }
        for rule in &repository.held_allow {
            needs_attention += 1;
            lines.push(format!(
                "awaiting trust, not applied: allow {rule} (applies only after you trust this repository for exactly these rules)"
            ));
        }
        for line in &repository.ignored {
            lines.push(format!("ignored: {line}"));
        }
        for file in &repository.malformed {
            needs_attention += 1;
            lines.push(format!(
                "not valid, adds nothing: {file} (its ask and deny rules are not in force)"
            ));
        }
        if lines.is_empty() {
            continue;
        }
        sections.push((format!("repository {}", repository.label), lines));
    }
    let mut unasked: Vec<String> = UNASKED_CHANGES.iter().map(ToString::to_string).collect();
    if !input.isolation_tier_set {
        unasked.push(
            "isolation: isolation.tier is not set, so it moves from policy to os where the OS supports it, with a notice"
                .to_string(),
        );
    }
    for repository in &input.repositories {
        if !repository.held_allow.is_empty() {
            unasked.push(format!(
                "repository {}: {} allow rule(s) await your trust",
                repository.label,
                repository.held_allow.len()
            ));
        }
    }
    sections.push(("what runs unasked changes".to_string(), unasked));
    Report {
        sections,
        needs_attention,
    }
}

impl Report {
    /// The report as text: a heading per section and its lines indented under it.
    #[must_use]
    pub fn render(&self) -> String {
        let mut text =
            String::from("Permissions migration report (dry run: nothing was written)\n");
        for (title, lines) in &self.sections {
            let _ = write!(text, "\n{title}\n");
            for line in lines {
                let _ = writeln!(text, "  {line}");
            }
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(tool: &str, pattern: &str, action: RuleAction) -> PermissionRule {
        PermissionRule {
            tool: tool.into(),
            pattern: pattern.into(),
            action,
        }
    }

    use RuleAction::{Allow, Ask, Deny};

    fn user(rules: &[PermissionRule]) -> Conversion {
        convert_rules(rules, Scope::User)
    }

    fn env(rules: &[PermissionRule]) -> Conversion {
        convert_rules(rules, Scope::Environment)
    }

    fn held(conversion: &Conversion) -> Vec<&str> {
        conversion.review.iter().map(|r| r.rule.as_str()).collect()
    }

    #[test]
    fn a_command_prefix_becomes_a_wildcard_pattern() {
        let out = user(&[
            rule("run_command", "cargo test", Allow),
            rule("run_command", "git *", Allow),
            rule("run_command", "git push", Ask),
            rule("run_command", "rm", Deny),
            rule("run_command", "FOO=1 /usr/bin/git status", Allow),
        ]);
        assert_eq!(
            out.allow,
            ["Bash(cargo test *)", "Bash(git *)", "Bash(git status *)"]
        );
        assert_eq!(out.ask, ["Bash(git push *)"]);
        assert_eq!(out.deny, ["Bash(rm *)"]);
        assert!(out.review.is_empty(), "{:?}", out.review);
    }

    #[test]
    fn a_star_inside_a_word_widens_so_the_allow_is_held() {
        let out = user(&[
            rule("run_command", "npm run test*", Allow),
            rule("run_command", "npm run test*", Ask),
            rule("run_command", "ls ?", Allow),
            rule("run_command", "rm ?", Deny),
        ]);
        assert_eq!(held(&out), ["Bash(npm run test*)", "Bash(ls ?)"]);
        assert!(out.allow.is_empty());
        assert_eq!(out.ask, ["Bash(npm run test*)"]);
        assert_eq!(out.deny, ["Bash(rm *)"]);
        assert!(out.review[0].why.contains("crosses spaces"));
        assert!(out.review[1].why.contains("not a wildcard"));
    }

    #[test]
    fn interpreters_shells_wrappers_runners_and_every_command_are_held_as_allows() {
        let out = user(&[
            rule("run_command", "python", Allow),
            rule("run_command", "bash -c", Allow),
            rule("run_command", "env", Allow),
            rule("run_command", "npx", Allow),
            rule("run_command", "cargo run", Allow),
            rule("run_command", "", Allow),
            rule("run_command", "*", Allow),
            rule("run_command", "python", Deny),
            rule("run_command", "", Ask),
        ]);
        assert_eq!(
            held(&out),
            [
                "Bash(python *)",
                "Bash(bash -c *)",
                "Bash(env *)",
                "Bash(npx *)",
                "Bash(cargo run *)",
                "Bash",
            ]
        );
        assert!(out.allow.is_empty(), "{:?}", out.allow);
        // Deny and ask rules of that shape apply as written.
        assert_eq!(out.deny, ["Bash(python *)"]);
        assert_eq!(out.ask, ["Bash"]);
    }

    #[test]
    fn a_backslash_in_an_allow_is_held() {
        let out = user(&[rule("run_command", "C:\\tools\\x.exe --flag", Allow)]);
        assert_eq!(held(&out), ["Bash(x --flag *)"]);
        assert!(out.review[0].why.contains("backslash"));
    }

    #[test]
    fn file_tool_paths_follow_the_anchors() {
        let out = env(&[
            rule("read_file", ".env", Deny),
            rule("read_file", "**/secrets/**", Deny),
            rule("write_file", "src/**", Allow),
            rule("write_file", "docs/**", Deny),
            rule("edit_file", "C:/work/x", Ask),
            rule("list_dir", "/etc/hosts", Deny),
            rule("read_file", "~/.ssh/**", Deny),
            rule("read_file", "./notes.md", Ask),
            rule("write_file", "", Ask),
        ]);
        assert_eq!(out.allow, ["Edit(/src/**)"]);
        assert_eq!(
            out.deny,
            [
                "Read(.env)",
                "Read(**/secrets/**)",
                "Edit(/docs/**)",
                "Read(//etc/hosts)",
                "Read(~/.ssh/**)",
            ]
        );
        assert_eq!(out.ask, ["Edit(//c/work/x)", "Read(notes.md)", "Edit"]);
        assert!(out.notes.iter().any(|n| n.contains("anchored")));
        assert!(out.review.is_empty());
    }

    #[test]
    fn the_user_scope_keeps_relative_paths_and_says_so() {
        let out = user(&[
            rule("read_file", "build/**", Deny),
            rule("read_file", "out/**", Allow),
        ]);
        assert_eq!(out.deny, ["Read(build/**)"]);
        assert_eq!(out.allow, ["Read(out/**)"]);
        assert_eq!(
            out.notes
                .iter()
                .filter(|note| note.contains("stays relative"))
                .count(),
            2
        );
    }

    #[test]
    fn unusual_allow_paths_are_held_and_unusual_denies_are_not_lost() {
        let out = env(&[
            rule("read_file", "../outside/**", Allow),
            rule("read_file", "src/[a-z]*", Allow),
            rule("read_file", "\\\\server\\share\\x", Allow),
            rule("read_file", "\\\\server\\share\\x", Deny),
        ]);
        assert_eq!(
            held(&out),
            [
                "Read(/../outside/**)",
                "Read(/src/[a-z]*)",
                "Read(\\\\server\\share\\x)"
            ]
        );
        assert!(out.allow.is_empty());
        // The deny keeps the network path as written, which the rule grammar reads itself.
        assert_eq!(out.deny, ["Read(\\\\server\\share\\x)"]);
        // A `//` path cannot be written exactly: the deny is widened to the whole tool.
        let out = env(&[rule("read_file", "//host/share/x", Deny)]);
        assert_eq!(out.deny, ["Read"]);
        assert!(out.notes.iter().any(|n| n.contains("network path")));
    }

    #[test]
    fn a_wildcard_tool_allow_becomes_bare_allows_and_holds_bash() {
        let out = user(&[rule("*", "", Allow)]);
        assert_eq!(
            out.allow,
            [
                "Read",
                "Edit",
                "WebFetch",
                "WebSearch",
                "git_commit",
                "open_pull_request"
            ]
        );
        assert_eq!(held(&out), ["Bash"]);
        assert!(out.notes.iter().any(|n| n.contains("MCP servers need")));
        let out = user(&[rule("*", "", Deny), rule("*", "", Ask)]);
        assert_eq!(out.deny, ["*"]);
        assert_eq!(out.ask, ["*"]);
    }

    #[test]
    fn a_wildcard_tool_with_a_path_becomes_read_and_edit() {
        let out = env(&[
            rule("*", "**/.env", Deny),
            rule("*", "docs/**", Allow),
            rule("*", "git push", Ask),
        ]);
        assert_eq!(out.deny, ["Read(**/.env)", "Edit(**/.env)"]);
        assert_eq!(out.allow, ["Read(/docs/**)", "Edit(/docs/**)"]);
        assert_eq!(out.ask, ["Bash(git push *)"]);
    }

    #[test]
    fn other_tools_carry_over() {
        let out = user(&[
            rule("browser_open", "", Allow),
            rule("git_commit", "", Allow),
            rule("mcp__github__get_issue", "", Allow),
            rule("mcp__github__*", "", Deny),
            rule("spawn_agent", "reviewer", Deny),
            rule("spawn_agent", "reviewer", Allow),
            rule("web_fetch", "docs.rs", Deny),
            rule("web_fetch", "docs.rs", Allow),
            rule("web_search", "", Allow),
        ]);
        assert_eq!(
            out.allow,
            [
                "browser_open",
                "git_commit",
                "mcp__github__get_issue",
                "WebSearch"
            ]
        );
        assert_eq!(
            out.deny,
            [
                "mcp__github__*",
                "Agent(reviewer)",
                "WebFetch(domain:docs.rs)"
            ]
        );
        assert_eq!(held(&out), ["Agent(reviewer)", "WebFetch(docs.rs)"]);
    }

    #[test]
    fn a_tool_name_glob_covers_the_tools_it_matches() {
        let out = user(&[rule("*_file", "", Deny), rule("*_file", "", Allow)]);
        assert_eq!(out.deny, ["Read", "Edit", "*_file"]);
        assert_eq!(out.allow, ["Read", "Edit"]);
        assert_eq!(held(&out), ["*_file"]);
    }

    #[test]
    fn nothing_that_converts_to_an_allow_could_not_be_read_back() {
        // Every converted allow parses as an allow rule: the converter never builds one from a
        // guess, and a text that does not parse is held.
        let rules = [
            rule("run_command", "cargo test", Allow),
            rule("run_command", "(", Allow),
            rule("read_file", "src/**", Allow),
            rule("write_file", "(x", Allow),
            rule("weird name", "", Allow),
        ];
        let out = env(&rules);
        for text in &out.allow {
            assert!(Rule::parse(text, RuleKind::Allow).is_ok(), "{text}");
        }
        assert!(out.allow.contains(&"Bash(cargo test *)".to_string()));
        assert!(!out.review.is_empty());
    }

    #[test]
    fn an_unparseable_deny_is_widened_never_dropped() {
        let out = user(&[
            rule("weird name", "", Deny),
            rule("run_command", "echo (", Ask),
        ]);
        assert_eq!(out.deny, ["*"]);
        assert!(!out.ask.is_empty());
        assert!(!out.notes.is_empty());
    }

    #[test]
    fn an_environment_allow_that_overrode_a_global_deny_is_listed() {
        let global = [
            rule("run_command", "git push", Deny),
            rule("write_file", "", Ask),
        ];
        let environment = [
            rule("run_command", "git push", Allow),
            rule("edit_file", "", Allow),
            rule("run_command", "git pull", Allow),
        ];
        let lines = precedence_changes(&global, &environment);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("allow run_command \"git push\""));
        assert!(lines[0].contains("deny run_command \"git push\""));
        assert!(lines[0].contains("deny now wins"));
        assert!(lines[1].contains("ask write_file"));
    }

    #[test]
    fn the_report_lists_the_conversion_and_every_change_to_what_runs_unasked() {
        let input = ReportInput {
            scopes: vec![
                ScopeInput {
                    label: "your rules".into(),
                    scope: Scope::User,
                    legacy: vec![
                        rule("run_command", "cargo test", Allow),
                        rule("run_command", "python", Allow),
                    ],
                    needs_review: vec!["Bash(old *)".into()],
                },
                ScopeInput {
                    label: "environment work".into(),
                    scope: Scope::Environment,
                    legacy: vec![rule("write_file", "src/**", Deny)],
                    needs_review: Vec::new(),
                },
            ],
            repositories: vec![RepositoryInput {
                label: "work".into(),
                ask: vec!["Bash(git push *)".into()],
                held_allow: vec!["Bash(npm test)".into()],
                malformed: vec!["/w/.claude/settings.json".into()],
                ..RepositoryInput::default()
            }],
            isolation_tier_set: false,
        };
        let report = report(&input);
        assert_eq!(report.needs_attention, 4);
        let text = report.render();
        for part in [
            "your rules\n  allow Bash(cargo test *)\n",
            "needs review, not applied: Bash(old *) (kept in your file for review)",
            "needs review, not applied: Bash(python *) (from allow run_command \"python\")",
            "environment work\n  deny Edit(/src/**)\n",
            "repository work\n  ask Bash(git push *)\n",
            "awaiting trust, not applied: allow Bash(npm test)",
            "not valid, adds nothing: /w/.claude/settings.json",
            "permissions.read_only_commands",
            "permissions.check_redirect_targets",
            "permissions.accept_edits_commands",
            "headless runs",
            "isolation.tier is not set",
            "repository work: 1 allow rule(s) await your trust",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert!(text.starts_with("Permissions migration report (dry run"));
    }
}
