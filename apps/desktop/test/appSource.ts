// The source of the app's root: `src/App.tsx` and every module under `src/app/`, which together
// are what App.tsx used to hold. Tests that check how the root wires a feature read it from here.

import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const SRC = fileURLToPath(new URL("../src/", import.meta.url));

const filesUnder = (dir: string): string[] =>
  readdirSync(`${SRC}${dir}`, { withFileTypes: true }).flatMap((entry) => (entry.isDirectory() ? filesUnder(`${dir}/${entry.name}`) : [`${dir}/${entry.name}`]));

/** The root's files, as paths under `src/`. */
export const appSourceFiles = (): string[] => ["App.tsx", ...filesUnder("app").sort()];

/** The text of the root's files, joined. */
export const appSource = (): string =>
  appSourceFiles()
    .map((file) => readFileSync(`${SRC}${file}`, "utf8"))
    .join("\n");
