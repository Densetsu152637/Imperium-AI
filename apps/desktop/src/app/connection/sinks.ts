// What a daemon connection writes to: the window's state setters and the refs its notification
// handlers read. The connection depends on this narrow shape, not on the hooks that own the state.

import type { Dispatch, RefObject, SetStateAction } from "react";

import type {
  ApprovalInfo,
  BudgetsResult,
  EnvironmentInfo,
  LocalModelListResult,
  ModListResult,
  ModelListResult,
  RuntimeInstallJob,
} from "@imperium/protocol";
import type { Residency, SessionState } from "@imperium/client";
import type { Toast } from "@imperium/ui";

import type { ProjectIcons } from "../../environments/projectIcons";
import type { ModBus } from "../../mods/ModFrame";
import type { AppSettings } from "../../settings/settings";

type Setter<T> = Dispatch<SetStateAction<T>>;

/** The state a connection fills in and the refs its handlers read; every member is stable across renders. */
export type ConnectionSinks = {
  /** Whether this window shows one detached panel: such a window never raises system notices. */
  isDetached: boolean;
  modBus: ModBus;
  settingsRef: RefObject<AppSettings>;
  sessionsRef: RefObject<Record<string, SessionState>>;
  folderIconsRef: RefObject<ProjectIcons>;
  /** Failures already shown, by key, so a repeat inside its window stays quiet. */
  failureMemory: RefObject<Map<string, number>>;
  setSessions: Setter<Record<string, SessionState>>;
  setSelected: Setter<string | null>;
  setAgentView: Setter<{ sessionId: string; agentId: string } | null>;
  setDeleting: Setter<string | null>;
  setApprovals: Setter<ApprovalInfo[]>;
  setBudgets: Setter<BudgetsResult | null>;
  setFailureToasts: Setter<Toast[]>;
  setEnvironments: Setter<EnvironmentInfo[]>;
  setGitEnvironments: Setter<string[]>;
  setEnvId: Setter<string | null>;
  setRuntimeInstall: Setter<RuntimeInstallJob | null>;
  setResidency: Setter<Residency>;
  setModelTable: Setter<ModelListResult | null>;
  setLocalModels: Setter<LocalModelListResult | null>;
  setMods: Setter<ModListResult | null>;
};
