// The daemon calls it answers only to a process of the user's own on its local socket (pairing,
// the API, connectors, plugin secrets, runtime downloads): the webview's own connection is the
// loopback socket with the token, which a mod's page could open too, so these go through the
// app's own connection, the `runtime_user_call` command (src-tauri/src/runtime_call.rs), which
// makes only those calls.

import { invoke } from "@tauri-apps/api/core";

/** A caller that sends each call through the app's own connection. */
export const userCaller = {
  call: <Result,>(method: string, params: unknown = {}): Promise<Result> =>
    invoke<Result>("runtime_user_call", { method, params }),
};
