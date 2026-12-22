// How the window calls `files.*`. Imperium Core answers those only to a process of the user's own
// on its local socket, which the window's own connection (loopback TCP) is not: inside the desktop
// app they go through the app's connection (`runtime_user_call`), elsewhere on the window's. A window
// attached to another daemon makes them on its own connection, and that daemon decides.

import { RpcError } from "@imperium/client";

import { callGated, type Bridge, type Caller } from "../daemon/userCall.ts";
import type { FileCaller, FileMethod } from "./content.ts";

/** The app's connection rejects with text, `imperium-core returned error <code>: <words>`: the error it stands for. */
export function fileFailure(failure: unknown): Error {
  const text = failure instanceof Error ? failure.message : String(failure);
  const told = /returned error (-?\d+): ([\s\S]*)$/.exec(text);
  if (told) return new RpcError({ code: Number(told[1]), message: told[2] });
  return failure instanceof Error ? failure : new Error(text);
}

/** Makes `files.*` calls as the user, over `client`'s daemon. `bridge` and `daemon` are for tests, as in `callGated`. */
export const fileCaller = (client: Caller, bridge?: Bridge, daemon?: string | null): FileCaller => ({
  call: <Result,>(method: FileMethod, params?: unknown) =>
    callGated<Result>(client, method, params, bridge, daemon).catch((failure: unknown) => Promise.reject(fileFailure(failure))),
});
