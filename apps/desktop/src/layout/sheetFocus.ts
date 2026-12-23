// Where focus goes back to when a sheet closes (Sheet.tsx; docs/22, Overlays return): the control
// that opened it. A sheet opened from inside another sheet (a link in the Files sheet that leads to
// the Review panel) keeps the first opener: the control inside the earlier sheet is hidden with it
// and cannot take focus. Pure, so the choice is tested without a window (test/sheetFocus.test.ts).

/**
 * Who a sheet that opens gives focus back to: the trigger it was given, else what had focus when it
 * was asked for and can still be seen, else whoever opened the sheet before it.
 */
export const sheetOpener = <T>(given: T | null | undefined, asked: T | null, shown: (element: T) => boolean, previous: T | null): T | null =>
  given ?? (asked && shown(asked) ? asked : null) ?? previous;

/** Where focus goes when the sheet closes: the opener while it is on screen, else `home` (the app root), never the page. */
export const sheetReturn = <T>(opener: T | null, shown: (element: T) => boolean, home: T | null): T | null =>
  opener && shown(opener) ? opener : home;
