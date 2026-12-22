// The install dialog of Settings → Mods: the desktop's side of `imperium mods install`
// (docs/06-extensibility.md, "Installing and updating mods"). The app asks the daemon to inspect a
// source (`mods.inspect`, which fetches it into a staging folder and runs nothing), shows what it
// found (the id, the source and commit, the staged content hash, and the permissions, panels and
// commands it requests, and whether it asks to run in the app's own window), and installs exactly
// that content (`mods.install` with the hash, which the daemon checks again). The install goes
// through the app's own connection on the local socket (`userCaller`, the `runtime_user_call`
// command), so the person's click counts as an approval given at a prompt; trusting a mod with the
// app's window raises the operating system's own confirmation in the daemon, as the command does.
// Pure, so it runs under node's test runner (test/modInstall.test.ts).

/** A command a mod adds to the palette (`ModCommand`). */
export type PreviewCommand = { id: string; title: string };

/**
 * What `mods.inspect` answers (`ModPreview` in imperium-protocol's methods/mods.rs, which has no
 * generated TypeScript type): the fields this dialog reads.
 */
export type ModPreview = {
  id: string;
  name: string;
  version: string;
  permissions: string[];
  panels: { id: string; title: string; slot?: string | null }[];
  commands?: PreviewCommand[];
  main_context?: boolean;
  sha256: string;
  location: string;
  revision?: string | null;
  installed?: { version: string; permissions: string[]; sha256?: string | null; trusted?: boolean } | null;
  added_permissions: string[];
  removed_permissions: string[];
};

/** What `mods.install` answers (`ModInstallResult`): the fields this dialog reads. */
export type ModInstallResult = {
  id: string;
  version: string;
  sha256: string;
  interactive?: boolean;
  trusted?: boolean;
  notes?: string[];
};

/** Where the person said the mod comes from. */
export type ModSource = { source: string; revision?: string; path?: string };

export type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };

/** The start of every refusal of trust (`imperium_protocol::errors::TRUST_NOT_GRANTED`). */
export const TRUST_NOT_GRANTED = "trust was not granted";

/** What each permission lets a mod's frame read (the words `imperium mods install` uses). */
const PERMISSION_WORDS: Record<string, string> = {
  "telemetry:read": "read the model calls' tokens and cost",
  "sessions:read": "read your sessions and their events",
  "sessions:select": "switch which session the app shows (and bring its window forward)",
  "pets:read": "read your installed pets",
  storage: "keep its own settings",
};

/** The source as the daemon takes it: trimmed, with empty optional fields left out. */
export function sourceParams(source: ModSource): ModSource | null {
  const location = source.source.trim();
  if (!location) return null;
  const revision = source.revision?.trim();
  const path = source.path?.trim();
  return { source: location, ...(revision ? { revision } : {}), ...(path ? { path } : {}) };
}

/** One line the dialog shows. */
export type Fact = { label: string; value: string };

/** What the dialog shows of a preview, in order, from the daemon's words only. */
export function previewFacts(preview: ModPreview): Fact[] {
  const update = !!preview.installed;
  const facts: Fact[] = [
    { label: "Mod", value: `${preview.name} (${preview.id})${preview.version ? ` ${preview.version}` : ""}` },
    { label: "Source", value: preview.revision ? `${preview.location} at ${preview.revision.slice(0, 12)}` : preview.location },
    { label: "Content", value: `sha256:${preview.sha256}` },
  ];
  if (update && preview.installed) {
    const old = preview.installed.sha256;
    facts.push({
      label: "Installed",
      value: `${preview.installed.version || "unversioned"}${old && old !== preview.sha256 ? `; the code changed (was sha256:${old.slice(0, 16)})` : ""}`,
    });
  }
  const permissions = preview.permissions.map((permission) => {
    const mark = update && preview.added_permissions.includes(permission) ? "+ " : "";
    return `${mark}${permission}: ${PERMISSION_WORDS[permission] ?? permission}`;
  });
  const removed = update ? preview.removed_permissions.map((permission) => `- ${permission}`) : [];
  facts.push({ label: "Permissions", value: [...permissions, ...removed].join("; ") || "none" });
  facts.push({ label: "Panels", value: preview.panels.map((panel) => panel.title).join(", ") || "none" });
  facts.push({ label: "Commands", value: (preview.commands ?? []).map((command) => command.title).join(", ") || "none" });
  facts.push({
    label: "Window",
    value: preview.main_context
      ? "It asks to run in the app's own window. It runs in a sandbox unless you trust it."
      : "It runs in a sandboxed frame.",
  });
  return facts;
}

/**
 * The warning shown before trusting: what running in the app's own window means. The same points
 * as the command's warning.
 */
export const TRUST_WARNING =
  "A trusted mod runs inside the app's own window, where it can read and change everything the app can, including the connection to imperium-core and its token, and act as you. Trust it only after reading its code. The confirmation is for exactly this content: a new version asks again. Your operating system asks you to confirm.";

/** The `mods.install` request for exactly the content of `preview`, from `source`. */
export function installParams(source: ModSource, preview: ModPreview, trust: boolean) {
  return {
    ...source,
    sha256: preview.sha256,
    permissions: [...preview.permissions],
    replace: !!preview.installed,
    interactive: true,
    trusted: trust && !!preview.main_context,
  };
}

/** How an install came out. */
export type InstallOutcome =
  | { kind: "installed"; result: ModInstallResult }
  /** Trust was asked for and not given (refused, cancelled, or no confirmation on this system); nothing was installed. */
  | { kind: "trust-refused"; reason: string }
  | { kind: "failed"; reason: string };

const text = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** Asks the daemon what `source` holds (the webview's own connection: inspecting installs nothing). */
export async function inspectMod(client: Caller, source: ModSource): Promise<ModPreview> {
  const params = sourceParams(source);
  if (!params) throw new Error("Name a git URL or a folder.");
  return client.call<ModPreview>("mods.inspect", params);
}

/**
 * Installs the content of `preview` through the app's own connection (`user`). With `trust`, the
 * daemon raises the operating system's confirmation first; a refusal there installs nothing and
 * is answered as `trust-refused`, so the person can choose to install it sandboxed instead.
 */
export async function installMod(user: Caller, source: ModSource, preview: ModPreview, trust: boolean): Promise<InstallOutcome> {
  const params = sourceParams(source);
  if (!params) return { kind: "failed", reason: "Name a git URL or a folder." };
  try {
    const result = await user.call<ModInstallResult>("mods.install", installParams(params, preview, trust));
    return { kind: "installed", result };
  } catch (error) {
    const reason = text(error);
    if (trust && reason.includes(TRUST_NOT_GRANTED)) return { kind: "trust-refused", reason };
    return { kind: "failed", reason };
  }
}

/** What the dialog says after an install, from what the daemon counted (not what was asked). */
export function installedSummary(preview: ModPreview, result: ModInstallResult): string {
  const parts = [`Installed ${result.id}${result.version ? ` ${result.version}` : ""}.`];
  if (preview.main_context) {
    parts.push(result.trusted ? "It runs in the app's own window." : "It runs in its sandbox.");
  }
  parts.push(result.interactive ? "It is on." : "It stays off until you turn it on below.");
  return [...parts, ...(result.notes ?? [])].join(" ");
}
