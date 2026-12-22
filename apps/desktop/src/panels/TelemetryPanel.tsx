// Live telemetry: one row per model in use across all sessions and subagents, updated in place
// as calls finish. The rows and their formatting live in telemetry.ts.

import { Children, isValidElement, useEffect, useMemo, useRef, useState } from "react";

import type { ModelRow } from "@imperium/protocol";

import { EmptyState, Markdown, type MarkdownComponents } from "@imperium/ui";
import { DetailTip } from "../components/DetailTip";
import { useModelNames } from "../models/modelNames";
import type { SessionState } from "@imperium/client";
import { LINGER_MS, liveTelemetry, telemetryTable, withLingering, type Lingering, type TelemetryRow } from "../models/telemetry";

/**
 * The shared table. A body row's first cell (the model, which may be cut short) carries its full
 * name in a tooltip (hover, keyboard focus or a tap) and, under 22 rem, the `in` and `out` figures
 * its hidden columns would show.
 */
const TABLE: MarkdownComponents = {
  table: ({ children }) => <table className="table compact">{children}</table>,
  tr: ({ children }) => {
    const cells = Children.toArray(children);
    const text = (cell: unknown) => (isValidElement<{ children?: unknown }>(cell) && typeof cell.props.children === "string" ? cell.props.children : null);
    const [first, , tokensIn, tokensOut] = cells;
    const name = text(first);
    if (name === null || !isValidElement(first) || first.type !== "td") return <tr>{children}</tr>;
    return (
      <tr>
        <td>
          <DetailTip details={[name]}>{name}</DetailTip>
          <span className="cell-sub cell-sub-narrow">
            {text(tokensIn)} in · {text(tokensOut)} out
          </span>
        </td>
        {cells.slice(1)}
      </tr>
    );
  },
};

export function TelemetryPanel({ sessions, models }: { sessions: SessionState[]; models: ModelRow[] }) {
  const aliases = useModelNames();
  const active = useMemo(() => liveTelemetry(sessions, models, aliases), [sessions, models, aliases]);
  // Rows that went idle stay for a minute; a tick drops them once that passes.
  const [now, setNow] = useState(() => Date.now());
  const previous = useRef<{ rows: TelemetryRow[]; lingering: Lingering }>({ rows: [], lingering: new Map() });
  const shown = useMemo(() => {
    const next = withLingering(active, previous.current, Math.max(now, Date.now()));
    previous.current = next;
    return next;
  }, [active, now]);
  const lingering = shown.lingering.size > 0;
  useEffect(() => {
    if (!lingering) return;
    const timer = window.setInterval(() => setNow(Date.now()), Math.min(5_000, LINGER_MS));
    return () => window.clearInterval(timer);
  }, [lingering]);

  if (shown.rows.length === 0) {
    return <EmptyState className="compact" title="No models in use" body="Models appear here while a session or subagent uses them." />;
  }
  return (
    <div className="telemetry">
      <Markdown components={TABLE}>
        {telemetryTable(shown.rows)}
      </Markdown>
    </div>
  );
}
