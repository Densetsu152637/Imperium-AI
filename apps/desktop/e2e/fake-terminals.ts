// A fake terminal service for the browser checks: it keeps terminals the way the daemon's
// `terminal.*` methods would answer them, echoes the keystrokes it is given, and plays scripted
// output on request. Output reaches a `Channel` through `push`, which the fixture wires to the page.

import type { TerminalAttachResult, TerminalInfo, TerminalListResult } from "@imperium/protocol";

export type Push = (channel: string, message: unknown) => Promise<void>;

type Held = { info: TerminalInfo; output: Buffer; channels: Set<string> };

const b64 = (bytes: Uint8Array | string): string => Buffer.from(bytes).toString("base64");

export class FakeTerminals {
  private readonly terminals = new Map<string, Held>();
  private next = 1;
  private readonly push: Push;
  /** Every `terminal_input` the app sent, decoded, in order. */
  readonly inputs: string[] = [];
  /** What each terminal echoes before the typed text, such as a prompt. */
  prompt = "$ ";

  constructor(push: Push) {
    this.push = push;
  }

  /** Answers one `terminal_*` command as the app's native side would. */
  async handle(command: string, args: Record<string, unknown>): Promise<unknown> {
    const id = String(args.terminalId ?? "");
    switch (command) {
      case "terminal_open": {
        const info: TerminalInfo = {
          terminal_id: `t${this.next++}`,
          session_id: String(args.sessionId),
          title: "fake-shell",
          cwd: "/work/demo",
          shell: "fake-shell",
          cols: Number(args.cols),
          rows: Number(args.rows),
          state: "running",
          exit_code: null,
          created_at: Date.now(),
        };
        const held: Held = { info, output: Buffer.alloc(0), channels: new Set([String(args.onEvent)]) };
        this.terminals.set(info.terminal_id, held);
        await this.print(info.terminal_id, this.prompt);
        return info;
      }
      case "terminal_attach": {
        const held = this.need(id);
        // One window: its new channel replaces the old one, as in the relay (and a reload's
        // channel ids start again).
        held.channels = new Set([String(args.onEvent)]);
        const since = typeof args.since === "number" ? args.since : 0;
        const result: TerminalAttachResult = {
          info: held.info,
          replay: b64(held.output.subarray(since)),
          seq: since,
          truncated: false,
        };
        return result;
      }
      case "terminal_detach":
        this.need(id).channels.clear();
        return null;
      case "terminal_input": {
        const typed = Buffer.from(String(args.data), "base64").toString();
        this.inputs.push(typed);
        // As a shell's line editor does: Enter starts a line, Backspace wipes the character before the cursor.
        const echoed = typed.replaceAll("\r", "\r\n").replaceAll("\u007f", "\b \b");
        await this.print(id, echoed + (typed.includes("\r") ? this.prompt : ""));
        return null;
      }
      case "terminal_resize": {
        const held = this.need(id);
        held.info = { ...held.info, cols: Number(args.cols), rows: Number(args.rows) };
        return null;
      }
      case "terminal_close":
        this.terminals.delete(id);
        return null;
      case "terminal_list": {
        const result: TerminalListResult = {
          terminals: [...this.terminals.values()].filter((t) => t.info.session_id === args.sessionId).map((t) => t.info),
        };
        return result;
      }
      default:
        throw new Error(`unknown terminal command ${command}`);
    }
  }

  /** Plays scripted output in a terminal, as the shell would have written it. */
  async print(terminalId: string, text: string): Promise<void> {
    const held = this.need(terminalId);
    const seq = held.output.length;
    held.output = Buffer.concat([held.output, Buffer.from(text)]);
    for (const channel of held.channels) {
      await this.push(channel, { type: "output", terminal_id: terminalId, seq, data: b64(text) });
    }
  }

  private need(id: string): Held {
    const held = this.terminals.get(id);
    if (!held) throw new Error(`no terminal ${id}`);
    return held;
  }
}
