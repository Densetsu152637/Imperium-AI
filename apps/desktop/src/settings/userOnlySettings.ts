// The settings the daemon lets only the user change (imperium-core `rpc/access.rs`
// `user_only_setting`): the phone listener (`phone.…`) and the OpenAI-compatible API (`api.…`).
// The settings list sends them through the app's own connection (the `runtime_user_call`
// command, which makes `config.set` for these keys and no other), never the webview's.

/** Whether `key` is a `phone` or `api` setting. */
export const userOnlySetting = (key: string): boolean =>
  ["phone", "api"].some((group) => key === group || key.startsWith(`${group}.`));
