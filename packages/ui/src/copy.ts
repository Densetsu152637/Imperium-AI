// The copy table (UI plan, owner question Q7; docs/22, Copy and tone): one name for each thing the
// interface names in more than one place, so every client says it the same way. Internal ids
// (the `projects` panel id, the `imperiumd` binary) do not change; only what the user reads does.
// A string a view shows for one of these things reads it from here, never spells its own.

export const COPY = {
  /** The background service, not "imperium-core", "imperiumd" or "daemon". */
  core: "Imperium Core",
  /** The core cannot be reached (the connection banner, an action tried while away). */
  coreAway: "Imperium Core is not connected.",
  /** A permission or approval decision: one pair of verbs, not Approve and Decline. */
  allow: "Allow",
  deny: "Deny",
  /** The "always" ways to allow, behind one step. */
  always: "Always…",
  /** The themes' labels; each theme's palettes have their own names (settings/palettes.ts in the desktop app). */
  themeDark: "Dark",
  themeLight: "Light",
  /** The panel whose id is `projects`. */
  environments: "Environments",
} as const;
