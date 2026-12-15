// A stylesheet as the browser sees it: a file that is a list of `@import "./part.css";` lines (as
// styles/session.css and styles/shell.css are) is read with each import replaced, in place and in
// order, by the file it names.

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const IMPORT = /@import\s+"(\.[^"]+)";/g;

/** The text of the stylesheet at `url` with its relative imports inlined, to any depth. */
export function readStylesheet(url: URL | string): string {
  const file = typeof url === "string" ? url : fileURLToPath(url);
  return readFileSync(file, "utf8").replace(IMPORT, (_, path: string) => readStylesheet(join(dirname(file), path)));
}
