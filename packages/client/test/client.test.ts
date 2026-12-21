// The client against a fake transport (no socket), and the WebSocket transport against a fake socket.

import assert from "node:assert/strict";
import test from "node:test";

import { DaemonClient, RpcError, WebSocketTransport, type RpcTransport, type SocketLike } from "../src/index.ts";

class FakeTransport implements RpcTransport {
  calls: { method: string; params: unknown }[] = [];
  notes: { method: string; params: unknown }[] = [];
  listeners = new Set<(n: never) => void>();
  closed = 0;
  closeListener: (() => void) | null = null;
  async call<Result>(method: string, params: unknown = {}): Promise<Result> {
    this.calls.push({ method, params });
    if (method === "system.handshake") return { daemon: { name: "imperium-core", version: "9" } } as Result;
    return { echoed: method } as Result;
  }
  notify(method: string, params: unknown = {}): void {
    this.notes.push({ method, params });
  }
  onNotification(listener: (n: never) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
  onClose(listener: () => void): void {
    this.closeListener = listener;
  }
  close(): void {
    this.closed += 1;
  }
}

test("the handshake names the client it is given", async () => {
  const transport = new FakeTransport();
  const client = await DaemonClient.handshake(transport, { name: "imperium-phone", version: "1.2.3" });
  assert.equal(transport.calls.length, 1);
  assert.equal(transport.calls[0]!.method, "system.handshake");
  const params = transport.calls[0]!.params as { client: { name: string; version: string }; protocol: unknown };
  assert.deepEqual(params.client, { name: "imperium-phone", version: "1.2.3" });
  assert.equal(client.daemon?.daemon.version, "9");
});

test("calls, notifications, close and subscriptions go through the transport", async () => {
  const transport = new FakeTransport();
  const client = new DaemonClient(transport);
  assert.deepEqual(await client.call("sessions.list"), { echoed: "sessions.list" });
  assert.deepEqual(transport.calls[0], { method: "sessions.list", params: {} });
  client.notify("session.ping");
  assert.deepEqual(transport.notes, [{ method: "session.ping", params: {} }]);
  const off = client.onNotification(() => {});
  assert.equal(transport.listeners.size, 1);
  off();
  assert.equal(transport.listeners.size, 0);
  let closed = false;
  client.onClose(() => (closed = true));
  transport.closeListener?.();
  assert.ok(closed);
  client.close();
  assert.equal(transport.closed, 1);
});

class FakeSocket implements SocketLike {
  sent: string[] = [];
  handlers: Record<string, ((event: { data: unknown }) => void)[]> = {};
  url = "";
  protocols: string[] = [];
  send(data: string): void {
    this.sent.push(data);
  }
  close(): void {
    this.emit("close", {});
  }
  addEventListener(type: string, listener: (event: { data: unknown }) => void): void {
    (this.handlers[type] ??= []).push(listener);
  }
  emit(type: string, event: { data?: unknown }): void {
    for (const listener of this.handlers[type] ?? []) listener(event as { data: unknown });
  }
}

async function open(socket: FakeSocket) {
  const opening = WebSocketTransport.open({ url: "ws://127.0.0.1:1", token: "tok" }, (url, protocols) => {
    socket.url = url;
    socket.protocols = protocols;
    return socket;
  });
  socket.emit("open", {});
  return opening;
}

test("the WebSocket transport offers the token as a subprotocol and matches answers to calls", async () => {
  const socket = new FakeSocket();
  const transport = await open(socket);
  assert.deepEqual(socket.protocols, ["imperium.v0", "imperium.token.tok"]);
  const ok = transport.call<{ a: number }>("m", { x: 1 });
  const bad = transport.call("n");
  const sent = socket.sent.map((text) => JSON.parse(text) as { id: number; method: string });
  assert.deepEqual(sent.map((s) => s.method), ["m", "n"]);
  socket.emit("message", { data: JSON.stringify({ jsonrpc: "2.0", id: sent[1]!.id, error: { code: -32008, message: "budget", data: 5 } }) });
  socket.emit("message", { data: JSON.stringify({ jsonrpc: "2.0", id: sent[0]!.id, result: { a: 7 } }) });
  assert.deepEqual(await ok, { a: 7 });
  await assert.rejects(bad, (error: unknown) => error instanceof RpcError && error.code === -32008 && error.data === 5);
});

test("the WebSocket transport delivers notifications, sends them without an id and fails calls on close", async () => {
  const socket = new FakeSocket();
  const transport = await open(socket);
  const seen: string[] = [];
  const off = transport.onNotification((n) => seen.push(n.method));
  socket.emit("message", { data: JSON.stringify({ jsonrpc: "2.0", method: "session.event", params: {} }) });
  off();
  socket.emit("message", { data: JSON.stringify({ jsonrpc: "2.0", method: "ignored", params: {} }) });
  assert.deepEqual(seen, ["session.event"]);
  transport.notify("hello", { y: 2 });
  assert.deepEqual(JSON.parse(socket.sent[0]!), { jsonrpc: "2.0", method: "hello", params: { y: 2 } });
  const pending = transport.call("slow");
  transport.close();
  await assert.rejects(pending, /closed the connection/);
});

test("a failed socket rejects the connection", async () => {
  const socket = new FakeSocket();
  const opening = WebSocketTransport.open({ url: "ws://x", token: "t" }, () => socket);
  socket.emit("error", {});
  await assert.rejects(opening, /could not connect to ws:\/\/x/);
});
