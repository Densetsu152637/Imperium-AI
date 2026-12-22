import type { RpcTransport } from "@imperium/client";
import type { Notification } from "@imperium/protocol";

import type { Native } from "./native.ts";

/**
 * The link to one computer for `@imperium/client`, carried by the native side, which has already
 * made the connection and the handshake. It stands for one connection: when that is lost, the app
 * calls `lost()` and makes a new transport for the next one.
 */
export class TauriTransport implements RpcTransport {
  private readonly native: Pick<Native, "call">;
  private readonly computer: string;
  private readonly listeners = new Set<(notification: Notification) => void>();
  private readonly closing = new Set<() => void>();
  private open = true;

  constructor(native: Pick<Native, "call">, computer: string) {
    this.native = native;
    this.computer = computer;
  }

  async call<Result>(method: string, params: unknown = {}): Promise<Result> {
    if (!this.open) throw new Error("the connection was closed");
    return (await this.native.call(this.computer, method, params)) as Result;
  }

  notify(method: string, params: unknown = {}): void {
    // Nobody waits for an answer, so nobody hears of a failure either.
    this.call(method, params).catch(() => undefined);
  }

  onNotification(listener: (notification: Notification) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  onClose(listener: () => void): void {
    this.closing.add(listener);
  }

  /** Stops using the link. The native side keeps the connection for the rest of the app. */
  close(): void {
    this.lost();
  }

  /** Hands a notification from this computer to the listeners. */
  receive(method: string, params: unknown): void {
    if (!this.open) return;
    for (const listener of [...this.listeners]) listener({ jsonrpc: "2.0", method, params });
  }

  /** The connection is gone: tells who asked, once. */
  lost(): void {
    if (!this.open) return;
    this.open = false;
    this.listeners.clear();
    for (const listener of [...this.closing]) listener();
    this.closing.clear();
  }
}
