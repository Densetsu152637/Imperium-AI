// A small set of mutually exclusive choices drawn as one pill of buttons (theme, density,
// transparency), following the WAI-ARIA radio group pattern: the group is `role="radiogroup"`, each
// choice is `role="radio"` with `aria-checked`, only the checked one is in the Tab order (roving
// tabindex), and the arrow keys move to the next or previous enabled choice and select it.

import type { LucideIcon } from "lucide-react";
import { useRef, type KeyboardEvent, type ReactNode } from "react";

import { stepWrap } from "../keyNav.ts";

export type SegmentOption<T extends string> = {
  value: T;
  label: ReactNode;
  icon?: LucideIcon;
  disabled?: boolean;
};

/** Which choice takes Tab: the checked one, else the first enabled one (none checked yet). */
export function tabStop(options: readonly { value: string; disabled?: boolean }[], value: string): number {
  const checked = options.findIndex((option) => option.value === value && !option.disabled);
  return checked >= 0 ? checked : options.findIndex((option) => !option.disabled);
}

/** The choice an arrow key moves to from `current`, or null for any other key. */
export function segmentKey(key: string, current: number, options: readonly { disabled?: boolean }[]): number | null {
  const enabled = (index: number) => !options[index]?.disabled;
  if (key === "ArrowRight" || key === "ArrowDown") return stepWrap(options.length, current, 1, enabled);
  if (key === "ArrowLeft" || key === "ArrowUp") return stepWrap(options.length, current, -1, enabled);
  return null;
}

export function SegmentedControl<T extends string>({
  label,
  value,
  options,
  onChange,
  disabled = false,
  className,
}: {
  /** The group's accessible name ("Theme"). */
  label: string;
  value: T;
  options: readonly SegmentOption<T>[];
  onChange: (value: T) => void;
  disabled?: boolean;
  /** Extra classes for layout only. */
  className?: string;
}) {
  const group = useRef<HTMLDivElement>(null);
  const stop = tabStop(options, value);

  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const next = segmentKey(event.key, index, options);
    if (next === null || next === index) return;
    event.preventDefault();
    onChange(options[next].value);
    group.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
  };

  return (
    <div ref={group} role="radiogroup" aria-label={label} aria-disabled={disabled || undefined} className={`segmented${className ? ` ${className}` : ""}`}>
      {options.map((option, index) => {
        const Icon = option.icon;
        const checked = option.value === value;
        return (
          <button
            key={option.value}
            type="button"
            role="radio"
            aria-checked={checked}
            className={`segmented-option${checked ? " checked" : ""}`}
            tabIndex={index === stop ? 0 : -1}
            disabled={disabled || option.disabled}
            onClick={() => !checked && onChange(option.value)}
            onKeyDown={(event) => onKeyDown(event, index)}
          >
            {Icon && <Icon aria-hidden="true" />}
            {option.label}
          </button>
        );
      })}
    </div>
  );
}
