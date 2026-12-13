// A fake imperium-core for the browser checks: a WebSocket JSON-RPC server that answers the
// handshake and the methods the app calls while it starts, and whatever a test scripts on top
// (`files.*`, `terminal.*`). It checks nothing about access (the harness replaces the app's native
// side, so no access rule is exercised here) and refuses a method nobody registered, as the real
// daemon does. Result types come from `@imperium/protocol`, so a renamed field fails the
// typecheck instead of drifting silently.

import { readFileSync } from "node:fs";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { fileURLToPath } from "node:url";

import type {
  ApprovalListResult,
  WorktreesListResult,
  WorktreesLocationResult,
  BudgetsResult,
  ModelConfigResult,
  ModelDownloadsResult,
  ResourceSnapshot,
  RuntimeStatusResult,
  RuntimeUpdateCheck,
  SessionReviewResult,
  UsageReport,
  EnvironmentInfo,
  EnvironmentListResult,
  FilesRootsResult,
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
/** Any method before `system.handshake`, as the daemon answers it. */
export const HANDSHAKE_REQUIRED = -32002;
export const INTERNAL_ERROR = -32603;
export const INVALID_PARAMS = -32602;

/**
 * The protocol version the fake daemon reports, read from the Rust crate's `PROTOCOL_VERSION`
 * when the module loads (the generated package carries types only), so a protocol bump never
 * needs an edit here.
 */
export function readProtocol(): { major: number; minor: number } {
  const source = readFileSync(fileURLToPath(new URL("../../../crates/imperium-protocol/src/lib.rs", import.meta.url)), "utf8");
  const block = source.slice(source.indexOf("pub const PROTOCOL_VERSION"));
  return { major: Number(/major:\s*(\d+)/.exec(block)?.[1]), minor: Number(/minor:\s*(\d+)/.exec(block)?.[1]) };
}

export const PROTOCOL = readProtocol();

/** What one connection has done so far. */
export type Connection = { handshaken: boolean };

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
    runtime: { kind: "local" },
    persistent_agent: false,
    pet: null,
    agent_session_id: null,
    agents: [],
    permissions: { grants: [], rules: [] },
    project_worktrees: true,
    worktree_dir: null,
    builtin: false,
    plugins: { enabled: [], disabled: [], dismissed_suggestions: [], muted_suggestion_sources: [] },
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
    // The token travels as a subprotocol (browsers cannot set headers on a WebSocket). As the
    // daemon does, a request without the right one is refused with 401 before the upgrade, and
    // `imperium.v0` is the protocol agreed.
    this.wss = new WebSocketServer({ noServer: true, handleProtocols: () => "imperium.v0" });
    this.http.on("upgrade", (request, socket, head) => {
      if (!this.authorised(request)) {
        socket.end(["HTTP/1.1 401 Unauthorized", "Connection: close", "Content-Length: 0", "", ""].join("\r\n"));
        return;
      }
      this.wss.handleUpgrade(request, socket, head, (ws) => this.accept(ws));
    });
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

  /** Whether the upgrade request offers the token and the protocol. */
  private authorised(request: IncomingMessage): boolean {
    const offered = String(request.headers["sec-websocket-protocol"] ?? "")
      .split(",")
      .map((protocol) => protocol.trim());
    return offered.includes("imperium.v0") && offered.includes(`${TOKEN_PREFIX}${this.token}`);
  }

  /** The methods with an answer, so a test can tell what the app called that nothing answers. */
  registered(): string[] {
    return [...this.handlers.keys()];
  }

  /** Answers one request as the daemon would; a connection must handshake before anything else. */
  async dispatch(
    method: string,
    params: unknown,
    connection: Connection = { handshaken: true },
  ): Promise<{ result: unknown } | { error: { code: number; message: string; data?: unknown } }> {
    this.calls.push({ method, params });
    if (method !== "system.handshake" && !connection.handshaken) {
      return { error: { code: HANDSHAKE_REQUIRED, message: "system.handshake must come first" } };
    }
    const handler = this.handlers.get(method);
    if (!handler) return { error: { code: METHOD_NOT_FOUND, message: `unknown method: ${method}` } };
    try {
      const result = (await handler(params)) ?? null;
      if (method === "system.handshake") connection.handshaken = true;
      return { result };
    } catch (error) {
      if (error instanceof RpcFailure) {
        return { error: { code: error.code, message: error.message, ...(error.data === undefined ? {} : { data: error.data }) } };
      }
      return { error: { code: INTERNAL_ERROR, message: error instanceof Error ? error.message : String(error) } };
    }
  }

  private accept(socket: WebSocket): void {
    const connection: Connection = { handshaken: false };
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
      const answer = await this.dispatch(request.method, request.params, connection);
      socket.send(JSON.stringify({ jsonrpc: "2.0", id: request.id, ...answer }));
    });
  }

  private registerDefaults(): void {
    const handshake: HandshakeResult = {
      daemon: { name: "imperium-core", version: "0.0.0-fake" },
      protocol: PROTOCOL,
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
    this.on(
      "budgets.get",
      (): BudgetsResult => ({
        settings: { week_start: "monday", month_start_day: 1, thresholds: [], limits: [] },
        status: [],
      }),
    );
    this.on("environments.list", (): EnvironmentListResult => ({ environments: this.environments, git: [] }));
    // The panels beside the session ask for these as soon as they are shown.
    this.on(
      "models.config",
      (): ModelConfigResult => ({
        local: [],
        table: [],
        defaults: {
          context: 8192,
          context_auto: false,
          pool_tokens: 8192,
          pool_max: 8192,
          pool_fixed: false,
          pool_clamped: false,
          slots: 1,
          cache_type_k: "f16",
          cache_type_v: "f16",
          flash_attn: "auto",
          max_gpu_layers: null,
          max_wait_s: 60,
          max_output_tokens: 4096,
          extra_args: [],
          draft_model: null,
          draft_max: null,
          draft_min: null,
          draft_gpu_layers: null,
        },
        cache_types: ["f16"],
        file: "/config/imperium.toml",
        hidden: [],
        disabled: [],
        default_model: null,
      }),
    );
    this.on("models.downloads", (): ModelDownloadsResult => ({ jobs: [] }));
    const updateCheck: RuntimeUpdateCheck = {
      enabled: false,
      checked_at: null,
      latest: null,
      current: null,
      available: false,
      target: "unsupported",
      target_dir: null,
      pack: null,
      bytes: null,
      digests: [],
      source: "fake",
      message: null,
    };
    this.on("runtime.check_update", (): RuntimeUpdateCheck => updateCheck);
    this.on(
      "runtime.status",
      (): RuntimeStatusResult => ({
        source: "detected",
        pack: "cpu",
        suggested_pack: "cpu",
        server_path: "",
        installed: false,
        runs: false,
        version: null,
        devices: [],
        gpu_visible: null,
        problem: null,
        summary: "no local runtime in the harness",
        llama_cpp_ref: "",
        candidates: [],
        install: null,
        backend: "cpu",
        auto_install: false,
        build: null,
        pinned_build: null,
        install_kind: "other",
        update: null,
        update_job: null,
        update_check: updateCheck,
        offers: [],
      }),
    );
    this.on(
      "system.resources",
      (): ResourceSnapshot => ({
        taken_at_ms: 0,
        cpu: { total_percent: 0, per_core: [] },
        memory: { ram_used_bytes: 0, ram_total_bytes: 0, swap_used_bytes: 0, swap_total_bytes: 0 },
        gpus: [],
        processes: [],
        local_models: [],
        endpoints: [],
      }),
    );
    this.on("system.resources_subscribe", () => null);
    // The project layout file (`.imperium/layout.json`) is read at start through the session's
    // roots; the demo repository has none, so `files.read` answers as the daemon does for a
    // missing file.
    this.on("files.roots", (): FilesRootsResult => ({ roots: [{ index: 0, label: "demo", path: "/demo", kind: "folder" }] }));
    this.on("files.read", () => {
      throw new RpcFailure(INVALID_PARAMS, "no such file");
    });
    this.on("budgets.usage", (): UsageReport => ({ days: [], environments: [], endpoints: [], models: [] }));
    this.on("worktrees.list", (): WorktreesListResult => ({ worktrees: [] }));
    this.on("worktrees.location", (): WorktreesLocationResult => ({ location: "in-repo", path: "<repo>/.worktrees/<branch>", moved: false }));
    this.on(
      "session.review",
      (): SessionReviewResult => ({
        available: false,
        reason: "the harness has no repository",
        since: null,
        checkpoints: [],
        files: [],
        suggested_message: "",
        repos: [],
        gh: false,
      }),
    );
  }
}
