// A labelled group of controls that are not one input, laid out like a Field.

import type { ReactNode } from "react";

/** A labelled group of controls that are not one input (the icon and colour pickers), laid out like a Field. */
export function Group({ label, hint, children }: { label: ReactNode; hint?: ReactNode; children: ReactNode }) {
  return (
    <div className="field-stack">
      <span className="field-label">{label}</span>
      {children}
      {hint && <p className="field-hint">{hint}</p>}
    </div>
  );
}
