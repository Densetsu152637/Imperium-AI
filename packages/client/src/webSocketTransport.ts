// JSON-RPC over a WebSocket. Browsers cannot set an Authorization header on WebSocket requests,
// so the token travels as the `imperium.token.<token>` subprotocol.

import type { Notification, Response } from "@imperium/protocol";

import { RpcError } from "./rpcError.ts";
import type { DaemonConnection, RpcTransport } from "./transport.ts";

/** The part of a `WebSocket` the transport uses, so another implementation can be injected. */
export interface SocketLike {
  send(data: string): void;
  close(): void;
  addEventListener(type: "message", listener: (event: { data: unknown }) => void): void;
  addEventListener(type: "open" | "error" | "close", listener: () => void, options?: { once?: boolean }): void;
}

/** Opens a socket to `url` offering `protocols`; defaults to the platform's `WebSocket`. */
export type SocketFactory = (url: string, protocols: string[]) => SocketLike;

const defaultSocketFactory: SocketFactory = (url, protocols) => new WebSocket(url, protocols);

type Pending = { resolve: (value: unknown) => void; reject: (error: Error) => void };

export class WebSocketTransport implements RpcTransport {
  private readonly socket: SocketLike;
  private readonly pending = new Map<number, Pending>();
  private readonly listeners = new Set<(notification: Notification) => void>();
  private nextId = 1;

  private constructor(socket: SocketLike) {
    this.socket = socket;
    socket.addEventListener("message", (event) => this.receive(String(event.data)));
    socket.addEventListener("close", () => {
      for (const { reject } of this.pending.values()) reject(new Error("imperium-core closed the connection"));
      this.pending.clear();
    });
  }

  /** Opens the socket and resolves once it is open. */
  static async open(
    connection: DaemonConnection,
    createSocket: SocketFactory = defaultSocketFactory,
  ): Promise<WebSocketTransport> {
    const socket = createSocket(connection.url, ["imperium.v0", `imperium.token.${connection.token}`]);
    await new Promise<void>((resolve, reject) => {
      socket.addEventListener("open", () => resolve(), { once: true });
      socket.addEventListener("error", () => reject(new Error(`could not connect to ${connection.url}`)), {
        once: true,
      });
    });
    return new WebSocketTransport(socket);
  }

  call<Result>(method: string, params: unknown = {}): Promise<Result> {
    const id = this.nextId++;
    return new Promise<Result>((resolve, reject) => {
      this.pending.set(id, { resolve: (value) => resolve(value as Result), reject });
      this.socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
    });
  }

  notify(method: string, params: unknown = {}): void {
    this.socket.send(JSON.stringify({ jsonrpc: "2.0", method, params }));
  }

  onNotification(listener: (notification: Notification) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  onClose(listener: () => void): void {
    this.socket.addEventListener("close", listener, { once: true });
  }

  close(): void {
    this.socket.close();
  }

  private receive(text: string): void {
    const message = JSON.parse(text) as Partial<Response & Notification>;
    if (typeof message.id === "number" && this.pending.has(message.id)) {
      const pending = this.pending.get(message.id)!;
      this.pending.delete(message.id);
      const response = message as Response;
      if ("error" in response) pending.reject(new RpcError(response.error));
      else pending.resolve(response.result);
      return;
    }
    if (typeof message.method === "string") {
      for (const listener of this.listeners) listener(message as Notification);
    }
  }
}
