import type { ErrorObject } from "@imperium/protocol";

/** An error answer from the daemon: its JSON-RPC code, message and optional `data`. */
export class RpcError extends Error {
  readonly code: number;
  /** The error's `data`, such as the budget that stopped a turn (`-32008`). */
  readonly data: unknown;
  constructor(error: ErrorObject) {
    super(error.message);
    this.code = error.code;
    this.data = error.data;
  }
}
