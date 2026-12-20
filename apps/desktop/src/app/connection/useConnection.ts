// The window's connection to the daemon: `connect` finds the daemon, wires its notifications to
// the window's state and restores what was running; `useAutoConnect` connects when the window mounts.

import { useCallback, useEffect, useRef, type Dispatch, type RefObject, type SetStateAction } from "react";

import type { EnvironmentInfo, SessionEventParams } from "@imperium/protocol";
import { DaemonClient, applyEvent, type DaemonConnection } from "@imperium/client";

import { findDaemon, rememberDevConnection } from "../../daemon/connection";
import { attachDaemon } from "../../daemon/userCall";
import { loadSettings } from "../../settings/settings";
import type { Status } from "../../shared/ConnectionBanner";
import { sessionOptions } from "../migrateProjects";
import { notificationHandlers } from "./notifications";
import { eventBuffer, listEnvironments, loadDaemonState, showEnvironments } from "./restore";
import type { ConnectionSinks } from "./sinks";

/** The connection as the window uses it. */
export type Connection = {
  /** Connects to `connection`, or to the daemon found (and, in the main window, started) when none is given. */
  connect: (connection?: DaemonConnection) => Promise<void>;
  /** Supersedes any attempt and closes the client (the window is going away). */
  disconnect: () => void;
  /** Sessions this window already follows, so a `session.created` notice for one it started itself does not subscribe twice. */
  known: RefObject<Set<string>>;
};

/** What a window remembers across its connections. */
type ConnectionMemory = { known: { current: Set<string> }; announcedDownloads: { current: Set<string> } };

/** Routes the client's notifications to their handlers and reports a lost connection. Returns the early-event buffer. */
function listen(client: DaemonClient, sinks: ConnectionSinks, memory: ConnectionMemory, live: () => boolean, setStatus: (status: Status) => void) {
  const apply = ({ session_id, agent_id, event }: SessionEventParams) =>
    sinks.setSessions((all) =>
      all[session_id]
        ? { ...all, [session_id]: { ...applyEvent(all[session_id], { agent_id, event }, Date.now(), sessionOptions), updatedAt: Date.now() } }
        : all,
    );
  const events = eventBuffer(apply);
  const handlers = notificationHandlers({ ...sinks, ...memory, client, live, onSessionEvent: events.push });
  client.onNotification((notification) => handlers.get(notification.method)?.(notification.params));
  client.onClose(() => {
    if (live()) setStatus({ kind: "failed", message: "Lost the connection to imperium-core." });
  });
  return events;
}

/**
 * Owns the daemon client of this window. Each connection attempt gets a generation; a superseded
 * attempt (React's development double-mount, a retry) closes its own client instead of adding a
 * second listener. `windowSinks` must hold only stable setters and refs: a connection keeps the ones it
 * was made with.
 */
export function useConnection(windowSinks: ConnectionSinks, setStatus: Dispatch<SetStateAction<Status>>): Connection {
  const { isDetached, modBus } = windowSinks;
  const generation = useRef(0);
  const known = useRef(new Set<string>());
  const migration = useRef<Promise<EnvironmentInfo[]> | null>(null);
  const current = useRef<DaemonClient | null>(null);
  // Downloads already announced, so repeated progress reports for a finished one stay quiet.
  const announcedDownloads = useRef(new Set<string>());
  const latest = useRef(windowSinks);
  latest.current = windowSinks;

  const connect = useCallback(async (connection?: DaemonConnection) => {
    const attempt = ++generation.current;
    const live = () => attempt === generation.current;
    current.current?.close();
    current.current = null;
    attachDaemon(null);
    setStatus({ kind: "connecting" });
    try {
      const target = connection ?? (await findDaemon(!isDetached && loadSettings().autoStartDaemon));
      if (!target) {
        setStatus({ kind: "failed", message: "Enter the daemon's URL and token to connect." });
        return;
      }
      const client = await DaemonClient.connect(target, { client: { name: "imperium-desktop", version: "0.2.0" } });
      if (!live()) {
        client.close();
        return;
      }
      current.current = client;
      // The app's own connection makes the user-only calls; it names this daemon on each one.
      attachDaemon(target, client);
      if (connection) rememberDevConnection(connection);
      const sinks = latest.current;
      const restored = await loadDaemonState(client, sinks, known, live, listen(client, sinks, { known, announcedDownloads }, live, setStatus));
      const envs = await listEnvironments(client, sinks, restored, migration);
      if (!live()) return;
      showEnvironments(client, sinks, envs, restored, live);
      setStatus({ kind: "connected", client });
    } catch (error) {
      if (live()) setStatus({ kind: "failed", message: error instanceof Error ? error.message : String(error) });
    }
  }, [modBus, isDetached]);

  const disconnect = useCallback(() => {
    generation.current++;
    current.current?.close();
    current.current = null;
  }, []);

  return { connect, disconnect, known };
}

/** Connects when the window mounts (and again if `connect` changes); leaving closes the client. */
export function useAutoConnect({ connect, disconnect }: Pick<Connection, "connect" | "disconnect">): void {
  useEffect(() => {
    void connect();
    return disconnect;
  }, [connect, disconnect]);
}
