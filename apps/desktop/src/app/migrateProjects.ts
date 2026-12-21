// The one-time move from project folders to environments, made on the first connection after the
// upgrade: each folder known from before becomes an environment of its own, keeping its icon.

import type { EnvironmentInfo, EnvironmentListResult } from "@imperium/protocol";
import type { DaemonClient, SessionOptions } from "@imperium/client";

import { projectName, sameFolder, type ProjectIcons } from "../environments/projectIcons";
import { getLayout, updateLayout } from "../layout/state";
import { modelAliases, modelName } from "../models/modelNames";
import { cleanName } from "../sessions/agents";
import { foldersFromBefore } from "./foldersFromBefore";

/** What the shared session logic takes from the app: models are named by their aliases (modelNames.ts). */
export const sessionOptions: SessionOptions = { modelName: (model) => modelName(modelAliases(), model) };

/** The migration under way in a window, shared by its connections so a double mount migrates once. */
export type MigrationRef = { current: Promise<EnvironmentInfo[]> | null };

/** Makes `folder` an environment unless one of `envs` already has it; a folder the daemon refuses is left behind. */
async function adoptFolder(client: DaemonClient, envs: EnvironmentInfo[], folder: string, icons: ProjectIcons): Promise<EnvironmentInfo[]> {
  if (envs.some((env) => env.folders[0] && sameFolder(env.folders[0], folder))) return envs;
  const choice = icons.iconFor(folder);
  try {
    const made = await client.call<EnvironmentInfo>("environments.create", {
      // A folder name with a character the daemon refuses is cleaned, not left behind.
      name: cleanName(projectName(folder), "Project"),
      icon: choice.icon,
      color: choice.color,
      folders: [folder],
    });
    return [...envs, made];
  } catch (error) {
    // A folder that no longer exists is left behind.
    console.warn(`could not make ${folder} an environment`, error);
    return envs;
  }
}

/**
 * Lists the environments. The first time, each project folder opened here before environments
 * becomes an environment of its own, keeping its icon.
 */
export function migrateProjects(client: DaemonClient, icons: ProjectIcons, migrationRef: MigrationRef): Promise<EnvironmentInfo[]> {
  const list = async () => (await client.call<EnvironmentListResult>("environments.list")).environments;
  if (getLayout().environmentsMigrated) return list();
  // React's development double-mount connects twice; migrate once.
  migrationRef.current ??= (async () => {
    const listed = await list();
    const layout = getLayout();
    // Only folders the user opened here before environments; never session folders (foldersFromBefore.ts).
    const folders = foldersFromBefore(layout);
    // One folder at a time, in order: a folder listed twice becomes one environment.
    const envs = await folders.reduce<Promise<EnvironmentInfo[]>>(
      async (soFar, folder) => adoptFolder(client, await soFar, folder, icons),
      Promise.resolve(listed),
    );
    updateLayout({ environmentsMigrated: true });
    return envs;
  })().finally(() => {
    migrationRef.current = null;
  });
  return migrationRef.current;
}
