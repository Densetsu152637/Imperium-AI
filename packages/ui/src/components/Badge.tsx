// A small status label: text at the extra-small size on the soft colour of its tone. Colour is
// never the only cue: pass an icon or put the state in the words. A `title` is drawn as a
// `Tooltip`, not a native title: the badge then joins the Tab order so the keyboard reaches it,
// and the text is its accessible description.

import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

import { Tooltip } from "./Tooltip.tsx";

export type BadgeTone = "neutral" | "accent" | "ok" | "warn" | "danger";

export function Badge({
  tone = "neutral",
  icon: Icon,
  title,
  className,
  children,
}: {
  tone?: BadgeTone;
  icon?: LucideIcon;
  /** More about the badge, shown as its tooltip on hover and keyboard focus. */
  title?: string;
  /** Extra classes for layout, and the state words other rules key on (`status`, `working`). */
  className?: string;
  children: ReactNode;
}) {
  const badge = (
    <span className={`badge tone-${tone}${className ? ` ${className}` : ""}`} tabIndex={title ? 0 : undefined}>
      {Icon && <Icon aria-hidden="true" />}
      {children}
    </span>
  );
  return title ? <Tooltip text={title}>{badge}</Tooltip> : badge;
}
