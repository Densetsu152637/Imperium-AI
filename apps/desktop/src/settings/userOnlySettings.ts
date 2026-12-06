// The settings the daemon lets only the user change: every setting in the user-only class
// (imperium-policy `settings.rs` `USER_ONLY_ROOTS`, which `config.set` answers with
// `USER_ONLY_SETTING` to any caller but the user's own process), the phone listener, the
// OpenAI-compatible API, the terminal and runtime settings, the groups the floor only asks about
// (`limits`, `hardware`) and `mcp.trusted_projects` (imperium-core `rpc/access.rs`,
// `rpc/config.rs`). A setting that is in none of these is one an agent may set.
// The settings list sends them through the app's own connection (the `runtime_user_call`
// command, which makes `config.set` for these keys and no other), never the webview's.

/**
 * The settings the daemon lets only the user change: ways into the machine (`phone`, `api`), the
 * terminal and runtime settings, and the settings that widen what agents may do without asking
 * (imperium-policy `settings.rs` `USER_ONLY_ROOTS`, imperium-core `rpc/access.rs`
 * `ACCESS_SETTINGS` and `WIDENING_SETTINGS`, `rpc/config.rs`).
 */
export const USER_ONLY_SETTINGS = [
  "phone",
  "api",
  "terminal",
  "runtime",
  "permissions",
  "isolation",
  "hooks",
  "mcp",
  "extensions",
  "web",
  "browser",
  "models.local",
  "github.session_gh",
  "github.autofix.push",
  "github.autofix.comment",
  "github.automerge.allowed",
  "github.token_source",
  "daemon",
  "ratio",
  "harness",
  "limits",
  "hardware",
  "secrets",
  "trust",
  "voice.local.binary",
  "voice.local.extra_args",
];

/** Whether `key` is one of `USER_ONLY_SETTINGS` or inside one. */
export const userOnlySetting = (key: string): boolean =>
  USER_ONLY_SETTINGS.some((group) => key === group || key.startsWith(`${group}.`));
