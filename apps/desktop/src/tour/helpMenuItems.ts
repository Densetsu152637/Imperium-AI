// What the title bar's Help menu offers, free of React so it can be tested (test/helpMenuItems.test.ts).
// Each entry reuses something the app already has: the tour, the keyboard settings and About.

export type HelpAction = "tour" | "shortcuts" | "about";

export type HelpEntry = {
  action: HelpAction;
  label: string;
  /** The tooltip: what the entry does, in a sentence. */
  title: string;
  separatorBefore?: boolean;
};

/** The Help menu's entries in order. */
export function helpEntries(): HelpEntry[] {
  return [
    { action: "tour", label: "Take the tour", title: "A short guided tour of the main areas of the app" },
    { action: "shortcuts", label: "Keyboard shortcuts", title: "See and change the keys the app uses", separatorBefore: true },
    { action: "about", label: "About Imperium", title: "Version, updates and the source" },
  ];
}
