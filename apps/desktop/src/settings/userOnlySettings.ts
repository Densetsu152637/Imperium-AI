// The settings the daemon lets only the user change: the phone listener (`phone.…`) and the
// OpenAI-compatible API (`api.…`), imperium-core `rpc/access.rs` `user_only_setting`, and the
// terminal settings (`terminal.…`, `rpc/config.rs` `is_terminal_setting`), the runtime settings
// (`runtime.…`; the daemon decides which name a binary the user alone may choose) and
// `mcp.trusted_projects` (`rpc/config.rs`).
// The settings list sends them through the app's own connection (the `runtime_user_call`
// command, which makes `config.set` for these keys and no other), never the webview's.

/**
 * The settings the daemon lets only the user change: ways into the machine (`phone`, `api`), the
 * terminal and runtime settings, and the settings that widen what agents may do without asking
 * (imperium-core `rpc/access.rs` `ACCESS_SETTINGS` and `WIDENING_SETTINGS`, `rpc/config.rs`).
 */
export const USER_ONLY_SETTINGS = [
  "phone",
  "api",
  "terminal",
  "runtime",
  "permissions",
  "isolation",
  "mcp.trusted_projects",
  "extensions.plugin_dirs",
  "extensions.disabled_plugins",
  "web.allow_domains",
  "github.autofix.push",
  "github.autofix.comment",
  "github.automerge.allowed",
  "github.session_gh",
  "ratio",
  "harness.select",
  "harness.offered",
  "harness.settings",
  "limits",
  "hardware.ram_mb",
  "worktrees",
  "sessions.worktree_dir",
];

/** Whether `key` is one of `USER_ONLY_SETTINGS` or inside one, or the whole `mcp` table. */
export const userOnlySetting = (key: string): boolean =>
  key === "mcp" || USER_ONLY_SETTINGS.some((group) => key === group || key.startsWith(`${group}.`));
