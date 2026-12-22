// Runs trusted mods in the app's own window (mainContext.ts has the rules and the loader): loads
// each mod that may run here once the daemon has vouched for it, starts it with the app's data,
// stops it when it is turned off or no longer trusted, and draws its panels. Every other mod keeps
// its sandboxed frames (ModFrame.tsx).

import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";

import type { ModInfo, ModListResult } from "@imperium/protocol";

import { insideTauri } from "../daemon/connection";
import { withAttachedDaemon } from "../daemon/userCall";
import { mayRunInMainContext } from "../settings/modTrust";
import {
  loadMainMod,
  panelHosts,
  setMainLoad,
  startMainMod,
  type HostMessage,
  type LoaderDeps,
  type MainHost,
  type MainLoad,
} from "./mainContext";
import { messagesFor, petList, petStrip, REQUEST_PERMISSION, storageSet, storedFor, type ModBus, type ModHost } from "./ModFrame";
import { isUserGesture, recordGesture, selectSession, userIsActing } from "./selectRequest";

/** The app's own loader: the daemon's check through `mod_load_trusted`, then an import from the protocol. */
const appLoader = (): LoaderDeps => ({
  verify: async (id, sha256) => (await withAttachedDaemon(invoke)("mod_load_trusted", { id, sha256 })) as string,
  // `convertFileSrc` escapes slashes, so the protocol's root is taken from it and the path added.
  importModule: (path) => import(/* @vite-ignore */ `${convertFileSrc("", "imperium-mod")}${path}`),
});

/** The data a main-context mod reads, from the app's state (`latest`) and its session events (`bus`). */
function appHost(mod: ModInfo, bus: ModBus, latest: { current: ModHost }, changes: Set<(message: HostMessage) => void>): MainHost {
  return {
    subscribe: (listener) => {
      changes.add(listener);
      const stop = bus.subscribe((params) => messagesFor(mod, params).forEach(listener));
      return () => {
        changes.delete(listener);
        stop();
      };
    },
    request: async (method, params) => {
      const needs = Object.hasOwn(REQUEST_PERMISSION, method) ? REQUEST_PERMISSION[method] : undefined;
      if (!needs) throw new Error(`unknown method ${method}`);
      if (!mod.permissions.includes(needs)) throw new Error(`${method} needs the ${needs} permission`);
      const { sessions, selected, client } = latest.current;
      const daemon = () => {
        if (!client) throw new Error("not connected to imperiumd");
        return client;
      };
      switch (method) {
        case "sessions.list":
          return sessions;
        case "sessions.selected":
          return selected;
        case "sessions.select":
          return selectSession(latest.current, params, mod.id, userIsActing());
        case "pets.list":
          return petList(daemon());
        case "pets.strip":
          return petStrip(daemon(), params);
        case "storage.get":
          return typeof params.key === "string" && Object.hasOwn(storedFor(mod.id), params.key) ? storedFor(mod.id)[params.key] : undefined;
        default:
          storageSet(mod.id, params);
          return undefined;
      }
    },
    render: (panelId, content) => panelHosts.render(mod.id, panelId, content),
  };
}

type Running = { key: string; stop: () => void; changes: Set<(message: HostMessage) => void> };

/**
 * Loads and runs the trusted mods of `mods` that may run in the app's window (`enabled` says
 * whether each is on). Answers each such mod's standing (loading until the daemon has answered);
 * a mod not in the answer runs sandboxed.
 * Outside the desktop app (a browser preview) every mod runs sandboxed.
 */
export function useMainContextMods(
  mods: ModListResult | null,
  enabled: (mod: ModInfo) => boolean,
  bus: ModBus,
  host: ModHost,
): Record<string, MainLoad> {
  const [loads, setLoads] = useState<Record<string, MainLoad>>({});
  const latest = useRef(host);
  latest.current = host;
  const running = useRef(new Map<string, Running>());
  const eligible = insideTauri() ? (mods?.mods ?? []).filter((mod) => mayRunInMainContext(mod, enabled(mod))) : [];
  const wanted = eligible.map((mod) => `${mod.id}\n${mod.sha256 ?? ""}`).join("\n");

  useEffect(() => {
    let live = true;
    const keep = new Set(eligible.map((mod) => mod.id));
    const show = (id: string, load: MainLoad | null) => {
      setMainLoad(id, load);
      setLoads((current) => {
        const next = { ...current };
        if (load) next[id] = load;
        else delete next[id];
        return next;
      });
    };
    // Mods no longer trusted, on or unchanged stop here.
    for (const [id, run] of running.current) {
      const mod = eligible.find((candidate) => candidate.id === id);
      if (!keep.has(id) || `${id}\n${mod?.sha256 ?? ""}` !== run.key) {
        run.stop();
        running.current.delete(id);
        panelHosts.forget(id);
        if (!keep.has(id)) show(id, null);
      }
    }
    for (const mod of eligible) {
      const key = `${mod.id}\n${mod.sha256 ?? ""}`;
      if (running.current.get(mod.id)?.key === key) continue;
      show(mod.id, { state: "loading" });
      void loadMainMod(mod, true, appLoader()).then((loaded) => {
        if (!live || running.current.has(mod.id)) return;
        if (!loaded) return show(mod.id, null);
        if (!loaded.ok) return show(mod.id, { state: "refused", reason: loaded.reason });
        const changes = new Set<(message: HostMessage) => void>();
        const started = startMainMod(mod, loaded.definition, appHost(mod, bus, latest, changes));
        if (started.load.state === "running") running.current.set(mod.id, { key, stop: started.stop, changes });
        show(mod.id, started.load);
      });
    }
    return () => {
      live = false;
    };
    // `wanted` names exactly the mods and contents this depends on.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [wanted, bus]);

  // Sessions and the selection are pushed as they are to a frame (`sessions.changed`).
  useEffect(() => {
    const payload = { sessions: host.sessions, selected: host.selected };
    for (const run of running.current.values()) run.changes.forEach((listener) => listener({ kind: "sessions.changed", payload }));
  }, [host.sessions, host.selected]);

  // Everything stops with the window.
  useEffect(
    () => () => {
      for (const run of running.current.values()) run.stop();
      running.current.clear();
    },
    [],
  );

  // A mod that may run here is never shown in a frame, not even before its load starts.
  return Object.fromEntries(eligible.map((mod) => [mod.id, loads[mod.id] ?? ({ state: "loading" } as MainLoad)]));
}

/** One panel of a main-context mod: the element it renders into, or why it is not running. */
export function MainContextPanel({ modId, panelId, load }: { modId: string; panelId: string; load: MainLoad }) {
  const target = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (load.state !== "running" || !target.current) return;
    return panelHosts.mount(modId, panelId, target.current);
  }, [modId, panelId, load.state]);
  // The user's own presses inside this panel, each good for one `sessions.select`.
  useEffect(() => {
    const element = target.current;
    if (!element) return;
    const gesture = (event: Event) => {
      if (isUserGesture(event as PointerEvent & KeyboardEvent)) recordGesture(modId);
    };
    element.addEventListener("pointerup", gesture, true);
    element.addEventListener("keydown", gesture, true);
    return () => {
      element.removeEventListener("pointerup", gesture, true);
      element.removeEventListener("keydown", gesture, true);
    };
  }, [modId, load.state]);
  if (load.state === "loading") return <p className="mod-main-status">Checking this mod with Imperium Core…</p>;
  if (load.state === "refused") return <p className="mod-main-status">This trusted mod was not loaded: {load.reason}</p>;
  return <div ref={target} className="mod-main" />;
}
