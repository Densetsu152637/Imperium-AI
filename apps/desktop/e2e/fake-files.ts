// The daemon's file methods for the Files panel's browser checks: `files.roots`, `files.read`
// (text in pages, binary and image kinds, an etag that changes with the content) and
// `session.files` (quick open). A test sets files with `set`, and changes one with `set` again; the
// reads the app made are in `reads`.

import type { FileContent, FileRoot, FilesReadParams, SessionFile, SessionFilesParams, SessionFilesResult } from "@imperium/protocol";

import { type FakeDaemon, INVALID_PARAMS, RpcFailure } from "./fake-daemon.ts";

/** A one-pixel PNG. */
export const PIXEL_PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

type Stored =
  | { kind: "text"; text: string; encoding?: string; note?: string }
  | { kind: "binary"; size: number; note?: string }
  | { kind: "image"; size: number; mime: string; data: string };

const ROOT: FileRoot = { index: 0, label: "demo", path: "/work/demo", kind: "folder" };

export class FakeFiles {
  readonly roots: FileRoot[] = [ROOT];
  /** Every `files.read` the app made, in order. */
  readonly reads: { path: string; offset: number; etag: string }[] = [];
  private readonly files = new Map<string, { stored: Stored; version: number }>();

  constructor(daemon: FakeDaemon) {
    daemon.on("files.roots", () => ({ roots: this.roots }));
    daemon.on("files.read", (params) => this.read(params as FilesReadParams));
    daemon.on("session.files", (params) => this.search(params as SessionFilesParams));
  }

  /** Adds a file, or changes one: its etag changes with it. */
  set(path: string, stored: Stored): this {
    const version = (this.files.get(path)?.version ?? 0) + 1;
    this.files.set(path, { stored, version });
    return this;
  }

  /** A text file of `size` bytes of numbered lines. */
  setLarge(path: string, size: number): this {
    const line = "log line with some filler text to make it longer\n";
    const text = line.repeat(Math.ceil(size / line.length)).slice(0, size);
    return this.set(path, { kind: "text", text });
  }

  private etag(path: string): string {
    return `${path}#${this.files.get(path)?.version ?? 0}`;
  }

  private read(params: FilesReadParams): FileContent {
    const entry = this.files.get(params.path);
    if (!entry) throw new RpcFailure(INVALID_PARAMS, `no such file: ${params.path}`);
    const { stored } = entry;
    const base = { modified_ms: 1_700_000_000_000 + entry.version, etag: this.etag(params.path), offset: params.offset ?? 0, writable: false };
    this.reads.push({ path: params.path, offset: base.offset, etag: base.etag });
    if (stored.kind === "binary") return { kind: "binary", size: stored.size, ...base, ...(stored.note ? { note: stored.note } : {}) };
    if (stored.kind === "image") return { kind: "image", size: stored.size, ...base, image: { mime: stored.mime, data: stored.data } };
    // ASCII and BMP text: a character is a byte for the paging, as the tests that need exact sizes use ASCII.
    const length = Math.min(params.length ?? 1_048_576, 1_048_576);
    const end = Math.min(base.offset + length, stored.text.length);
    return {
      kind: "text",
      size: stored.text.length,
      ...base,
      encoding: stored.encoding ?? "utf-8",
      text: stored.text.slice(base.offset, end),
      ...(end < stored.text.length ? { next_offset: end } : {}),
      ...(stored.note ? { note: stored.note } : {}),
    };
  }

  private search(params: SessionFilesParams): SessionFilesResult {
    const query = params.query.toLowerCase();
    const files: SessionFile[] = [...this.files.keys()]
      .filter((path) => path.toLowerCase().includes(query))
      .slice(0, params.limit ?? 50)
      .map((relative) => ({ path: `${ROOT.path}/${relative}`, folder: ROOT.path, relative, directory: false }));
    return { files, truncated: false };
  }
}
