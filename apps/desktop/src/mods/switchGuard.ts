// After a mod switches the shown session, the buttons that grant or answer something ignore clicks
// for a moment: a click aimed at what was there before must not answer what is there now. The
// time is kept in local storage, which every window of the app shares (a panel window follows the
// main window's selection).

/** How long (ms) after a switch made by a mod a permission button ignores clicks. */
export const SWITCH_GUARD_MS = 500;
const KEY = "imperium.modSwitchAt";

/** Notes that a mod is switching the shown session. */
export const markModSwitch = (now: number = Date.now(), storage: Pick<Storage, "setItem"> = localStorage): void =>
  storage.setItem(KEY, String(now));

/** Whether a mod switched the shown session within the last `SWITCH_GUARD_MS`. */
export const modJustSwitched = (now: number = Date.now(), storage: Pick<Storage, "getItem"> = localStorage): boolean => {
  const at = Number(storage.getItem(KEY) ?? Number.NaN);
  return now - at >= 0 && now - at < SWITCH_GUARD_MS;
};
