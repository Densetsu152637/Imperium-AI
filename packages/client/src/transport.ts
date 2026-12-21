import type { Notification } from "@imperium/protocol";

/** Where to reach a daemon: its WebSocket URL and the token that authorises the connection. */
export type DaemonConnection = { url: string; token: string };

/**
 * The link to a daemon, whatever carries it (the desktop's WebSocket today). `DaemonClient` is
 * written against this interface only, so another transport (or a fake in a test) can stand in.
 */
export interface RpcTransport {
  /** Sends a request and resolves with its result, or rejects with `RpcError` for an error answer. */
  call<Result>(method: string, params?: unknown): Promise<Result>;
  /** Sends a notification: a request nobody answers. */
  notify(method: string, params?: unknown): void;
  /** Subscribes to server notifications; returns an unsubscribe function. */
  onNotification(listener: (notification: Notification) => void): () => void;
  /** Runs `listener` once when the link closes. */
  onClose(listener: () => void): void;
  close(): void;
}
