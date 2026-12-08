// Which mods may run in the app's own window instead of a sandboxed frame. The daemon decides
// whether a mod is `trusted` (the user confirmed it, with the operating system's own check, for
// exactly this content; see docs/06-extensibility.md); this is the app's side of that rule. It is
// the first gate of the loader (mods/mainContext.ts), which then has the daemon check the mod
// again at load before anything of it runs in the app's window.

export type ModTrust = {
  /** The manifest asks to run in the app's own window. */
  main_context?: boolean;
  /** The user trusted it, for this content. */
  trusted?: boolean;
  /** Its files changed since the user approved it. */
  modified?: boolean;
};

/**
 * Whether a mod may run in the app's own window: it asks to, the user trusted it, its files are
 * what was trusted, and it is turned on. Turning it off in Settings → Mods revokes it.
 */
export function mayRunInMainContext(mod: ModTrust, enabled: boolean): boolean {
  return enabled && mod.main_context === true && mod.trusted === true && mod.modified !== true;
}
