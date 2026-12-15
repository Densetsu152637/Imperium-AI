// What the model browser's files share: the error text of an unknown failure and the daemon calls' type.

import type { browserApi } from "./browserModel";

/** The text of a failure, whatever was thrown. */
export const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** The browser's daemon calls (`browserApi` bound to a client). */
export type Api = ReturnType<typeof browserApi>;
