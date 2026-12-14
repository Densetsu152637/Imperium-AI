// Source-text tests name a component's file; a component split across files by responsibility is
// read as one text: the file itself, then the parts in its folder (sorted by name).

import { existsSync, readdirSync, readFileSync } from "node:fs";

/** The parts of a split component: each main file and the folder (under src) holding its other files. */
const PARTS: Record<string, string> = {
  "panels/EnvironmentAgents.tsx": "panels/agents",
  "environments/EnvironmentWindow.tsx": "environments/window",
};

const text = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), "utf8");

/** The text of a file under src, with the parts of its split folder, if it has one, after it. */
export function readSplit(file: string): string {
  const folder = PARTS[file];
  if (!folder || !existsSync(new URL(`../src/${folder}`, import.meta.url))) return text(file);
  const parts = readdirSync(new URL(`../src/${folder}/`, import.meta.url))
    .filter((name) => /\.tsx?$/.test(name))
    .sort()
    .map((name) => text(`${folder}/${name}`));
  return [text(file), ...parts].join("\n");
}
