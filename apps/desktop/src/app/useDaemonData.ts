// What the daemon reports besides sessions and environments: the model tables, the mods, the
// approvals waiting, the budgets, and what a waiting agent's status line words (a runtime being
// installed, a model being moved). The connection fills these in (connection/).

import { useEffect, useState } from "react";

import type {
  ApprovalInfo,
  BudgetsResult,
  LocalModelListResult,
  ModListResult,
  ModelConfigResult,
  ModelListResult,
  ModelSetConfigParams,
  RuntimeInstallJob,
} from "@imperium/protocol";
import type { DaemonClient, Residency } from "@imperium/client";

import { callAsUser } from "../daemon/userCall";
import { setModelAliases } from "../models/modelNames";
import { hiddenSpecs } from "../models/modelPrefs";
import type { AppSettings } from "../settings/settings";

/** The daemon's data as the window holds it. */
export type DaemonData = ReturnType<typeof useDaemonData>;

/** Holds the daemon's data and publishes the model aliases every view names models by (modelNames.ts). */
export function useDaemonData() {
  const [modelTable, setModelTable] = useState<ModelListResult | null>(null);
  const [localModels, setLocalModels] = useState<LocalModelListResult | null>(null);
  // Every view shows a model by its alias (modelNames.ts).
  useEffect(() => setModelAliases(modelTable?.models ?? [], localModels?.models ?? []), [modelTable, localModels]);
  const [mods, setMods] = useState<ModListResult | null>(null);
  /** llama.cpp being installed (`runtime.install_progress`), named in a waiting agent's status line. */
  const [runtimeInstall, setRuntimeInstall] = useState<RuntimeInstallJob | null>(null);
  /** The latest `model.residency` move made for each local model, which a waiting agent's status line words. */
  const [residency, setResidency] = useState<Residency>({});
  const [approvals, setApprovals] = useState<ApprovalInfo[]>([]);
  /** Where each budget stands (`budgets.get`, then `budgets.changed`), for the session's indicator. */
  const [budgets, setBudgets] = useState<BudgetsResult | null>(null);
  return {
    modelTable,
    setModelTable,
    localModels,
    setLocalModels,
    mods,
    setMods,
    runtimeInstall,
    setRuntimeInstall,
    residency,
    setResidency,
    approvals,
    setApprovals,
    budgets,
    setBudgets,
  };
}

/**
 * Keeps the daemon's copy of the hidden models (`models.hidden`) in step, so agents' list_models
 * leaves them out too. Only the main window writes it, and only when it differs.
 */
export function useHiddenModelsSync(client: DaemonClient | null, isDetached: boolean, modelMarks: AppSettings["modelMarks"]): void {
  const hiddenKey = hiddenSpecs(modelMarks).join("\n");
  useEffect(() => {
    if (!client || isDetached) return;
    const hidden = hiddenKey === "" ? [] : hiddenKey.split("\n");
    let live = true;
    client
      .call<ModelConfigResult>("models.config")
      .then((config) => {
        if (!live || [...(config.hidden ?? [])].sort().join("\n") === hiddenKey) return;
        const params: ModelSetConfigParams = { local: [], table: [], hidden, disabled: null, dry_run: false };
        // Saved model settings are the user's own: the app's own connection.
        return callAsUser(client, "models.set_config", params);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [client, isDetached, hiddenKey]);
}
