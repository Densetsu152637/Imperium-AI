// Slash commands typed in a session's composer. A command is sent to the daemon as its own method
// rather than as text, so the daemon owns what it does: `session.builtin` sends the command's
// built-in prompt as an ordinary user message (`/init` writes the project's instruction file,
// `/code-review` and `/security-review` ask for a report of findings and edit nothing).
//
// A skill is invoked the way a user invokes one in Claude Code: `/<skill> [arguments]` (or
// `/<plugin>:<skill>`) sent as an ordinary message, which the daemon expands to the skill's
// instructions. Typing `/` offers the built-in commands and the session's skills
// (`session.skills`); a built-in keeps its name over a skill that has the same one.

import type { BuiltinCommand, SessionBuiltinParams, SessionSkill } from "@imperium/protocol";

export type SlashCommand = {
  name: "init" | "code-review" | "security-review";
  /** The daemon's name for it (`session.builtin`). */
  builtin: BuiltinCommand;
  /** What may follow the name, for hints and the documentation. */
  argumentHint: string;
  /** One line for hints and the documentation. */
  description: string;
};

export const SLASH_COMMANDS: SlashCommand[] = [
  {
    name: "init",
    builtin: "init",
    argumentHint: "[guidance]",
    description: "Ask the agent to analyse the project and write or update its AGENTS.md",
  },
  {
    name: "code-review",
    builtin: "code_review",
    argumentHint: "[low|medium|high|max] [PR number | branch | path]",
    description: "Review the pending changes, a branch, a path or a pull request for correctness bugs",
  },
  {
    name: "security-review",
    builtin: "security_review",
    argumentHint: "[low|medium|high|max] [PR number | branch | path]",
    description: "Review the pending changes, a branch, a path or a pull request for security problems",
  },
];

/** A command line the composer recognised: its name and whatever followed it. */
export type ParsedSlash = { command: SlashCommand["name"]; rest: string };

/** `/init`, `/init focus on the tests` or `/code-review high 123`; null for anything else, `/initial` included. */
export function parseSlash(text: string): ParsedSlash | null {
  const match = /^\/([a-z-]+)(?:\s+([\s\S]*))?$/.exec(text.trim());
  if (!match) return null;
  const command = SLASH_COMMANDS.find((candidate) => candidate.name === match[1]);
  return command ? { command: command.name, rest: (match[2] ?? "").trim() } : null;
}

/** The `session.builtin` request for a parsed command line. */
export function builtinParams(sessionId: string, builtin: BuiltinCommand, args: string): SessionBuiltinParams {
  return { session_id: sessionId, command: builtin, ...(args ? { args } : {}) };
}

/** The daemon's name for a command the composer recognised. */
export function builtinOf(name: SlashCommand["name"]): BuiltinCommand {
  return SLASH_COMMANDS.find((candidate) => candidate.name === name)!.builtin;
}

/** One choice the `/` picker offers: a built-in command or a skill. */
export type SlashOption = {
  /** What follows the `/`. */
  name: string;
  description: string;
  argumentHint: string;
  kind: "builtin" | "skill";
};

/** The name typed after a `/` that starts the message, while the caret is still in it; null otherwise. */
export function activeSlash(text: string, caret: number): string | null {
  const match = /^\/(\S*)$/.exec(text.slice(0, caret));
  return match ? match[1] : null;
}

/** Whether a built-in command takes `name`, so a skill of that name is neither offered nor invoked by it. */
const isBuiltin = (name: string) => SLASH_COMMANDS.some((command) => command.name === name);

/**
 * The choices for what was typed after `/`, built-ins first, then skills: each whose name starts with
 * it, or whose part after the plugin does (`deb` finds `doctrine:debugging`). A skill whose name a
 * built-in takes is left out.
 */
export function slashOptions(query: string, skills: SessionSkill[], limit = 8): SlashOption[] {
  const wanted = query.toLowerCase();
  const matches = (name: string) => {
    const lower = name.toLowerCase();
    return lower.startsWith(wanted) || lower.slice(lower.indexOf(":") + 1).startsWith(wanted);
  };
  const builtins: SlashOption[] = SLASH_COMMANDS.filter((command) => matches(command.name)).map((command) => ({
    name: command.name,
    description: command.description,
    argumentHint: command.argumentHint,
    kind: "builtin",
  }));
  const found: SlashOption[] = skills
    .filter((skill) => !isBuiltin(skill.name) && matches(skill.name))
    .map((skill) => ({ name: skill.name, description: skill.description, argumentHint: skill.argument_hint ?? "", kind: "skill" }));
  return [...builtins, ...found].slice(0, limit);
}

/** The message after choosing `option`: `/name ` in place of the typed name, the caret after the space. */
export function insertSlash(text: string, option: SlashOption): { text: string; caret: number } {
  const rest = text.replace(/^\/\S*\s?/, "");
  const head = `/${option.name} `;
  return { text: head + rest, caret: head.length };
}

/**
 * The skill a message invokes (`/<skill> [arguments]`), or null. It is sent as an ordinary message,
 * which the daemon expands; a built-in command's name never invokes a skill.
 */
export function skillInvocation(text: string, skills: SessionSkill[]): SessionSkill | null {
  const match = /^\/(\S+)(?:\s|$)/.exec(text.trim());
  if (!match || isBuiltin(match[1])) return null;
  return skills.find((skill) => skill.name === match[1]) ?? null;
}
