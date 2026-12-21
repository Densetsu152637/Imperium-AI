// Lets `node --test` import the package's .tsx sources: node strips types from .ts files but does
// not compile JSX, so a load hook runs .tsx through Vite's transform (the desktop's own toolchain).
import { register } from "node:module";

register("./tsx-hooks.mjs", import.meta.url);
