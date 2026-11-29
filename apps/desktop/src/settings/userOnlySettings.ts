// The settings the daemon lets only the user change: the phone listener (`phone.…`) and the
// OpenAI-compatible API (`api.…`), imperium-core `rpc/access.rs` `user_only_setting`, and the
// terminal settings (`terminal.…`, `rpc/config.rs` `is_terminal_setting`).
// The settings list sends them through the app's own connection (the `runtime_user_call`
// command, which makes `config.set` for these keys and no other), never the webview's.

/**
 * The settings the daemon lets only the user change: ways into the machine (`phone`, `api`), the
 * terminal settings, and the settings that widen what agents may do without asking (imperium-core
 * `rpc/access.rs` `ACCESS_SETTINGS` and `WIDENING_SETTINGS`).
 */
export const USER_ONLY_SETTINGS = [
  "phone",
  "api",
  "terminal",
  "permissions",
  "isolation",
  "mcp.trusted_projects",
  "extensions.plugin_dirs",
  "extensions.disabled_plugins",
  "web.allow_domains",
  "github.autofix.push",
  "github.autofix.comment",
  "github.automerge.allowed",
];

/** Whether `key` is one of `USER_ONLY_SETTINGS` or inside one. */
export const userOnlySetting = (key: string): boolean =>
  USER_ONLY_SETTINGS.some((group) => key === group || key.startsWith(`${group}.`));
