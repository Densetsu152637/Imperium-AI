// A fake imperium-core for the browser checks: a WebSocket JSON-RPC server that answers the
// handshake and the methods the app calls while it starts, and whatever a test scripts on top
// (`files.*`, `terminal.*`). It checks nothing about access (the harness replaces the app's native
// side, so no access rule is exercised here) and refuses a method nobody registered, as the real
// daemon does. Result types come from `@imperium/protocol`, so a renamed field fails the
// typecheck instead of drifting silently.

import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";

import type {
  ApprovalListResult,
  BudgetsResult,
  EnvironmentInfo,
  EnvironmentListResult,
  HandshakeResult,
  LocalModelListResult,
  ModListResult,
  ModelListResult,
  SessionListResult,
  SessionSubscribeResult,
  SessionSummary,
} from "@imperium/protocol";
import { WebSocketServer, type WebSocket } from "ws";

export const TOKEN_PREFIX = "imperium.token.";
export const METHOD_NOT_FOUND = -32601;
export const UNAUTHORIZED = -32001;

/** A method handler: its parameters in, its result out; throw `RpcFailure` to answer an error. */
export type Handler = (params: unknown) => unknown | Promise<unknown>;

export class RpcFailure extends Error {
  readonly code: number;
  readonly data?: unknown;
  constructor(code: number, message: string, data?: unknown) {
    super(message);
    this.code = code;
    this.data = data;
  }
}

export function fakeSession(id: string, title: string, projectDir = "/work/demo"): SessionSummary {
  return {
    session_id: id,
    project_dir: projectDir,
    environment_id: "env-demo",
    folders: [projectDir],
    model: "fake/model",
    reasoning: false,
    isolation: "tier 0 · folder policy",
    title,
    status: "idle",
    status_detail: null,
    resume_policy: { mode: "wait_for_reset", at_time: null, retry_every_minutes: 30, max_wait_hours: 12 },
    background: false,
    hold: null,
    persistent: false,
    worktrees: [],
    pinned: false,
    archived: false,
    archived_at: null,
    created_at: 1_700_000_000_000,
    read_only: false,
    reaches_further: false,
  };
}

export function fakeEnvironment(id: string, name: string, folder: string): EnvironmentInfo {
  return {
    id,
    name,
    icon: null,
    color: null,
    folders: [folder],
    pinned: false,
    runtime: { kind: "local" } as EnvironmentInfo["runtime"],
    persistent_agent: false,
    pet: null,
    agent_session_id: null,
    agents: [],
    permissions: { allow_paths: [], rules: [] } as unknown as EnvironmentInfo["permissions"],
    project_worktrees: true,
    worktree_dir: null,
    builtin: false,
    plugins: { overrides: {}, suggestions: {} } as unknown as EnvironmentInfo["plugins"],
  };
}

export type FakeDaemonOptions = {
  token?: string;
  sessions?: SessionSummary[];
  environments?: EnvironmentInfo[];
};

export class FakeDaemon {
  readonly token: string;
  sessions: SessionSummary[];
  environments: EnvironmentInfo[];
  /** Every method the app called, in order. */
  readonly calls: { method: string; params: unknown }[] = [];
  private readonly handlers = new Map<string, Handler>();
  private readonly sockets = new Set<WebSocket>();
  private readonly http: Server;
  private readonly wss: WebSocketServer;
  private port = 0;

  constructor(options: FakeDaemonOptions = {}) {
    this.token = options.token ?? "fake-token";
    this.sessions = options.sessions ?? [fakeSession("s1", "Fix the parser")];
    this.environments = options.environments ?? [fakeEnvironment("env-demo", "demo", "/work/demo")];
    this.http = createServer((_, response) => {
      response.statusCode = 426;
      response.end("WebSocket only");
    });
    // The token travels as a subprotocol (browsers cannot set headers on a WebSocket); a socket
    // without the right one is refused before it opens, and `imperium.v0` is the one agreed.
    this.wss = new WebSocketServer({
      server: this.http,
      handleProtocols: (protocols) =>
        [...protocols].includes(`${TOKEN_PREFIX}${this.token}`) && protocols.has("imperium.v0") ? "imperium.v0" : false,
    });
    this.wss.on("connection", (socket) => this.accept(socket));
    this.registerDefaults();
  }

  /** Listens on a free loopback port; the connection the app is handed. */
  async start(): Promise<{ url: string; token: string }> {
    await new Promise<void>((resolve) => this.http.listen(0, "127.0.0.1", resolve));
    this.port = (this.http.address() as AddressInfo).port;
    return this.connection();
  }

  connection(): { url: string; token: string } {
    return { url: `ws://127.0.0.1:${this.port}`, token: this.token };
  }

  async stop(): Promise<void> {
    for (const socket of this.sockets) socket.terminate();
    await new Promise<void>((resolve) => this.wss.close(() => resolve()));
    await new Promise<void>((resolve) => this.http.close(() => resolve()));
  }

  /** Registers (or replaces) the answer to a method. */
  on(method: string, handler: Handler): this {
    this.handlers.set(method, handler);
    return this;
  }

  /** Sends a notification to every connected client. */
  notify(method: string, params: unknown): void {
    const text = JSON.stringify({ jsonrpc: "2.0", method, params });
    for (const socket of this.sockets) socket.send(text);
  }

  /** Answers one request as the daemon would; exported for the unit test. */
  async dispatch(method: string, params: unknown): Promise<{ result: unknown } | { error: { code: number; message: string; data?: unknown } }> {
    this.calls.push({ method, params });
    const handler = this.handlers.get(method);
    if (!handler) return { error: { code: METHOD_NOT_FOUND, message: `unknown method: ${method}` } };
    try {
      return { result: (await handler(params)) ?? null };
    } catch (error) {
      if (error instanceof RpcFailure) {
        return { error: { code: error.code, message: error.message, ...(error.data === undefined ? {} : { data: error.data }) } };
      }
      return { error: { code: -32603, message: error instanceof Error ? error.message : String(error) } };
    }
  }

  private accept(socket: WebSocket): void {
    this.sockets.add(socket);
    socket.on("close", () => this.sockets.delete(socket));
    socket.on("message", async (data) => {
      let request: { id?: number; method?: string; params?: unknown };
      try {
        request = JSON.parse(String(data)) as typeof request;
      } catch {
        socket.send(JSON.stringify({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "parse error" } }));
        return;
      }
      if (typeof request.method !== "string" || typeof request.id !== "number") return;
      const answer = await this.dispatch(request.method, request.params);
      socket.send(JSON.stringify({ jsonrpc: "2.0", id: request.id, ...answer }));
    });
  }

  private registerDefaults(): void {
    const handshake: HandshakeResult = {
      daemon: { name: "imperium-core", version: "0.0.0-fake" },
      protocol: { major: 0, minor: 65 },
      server: false,
    };
    this.on("system.handshake", () => handshake);
    this.on("models.list", (): ModelListResult => ({ models: [], prefer: "cheapest", rules: 0 }));
    this.on(
      "models.local",
      (): LocalModelListResult => ({
        enabled: false,
        folders: [],
        configured_folders: [],
        default_model: null,
        models: [],
        skipped: [],
        hardware: null,
        runtime: null,
        local_enabled: true,
      }),
    );
    this.on("session.list", (): SessionListResult => ({ sessions: this.sessions }));
    this.on("session.subscribe", (): SessionSubscribeResult => ({ history: [] }));
    this.on("mods.list", (): ModListResult => ({ mods: [], problems: [] }));
    this.on("approvals.list", (): ApprovalListResult => ({ approvals: [] }));
    this.on("budgets.get", (): BudgetsResult => {
      throw new RpcFailure(METHOD_NOT_FOUND, "no budgets");
    });
    this.on("environments.list", (): EnvironmentListResult => ({ environments: this.environments, git: [] }));
  }
}
