// The local-models overview of the model configuration dialog (LocalOverview.tsx): which folders
// are scanned and which one downloads go to, which models can be removed from disk, and the daemon
// calls of Remove and Unload, as pure functions over an injected `call` (test/localModelsDialog.test.ts).

import type { LocalModelListResult, LocalModelRow, ModelRemoveResult, RuntimeStatusResult } from "@imperium/protocol";

/** Calls a daemon method; the app's `DaemonClient.call` (or `callAsUser`) fits. */
export type Call = <T>(method: string, params?: unknown) => Promise<T>;

/** A path compared without regard to slashes, a trailing slash, or (as on Windows) case. */
const norm = (path: string): string => path.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();

/** The scanned folders that are not `models.folders`: the download folder. */
export function downloadFolders(listing: Pick<LocalModelListResult, "folders" | "configured_folders">): string[] {
  const configured = new Set(listing.configured_folders.map(norm));
  return listing.folders.filter((folder) => !configured.has(norm(folder)));
}

/**
 * Whether Remove is offered for a model: it lies in the download folder (the daemon removes only
 * what it downloaded, and refuses anything else with a reason) and is not loaded.
 */
export function canRemove(listing: Pick<LocalModelListResult, "folders" | "configured_folders">, row: Pick<LocalModelRow, "path" | "loaded">): boolean {
  if (row.loaded) return false;
  const path = norm(row.path);
  return downloadFolders(listing).some((folder) => path.startsWith(`${norm(folder)}/`));
}

/** What Remove asks before deleting: what goes and that it cannot be undone. */
export function removeQuestion(row: Pick<LocalModelRow, "id" | "alias" | "size_bytes">): string {
  return `Delete ${row.alias ?? row.id} (${(row.size_bytes / 1024 ** 3).toFixed(1)} GiB) from disk? This cannot be undone; downloading it again fetches it anew.`;
}

/**
 * Deletes a downloaded model's files (`models.remove`, the user's own call). The repository goes
 * with the id: ids are file names, so two repositories can share one, and the daemon refuses such
 * an id without it.
 */
export const removeModel = (call: Call, row: Pick<LocalModelRow, "id" | "repo">): Promise<ModelRemoveResult> =>
  call<ModelRemoveResult>("models.remove", row.repo ? { model: row.id, repo: row.repo } : { model: row.id });

/** What a removal did, in words. */
export const removedText = (result: Pick<ModelRemoveResult, "model" | "freed_bytes">): string =>
  `Removed ${result.model}, freeing ${(result.freed_bytes / 1024 ** 3).toFixed(1)} GiB.`;

/** Stops a loaded model's server (`models.unload`). */
export const unloadModel = (call: Call, row: Pick<LocalModelRow, "id">): Promise<unknown> => call("models.unload", { model: row.id });

/** Takes a folder out of `models.folders` (the user's own call); the files stay. */
export const removeFolder = (call: Call, path: string): Promise<LocalModelListResult> =>
  call<LocalModelListResult>("models.remove_folder", { path });

/**
 * The build of Imperium's llama.cpp by the number the server reports (`--version`), never the
 * pinned release's label.
 */
export const runtimeBuildName = (status: Pick<RuntimeStatusResult, "build">): string =>
  status.build != null ? `b${status.build}` : "(build unknown)";

/** What the "refusals removed" badge says when pointed at: why it is shown (`reason`) and what it means. */
export const refusalsRemovedTitle = (reason: string): string =>
  `This model's refusals look removed: ${reason}. It does not decide auto-mode permissions unless you allow it.`;

/** What the fit says of a mixture-of-experts model whose expert tensors stay in RAM (`--n-cpu-moe`); empty for any other. */
export const expertsNote = (row: Pick<LocalModelRow, "cpu_moe_layers" | "cpu_lane">): string => {
  const layers = row.cpu_moe_layers ?? 0;
  return layers > 0 && !row.cpu_lane ? ` · experts of ${layers} layer${layers === 1 ? "" : "s"} in RAM` : "";
};

/** Where an answer to the "make default" offer is remembered, so it is made only once. */
export const DEFAULT_OFFER_KEY = "imperium.local.defaultOffer";

export const defaultOfferAnswered = (store: Pick<Storage, "getItem">): boolean => store.getItem(DEFAULT_OFFER_KEY) !== null;

export const answerDefaultOffer = (store: Pick<Storage, "setItem">): void => store.setItem(DEFAULT_OFFER_KEY, "answered");

/**
 * The model to offer as the default: the first one that can run, once a download or a scan found
 * one, while no default is set, local models are on and the offer was not answered.
 */
export function defaultOffer(
  listing: Pick<LocalModelListResult, "default_model" | "local_enabled" | "models">,
  answered: boolean,
): LocalModelRow | null {
  if (answered || listing.default_model || !listing.local_enabled) return null;
  return listing.models.find((row) => row.enabled && !row.problem && (row.loaded || row.placement !== "none")) ?? null;
}
