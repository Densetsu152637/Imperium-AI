// The Local models panel is gone: the model configuration dialog's Local models page holds its
// features (src/models/local), the titlebar's Local models button and the palette open it, every
// caller that opened the panel opens the dialog, and saved layouts from each source (the persisted
// global layout, an imported preset, a repository's layout file) drop the panel without error.

import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import { reconcile } from "../src/layout/arrangement.ts";
import { parsePreset, presetText } from "../src/layout/presets.ts";
import { readProjectLayout, type FileCaller } from "../src/layout/projectFile.ts";
import { REMOVED_PANELS, layoutWithoutRemoved, namesRemoved, shapeWithoutRemoved } from "../src/layout/removedPanels.ts";
import {
  answerDefaultOffer,
  canRemove,
  defaultOffer,
  defaultOfferAnswered,
  downloadFolders,
  refusalsRemovedTitle,
  removeFolder,
  removeModel,
  removeQuestion,
  removedText,
  runtimeBuildName,
  unloadModel,
  type Call,
} from "../src/models/local/overview.ts";
import { TOUR_STEPS } from "../src/tour/tourSteps.ts";

import { appSource } from "./appSource.ts";

const src = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), "utf8");
/** The model dialog as one text: the dialog and its hooks and parts in models/config (the dialog is split by responsibility). */
const dialogSource = () =>
  [src("models/ModelConfigDialog.tsx"), ...readdirSync(new URL("../src/models/config/", import.meta.url)).map((name) => src(`models/config/${name}`))].join("\n");

const GIB = 1024 ** 3;

// ---- The Local models page --------------------------------------------------------------------

const listing = {
  folders: ["D:\\Models", "C:\\Users\\me\\AppData\\Local\\imperium\\models"],
  configured_folders: ["D:/Models/"],
};

test("the download folder is the scanned folder that is not one of models.folders", () => {
  assert.deepEqual(downloadFolders(listing), ["C:\\Users\\me\\AppData\\Local\\imperium\\models"]);
});

test("Remove is offered only for an unloaded model in the download folder", () => {
  const downloaded = { path: "C:/Users/me/AppData/Local/imperium/models/org/m-GGUF/m-Q4_K_M.gguf", loaded: false };
  assert.equal(canRemove(listing, downloaded), true);
  assert.equal(canRemove(listing, { ...downloaded, loaded: true }), false, "a loaded model is unloaded first");
  assert.equal(canRemove(listing, { path: "D:\\Models\\mine.gguf", loaded: false }), false, "the user's own folders are never offered");
  assert.equal(canRemove(listing, { path: "C:/Users/me/AppData/Local/imperium/models-old/x.gguf", loaded: false }), false, "a sibling folder is not inside");
});

test("Remove asks first, then deletes through models.remove; Unload and folder removal make their calls", async () => {
  const calls: { method: string; params: unknown }[] = [];
  const call: Call = async <T,>(method: string, params?: unknown) => {
    calls.push({ method, params });
    return (method === "models.remove" ? { model: "m-Q4_K_M", repo: "org/m-GGUF", files: ["a"], freed_bytes: 4.5 * GIB } : {}) as T;
  };
  assert.match(removeQuestion({ id: "m-Q4_K_M", alias: null, size_bytes: 4.5 * GIB }), /Delete m-Q4_K_M \(4\.5 GiB\).*cannot be undone/);
  // The repository goes with the id: two repositories can give the same file name.
  assert.equal(removedText(await removeModel(call, { id: "m-Q4_K_M", repo: "org/m-GGUF" })), "Removed m-Q4_K_M, freeing 4.5 GiB.");
  await removeModel(call, { id: "local", repo: null });
  await unloadModel(call, { id: "m-Q4_K_M" });
  await removeFolder(call, "D:\\Models");
  assert.deepEqual(calls, [
    { method: "models.remove", params: { model: "m-Q4_K_M", repo: "org/m-GGUF" } },
    { method: "models.remove", params: { model: "local" } },
    { method: "models.unload", params: { model: "m-Q4_K_M" } },
    { method: "models.remove_folder", params: { path: "D:\\Models" } },
  ]);
});

test("the page keeps the panel's features: switch, folders, rescan, the models' actions, downloads and the runtime", () => {
  const page = src("models/local/LocalOverview.tsx");
  for (const piece of ["<LocalSwitchCard", "<FolderList", "runRescan(", "<ModelTable", "<HfDownload", "<RuntimeCard", "<ModelSetup", "Find more models"]) {
    assert.ok(page.includes(piece), piece);
  }
  assert.match(page, /onUnload=\{\(\) => unload\(row\)\}/);
  assert.match(page, /removeModel\(asUser\(client\), row\)/, "deleting files goes through the app's own connection");
  assert.match(page, /confirmingRemove && \(/, "Remove waits for a yes");
});

test("a model whose refusals were removed carries a badge with the reason", () => {
  assert.match(refusalsRemovedTitle('the file name says "abliterated"'), /the file name says "abliterated".*does not decide auto-mode permissions/);
  const page = src("models/local/LocalOverview.tsx");
  assert.match(page, /\{row\.refusals_removed && \(\s*<Badge tone="warn" title=\{refusalsRemovedTitle\(row\.refusals_removed\)\}>\s*refusals removed/);
});

test("rows and their state are keyed by path, so two repositories' models with one id stay apart", () => {
  const page = src("models/local/LocalOverview.tsx");
  for (const keyed of ["key={row.path}", "testing === row.path", "results[row.path]", "removing === row.path", "setRemoving(row.path)", "setTesting(row.path)"]) {
    assert.ok(page.includes(keyed), keyed);
  }
  assert.doesNotMatch(page, /\[row\.id\]|=== row\.id\b|key=\{row\.id\}/);
});

test("saving a model's switch on the page drops that model's unsaved switch in the dialog", () => {
  const page = src("models/local/LocalOverview.tsx");
  assert.match(page, /onSwitched\?\.\(spec\);\s*onChanged\(\);/);
  const dialog = dialogSource();
  assert.match(dialog, /onModelSwitched=\{\(spec\) =>[\s\S]*?setLocalSwitches\(\(\{ \[spec\]: _saved, \.\.\.rest \}\) => rest\)/);
});

test("models.remove may be made through the app's own connection", () => {
  const rust = readFileSync(new URL("../src-tauri/src/runtime_call.rs", import.meta.url), "utf8");
  const methods = rust.slice(rust.indexOf("const METHODS"), rust.indexOf("];", rust.indexOf("const METHODS")));
  assert.match(methods, /"models\.remove",/);
  const count = Number(/\[&str; (\d+)\]/.exec(methods)?.[1]);
  assert.equal((methods.match(/^\s+"[a-z_.]+",$/gm) ?? []).length, count, "the array's length matches its entries");
});

// ---- The dialog opens on the page -------------------------------------------------------------

test("the dialog opened on its local tab with no model shows the Local models page", () => {
  const dialog = dialogSource();
  assert.match(dialog, /useState<string \| null>\(target\.id \?\? null\)/);
  assert.match(dialog, /const overview = tab === "local" && selected === null;/);
  assert.match(dialog, /\{overview && \(\s*<LocalOverview/);
  assert.match(dialog, /if \(!config \|\| overview\) return;/, "the selection effect leaves the page alone");
});

// ---- The default offer and the runtime row ----------------------------------------------------

const found = (id: string, more: object = {}) => ({ id, enabled: true, problem: null, loaded: false, placement: "gpu", ...more });
const scanned = (more: object = {}) =>
  ({ default_model: null, local_enabled: true, models: [found("broken", { problem: "unreadable" }), found("good")], ...more }) as unknown as Parameters<typeof defaultOffer>[0];

test("a scan with no default set offers the found model that can run", () => {
  assert.equal(defaultOffer(scanned(), false)?.id, "good");
  assert.equal(defaultOffer(scanned({ default_model: "llamacpp:other" }), false), null);
  assert.equal(defaultOffer(scanned({ local_enabled: false }), false), null);
  assert.equal(defaultOffer(scanned({ models: [found("off", { enabled: false }), found("big", { placement: "none" })] }), false), null);
});

test("the default offer does not repeat after a decline", () => {
  const kept = new Map<string, string>();
  const store = { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value) };
  assert.equal(defaultOfferAnswered(store), false);
  answerDefaultOffer(store);
  assert.equal(defaultOfferAnswered(store), true);
  assert.equal(defaultOffer(scanned(), defaultOfferAnswered(store)), null);
});

test("the Local models page shows the offer with Make default and Not now", () => {
  const page = src("models/local/LocalOverview.tsx");
  assert.match(page, /useState\(\(\) => defaultOfferAnswered\(localStorage\)\)/);
  assert.match(page, /\{offered && \(\s*<Notice/);
  assert.match(page, /use\(offered\);\s*answerOffer\(\);[\s\S]*?Make default/);
  assert.match(page, /label="Not now" onClick=\{answerOffer\}/);
});

test("the runtime row names the reported build, not the pinned release", () => {
  assert.equal(runtimeBuildName({ build: 13368, llama_cpp_ref: "b12180" } as Parameters<typeof runtimeBuildName>[0]), "b13368");
  assert.equal(runtimeBuildName({ build: null }), "(build unknown)");
  assert.match(src("models/local/RuntimeCard.tsx"), /llama\.cpp \$\{runtimeBuildName\(status\)\}/);
});

// ---- Every way in opens the dialog ------------------------------------------------------------

test("the panel is gone from the registry, Settings → Panels and the app", () => {
  assert.equal(existsSync(new URL("../src/panels/LocalModelsPanel.tsx", import.meta.url)), false);
  const app = appSource();
  assert.doesNotMatch(app, /local-models|LocalModelsPanel/);
  assert.ok(REMOVED_PANELS.includes("local-models"));
});

test("the titlebar's tool group has the Local models button, which opens the dialog's page", () => {
  const app = appSource();
  const tools = app.slice(app.indexOf('<div className="titlebar-tools">'));
  const group = tools.slice(0, tools.indexOf("</div>"));
  assert.match(group, /label="Local models"/);
  // Pressed only while the Local models page shows; over another page of the dialog it moves there.
  assert.match(group, /aria-expanded=\{localPageOpen\}/);
  assert.match(group, /onClick=\{\(\) => \(localPageOpen \? setModelDialog\(null\) : openLocalModels\(\)\)\}/);
  assert.match(app, /onLocalPage=\{setLocalPageOpen\}/);
  const dialog = dialogSource();
  assert.match(dialog, /useEffect\(\(\) => \{\s*setTab\(target\.tab\);\s*setSelected\(target\.id \?\? null\);\s*\}, \[target\]\);/);
  assert.match(dialog, /useEffect\(\(\) => pageShown\.current\?\.\(overview\), \[overview\]\);/);
  assert.match(dialog, /useEffect\(\(\) => \(\) => pageShown\.current\?\.\(false\), \[\]\);/);
  assert.ok(group.indexOf('label="Model browser"') < group.indexOf('label="Local models"'), "beside the model browser's");
  assert.match(appSource(), /const openLocalModels = \(\) => windows\.setModelDialog\(\{ tab: "local" \}\);/);
});

test("the callers that opened the panel open the dialog", () => {
  const app = appSource();
  assert.doesNotMatch(app, /togglePanel\("local-models"/);
  assert.equal(app.match(/onOpenLocalModels=\{openLocalModels\}/g)?.length, 2, "the session and the new-session views");
  assert.match(app, /onOpenModels=\{\(\) => \{\s*setShowSettings\(false\);\s*setModelDialog\(\{ tab: "local" \}\);/, "Settings → Models");
});

test("the command palette opens Local models and the model browser, and lists no Local models panel", () => {
  const commands = src("commands/appCommands.ts");
  assert.match(commands, /id: "models\.local",[\s\S]*?run: app\.openLocalModels/);
  assert.match(commands, /id: "models\.browse",[\s\S]*?run: app\.openModelBrowser/);
  assert.doesNotMatch(commands, /"local-models"/);
  const app = appSource();
  assert.match(app, /\n\s+openLocalModels,\n\s+openModelBrowser: \(\) => setShowModelBrowser\(true\),/);
});

test("the tour points at the model buttons, and at no Local models panel", () => {
  const step = TOUR_STEPS.find((candidate) => candidate.id === "models");
  assert.equal(step?.target, '[data-tour="models"]');
  assert.ok(TOUR_STEPS.every((candidate) => !candidate.target?.includes("local-models")));
  assert.match(appSource(), /data-tour="models"/);
});

// ---- Saved layouts drop the panel, one test per source ----------------------------------------

const DEFAULTS = [
  { id: "left", panels: ["project-list", "approvals"] },
  { id: "main", panels: ["session"] },
  { id: "right", panels: ["agents", "review", "models", "telemetry"] },
];

const OLD_SHAPE = {
  arrangement: [
    { id: "left", panels: ["project-list"] },
    { id: "main", panels: ["session"] },
    { id: "right", panels: ["agents", "local-models", "models"] },
  ],
  hidden: ["usage", "local-models"],
  modules: { "local-models": ["mod:nursery:pets"], agents: ["mod:x:y"] },
};

test("the persisted global layout forgets the panel everywhere: columns, closed, modules, folded, windows and environments' own", () => {
  const saved = {
    ...OLD_SHAPE,
    overrides: { env1: { ...OLD_SHAPE, modules: {} } },
    collapsed: ["local-models", "agents"],
    detached: { "local-models": { pinned: false }, usage: { pinned: true } },
    sizes: { columns: [0.2, 0.5, 0.3] },
  };
  const next = layoutWithoutRemoved(saved);
  assert.ok(next);
  assert.deepEqual(next.arrangement?.[2].panels, ["agents", "models"]);
  assert.deepEqual(next.hidden, ["usage"]);
  assert.deepEqual(next.modules, { agents: ["mod:x:y"] });
  assert.deepEqual(next.overrides.env1.hidden, ["usage"]);
  assert.ok(!namesRemoved(next.overrides.env1));
  assert.deepEqual(next.collapsed, ["agents"]);
  assert.deepEqual(Object.keys(next.detached), ["usage"]);
  assert.deepEqual(next.sizes, saved.sizes, "the rest is kept");
  // The arrangement still reconciles with the app's panels, and the panel is nowhere in it.
  const columns = reconcile(next.arrangement, DEFAULTS);
  assert.ok(columns.every((column) => !column.panels.includes("local-models")));
  // A layout that never had it is left alone (and not written back).
  assert.equal(layoutWithoutRemoved({ ...next }), null);
  assert.match(src("layout/state.ts"), /layoutWithoutRemoved\(fresh\)/);
});

test("an imported preset that places the panel opens without it", () => {
  const text = JSON.stringify({ format: "imperium-layout-preset", version: 1, name: "Old", ...OLD_SHAPE, mods: ["nursery", "x"] });
  const result = parsePreset(text);
  assert.ok(result.ok, result.ok ? "" : result.error);
  if (!result.ok) return;
  assert.deepEqual(result.preset.shape, { ...shapeWithoutRemoved(OLD_SHAPE), hidden: [...shapeWithoutRemoved(OLD_SHAPE).hidden, "files", "terminal"] });
  assert.ok(!namesRemoved(result.preset.shape));
  // Exported again, it no longer names the panel.
  assert.doesNotMatch(presetText(result.preset), /local-models/);
});

test("a repository's layout file that places the panel opens without it", async () => {
  const body = JSON.stringify({ format: "imperium-layout-preset", version: 1, name: "Repo", ...OLD_SHAPE, mods: [] });
  const caller: FileCaller = {
    call: (async (method: string) =>
      method === "files.roots"
        ? { roots: [{ index: 0, label: "app", path: "/p", kind: "folder" }] }
        : { kind: "text", size: body.length, modified_ms: 0, etag: "e", text: body, offset: 0 }) as unknown as FileCaller["call"],
  };
  const result = await readProjectLayout(caller, "s1");
  assert.equal(result.kind, "found");
  if (result.kind !== "found") return;
  assert.ok(!namesRemoved(result.shape));
  assert.deepEqual(result.shape.arrangement?.[2].panels, ["agents", "models"]);
  assert.deepEqual(result.shape.hidden, ["usage", "files", "terminal"]);
});
