// The markup fixtures of the moved components: each renders to static HTML that `snapshots.json`
// holds as recorded from the desktop's copies before they moved, so the move changed no markup.

import { Check, Cloud } from "lucide-react";
import type { ComponentType, ReactElement } from "react";

import type { ThinkingEntry, ToolEntry, WaitView } from "@imperium/client";

// The shapes a component shows; loose here because the old copies are loaded from another path.
export type Components = Record<string, ComponentType<any>>;

const tool = (over: Partial<ToolEntry>): ToolEntry => ({
  kind: "tool",
  callId: "c1",
  tool: "read_file",
  summary: "src/main.rs",
  arguments: "",
  ok: true,
  output: "",
  durationMs: 1200,
  ...over,
});

const thinking = (over: Partial<ThinkingEntry>): ThinkingEntry => ({
  kind: "thinking",
  text: "Considering the options.",
  durationMs: 10_000,
  ended: true,
  startedAt: 1_000_000,
  lastAt: 1_010_000,
  ...over,
});

const wait = (over: Partial<WaitView>): WaitView => ({ text: "Waiting for the model", since: 1_000_000 - 65_000, model: null, action: "stop", ...over });

/** What the wait line is given beyond the old copy's props (the old one read both from the desktop). */
export type WaitExtras = { stopShortcut?: string; modelAliases?: ReadonlyMap<string, string> };

export function cases(c: Components, extras: WaitExtras = {}): Record<string, ReactElement> {
  const { Badge, EmptyState, Notice, ThinkingBlock, ToolCall, ToolGroup, ToolState, WaitLine, ApprovalCard } = c;
  const noop = () => {};
  return {
    "ToolState running": <ToolState ok={null} />,
    "ToolState succeeded": <ToolState ok={true} />,
    "ToolState failed": <ToolState ok={false} />,
    "ToolCall plain": <ToolCall entry={tool({})} />,
    "ToolCall with arguments": <ToolCall entry={tool({ arguments: '{"path":"src/main.rs"}', output: "fn main() {}" })} />,
    "ToolCall failed": <ToolCall entry={tool({ ok: false, durationMs: null, output: "denied" })} />,
    "ToolGroup finished": <ToolGroup calls={[tool({}), tool({ callId: "c2", tool: "shell", summary: "cargo test" })]} />,
    "ToolGroup running": <ToolGroup calls={[tool({}), tool({ callId: "c2", ok: null, durationMs: null, summary: "cargo build" })]} />,
    "ThinkingBlock done": <ThinkingBlock entry={thinking({})} />,
    "ThinkingBlock live": <ThinkingBlock entry={thinking({ ended: false, durationMs: null, startedAt: 1_000_000 - 3000 })} />,
    "Badge neutral": <Badge>build</Badge>,
    "Badge tone icon title": <Badge tone="ok" icon={Check} title="done" className="status">passed</Badge>,
    "EmptyState title": <EmptyState title="Nothing here" />,
    "EmptyState full": <EmptyState icon={Cloud} className="compact" title="Nothing to approve" body="Requests appear here." action={<button>Go</button>} />,
    "Notice info": <Notice>Plain note.</Notice>,
    "Notice danger": <Notice tone="danger" title="Failed" action={<button>Retry</button>}>It broke.</Notice>,
    "Notice ok warn": <><Notice tone="ok" title="Saved" /><Notice tone="warn">Careful.</Notice></>,
    "WaitLine stop": <WaitLine view={wait({ model: "llamacpp:Qwen3-4B" })} onStop={noop} {...extras} />,
    "WaitLine compact resume": <WaitLine view={wait({ action: "resume" })} compact onResume={noop} {...extras} />,
    "WaitLine resume now": <WaitLine view={wait({ action: "resume_now" })} onResumeNow={noop} {...extras} />,
    "WaitLine budget": <WaitLine view={wait({ action: "budget" })} onBudget={noop} {...extras} />,
    "ApprovalCard": <ApprovalCard approval={{ id: 7, kind: "shell", summary: "Run cargo test", requested_at: "2026-01-01T00:00:00Z" }} onRespond={noop} />,
  };
}
