// The settings the daemon lets only the user change: the phone listener (`phone.…`) and the
// OpenAI-compatible API (`api.…`), imperium-core `rpc/access.rs` `user_only_setting`, and the
// terminal settings (`terminal.…`, `rpc/config.rs` `is_terminal_setting`), the runtime settings
// (`runtime.…`; the daemon decides which name a binary the user alone may choose) and
// `mcp.trusted_projects` (`rpc/config.rs`).
// The settings list sends them through the app's own connection (the `runtime_user_call`
// command, which makes `config.set` for these keys and no other), never the webview's.

/** Whether `key` is a `phone`, `api`, `terminal` or `runtime` setting, or the trusted projects. */
export const userOnlySetting = (key: string): boolean =>
  key === "mcp" ||
  key === "mcp.trusted_projects" ||
  ["phone", "api", "terminal", "runtime"].some((group) => key === group || key.startsWith(`${group}.`));
