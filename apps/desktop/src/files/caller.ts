// How the window calls `files.*`. Imperium Core answers those only to a process of the user's own
// on its local socket, which the window's own connection (loopback TCP) is not: inside the desktop
// app they go through the app's connection (`runtime_user_call`), elsewhere on the window's.

import { RpcError } from "@imperium/client";

import { callAsUser, type Caller } from "../daemon/userCall.ts";
import type { FileCaller } from "./content.ts";

/** The app's connection rejects with text, `imperium-core returned error <code>: <words>`: the error it stands for. */
export function fileFailure(failure: unknown): Error {
  const text = failure instanceof Error ? failure.message : String(failure);
  const told = /returned error (-?\d+): ([\s\S]*)$/.exec(text);
  if (told) return new RpcError({ code: Number(told[1]), message: told[2] });
  return failure instanceof Error ? failure : new Error(text);
}

/** Makes `files.*` calls as the user, over `client`'s daemon. */
export const fileCaller = (client: Caller): FileCaller => ({
  call: <Result,>(method: string, params?: unknown) => callAsUser<Result>(client, method, params).catch((failure: unknown) => Promise.reject(fileFailure(failure))),
});
