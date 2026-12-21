// A measurement within a known range (memory in use, a budget spent, a context window filling),
// following the WAI-ARIA meter pattern: `role="meter"` with its value, bounds and a value text
// that says it in words. The bar's tone comes from the `high` and `danger` thresholds, and the
// words always carry the reading, so colour is never the only cue.

import type { CSSProperties, ReactNode } from "react";

export type MeterTone = "neutral" | "warn" | "danger";

/** The tone of `value`: danger at or past `danger`, warn at or past `high`, else neutral. */
export function meterTone(value: number, thresholds: { high?: number; danger?: number }): MeterTone {
  if (thresholds.danger !== undefined && value >= thresholds.danger) return "danger";
  if (thresholds.high !== undefined && value >= thresholds.high) return "warn";
  return "neutral";
}

/** How full the bar is, from 0 to 1; an empty range reads as empty. */
export function meterFraction(value: number, min: number, max: number): number {
  if (!(max > min) || !Number.isFinite(value)) return 0;
  return Math.min(Math.max((value - min) / (max - min), 0), 1);
}

export function Meter({
  label,
  value,
  min = 0,
  max = 1,
  valueText,
  high,
  danger,
  showLabel = true,
  className,
}: {
  /** The accessible name, and the visible label unless `showLabel` is off ("Memory"). */
  label: string;
  value: number;
  min?: number;
  max?: number;
  /** The reading in words ("3.2 of 16 GB"), shown beside the label and read out as the value text. */
  valueText: string;
  /** From here on the bar takes the warning tone. */
  high?: number;
  /** From here on the bar takes the danger tone. */
  danger?: number;
  /** Draw the label and value text above the bar; off where a row already shows them. */
  showLabel?: boolean;
  /** Extra classes for layout only. */
  className?: string;
}): ReactNode {
  const tone = meterTone(value, { high, danger });
  const fill = { "--meter-fill": meterFraction(value, min, max) } as CSSProperties;
  return (
    <div
      role="meter"
      aria-label={label}
      aria-valuenow={value}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuetext={valueText}
      className={`ui-meter tone-${tone}${className ? ` ${className}` : ""}`}
    >
      {showLabel && (
        <span className="ui-meter-head">
          <span className="ui-meter-label">{label}</span>
          <span className="ui-meter-value">{valueText}</span>
        </span>
      )}
      <span className="ui-meter-track">
        <span className="ui-meter-fill" style={fill} />
      </span>
    </div>
  );
}
