// The appearance rules that need no browser: which transparency is in effect, and the one-time
// move of the old default accent. settings.ts applies them; test/appearance.test.ts checks them.

/** Glass panes or opaque ones; "system" is reduced when the operating system asks for less transparency or more contrast. */
export type Transparency = "system" | "glass" | "reduced";

/** The settings document's version. 2: white became the default accent, and a saved cyan moved to it once. */
export const SETTINGS_VERSION = 2;

/** What the operating system can ask for that makes "system" resolve to reduced. */
export const REDUCED_QUERIES = ["(prefers-reduced-transparency: reduce)", "(prefers-contrast: more)", "(forced-colors: active)"];

/**
 * The transparency in effect, given what the operating system asks for (`matches` answers a media
 * query). "system" is reduced when it asks for less transparency or more contrast; forced colours
 * are always reduced, whatever was chosen. A web view that does not know a query answers false,
 * and the setting still works.
 */
export function resolvedTransparency(transparency: Transparency, matches: (query: string) => boolean): "glass" | "reduced" {
  if (matches("(forced-colors: active)")) return "reduced";
  if (transparency === "glass" || transparency === "reduced") return transparency;
  return REDUCED_QUERIES.some(matches) ? "reduced" : "glass";
}

/**
 * The accent a document from before version 2 moves to, or null to keep what it has. Settings are
 * saved whole, so a saved cyan cannot be told from the old default: it moves to white once, and
 * cyan stays a choice in Settings → Appearance. Any other accent was chosen, and is kept.
 */
export function migrateAccent(saved: { accent?: unknown; version?: number }): "white" | null {
  if ((saved.version ?? 1) >= SETTINGS_VERSION) return null;
  return saved.accent === undefined || saved.accent === "cyan" ? "white" : null;
}
