// The Agent files view's rules and daemon calls, kept free of React so a mocked client can test
// them (test/agentFiles.test.ts). The files are the user's own `agents/` folder and a project's
// `.claude/agents` and `.imperium/agents`. Everything a repository supplies (names, descriptions,
// the file text) is data: it is cleaned for display here and drawn only as text. A project's file
// is listed whether or not sessions load it; the daemon says which (`loaded`).
//
// The daemon checks a file as a session would read it before it writes, and answers with the
// problems it found; the checks here only spare a round trip and read the same rules.

import type {
  AgentFileEntry,
  AgentFileRef,
  AgentFileScope,
  AgentFilesDeleteResult,
  AgentFilesListResult,
  AgentFilesSaveResult,
} from "@imperium/protocol";

import { message, plain } from "../shared/plainText.ts";

/** The part of the daemon client the view uses, so tests can stand in for it. */
export type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };

/** Where reads go (the webview's own connection) and where saves and deletes go (the user's own). */
export type Callers = { read: Caller; write: Caller };

export { message, plain };

/** The file a new agent starts as. */
export const NEW_AGENT_TEXT = `---
name: my-agent
description: What this agent is for and when to delegate to it.
tools: read_file, grep
---
You are a careful assistant for one job. Say what to do, what to leave alone and how to report.
`;

const KEBAB = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const FILE_PART = /^[A-Za-z0-9_-][A-Za-z0-9._-]*$/;
/** Most folders below an `agents` folder that sessions look in. */
const MAX_DEPTH = 3;

/** What is wrong with the path below an agents folder, or null (the daemon's rule). */
export function checkFileName(file: string): string | null {
  const parts = file.split("/");
  if (parts.length > MAX_DEPTH + 1) return `Sessions only look ${MAX_DEPTH} folders deep.`;
  if (!parts.every((part) => FILE_PART.test(part))) {
    return "Use letters, digits, '.', '_' and '-' in the file name (not starting with '.'), with '/' between folders.";
  }
  if (parts.some((part) => /^(con|prn|aux|nul|com\d|lpt\d)$/i.test(part.split(".")[0]) || part.endsWith("."))) {
    return "That name is reserved on Windows.";
  }
  const last = parts[parts.length - 1];
  if (last.length <= ".md".length || !last.endsWith(".md")) return "The file name must end in .md.";
  return null;
}

/** The front matter's top-level `key: value` lines and the text after it, or null without a block. */
function splitFile(text: string): { fields: Map<string, string>; body: string } | null {
  const match = /^---[ \t]*\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n([\s\S]*))?$/.exec(text.replace(/^\uFEFF/, ""));
  if (!match) return null;
  const fields = new Map<string, string>();
  for (const line of match[1].split(/\r?\n/)) {
    const field = /^([A-Za-z_][\w-]*)[ \t]*:[ \t]*(.*)$/.exec(line);
    if (field && !fields.has(field[1])) fields.set(field[1], field[2].trim());
  }
  return { fields, body: match[2] ?? "" };
}

/** The agent's name as the text gives it, or null. */
export function nameOf(text: string): string | null {
  const name = splitFile(text)?.fields.get("name")?.replace(/^["']|["']$/g, "").trim();
  return name ? name : null;
}

/** What a session would refuse in `text`, one line each (the daemon's checks, short of reading YAML). */
export function checkText(text: string): string[] {
  const parts = splitFile(text);
  if (!parts) return ["The file must start with front matter between two --- lines."];
  const problems: string[] = [];
  const name = nameOf(text);
  if (!name) problems.push("The front matter has no name.");
  else if (!KEBAB.test(name)) problems.push(`The name ${name} is not kebab-case (lowercase letters, digits and single hyphens).`);
  if (!parts.fields.get("description")) problems.push("The front matter has no description.");
  if (!parts.body.trim()) problems.push("There are no instructions after the front matter.");
  return problems;
}

/** A file's identity in the list. */
export const keyOf = (entry: { scope: AgentFileScope; folder: string; file: string }): string => `${entry.scope}:${entry.folder}/${entry.file}`;

/** What the editor is changing. */
export type Editor = {
  /** The file being changed, or null for a new one. */
  existing: AgentFileEntry | null;
  scope: AgentFileScope;
  /** A new file's name below the folder; empty takes it from the agent's name. */
  file: string;
  text: string;
  /** The text as last saved or read, to tell a change from none. */
  original: string;
  /** What the check or the daemon found wrong with the last save. */
  problems: string[];
  busy: boolean;
  /** The last save went through. */
  saved: boolean;
};

export type AgentFilesState = {
  list: AgentFilesListResult | null;
  loading: boolean;
  /** A call failed (the daemon refused or is not reachable), not a problem with a file. */
  error: string | null;
  editor: Editor | null;
  /** The file whose deletion waits for the user's yes. */
  confirming: string | null;
};

const INITIAL: AgentFilesState = { list: null, loading: false, error: null, editor: null, confirming: null };

/** The file name a save writes: the typed one, else the agent's name. */
export function fileToWrite(editor: Pick<Editor, "file" | "text">): string {
  const typed = editor.file.trim();
  if (typed) return typed.endsWith(".md") ? typed : `${typed}.md`;
  return `${nameOf(editor.text) ?? ""}.md`;
}

/** Whether the editor holds changes that are not saved. */
export const isDirty = (editor: Editor): boolean => editor.existing === null || editor.text !== editor.original;

export class AgentFilesModel {
  state: AgentFilesState = INITIAL;
  private readonly listeners = new Set<() => void>();

  private readonly callers: Callers;
  /** The environment whose project folder is listed; null for the user's files alone. */
  private readonly environment: string | null;

  constructor(callers: Callers, environment: string | null) {
    this.callers = callers;
    this.environment = environment;
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): AgentFilesState => this.state;

  private set(patch: Partial<AgentFilesState>) {
    this.state = { ...this.state, ...patch };
    for (const listener of this.listeners) listener();
  }

  private setEditor(patch: Partial<Editor>) {
    if (this.state.editor) this.set({ editor: { ...this.state.editor, ...patch } });
  }

  /** Reads the files again. */
  async load(): Promise<void> {
    this.set({ loading: true });
    try {
      const list = await this.callers.read.call<AgentFilesListResult>("agent_files.list", this.environment ? { environment: this.environment } : {});
      this.set({ list, loading: false, error: null });
    } catch (failure) {
      this.set({ loading: false, error: message(failure) });
    }
  }

  /** Opens an empty editor for a new file; a project's only when the environment has a folder. */
  startNew(scope: AgentFileScope): void {
    if (scope === "project" && !this.state.list?.project_dir) return;
    this.set({
      confirming: null,
      editor: { existing: null, scope, file: "", text: NEW_AGENT_TEXT, original: "", problems: [], busy: false, saved: false },
    });
  }

  open(entry: AgentFileEntry): void {
    if (!entry.editable) return;
    this.set({
      confirming: null,
      editor: { existing: entry, scope: entry.scope, file: entry.file, text: entry.text, original: entry.text, problems: [], busy: false, saved: false },
    });
  }

  setText(text: string): void {
    this.setEditor({ text, problems: [], saved: false });
  }

  setFile(file: string): void {
    this.setEditor({ file, problems: [], saved: false });
  }

  /** Closes the editor and drops what was typed. */
  discard(): void {
    this.set({ editor: null });
  }

  /** Checks the file, then saves it; problems from either stay on the editor and nothing is written. */
  async save(): Promise<boolean> {
    const editor = this.state.editor;
    if (!editor || editor.busy) return false;
    const existing = editor.existing;
    const file = existing ? existing.file : fileToWrite(editor);
    const problems = [...(existing ? [] : [checkFileName(file)].filter((p): p is string => p !== null)), ...checkText(editor.text)];
    if (problems.length > 0) {
      this.setEditor({ problems, saved: false });
      return false;
    }
    const target: AgentFileRef = {
      scope: editor.scope,
      file,
      ...(existing ? { folder: existing.folder } : {}),
      ...(editor.scope === "project" && this.environment ? { environment: this.environment } : {}),
    };
    this.setEditor({ busy: true, problems: [] });
    try {
      const result = await this.callers.write.call<AgentFilesSaveResult>("agent_files.save", { target, text: editor.text, create: existing === null });
      if (!result.saved || !result.file) {
        this.setEditor({ busy: false, problems: result.problems.length > 0 ? result.problems : ["The daemon did not save the file."] });
        return false;
      }
      this.set({ editor: { ...editor, existing: result.file, file: result.file.file, original: editor.text, problems: [], busy: false, saved: true } });
      await this.load();
      return true;
    } catch (failure) {
      this.setEditor({ busy: false, problems: [message(failure)] });
      return false;
    }
  }

  /** Asks to delete `entry`; nothing is removed until `confirmDelete`. */
  askDelete(entry: AgentFileEntry): void {
    if (!entry.editable) return;
    this.set({ confirming: keyOf(entry) });
  }

  cancelDelete(): void {
    this.set({ confirming: null });
  }

  /** Deletes the file `askDelete` named; does nothing when none waits. */
  async confirmDelete(): Promise<boolean> {
    const key = this.state.confirming;
    const entry = this.state.list?.files.find((file) => keyOf(file) === key);
    if (!key || !entry) return false;
    const target: AgentFileRef = {
      scope: entry.scope,
      folder: entry.folder,
      file: entry.file,
      ...(entry.scope === "project" && this.environment ? { environment: this.environment } : {}),
    };
    this.set({ confirming: null });
    try {
      await this.callers.write.call<AgentFilesDeleteResult>("agent_files.delete", target);
    } catch (failure) {
      this.set({ error: message(failure) });
      return false;
    }
    if (this.state.editor?.existing && keyOf(this.state.editor.existing) === key) this.set({ editor: null });
    await this.load();
    return true;
  }
}

/** The files of one scope, by path. */
export function filesOf(list: AgentFilesListResult | null, scope: AgentFileScope): AgentFileEntry[] {
  return (list?.files ?? []).filter((file) => file.scope === scope).sort((a, b) => keyOf(a).localeCompare(keyOf(b)));
}

/** Whether every word of the query appears in the file's name, path or description. */
export function matches(query: string, entry: AgentFileEntry): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack = [entry.name, entry.file, entry.description, entry.model].filter(Boolean).join(" ").toLowerCase();
  return words.every((word) => haystack.includes(word));
}

/** One line on what a file does, for the list. */
export function summary(entry: AgentFileEntry): string {
  if (entry.problem) return `Cannot be used: ${plain(entry.problem)}`;
  return plain(entry.description);
}

/** Why a file is not loaded, or null when it is. */
export function notLoadedReason(entry: AgentFileEntry): string | null {
  if (entry.loaded) return null;
  if (entry.problem) return null;
  return "Not loaded: this project is not in mcp.trusted_projects, so sessions do not use its agent files.";
}
