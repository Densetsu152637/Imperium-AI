// A small status label: text at the extra-small size on the soft colour of its tone. Colour is
// never the only cue: pass an icon or put the state in the words. A `title` is never a native
// title: it is visually hidden text inside the badge (so it is read in browse mode and on focus,
// and inside a button it joins the button's name), and a `Tooltip` on hover, keyboard focus
// and a tap. The badge joins the Tab order unless it sits in a control (`focusable={false}`).

import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

import { Tooltip } from "./Tooltip.tsx";

export type BadgeTone = "neutral" | "accent" | "ok" | "warn" | "danger";

export function Badge({
  tone = "neutral",
  icon: Icon,
  title,
  focusable = true,
  className,
  children,
}: {
  tone?: BadgeTone;
  icon?: LucideIcon;
  /**
   * More about the badge. It is always in the page as the badge's description (read in a screen
   * reader's browse mode), and shown as a tooltip on hover, keyboard focus and a tap.
   */
  title?: string;
  /** Off for a badge inside a button or link, which must not hold a second tab stop. */
  focusable?: boolean;
  /** Extra classes for layout, and the state words other rules key on (`status`, `working`). */
  className?: string;
  children: ReactNode;
}) {
  const badge = (
    <span
      className={`badge tone-${tone}${className ? ` ${className}` : ""}`}
      tabIndex={title && focusable ? 0 : undefined}
    >
      {Icon && <Icon aria-hidden="true" />}
      {children}
      {title && (
        <span className="visually-hidden">
          {` (${title})`}
        </span>
      )}
    </span>
  );
  return title ? (
    <Tooltip text={title} describe={false} tapToShow>
      {badge}
    </Tooltip>
  ) : (
    badge
  );
}
