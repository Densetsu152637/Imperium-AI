/**
 * Determines whether the composer should clear the draft text and chips after a send attempt.
 * 
 * @param sendResult - The result from onSend: true for success, false for failure, undefined for pending
 * @returns true if the draft should be cleared (success), false if it should be preserved (failure)
 */
export function shouldClearDraft(sendResult: boolean | void): boolean {
  // Only clear draft on successful send
  return sendResult !== false;
}

/**
 * Determines whether sending is allowed based on ready state and offline status
 * 
 * @param ready - Whether the composer is ready to send
 * @param offline - Whether the connection is offline
 * @returns true if sending is allowed
 */
export function canSend(ready: boolean, offline: boolean): boolean {
  return ready && !offline;
}
/**
 * What the message box holds after a send failed: the sent message comes back only into the
 * session it was sent from, and only while nothing new was typed there (an empty value).
 */
export function restoreAfterFailure<T extends string | readonly unknown[]>(current: T, sent: T, sameSession: boolean): T {
  return sameSession && current.length === 0 ? sent : current;
}

/** The key that sends, as the placeholder and the Send tooltip both name it (Settings → Chat → Send with). */
export const sendKeyLabel = (sendKey: "enter" | "mod-enter"): string => (sendKey === "enter" ? "Enter" : "Ctrl+Enter");
