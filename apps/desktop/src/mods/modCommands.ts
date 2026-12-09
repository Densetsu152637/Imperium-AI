// Commands mods add to the command palette (`contributes.commands` in `mod.json`,
// docs/06-extensibility.md). The daemon checks and lists them (`ModInfo.commands`); the app offers
// one only while the mod is on and something of it is running that can answer: one of its panels'
// sandboxed frames, or the mod itself when it runs in the app's own window. Running a command
// calls the handlers the mod registered for it (`ctx.commands.onRun(id, handler)`): in a frame the
// app posts the request to the frame, which runs the mod's handler there, so a sandboxed mod's
// command runs sandboxed. Pure, so it runs under node's test runner (test/modCommands.test.ts).

import type { ModCommand } from "@imperium/protocol";

type Handler = () => void;

/** What the palette needs of a mod. */
export type CommandMod = { id: string; name: string; commands?: ModCommand[] };

/** A palette entry for a mod's command (the shape of `Command` in commands/registry.ts). */
export type ModCommandEntry = { id: string; group: "actions"; title: string; subtitle: string; keywords: string[]; run: () => void };

const key = (modId: string, commandId: string) => `${modId}\n${commandId}`;

/** The handlers mods registered, and which mods have something running that can answer. */
export class ModCommands {
  private handlers = new Map<string, Set<Handler>>();
  private live = new Map<string, number>();

  /** Registers `handler` for mod `modId`'s command `commandId`; returns how to remove it. */
  on(modId: string, commandId: string, handler: Handler): () => void {
    const name = key(modId, commandId);
    const set = this.handlers.get(name) ?? new Set<Handler>();
    set.add(handler);
    this.handlers.set(name, set);
    return () => {
      set.delete(handler);
      if (set.size === 0 && this.handlers.get(name) === set) this.handlers.delete(name);
    };
  }

  /** Marks something of mod `modId` as running (a frame, or the mod in the main window) until the returned call. */
  attach(modId: string): () => void {
    this.live.set(modId, (this.live.get(modId) ?? 0) + 1);
    let attached = true;
    return () => {
      if (!attached) return;
      attached = false;
      const left = (this.live.get(modId) ?? 1) - 1;
      if (left > 0) this.live.set(modId, left);
      else this.live.delete(modId);
    };
  }

  isLive(modId: string): boolean {
    return (this.live.get(modId) ?? 0) > 0;
  }

  /** Runs every handler registered for the command; a handler that throws is logged, not fatal. Returns how many ran. */
  run(modId: string, commandId: string): number {
    const handlers = [...(this.handlers.get(key(modId, commandId)) ?? [])];
    for (const handler of handlers) {
      try {
        handler();
      } catch (error) {
        console.warn(`[mod ${modId}] command ${commandId} failed`, error);
      }
    }
    return handlers.length;
  }
}

/** The app's one set (each window runs its own copy of the app, and so its own set). */
export const modCommands = new ModCommands();

/** The most of a mod's name the palette shows, in characters. */
export const MOD_NAME_LIMIT = 80;

// Control characters, line and paragraph separators, and the bidirectional marks, embeddings,
// overrides and isolates, which could reorder or hide the label around the name.
const UNSAFE = /[\p{Cc}\p{Zl}\p{Zp}\u200E\u200F\u202A-\u202E\u2066-\u2069]+/gu;

/**
 * A mod's name as the app shows it: the manifest's name is free text, which the daemon does not
 * restrict (doing so would stop existing mods from loading), so it is cleaned here instead:
 * control characters, newlines and bidirectional controls become spaces, runs of white space
 * one space, and the result is cut to {@link MOD_NAME_LIMIT} characters with an ellipsis.
 */
export function modDisplayName(name: string): string {
  const clean = name.replace(UNSAFE, " ").replace(/\s+/g, " ").trim();
  const chars = [...clean];
  if (chars.length === 0) return "(unnamed)";
  return chars.length > MOD_NAME_LIMIT ? `${chars.slice(0, MOD_NAME_LIMIT - 1).join("").trimEnd()}…` : clean;
}

/**
 * A mod command's title as the palette shows it: the mod's title is free text, so it is labelled
 * with the word `Mod` and the mod's cleaned name ({@link modDisplayName}), as in
 * `Mod Counter: Reset the count`. No built-in command's title starts with `Mod `, so a mod cannot
 * pose as one.
 */
export function modCommandTitle(modName: string, title: string): string {
  return `Mod ${modDisplayName(modName)}: ${title}`;
}

/**
 * The palette entries of mods that are on (`enabled`) and running: each command as
 * `mod:<mod>:<command>` under Actions, titled with its mod's name ({@link modCommandTitle}) and
 * the mod's id beside it.
 */
export function modCommandEntries<M extends CommandMod>(
  mods: readonly M[],
  enabled: (mod: M) => boolean,
  commands: ModCommands = modCommands,
): ModCommandEntry[] {
  return mods
    .filter((mod) => enabled(mod) && commands.isLive(mod.id))
    .flatMap((mod) =>
      (mod.commands ?? []).map((command) => ({
        id: `mod:${mod.id}:${command.id}`,
        group: "actions" as const,
        title: modCommandTitle(mod.name, command.title),
        subtitle: `Mod ${mod.id}`,
        keywords: ["mod", mod.id],
        run: () => {
          commands.run(mod.id, command.id);
        },
      })),
    );
}
