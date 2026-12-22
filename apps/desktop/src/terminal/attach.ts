// The window's side of the app's terminal relay (src-tauri/src/terminal.rs): every command but the
// one that types (keys.ts), and the order output is written in. A terminal's commands run one after
// another, so a detach from a view that is going away cannot land after the next view's attach.

import { Channel, invoke } from "@tauri-apps/api/core";
import type { TerminalAttachResult, TerminalInfo, TerminalListResult } from "@imperium/protocol";

export type Result<T> = { ok: true; value: T } | { ok: false; error: string };

/** What the relay sends on a window's channel. */
export type TerminalEvent =
  | { type: "output"; terminal_id: string; seq: number; data: string }
  | { type: "lagged"; terminal_id: string }
  | { type: "changed"; info: TerminalInfo }
  | { type: "closed"; terminal_id: string }
  | { type: "disconnected" }
  | { type: "refused"; reason: string };

export type Invoke = (command: string, args: Record<string, unknown>) => Promise<unknown>;

const reason = (failure: unknown): string => (failure instanceof Error ? failure.message : String(failure));

/** A native command's answer as a value. */
export const ask = <T>(command: string, args: Record<string, unknown>, call: Invoke = invoke): Promise<Result<T>> =>
  call(command, args).then(
    (value): Result<T> => ({ ok: true, value: value as T }),
    (failure: unknown): Result<T> => ({ ok: false, error: reason(failure) }),
  );

/** One queue per terminal: each job starts when the one before it has settled. */
const queues = new Map<string, Promise<unknown>>();
function inTurn<T>(terminalId: string, job: () => Promise<T>): Promise<T> {
  const next = (queues.get(terminalId) ?? Promise.resolve()).then(job, job);
  queues.set(terminalId, next);
  return next;
}

export const listTerminals = (url: string, sessionId: string): Promise<Result<TerminalListResult>> => ask<TerminalListResult>("terminal_list", { url, sessionId });

/**
 * Opens a terminal. Its output is not read here: the view that shows it attaches, and the replay
 * holds everything from the start.
 */
export const openTerminal = (url: string, sessionId: string): Promise<Result<TerminalInfo>> =>
  ask<TerminalInfo>("terminal_open", { url, sessionId, cols: 80, rows: 24, onEvent: new Channel<TerminalEvent>() });

export function attachTerminal(
  url: string,
  terminalId: string,
  since: number | null,
  onEvent: (event: TerminalEvent) => void,
): Promise<Result<TerminalAttachResult>> {
  const channel = new Channel<TerminalEvent>();
  channel.onmessage = onEvent;
  return inTurn(terminalId, () => ask<TerminalAttachResult>("terminal_attach", { url, terminalId, since, onEvent: channel }));
}

export const detachTerminal = (url: string, terminalId: string): Promise<Result<null>> =>
  inTurn(terminalId, () => ask<null>("terminal_detach", { url, terminalId }));

export const resizeTerminal = (url: string, terminalId: string, cols: number, rows: number): Promise<Result<null>> =>
  inTurn(terminalId, () => ask<null>("terminal_resize", { url, terminalId, cols, rows }));

export const closeTerminal = (url: string, terminalId: string): Promise<Result<null>> =>
  inTurn(terminalId, () => ask<null>("terminal_close", { url, terminalId }));

export const fromBase64 = (text: string): Uint8Array => Uint8Array.from(atob(text), (char) => char.charCodeAt(0));

export type Chunk = { seq: number; bytes: Uint8Array };

/** Where a view is in a terminal's output: `next` is null until the attach has answered. */
export type Stream = { next: number | null; held: readonly Chunk[] };

export const newStream = (): Stream => ({ next: null, held: [] });

/** The part of `chunk` past `next`, and where the output then stands. */
const past = (next: number, chunk: Chunk): { next: number; bytes: Uint8Array } => ({
  next: Math.max(next, chunk.seq + chunk.bytes.length),
  bytes: chunk.bytes.subarray(Math.max(0, next - chunk.seq)),
});

/** Takes live output: held until the replay is known, then only what has not been written. */
export function take(stream: Stream, chunk: Chunk): { stream: Stream; write: Uint8Array[] } {
  if (stream.next === null) return { stream: { next: null, held: [...stream.held, chunk] }, write: [] };
  const rest = past(stream.next, chunk);
  return { stream: { next: rest.next, held: [] }, write: rest.bytes.length > 0 ? [rest.bytes] : [] };
}

/** Takes the attach's replay: what to write is what was held past its end. */
export function replayed(stream: Stream, replay: Chunk): { stream: Stream; write: Uint8Array[] } {
  const start: Stream = { next: replay.seq + replay.bytes.length, held: [] };
  return stream.held.reduce<{ stream: Stream; write: Uint8Array[] }>(
    (done, chunk) => {
      const step = take(done.stream, chunk);
      return { stream: step.stream, write: [...done.write, ...step.write] };
    },
    { stream: start, write: [] },
  );
}
