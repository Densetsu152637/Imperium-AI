// The settings the daemon lets only the user change: the phone listener (`phone.…`) and the
// OpenAI-compatible API (`api.…`), imperium-core `rpc/access.rs` `user_only_setting`, and the
// terminal settings (`terminal.…`, `rpc/config.rs` `is_terminal_setting`).
// The settings list sends them through the app's own connection (the `runtime_user_call`
// command, which makes `config.set` for these keys and no other), never the webview's.

/** Whether `key` is a `phone`, `api` or `terminal` setting. */
export const userOnlySetting = (key: string): boolean =>
  ["phone", "api", "terminal"].some((group) => key === group || key.startsWith(`${group}.`));
