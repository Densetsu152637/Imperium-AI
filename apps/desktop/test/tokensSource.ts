// The token stylesheet as the browser sees it. packages/ui/src/styles/tokens.css is a list of
// `@import`s, in cascade order, of the files under styles/tokens/; the tests that check tokens
// read them through here, joined in that order, so a rule's place in the cascade is what it is
// in the page.

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

/** The entry file: what the apps import. */
export const TOKENS_ENTRY = fileURLToPath(new URL("../../../packages/ui/src/styles/tokens.css", import.meta.url));

const IMPORT = /@import\s+"(\.[^"]+)";/g;

/** The files the entry imports, in order, as absolute paths. */
export const tokenParts = (entry: string = TOKENS_ENTRY): string[] => [...readFileSync(entry, "utf8").matchAll(IMPORT)].map((match) => join(dirname(entry), match[1]));

/** Every file that holds tokens: the entry and its parts. */
export const tokenFiles = (): string[] => [TOKENS_ENTRY, ...tokenParts()];

/** The whole token stylesheet: each import replaced by the file it names, in place. */
export const readTokens = (entry: string = TOKENS_ENTRY): string =>
  readFileSync(entry, "utf8").replace(IMPORT, (_, path: string) => readFileSync(join(dirname(entry), path), "utf8"));
