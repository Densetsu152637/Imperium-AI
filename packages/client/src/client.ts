// JSON-RPC client for imperium-core. It speaks through an `RpcTransport`; `connect` opens the
// WebSocket one and performs `system.handshake`.

import type { HandshakeParams, HandshakeResult, Notification } from "@imperium/protocol";

import type { DaemonConnection, RpcTransport } from "./transport.ts";
import { WebSocketTransport, type SocketFactory } from "./webSocketTransport.ts";

/** The protocol version this client speaks. */
export const PROTOCOL_VERSION = { major: 0, minor: 65 } as const;

export type ClientOptions = {
  /** Named to the daemon in the handshake, such as `imperium-desktop`. */
  client: { name: string; version: string };
  /** Opens the socket; defaults to the platform's `WebSocket`. */
  createSocket?: SocketFactory;
};

export class DaemonClient {
  private readonly transport: RpcTransport;
  daemon: HandshakeResult | null = null;

  constructor(transport: RpcTransport) {
    this.transport = transport;
  }

  /** Opens the socket and performs `system.handshake`. */
  static async connect(connection: DaemonConnection, options: ClientOptions): Promise<DaemonClient> {
    const transport = await WebSocketTransport.open(connection, options.createSocket);
    return DaemonClient.handshake(transport, options.client);
  }

  /** Performs `system.handshake` over an already open transport. */
  static async handshake(transport: RpcTransport, client: ClientOptions["client"]): Promise<DaemonClient> {
    const daemonClient = new DaemonClient(transport);
    const params: HandshakeParams = { client, protocol: { ...PROTOCOL_VERSION } };
    daemonClient.daemon = await daemonClient.call<HandshakeResult>("system.handshake", params);
    return daemonClient;
  }

  call<Result>(method: string, params: unknown = {}): Promise<Result> {
    return this.transport.call<Result>(method, params);
  }

  notify(method: string, params: unknown = {}): void {
    this.transport.notify(method, params);
  }

  /** Subscribes to server notifications; returns an unsubscribe function. */
  onNotification(listener: (notification: Notification) => void): () => void {
    return this.transport.onNotification(listener);
  }

  onClose(listener: () => void): void {
    this.transport.onClose(listener);
  }

  close(): void {
    this.transport.close();
  }
}
