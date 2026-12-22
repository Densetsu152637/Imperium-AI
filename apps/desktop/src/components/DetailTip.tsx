// Text that has more to say than fits its row: the details show in a tooltip on hover, on keyboard
// focus and on a tap, one per line. The text is not a control, so it takes a Tab stop of its own to
// be reachable from the keyboard (a native `title` never is). With no details it is plain text.

import type { ReactNode } from "react";

import { Tooltip } from "./Tooltip";

/** The details worth showing: the non-empty ones, in order. */
export const shownDetails = (details: readonly (string | null | undefined | false)[]): string[] =>
  details.filter((detail): detail is string => typeof detail === "string" && detail.trim() !== "");

export function DetailTip({
  details,
  className,
  children,
}: {
  /** One line each; empty, null and false entries are left out. */
  details: readonly (string | null | undefined | false)[];
  className?: string;
  children: ReactNode;
}) {
  const lines = shownDetails(details);
  if (lines.length === 0) return <span className={className}>{children}</span>;
  return (
    <Tooltip
      text={lines.map((line, index) => (
        <span key={index} className="tip-line">
          {line}
        </span>
      ))}
      tapToShow
    >
      <span className={className ? `tip-target ${className}` : "tip-target"} tabIndex={0}>
        {children}
      </span>
    </Tooltip>
  );
}
