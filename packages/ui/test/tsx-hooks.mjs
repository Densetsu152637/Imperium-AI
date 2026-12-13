import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

import { transformWithOxc } from "vite";

export async function load(url, context, nextLoad) {
  if (!url.startsWith("file:") || !url.split("?")[0].endsWith(".tsx")) return nextLoad(url, context);
  const file = fileURLToPath(url);
  const source = await readFile(file, "utf8");
  const result = await transformWithOxc(source, file, { lang: "tsx", jsx: { runtime: "automatic" } });
  return { format: "module", source: result.code, shortCircuit: true };
}
