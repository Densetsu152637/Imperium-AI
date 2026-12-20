// The panels on the left by default: the environments and the sessions.

import { Plus } from "lucide-react";

import { IconButton } from "../../components/IconButton";
import type { PanelSpec } from "../../layout/Columns";
import { EnvironmentsPanel, SessionSortSelect, SessionsPanel } from "../../panels/NavigationPanels";
import type { PanelCtx } from "./context";

/** The Environments panel: pick one to scope the sessions, or make a new one. */
export const environmentsPanel = ({ state, workspace }: PanelCtx): PanelSpec => {
  const { client, envs, store, overlays } = state;
  const { showEnvironment, envActions } = workspace;
  return {
    id: "projects",
    title: "Environments",
    actions: (
      <IconButton
        icon={Plus}
        size="sm"
        className="panel-tool"
        onClick={() => overlays.setEnvWindow({ id: null })}
        disabled={!client}
        label="New environment"
        tooltip={client ? undefined : "New environment: Imperium Core is not connected"}
      />
    ),
    body: (
      <EnvironmentsPanel
        environments={envs.environments}
        selected={envs.envId}
        connected={!!client}
        onNew={() => overlays.setEnvWindow({ id: null })}
        onSelect={(next) => {
          showEnvironment(next);
          store.setSelected(null);
        }}
        actions={envActions}
      />
    ),
  };
};

/** The Sessions panel: the list, its sort and the way to a new session. */
export const sessionsPanel = ({ state, actions, workspace }: PanelCtx): PanelSpec => {
  const { client, envs, store, overlays, sessionSort, setSessionSort } = state;
  const { newSessionView, selectSession, setSessionPinned, setSessionArchived, renameSession, exportSessionTranscript, openSearchHit } = actions;
  return {
    id: "sessions",
    title: "Sessions",
    actions: (
      <>
        <SessionSortSelect sort={sessionSort} onSort={setSessionSort} />
        <IconButton
          icon={Plus}
          size="sm"
          className="panel-tool"
          onClick={newSessionView}
          disabled={!client}
          label="New session"
          tooltip={client ? "New session: choose its options and write the first message in the middle panel" : "New session: Imperium Core is not connected"}
        />
      </>
    ),
    body: (
      <SessionsPanel
        sessions={store.allSessions}
        environments={envs.environments}
        scope={envs.envView ? envs.environment : null}
        selected={store.selected}
        sort={sessionSort}
        onSelect={selectSession}
        onSetPinned={setSessionPinned}
        onSetArchived={setSessionArchived}
        onDelete={overlays.setDeleting}
        onRename={renameSession}
        onExport={exportSessionTranscript}
        onShowEnvironment={workspace.showEnvironment}
        onShowAll={() => envs.setEnvView(false)}
        client={client}
        onOpenHit={openSearchHit}
        connected={!!client}
        onNew={newSessionView}
      />
    ),
  };
};
