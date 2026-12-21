import { invoke } from "@tauri-apps/api/core";

/**
 * Tells the native side the page has rendered. The native side writes one log line
 * (`IMPERIUM_PHONE_READY`) that the phone workflow's smoke jobs wait for in logcat and in the
 * simulator's unified log. Outside the app (a plain browser, a test) there is no native side and
 * nothing happens.
 */
export async function reportReady(): Promise<void> {
  if (!("__TAURI_INTERNALS__" in window)) return;
  await invoke("app_ready");
}
