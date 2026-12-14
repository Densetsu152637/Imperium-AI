// What the program card shows for a `run_script` call and the calls its program made
// (docs/07-desktop-ui.md, "Program card"). Pure, so the live update and the replay of a journal
// are tested without a browser: both feed the same session events through `applyEvent`.

import { type ToolEntry, formatToolDuration, programCode, splitProgramOutput } from "@imperium/client";

export type ProgramCardView = {
  /** The program, as far as the arguments shown to the desktop carry it. */
  code: string;
  /** What the program printed and how it ended when it failed; empty while it runs. */
  printed: string;
  /** The closing line of its tool calls, `(12 tool calls: read_file ×10, grep ×2)`; empty when none came. */
  summary: string;
  /** `null` while the program runs. */
  ok: boolean | null;
  /** The words on the card's closed row: how far it has got, or how it ended. */
  heading: string;
  /** Open while it runs, so the calls appear as they start; closed once it has finished. */
  openWhileRunning: boolean;
};

/** The calls a program has made, in the words of its row: `3 tool calls so far`, or `2 of 5 tool calls failed`. */
export function describeProgramCalls(calls: readonly ToolEntry[], running: boolean): string {
  const noun = (count: number) => (count === 1 ? "tool call" : "tool calls");
  if (running) return calls.length === 0 ? "running" : `${calls.length} ${noun(calls.length)} so far`;
  const failed = calls.filter((call) => call.ok === false).length;
  if (calls.length === 0) return "no tool calls";
  return failed > 0 ? `${failed} of ${calls.length} ${noun(calls.length)} failed` : `${calls.length} ${noun(calls.length)}`;
}

export function programCardView(program: ToolEntry, calls: readonly ToolEntry[]): ProgramCardView {
  const running = program.ok === null;
  const { printed, summary } = running ? { printed: "", summary: "" } : splitProgramOutput(program.output);
  const took = program.durationMs !== null ? `, ${formatToolDuration(program.durationMs)}` : "";
  return {
    code: programCode(program.arguments),
    printed,
    summary,
    ok: program.ok,
    heading: running ? describeProgramCalls(calls, true) : `${describeProgramCalls(calls, false)}${took}`,
    openWhileRunning: running,
  };
}

/** The choice a click on the card's row records: the opposite of what is shown now. `chosen` is `null`
 * until the reader has clicked, and the card then follows the program (open while it runs). */
export const toggledOpen = (chosen: boolean | null, openWhileRunning: boolean): boolean => !(chosen ?? openWhileRunning);
