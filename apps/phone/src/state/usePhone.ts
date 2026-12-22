import { DaemonClient } from "@imperium/client";
import type { ApprovalListResult, ApprovalRespondResult, SessionListResult } from "@imperium/protocol";
import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";

import { describe } from "../bridge/errors.ts";
import type { BridgeEvent, Native } from "../bridge/native.ts";
import { TauriTransport } from "../bridge/transport.ts";
import type { PairingEntry } from "../pairing.tsx";
import { INITIAL, reducePhone, type PhoneState } from "./phone.ts";

export type Phone = {
  state: PhoneState;
  /** Why the app itself does not work (its native side did not answer). */
  failure: string | null;
  /** The client for a computer's present connection; `null` while there is none. */
  client: (computer: string) => DaemonClient | null;
  select: (computer: string) => void;
  /** Asks the computer for its requests and sessions again. */
  refresh: (computer: string) => void;
  reconnect: (computer: string) => void;
  pair: (entry: PairingEntry, device: string) => Promise<void>;
  unpair: (computer: string) => Promise<void>;
  respond: (computer: string, approval: number, approve: boolean) => Promise<void>;
  dismiss: (computer: string, approval: number) => void;
};

type Connection = { transport: TauriTransport; client: DaemonClient };

/** The paired computers, kept up to date from the native side's events. */
export function usePhone(native: Native): Phone {
  const [state, dispatch] = useReducer(reducePhone, INITIAL);
  const [failure, setFailure] = useState<string | null>(null);
  const connectionsRef = useRef(new Map<string, Connection>());

  const client = useCallback((computer: string) => connectionsRef.current.get(computer)?.client ?? null, []);

  const refresh = useCallback(
    (computer: string) => {
      const connected = client(computer);
      if (!connected) return;
      dispatch({ type: "loading", computer });
      // An answer over a connection that is gone says nothing about the present one.
      const isCurrent = () => client(computer) === connected;
      Promise.all([connected.call<ApprovalListResult>("approvals.list"), connected.call<SessionListResult>("session.list")]).then(
        ([{ approvals }, { sessions }]) => {
          if (isCurrent()) dispatch({ type: "loaded", computer, approvals, sessions });
        },
        (reason: unknown) => {
          if (isCurrent()) dispatch({ type: "load_failed", computer, message: describe(reason) });
        },
      );
    },
    [client],
  );

  const reconnect = useCallback(
    (computer: string) => {
      native.reconnect(computer).catch((reason: unknown) => setFailure(describe(reason)));
    },
    [native],
  );

  useEffect(() => {
    const connections = connectionsRef.current;
    const onEvent = (event: BridgeEvent) => {
      if (event.type === "notification") {
        connections.get(event.computer)?.transport.receive(event.method, event.params);
        // A followed session applies its own events; they are many, and the lists do not show them.
        if (event.method !== "session.event") {
          dispatch({ type: "notified", computer: event.computer, method: event.method, params: event.params, at: Date.now() });
        }
        return;
      }
      const { id, status } = event.computer;
      connections.get(id)?.transport.lost();
      connections.delete(id);
      if (status === "connected") {
        const transport = new TauriTransport(native, id);
        connections.set(id, { transport, client: new DaemonClient(transport) });
      }
      dispatch({ type: "status", view: event.computer });
      if (status === "connected") refresh(id);
    };
    const stop = native.subscribe(onEvent, (error) => setFailure(describe(error)));
    native.computers().then(
      (views) => dispatch({ type: "listed", views }),
      (reason: unknown) => setFailure(describe(reason)),
    );
    return stop;
  }, [native, refresh]);

  // A phone that slept has lost its connections without knowing it: check them on coming back.
  const ids = (state.computers ?? []).filter(({ view }) => view.status !== "unpaired" && view.status !== "certificate_changed").map(({ view }) => view.id);
  const idsRef = useRef(ids);
  idsRef.current = ids;
  useEffect(() => {
    const onVisible = () => {
      if (document.visibilityState === "visible") idsRef.current.forEach(reconnect);
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => document.removeEventListener("visibilitychange", onVisible);
  }, [reconnect]);

  return useMemo(
    () => ({
      state,
      failure,
      client,
      refresh,
      reconnect,
      select: (computer) => dispatch({ type: "selected", computer }),
      pair: async (entry, device) => {
        dispatch({ type: "paired", view: await native.pair(entry, device) });
      },
      unpair: async (computer) => {
        await native.unpair(computer);
        connectionsRef.current.get(computer)?.transport.lost();
        connectionsRef.current.delete(computer);
        dispatch({ type: "forgotten", computer });
      },
      respond: async (computer, approval, approve) => {
        const connected = client(computer);
        if (!connected) throw new Error("this computer is not connected");
        const { found } = await connected.call<ApprovalRespondResult>("approvals.respond", { id: approval, approve });
        // On another connection the number may already be another request's.
        if (client(computer) === connected) dispatch({ type: "answered", computer, approval, found });
      },
      dismiss: (computer, approval) => dispatch({ type: "dismissed", computer, approval }),
    }),
    [state, failure, client, refresh, reconnect, native],
  );
}
