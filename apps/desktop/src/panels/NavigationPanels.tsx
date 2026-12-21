// The Environments and Sessions panels on the left. An environment is a named set of folders;
// its sessions' tools may use every folder, and the first is the working directory. Each row
// is an icon and a title with a "more" menu; environments are created and edited in the
// environment window (EnvironmentWindow.tsx). A session row is one line: a status dot, its title,
// and how long ago it was active, with the rest in its tooltip; double-click the title, or use
// the "more" menu, to rename it. Pinned environments and sessions come first;
// archived sessions are kept apart in a collapsed Archived group at the bottom. A search box above
// the sessions searches what was said and done in them (SessionSearch.tsx).

import { Archive, ArrowLeft, FolderOpen, Pencil, Pin, PinOff, Trash } from "lucide-react";
import { useState, type ReactNode } from "react";

import type { EnvironmentInfo, SessionStatus } from "@imperium/protocol";

import { EmptyState } from "@imperium/ui";
import { Menu } from "../components/Menu";
import { environmentById } from "../environments/byId";
import { Select } from "../components/Select";
import { ProjectIcon, environmentIcon, sameFolder } from "../environments/projectIcons";
import type { SearchClient } from "../sessions/sessionSearch";
import { useJoined } from "../shared/joined.ts";
import { nestBranches } from "../sessions/branches";
import { sessionTitle, type SessionState } from "@imperium/client";
import { SessionRow, type SessionRowActions } from "./SessionRow";
import { SessionSearch } from "./SessionSearch";

/** The environment a session works in: the one it names, else the one whose first folder it uses. */
export function environmentOf(session: SessionState, environments: EnvironmentInfo[]): EnvironmentInfo | null {
  const id = session.summary.environment_id;
  if (id) return environmentById(environments, id);
  return environments.find((env) => env.folders[0] && sameFolder(env.folders[0], session.summary.project_dir)) ?? null;
}

/** Home first, then pinned environments, otherwise in the daemon's order (creation). */
export function sortEnvironments(environments: EnvironmentInfo[]): EnvironmentInfo[] {
  return environments
    .map((env, index) => ({ env, index }))
    .sort(
      (a, b) =>
        Number(!!b.env.builtin) - Number(!!a.env.builtin) ||
        Number(!!b.env.pinned) - Number(!!a.env.pinned) ||
        a.index - b.index,
    )
    .map(({ env }) => env);
}

/** What an empty list says while the daemon is away: why it is empty and where the next step is. */
export const NOT_CONNECTED_BODY = "Imperium Core is not connected. Reconnect from the bar at the top of the window.";

export type EnvironmentActions = {
  onEdit: (id: string) => void;
  onSetPinned: (env: EnvironmentInfo, pinned: boolean) => void;
  onDelete: (id: string) => void;
};

export function EnvironmentsPanel({
  environments,
  selected,
  connected,
  onSelect,
  onNew,
  actions,
}: {
  environments: EnvironmentInfo[];
  selected: string | null;
  connected: boolean;
  onSelect: (id: string) => void;
  /** Opens the environment window for a new one; the empty state offers it while connected. */
  onNew?: () => void;
  actions: EnvironmentActions;
}) {
  // Only an environment added while the list is showing fades in (docs/22, Motion).
  const joined = useJoined(environments.map((env) => env.id));
  if (environments.length === 0) {
    return (
      <div className="environments">
        <EmptyState
          icon={FolderOpen}
          title={connected ? "No environments yet" : "No environments known yet"}
          body={connected ? "An environment is a set of folders the agents work in." : NOT_CONNECTED_BODY}
          action={
            connected && onNew ? (
              <button type="button" className="primary" onClick={onNew}>
                Create an environment
              </button>
            ) : undefined
          }
        />
      </div>
    );
  }
  return (
    <div className="environments">
      <ul className="list" aria-label="Environments">
        {sortEnvironments(environments).map((env) => {
          const isSelected = env.id === selected;
          return (
            <li key={env.id} className={joined.has(env.id) ? "joined" : undefined}>
              <div className="row nav-row">
                <button
                  className={`row-main nav-row-main${isSelected ? " selected" : ""}`}
                  aria-current={isSelected ? "true" : undefined}
                  title={
                    env.folders.length
                      ? env.folders.join("\n")
                      : env.builtin
                        ? "Home: no project folders; sessions work in their own scratch folders"
                        : "No folders yet"
                  }
                  onClick={() => onSelect(env.id)}
                  onDoubleClick={() => connected && actions.onEdit(env.id)}
                >
                  <ProjectIcon choice={environmentIcon(env)} />
                  <span className="name">{env.name}</span>
                  {env.pinned && <Pin className="pin-mark" aria-label="Pinned" />}
                </button>
                <Menu
                  label={`More for ${env.name}`}
                  items={[
                    { label: "Edit", icon: Pencil, onSelect: () => actions.onEdit(env.id), disabled: !connected },
                    env.pinned
                      ? { label: "Unpin", icon: PinOff, onSelect: () => actions.onSetPinned(env, false), disabled: !connected }
                      : { label: "Pin", icon: Pin, onSelect: () => actions.onSetPinned(env, true), disabled: !connected },
                    ...(env.builtin
                      ? []
                      : [{ label: "Delete…", icon: Trash, danger: true, onSelect: () => actions.onDelete(env.id), disabled: !connected }]),
                  ]}
                />
              </div>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export type SessionSort = "recent" | "environment" | "status";

const SORT_OPTIONS: { value: SessionSort; label: string }[] = [
  { value: "recent", label: "Recent" },
  { value: "environment", label: "By environment" },
  { value: "status", label: "By status" },
];

/** The Sessions panel's sort, shown in the panel header beside the New session (+) button. */
export function SessionSortSelect({ sort, onSort }: { sort: SessionSort; onSort: (sort: SessionSort) => void }) {
  return (
    <Select
      aria-label="Sort sessions"
      className="sessions-sort"
      value={sort}
      onChange={(value) => onSort(value as SessionSort)}
      options={SORT_OPTIONS}
    />
  );
}

/** Status groups, in the order they are shown. */
const STATUS_GROUPS: { label: string; statuses: SessionStatus[] }[] = [
  { label: "Waiting for approval", statuses: ["needs_attention"] },
  { label: "Active", statuses: ["working", "watching"] },
  { label: "Paused", statuses: ["paused"] },
  { label: "Idle", statuses: ["idle"] },
  { label: "Merged", statuses: ["merged"] },
];

/** An environment's persistent agent first, then pinned sessions, then the most recently active. */
export function sortSessions(sessions: SessionState[]): SessionState[] {
  return [...sessions].sort(
    (a, b) =>
      Number(!!b.summary.persistent) - Number(!!a.summary.persistent) ||
      Number(!!b.summary.pinned) - Number(!!a.summary.pinned) ||
      b.updatedAt - a.updatedAt,
  );
}

type Group = { key: string; label: string | null; env?: EnvironmentInfo | null; sessions: SessionState[] };

/** The sessions as headed groups (one unheaded group for Recent). */
export function groupSessions(sessions: SessionState[], environments: EnvironmentInfo[], sort: SessionSort): Group[] {
  const sorted = sortSessions(sessions);
  if (sort === "status") {
    return STATUS_GROUPS.map(({ label, statuses }) => ({
      key: label,
      label,
      sessions: sorted.filter((s) => statuses.includes(s.status)),
    })).filter((group) => group.sessions.length > 0);
  }
  if (sort === "environment") {
    const groups: Group[] = sortEnvironments(environments).map((env) => ({
      key: env.id,
      label: env.name,
      env,
      sessions: sorted.filter((s) => environmentOf(s, environments)?.id === env.id),
    }));
    groups.push({
      key: "none",
      label: "No environment",
      env: null,
      sessions: sorted.filter((s) => !environmentOf(s, environments)),
    });
    return groups.filter((group) => group.sessions.length > 0);
  }
  return [{ key: "all", label: null, sessions: sorted }];
}

/** While the panel shows one environment's sessions: the way back to all of them, and which environment it is. */
function ScopeBar({ scope, onShowAll }: { scope: EnvironmentInfo; onShowAll: () => void }) {
  return (
    <div className="sessions-toolbar">
      <div className="sessions-scope">
        <button className="back" onClick={onShowAll}>
          <ArrowLeft aria-hidden="true" /> All sessions
        </button>
        <span className="scope-name" title={scope.folders.join("\n")}>
          <ProjectIcon choice={environmentIcon(scope)} size="small" />
          <span>{scope.name}</span>
        </span>
      </div>
    </div>
  );
}

/** The archived sessions: a group that stays folded until asked for. */
function ArchivedSessions({ count, children }: { count: number; children: ReactNode }) {
  return (
    <details className="session-group archived-sessions">
      <summary className="session-group-label">
        <Archive aria-hidden="true" />
        <span>Archived</span>
        <span className="session-group-count">{count}</span>
      </summary>
      <ul className="list" aria-label="Archived sessions">
        {children}
      </ul>
    </details>
  );
}

/** What the Sessions panel takes. */
type SessionsPanelProps = {
  /** Every session; filtered to `scope` when one is given. */
  sessions: SessionState[];
  environments: EnvironmentInfo[];
  scope: EnvironmentInfo | null;
  selected: string | null;
  /** How active sessions are grouped; the header's `SessionSortSelect` sets it. */
  sort: SessionSort;
  onSelect: (sessionId: string) => void;
  onSetPinned: (sessionId: string, pinned: boolean) => void;
  /** Archives a session (`true`) or resumes an archived one. */
  onSetArchived: (sessionId: string, archived: boolean) => void;
  /** Asks to delete a session for good (the app confirms first); no Delete item without it. */
  onDelete?: (sessionId: string) => void;
  /** Renames a session; an empty title lets it be titled automatically again. */
  onRename: (sessionId: string, title: string) => void;
  /** Exports a session's transcript (running or archived) as Markdown or JSON; no export items without it. */
  onExport?: (sessionId: string, format: "markdown" | "json") => void;
  onShowEnvironment: (id: string) => void;
  onShowAll: () => void;
  /** Searches sessions; no search box without one. */
  client?: SearchClient | null;
  /** Opens a session at a search hit's history event. */
  onOpenHit?: (sessionId: string, eventIndex: number) => void;
  /** Whether the daemon is connected: a new session needs it. */
  connected?: boolean;
  /** Opens the new-session view; the empty state offers it while connected. */
  onNew?: () => void;
};

export function SessionsPanel({
  sessions,
  environments,
  scope,
  selected,
  sort,
  onSelect,
  onSetPinned,
  onSetArchived,
  onDelete,
  onRename,
  onExport,
  onShowEnvironment,
  onShowAll,
  client = null,
  onOpenHit,
  connected = true,
  onNew,
}: SessionsPanelProps) {
  const [searchActive, setSearching] = useState(false);
  // The session whose title is being edited in place.
  const [renaming, setRenaming] = useState<string | null>(null);
  // Only a session that arrives while the list is showing fades in (docs/22, Motion).
  const joined = useJoined(sessions.map((session) => session.summary.session_id));
  // While a query is entered, its results stand in for the list.
  const searching = searchActive && !!client && !!onOpenHit;
  const inScope = scope ? sessions.filter((s) => environmentOf(s, environments)?.id === scope.id) : sessions;
  const active = inScope.filter((s) => !s.summary.archived);
  const archived = sortSessions(inScope.filter((s) => s.summary.archived)).sort(
    (a, b) => (b.summary.archived_at ?? 0) - (a.summary.archived_at ?? 0),
  );
  // Within one environment, grouping by environment would be a single group.
  const groups = groupSessions(active, environments, scope && sort === "environment" ? "recent" : sort);

  const actions: SessionRowActions = { onSelect, onSetPinned, onSetArchived, onDelete, onRename, onExport, onShowEnvironment };
  /** The title of the session a branch came from, for a row's hover text. */
  const titleOf = (sessionId: string): string | null => {
    const source = sessions.find((s) => s.summary.session_id === sessionId);
    return source ? sessionTitle(source) : null;
  };
  const row = ({ session, depth }: { session: SessionState; depth: number }) => {
    const id = session.summary.session_id;
    const env = environmentOf(session, environments);
    return (
      <SessionRow
        key={id}
        session={session}
        depth={depth}
        env={env}
        inScope={!!env && scope?.id === env.id}
        selected={id === selected}
        joined={joined.has(id)}
        renaming={renaming === id}
        onRenaming={(on) => setRenaming(on ? id : null)}
        titleOf={titleOf}
        actions={actions}
      />
    );
  };

  return (
    <div className="sessions">
      {scope && <ScopeBar scope={scope} onShowAll={onShowAll} />}
      {client && onOpenHit && (
        <SessionSearch
          client={client}
          environmentId={scope?.id ?? null}
          onOpen={onOpenHit}
          onActiveChange={setSearching}
        />
      )}
      {searching ? null : active.length === 0 ? (
        <EmptyState
          title={scope ? "No sessions in this environment" : "No sessions yet"}
          body={connected ? undefined : NOT_CONNECTED_BODY}
          action={
            connected && onNew ? (
              <button type="button" className="primary" onClick={onNew}>
                Start a session
              </button>
            ) : undefined
          }
        />
      ) : (
        groups.map((group) => (
          <section key={group.key} className="session-group" aria-label={group.label ?? undefined}>
            {group.label && (
              <h3 className="session-group-label">
                {group.env && <ProjectIcon choice={environmentIcon(group.env)} size="small" />}
                <span>{group.label}</span>
                <span className="session-group-count">{group.sessions.length}</span>
              </h3>
            )}
            <ul
              className="list"
              aria-label={group.label ?? (scope ? `Sessions in ${scope.name}` : "All sessions")}
            >
              {nestBranches(group.sessions).map(row)}
            </ul>
          </section>
        ))
      )}
      {!searching && archived.length > 0 && <ArchivedSessions count={archived.length}>{nestBranches(archived).map(row)}</ArchivedSessions>}
    </div>
  );
}
