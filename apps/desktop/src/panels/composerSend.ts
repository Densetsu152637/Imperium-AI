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