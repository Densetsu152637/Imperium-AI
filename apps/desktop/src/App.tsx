// Connects to the daemon and arranges the default view: Environments and Sessions stacked on the
// left, the session spanning the middle, agents, models, and telemetry stacked on the right.
// The workspace is always shown: while the daemon is away, a banner offers to start or reach it
// and the lists show what was last known, and the layout reopens as the user left it.
// Any panel can be detached into a window of its own, which runs this same component with
// `?panel=<id>`: it connects to the daemon itself but shows only that panel. The main window
// owns the layout and the list of detached panels; see panelWindows.ts.

import { Check, Cpu, PackageSearch, PanelLeft, PanelRight, Plug, Plus, Puzzle, Settings } from "lucide-react";
import { useEffect, useRef } from "react";


import {
  sessionTitle,
} from "@imperium/client";
import { addColumn, reconcile, removeColumn, sameArrangement, visibleColumns, type Arrangement, type DropTarget } from "./layout/arrangement";
import { classifyColumns, foldColumns } from "./layout/fold";
import { Columns, type PanelSpec } from "./layout/Columns";
import { SheetBehaviour, SheetScrim } from "./layout/Sheet";
import { PanelWindow } from "./layout/PanelWindow";
import { getLayout, resetLayout } from "./layout/state";
import { applyMove, panelMoves } from "./layout/moves";
import { activeModules, canHost, dropPanel, sameModules, type Modules } from "./layout/placement";
import { makePreset, missingMods, parsePreset, presetFileName, presetText } from "./layout/presets";
import { clearOverride, DEFAULT_CLOSED, DEFAULT_SHAPE, editShape, saveOverride, usingRepoLayout } from "./layout/shapes";
import { RepoLayoutBadge } from "./layout/RepoLayoutBadge";
import { updateNotice } from "./shared/attention";
import { focusMainWindow, notify, onNoticeOpened } from "./shared/notify";
import { FailureToasts } from "./shared/FailureToasts";
import {
  EnvironmentsPanel,
  SessionSortSelect,
  SessionsPanel,
  environmentOf,
  groupSessions,
} from "./panels/NavigationPanels";
import { saveTextFile } from "./sessions/exportSession";
import { DeleteSessionDialog } from "./panels/DeleteSessionDialog";
import { SessionPanel } from "./panels/SessionPanel";
import { ComparePanel } from "./panels/ComparePanel";
import { branchRun, comparisonMembers, comparisonOpen } from "./sessions/branches";
import { MergeDialog } from "./sessions/MergeDialog";
import { NewSessionPanel } from "./panels/NewSessionPanel";
import { AgentsPanel } from "./panels/AgentsPanel";
import { ReviewPanel } from "./panels/ReviewPanel";
import { AgentView } from "./panels/AgentView";
import { ModFrame } from "./mods/ModFrame";
import { MainContextPanel } from "./mods/MainContextHost";
import { modCommandEntries } from "./mods/modCommands";
import { ApprovalsPanel } from "./panels/ApprovalsPanel";
import { BrowserPanel } from "./panels/BrowserPanel";
import { FilesPanel } from "./panels/FilesPanel";
import { filesMenu } from "./files/menu.ts";
import { onOpenRequest, setOpenAtSession } from "./files/openAt.ts";
import { useFiles } from "./files/useFiles.ts";
import { PreviewPanel } from "./panels/PreviewPanel";
import { localEnabled } from "./models/localModels";
import { CloudModelPicker } from "./panels/CloudModelPicker";
import { ModelsPanel } from "./panels/ModelsPanel";
import { TelemetryPanel } from "./panels/TelemetryPanel";
import { ResourcesPanel } from "./panels/ResourcesPanel";
import { UsagePanel } from "./panels/UsagePanel";
import { WorktreesPanel } from "./panels/WorktreesPanel";
import { environmentById } from "./environments/byId";
import {
  ChangeSettingsContext,
  modEnabled,
  resolvedTheme,
  SettingsContext,
} from "./settings/settings";
import { SettingsWindow } from "./settings/SettingsWindow";
import { PANELS_ICON, SETTINGS_SECTIONS } from "./settings/sections";
import { appCommands } from "./commands/appCommands";
import { formatShortcut } from "./commands/registry";
import { anyModalOpen } from "./tour/tourSteps";
import { adjacentSession, listedIds } from "./sessions/cycle";
import { bindingFor, isCapturing, PANEL_SHORTCUTS, triggers, type ShortcutId } from "./settings/shortcuts";
import { CommandPalette, useRegisterCommands } from "./commands/CommandPalette";
import { FirstUseTips } from "./tour/FirstUseTips";
import { Tour } from "./tour/Tour";
import { HelpMenu } from "./tour/HelpMenu";
import { useTour } from "./tour/useTour";
import { listenPanelEvents, openPanelWindow } from "./shared/panelWindows";
import { ConnectorsWindow } from "./connectors/ConnectorsWindow";
import { PluginsWindow } from "./plugins/PluginsWindow";
import { EnvironmentWindow } from "./environments/EnvironmentWindow";
import { ModelConfigDialog } from "./models/ModelConfigDialog";
import { ModelBrowser } from "./models/browser/ModelBrowser";
import { DownloadTray } from "./models/downloads/DownloadTray";
import { UpdateControl } from "./shared/UpdateControl";
import { ConnectionBanner } from "./shared/ConnectionBanner";
import { Badge } from "@imperium/ui";
import { IconButton } from "./components/IconButton";
import { Menu } from "./components/Menu";
import { userCaller } from "./daemon/userCall";

import { PANELS } from "./app/panelCatalog";
import { useSessionActions } from "./app/sessions/useSessionActions";
import { useAppState } from "./app/useAppState";
import { workspaceActions } from "./app/workspaceActions";
import { useDaemonLink } from "./app/useDaemonLink";

export function App() {
  const state = useAppState();
  const { settingsModel, detachedId, isDetached, status, client, store, envs, sessionSort, setSessionSort, layout, overlays, fold: foldState, updates, data, modBus, failures, confirmDialog, confirm } = state;
  const { settings, settingsRef, updateSettings, changeSettings } = settingsModel;
  const { sessions, setSessions, sessionsRef, selected, setSelected, setAgentView, compareView, setCompareView, prefill, setPrefill, allSessions, session, openAgent, viewedTask } = store;
  const { environments, setEnvironments, envId, setEnvId, envIdRef, envView, setEnvView, gitEnvironments, environment, icons } = envs;
  const { shapes, setShapes, shape, projectLayout, repoLayout, setArrangement, detached, setDetached, opened, presetNotice, setPresetNotice, pendingPreset, setPendingPreset, closePanel, togglePanel, detach, forget, dock } = layout;
  const { arrangement, hidden, modules } = shape;
  const { envWindow, setEnvWindow, editingLayout, setEditingLayout, showSettings, setShowSettings, settingsRequest, setSettingsRequest, modelDialog, setModelDialog, showConnectors, setShowConnectors, showPlugins, setShowPlugins, deleting, setDeleting, cloudPicker, setCloudPicker, showModelBrowser, setShowModelBrowser, localPageOpen, setLocalPageOpen, openLocalModels } = overlays;
  const { layoutWidth, narrow, sheet, setSheet, sidebarButton } = foldState;
  const { modelTable, localModels, setLocalModels, mods, runtimeInstall, residency, approvals, budgets } = data;
  const { failureToasts, dismissFailureToast, report, fail } = failures;
  const { appRoot, connect, known, daemon, cloudCall, modHost, mainMods } = useDaemonLink(state);

  const { respondToApproval, refreshModelTable, refreshModels, reloadMods, replaceEnvironment, envActions, showEnvironment } = workspaceActions(state);
  const actions = useSessionActions({
    client,
    selected,
    sessions,
    sessionsRef,
    known,
    environments,
    modelTable,
    localModels,
    deleting,
    setSessions,
    setSelected,
    setAgentView,
    setCompareView,
    setPrefill,
    setEnvId,
    confirm,
    report,
    fail,
  });
  const { send, runBuiltin, answerBudget, changeQueued, respond, alwaysAllow, answer, showAgent, sendToAgent, changeAgentQueued, cancelAgent, resumeAgent, keepAgent, askAgent, control, setSessionPinned, renameSession, setSessionArchived, setResumePolicy, resumeNow, stopSession, setModel, setEffort, setPermissionMode, createSession, openWorktree, eraseAsked, exportSessionTranscript, selectSession, openSearchHit, newSessionView, branchFrom, compareModels, keepBranch, openMerge, runMerge, merging, setMerging, searchFocus } = actions;

  // An approval waiting is never held up by the tour (useTour).
  const approvalsWaiting = approvals.length > 0;
  const { touring, tourAuto, startTour, endTour } = useTour({
    settings,
    isDetached,
    connected: !!client,
    approvalsWaiting,
    changeSettings,
    closeWindows: () => {
      setShowSettings(false);
      setShowConnectors(false);
      setShowPlugins(false);
    },
  });

  // Approvals, finished and failed turns, and downloads notify from the daemon's notification
  // handler above; an update notifies once its build has downloaded.
  const announcedUpdate = useRef<string | null>(null);
  const readyVersion = updates?.status.state === "ready" ? updates.status.version : null;
  useEffect(() => {
    if (isDetached || !readyVersion || announcedUpdate.current === readyVersion) return;
    announcedUpdate.current = readyVersion;
    void notify(updateNotice(readyVersion), settingsRef.current);
  }, [readyVersion, isDetached]);

  // Answering a notification brings the main window forward on the session it was about.
  const selectSessionRef = useRef(selectSession);
  selectSessionRef.current = selectSession;
  useEffect(() => {
    if (isDetached) return;
    return onNoticeOpened((notice) => {
      void focusMainWindow();
      if (notice.sessionId && sessionsRef.current[notice.sessionId]) selectSessionRef.current(notice.sessionId);
    });
  }, [isDetached]);

  // Panels from enabled mods, by the side they dock on (the right unless they ask for the left).
  const modPanels = (side: "left" | "right"): PanelSpec[] =>
    (mods?.mods ?? []).filter((mod) => modEnabled(settings, mod)).flatMap((mod) =>
      mod.panels
        .filter((panel) => (panel.slot === "sidebar.left" ? "left" : "right") === side)
        .map((panel) => ({
          id: `mod:${mod.id}:${panel.id}`,
          title: panel.title,
          body: mainMods[mod.id] ? (
            <MainContextPanel modId={mod.id} panelId={panel.id} load={mainMods[mod.id]} />
          ) : (
            <ModFrame mod={mod} panelId={panel.id} bus={modBus} host={modHost} />
          ),
        })),
    );

  // Every panel the app has, in the order they are laid out. The main window docks the ones not
  // closed or detached; a detached window shows just its own.
  const leftPanels: PanelSpec[] = [
    {
      id: "projects",
      title: "Environments",
      actions: (
        <IconButton
          icon={Plus}
          size="sm"
          className="panel-tool"
          onClick={() => setEnvWindow({ id: null })}
          disabled={!client}
          label="New environment"
          tooltip={client ? undefined : "New environment: not connected to imperium-core"}
        />
      ),
      body: (
        <EnvironmentsPanel
          environments={environments}
          selected={envId}
          connected={!!client}
          onSelect={(next) => {
            showEnvironment(next);
            setSelected(null);
          }}
          actions={envActions}
        />
      ),
    },
    {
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
            tooltip={client ? "New session: choose its options and write the first message in the middle panel" : "New session: not connected to imperium-core"}
          />
        </>
      ),
      body: (
        <SessionsPanel
          sessions={allSessions}
          environments={environments}
          scope={envView ? environment : null}
          selected={selected}
          sort={sessionSort}
          onSelect={selectSession}
          onSetPinned={setSessionPinned}
          onSetArchived={setSessionArchived}
          onDelete={setDeleting}
          onRename={renameSession}
          onExport={exportSessionTranscript}
          onShowEnvironment={showEnvironment}
          onShowAll={() => setEnvView(false)}
          client={client}
          onOpenHit={openSearchHit}
        />
      ),
    },
    ...modPanels("left"),
  ];
  const approvalsPanel: PanelSpec = {
    id: "approvals",
    title: `Approvals (${approvals.length})`,
    body: <ApprovalsPanel approvals={approvals} onRespond={respondToApproval} />,
  };
  const sessionPanel: PanelSpec = {
    id: "session",
    title: "Session",
    body: compareView && comparisonMembers(allSessions, compareView).length > 0 ? (
      (() => {
        const members = comparisonMembers(allSessions, compareView);
        const message =
          members
            .flatMap((member) => member.entries.filter((entry) => entry.kind === "user"))
            .map((entry) => (entry.kind === "user" ? entry.text : ""))
            .at(-1) ?? "";
        return (
          <ComparePanel
            message={message}
            columns={members.map((member) => ({
              ...branchRun(member, message),
              title: sessionTitle(member),
              worktree: member.summary.worktrees.length > 0,
            }))}
            open={comparisonOpen(members)}
            onKeep={(id) => keepBranch(compareView, id)}
            onKeepAndMerge={(id) => keepBranch(compareView, id, true)}
            onOpen={selectSession}
            onBack={() => setCompareView(null)}
          />
        );
      })()
    ) : session && viewedTask ? (
      <AgentView
        key={`${session.summary.session_id}/${viewedTask.taskId}`}
        session={session}
        task={viewedTask}
        onBack={() => showAgent(null)}
        onSend={(text, mode, attachments) => sendToAgent(viewedTask.taskId, text, mode, attachments)}
        onChangeQueued={(id, change) => changeAgentQueued(viewedTask.taskId, id, change)}
        onRespond={respond}
        onAlwaysAllow={alwaysAllow}
        onAnswer={answer}
        onResume={client ? resumeAgent : undefined}
        onCancel={client ? cancelAgent : undefined}
        onKeep={client ? keepAgent : undefined}
        onRetire={client ? (agentId) => keepAgent(agentId, null) : undefined}
        onAsk={client ? askAgent : undefined}
        onStop={client ? () => stopSession(true) : undefined}
        client={client}
        runtimeInstall={runtimeInstall}
        residency={residency}
      />
    ) : session ? (
      <SessionPanel
        session={session}
        icons={icons}
        onSend={send}
        onCommand={runBuiltin}
        onChangeQueued={changeQueued}
        onRespond={respond}
        onAlwaysAllow={alwaysAllow}
        onAnswer={answer}
        onSetResumePolicy={setResumePolicy}
        onResumeNow={resumeNow}
        onStop={stopSession}
        models={modelTable?.models ?? []}
        localModels={localModels?.models ?? []}
        localRuntime={localModels?.runtime ?? null}
        onOpenLocalModels={openLocalModels}
        onSetModel={setModel}
        onSetEffort={setEffort}
        onSetPermissionMode={setPermissionMode}
        client={client}
        onUnarchive={() => setSessionArchived(session.summary.session_id, false)}
        budgets={budgets?.status ?? []}
        focusEvent={searchFocus?.sessionId === session.summary.session_id ? searchFocus : null}
        runtimeInstall={runtimeInstall}
        residency={residency}
        onBudget={answerBudget}
        onOpenAgent={showAgent}
        onBranch={client ? branchFrom : undefined}
        onCompare={client ? compareModels : undefined}
        onOpenSession={selectSession}
        onViewComparison={() => setCompareView(session.summary.comparison_id ?? null)}
        onMerge={client ? () => openMerge(session.summary.session_id) : undefined}
        prefill={prefill && prefill.sessionId === session.summary.session_id ? prefill : null}
        titleOf={(id) => (sessionsRef.current[id] ? sessionTitle(sessionsRef.current[id]) : null)}
        offline={status.kind !== "connected"}
      />
    ) : (
      <NewSessionPanel
        environments={environments}
        gitEnvironments={gitEnvironments}
        environmentId={envId}
        onSelectEnvironment={setEnvId}
        models={modelTable?.models ?? []}
        localModels={localModels?.models ?? []}
        localOn={localEnabled(localModels)}
        defaultModel={localModels ? (localModels.default_model ?? null) : undefined}
        modelsLoaded={modelTable !== null && localModels !== null}
        client={client}
        onCreate={createSession}
        onModelsChanged={refreshModels}
        onOpenLocalModels={openLocalModels}
      />
    ),
  };
  // The Files panel's state lives here so its header menu and the palette reach the open file.
  const files = useFiles({ session, client, active: !hidden.includes("files") || !!detached.files });
  const rightPanels: PanelSpec[] = [
    {
      id: "agents",
      title: "Agents",
      body: (
        <AgentsPanel
          session={session}
          openAgent={viewedTask ? openAgent : null}
          onOpen={selected ? (agentId) => showAgent(agentId === openAgent ? null : agentId) : undefined}
          onResume={client && selected ? resumeAgent : undefined}
          onCancel={client && selected ? cancelAgent : undefined}
          onRetire={client && selected ? (agentId) => keepAgent(agentId, null) : undefined}
        />
      ),
    },
    {
      id: "review",
      title: "Review",
      body: <ReviewPanel session={session} client={client} onOpenSession={selectSession} />,
    },
    { id: "models", title: "Models", body: <ModelsPanel table={modelTable} localOn={localEnabled(localModels)} onConfigure={() => setModelDialog({ tab: "table" })} onAddCloudModel={client ? () => setCloudPicker(true) : undefined} /> },
    { id: "telemetry", title: "Telemetry", body: <TelemetryPanel sessions={allSessions} models={modelTable?.models ?? []} /> },
    { id: "resources", title: "Resources", body: <ResourcesPanel client={client} /> },
    { id: "usage", title: "Usage", body: <UsagePanel client={client} /> },
    { id: "worktrees", title: "Worktrees", body: <WorktreesPanel client={client} environmentId={envView ? envId : null} onOpen={openWorktree} /> },
    { id: "preview", title: "Preview", body: <PreviewPanel session={session} /> },
    { id: "browser", title: "Browser", body: <BrowserPanel session={session} client={client} /> },
    { id: "files", title: "Files", body: <FilesPanel model={files} onNewSession={newSessionView} />, menu: filesMenu(files) },
    ...modPanels("right"),
  ];
  // Approvals appear in the main window only while something waits, but a detached one stays.
  const everyPanel = [...leftPanels, approvalsPanel, sessionPanel, ...rightPanels];
  const findPanel = (id: string) => everyPanel.find((panel) => panel.id === id);

  const newColumnId = () => `column-${Date.now().toString(36)}`;

  // The default arrangement: environments and sessions on the left, the session in the middle,
  // the rest on the right. The saved one (from the panel editor) wins, with new panels added.
  const defaultArrangement: Arrangement = [
    { id: "left", panels: [...leftPanels.map((panel) => panel.id), approvalsPanel.id] },
    { id: "main", panels: [sessionPanel.id] },
    { id: "right", panels: rightPanels.map((panel) => panel.id) },
  ];
  const layoutColumns = reconcile(arrangement, defaultArrangement);
  /** Modules are the panels mods contribute; built-in panels host them and are never modules themselves. */
  const isModule = (id: string) => id.startsWith("mod:");
  /** Whether a panel is on screen in the main window: it exists, is not closed or in a window, and approvals have something to show. */
  const onScreen = (id: string) =>
    findPanel(id) !== undefined && !hidden.includes(id) && !detached[id] && (id !== approvalsPanel.id || approvals.length > 0);
  /** The modules drawn inside their hosts now: a module whose host is closed or in a window shows in its own column place instead. */
  const hostedNow = activeModules(
    modules,
    (host) => onScreen(host) && canHost(host, "mod:", isModule),
    (module) => onScreen(module) && isModule(module),
  );
  const hostedIds = new Set(Object.values(hostedNow).flat());

  /** Keeps the placement a drop or a menu move produced; a panel sent to a window opens it. */
  const commitPlacement = (result: { arrangement: Arrangement; modules: Modules; openWindow: boolean }, panel: string) => {
    const changedArrangement = !sameArrangement(result.arrangement, layoutColumns);
    const changedModules = !sameModules(result.modules, modules);
    if (changedArrangement || changedModules) {
      setShapes((all) => editShape(all, envIdRef.current, { arrangement: result.arrangement, modules: result.modules }));
    }
    if (result.openWindow) detach(panel);
  };
  /** The keyboard alternatives to dragging `id`: its ⋯ menu's *Move…* entries (layout/moves.ts). */
  const movesOf = (id: string) =>
    panelMoves({ placement: { arrangement: layoutColumns, modules: hostedNow }, panel: id, shown: onScreen, title: (other) => findPanel(other)?.title ?? other, isModule }).map(
      (move) => ({
        label: move.label,
        onSelect: () => commitPlacement(applyMove({ arrangement: layoutColumns, modules }, id, move, newColumnId, isModule), id),
      }),
    );
  /** A panel as the workspace draws it: it can be moved, closed (not the session) and detached. */
  const decorate = (panel: PanelSpec): PanelSpec => ({
    ...panel,
    onClose: panel.id === sessionPanel.id ? undefined : () => closePanel(panel.id),
    onDetach: () => detach(panel.id),
    moves: movesOf(panel.id),
    module: isModule(panel.id),
    host: !isModule(panel.id) && panel.id !== sessionPanel.id,
    hosted: (hostedNow[panel.id] ?? []).flatMap((id) => {
      const spec = findPanel(id);
      return spec ? [{ ...spec, onClose: () => closePanel(id), onDetach: () => detach(id), moves: movesOf(id) }] : [];
    }),
  });
  /** Leaves out closed, detached and hosted panels and lets the rest be moved, closed or detached. */
  const visible = (panels: PanelSpec[]) => panels.filter((panel) => onScreen(panel.id) && !hostedIds.has(panel.id)).map(decorate);


  // Mods' own palette commands, while the mod is on and running.
  useRegisterCommands("mods", () => modCommandEntries(mods?.mods ?? [], (mod) => modEnabled(settings, mod)));

  const openPanel = (id: string) => {
    const spec = findPanel(id);
    if (detached[id] && spec) void openPanelWindow(id, spec.title, detached[id], () => forget(id));
    else togglePanel(id, true);
  };
  // `openAt` (files/openAt.ts) shows the Files panel, which then takes the request.
  const openFilesPanel = useRef(openPanel);
  openFilesPanel.current = openPanel;
  useEffect(() => (isDetached ? undefined : onOpenRequest(() => openFilesPanel.current("files"))), [isDetached]);
  // A request made with no session open is dropped, not kept for the next one.
  useEffect(() => {
    if (!isDetached) setOpenAtSession(Boolean(selected));
  }, [isDetached, selected]);
  /** Opens the session a step from the open one, in the order the Sessions panel lists them. */
  const cycleSession = (delta: 1 | -1) => {
    const scope = envView ? environment : null;
    const open = allSessions.filter((s) => !s.summary.archived && (!scope || environmentOf(s, environments)?.id === scope.id));
    const order = listedIds(groupSessions(open, environments, scope && sessionSort === "environment" ? "recent" : sessionSort));
    const next = adjacentSession(order, selected, delta);
    if (next) selectSession(next);
  };
  /** Shows a hidden or detached panel, or hides a docked one. */
  const toggleShortcutPanel = (id: string) => {
    if (detached[id] || hidden.includes(id)) openPanel(id);
    else closePanel(id);
  };

  // The command palette's commands, run with the handlers above. A panel window's own copy of
  // the layout state goes stale, so it reads where panels are from the shared layout.
  useRegisterCommands("app", () => {
    const layout = isDetached ? getLayout() : { hidden, detached };
    return appCommands({
      connected: !!client,
      sessions: allSessions.map((s) => ({
        id: s.summary.session_id,
        title: sessionTitle(s),
        environment: environmentOf(s, environments)?.name ?? null,
        archived: s.summary.archived,
        pinned: s.summary.pinned,
      })),
      current: session && {
        id: session.summary.session_id,
        title: sessionTitle(session),
        model: session.summary.model,
        archived: session.summary.archived,
        pinned: session.summary.pinned,
      },
      environments,
      models: modelTable?.models ?? [],
      localModels: localModels?.models ?? [],
      modelMarks: settings.modelMarks,
      panels: [...PANELS.filter((p) => p.id !== "approvals" || approvals.length > 0), { id: "session", title: "Session" }, ...[...leftPanels, ...rightPanels].filter((p) => p.id.startsWith("mod:"))].map((p) => ({
        id: p.id,
        title: p.title,
        state: layout.detached[p.id] ? "detached" : layout.hidden.includes(p.id) ? "closed" : "docked",
        closable: p.id !== "session",
      })),
      settingsSections: SETTINGS_SECTIONS,
      theme: resolvedTheme(settings.theme),
      canCheckUpdates: !!updates,
      newSession: (environmentId) => {
        if (environmentId) setEnvId(environmentId);
        newSessionView();
      },
      newEnvironment: () => setEnvWindow({ id: null }),
      showEnvironment: (id) => {
        showEnvironment(id);
        setSelected(null);
      },
      editEnvironment: envActions.onEdit,
      selectSession,
      setPinned: setSessionPinned,
      setArchived: setSessionArchived,
      compact: (id) => void control(id, { action: "compact" }).catch(fail("Could not compact the session")),
      setModel: (spec) => void setModel(spec).catch(fail("Could not change the model")),
      openSettings: (section) => {
        setSettingsRequest(section ? { section } : null);
        setShowSettings(true);
      },
      openConnectors: () => setShowConnectors(true),
      openPlugins: () => setShowPlugins(true),
      configureModels: () => setModelDialog({ tab: "table" }),
      openLocalModels,
      openModelBrowser: () => setShowModelBrowser(true),
      openPanel,
      cycleSession,
      closePanel,
      detachPanel: detach,
      dockPanel: dock,
      toggleTheme: () => updateSettings({ ...settings, theme: resolvedTheme(settings.theme) === "dark" ? "light" : "dark" }),
      checkUpdates: () => updates?.check(),
      startTour,
    });
  });

  // The rebindable shortcuts for switching sessions and showing panels, in the main window (the
  // palette and Settings shortcuts are handled where they open). The handler is kept current in a
  // ref, so the listener is added once.
  const shortcutRun = useRef<(id: ShortcutId) => void>(() => undefined);
  shortcutRun.current = (id) => {
    if (id === "session.next") cycleSession(1);
    else if (id === "session.previous") cycleSession(-1);
    else {
      const panel = Object.entries(PANEL_SHORTCUTS).find(([, action]) => action === id)?.[0];
      if (panel) toggleShortcutPanel(panel);
    }
  };
  useEffect(() => {
    if (isDetached) return;
    const actions: ShortcutId[] = ["session.next", "session.previous", ...Object.values(PANEL_SHORTCUTS)];
    const onKey = (event: KeyboardEvent) => {
      if (event.repeat || isCapturing() || event.defaultPrevented || anyModalOpen()) return;
      const id = actions.find((action) => triggers(event, settings.shortcuts, action));
      if (!id) return;
      event.preventDefault();
      shortcutRun.current(id);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isDetached, settings.shortcuts]);

  // Open the windows of detached panels: at startup, once their panel exists, and on detaching.
  useEffect(() => {
    if (isDetached) return;
    for (const id of Object.keys(detached)) {
      const spec = findPanel(id);
      if (opened.current.has(id) || !spec) continue;
      opened.current.add(id);
      void openPanelWindow(id, spec.title, detached[id], () => forget(id));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [detached, mods]);

  // What the user does in a panel window: pin it, move it, dock it.
  useEffect(() => {
    if (isDetached) return;
    return listenPanelEvents((event) => {
      if (event.kind === "dock") forget(event.id);
      else if (event.kind === "pinned" || event.kind === "bounds") {
        setDetached((all) => {
          const current = all[event.id];
          if (!current) return all;
          return { ...all, [event.id]: event.kind === "pinned" ? { ...current, pinned: event.pinned } : { ...current, bounds: event.bounds } };
        });
      }
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  if (detachedId !== null) {
    return (
      <SettingsContext.Provider value={settings}>
      <ChangeSettingsContext.Provider value={changeSettings}>
        <div className="app app-panel" ref={appRoot} tabIndex={-1}>
          {status.kind !== "connected" && <ConnectionBanner status={status} onConnect={connect} daemon={null} />}
          <PanelWindow id={detachedId} panel={findPanel(detachedId) ?? null} />
          <CommandPalette detached />
        </div>
      </ChangeSettingsContext.Provider>
      </SettingsContext.Provider>
    );
  }

  const shownPanels = new Map<string, PanelSpec>(
    visible([...leftPanels, ...(approvals.length > 0 ? [approvalsPanel] : []), ...rightPanels]).map((panel) => [panel.id, panel]),
  );
  if (!detached[sessionPanel.id]) {
    shownPanels.set(sessionPanel.id, { ...decorate(sessionPanel), span: true });
  }
  const columns = visibleColumns(layoutColumns, (id) => shownPanels.get(id), editingLayout);
  // The columns the window can show; the panel editor shows them all, to drag between.
  const fold = editingLayout
    ? { narrow: false, shown: columns.map((column) => column.id), folded: [] as string[] }
    : foldColumns(layoutWidth, classifyColumns(columns.map((column) => ({ id: column.id, span: column.panels.some((panel) => panel.span) }))));
  const sessionColumn = columns.findIndex((column) => column.panels.some((panel) => panel.span));
  const foldedColumns = columns.filter((column) => fold.folded.includes(column.id));
  // Below 600 px the columns left of the session are the sidebar; every other folded panel is in "More panels".
  // (One column: the first one left of the session; another one's panels are in More panels.)
  const navColumns = fold.narrow ? foldedColumns.filter((column) => columns.indexOf(column) < sessionColumn).slice(0, 1) : [];
  const morePanels = foldedColumns.filter((column) => !navColumns.includes(column)).flatMap((column) => column.panels);
  const navPanels = navColumns.flatMap((column) => column.panels);
  const openSheet = sheet?.kind === "nav" ? (navPanels.length > 0 ? sheet : null) : sheet && morePanels.some((panel) => panel.id === sheet.id) ? sheet : null;
  // A sheet whose columns came back (the window widened) or went (its panel was closed) is forgotten, not reopened later.
  if (sheet && !openSheet) setSheet(null);
  const sheetPanel = openSheet?.kind === "panel" ? morePanels.find((panel) => panel.id === openSheet.id) : undefined;
  /** The folded column that is open as a sheet, and from where (Columns moves that cell to the window's edge). */
  const closeSheet = () => setSheet(null);
  const sheetColumn =
    openSheet?.kind === "nav"
      ? { column: navColumns[0].id, label: "Sidebar", heading: "Sidebar", side: "left" as const, full: false, onClose: closeSheet }
      : sheetPanel
        ? {
            column: columns.find((column) => column.panels.some((panel) => panel.id === sheetPanel.id))?.id ?? "",
            panel: sheetPanel.id,
            label: sheetPanel.title,
            heading: "More panels",
            side: "right" as const,
            full: narrow,
            onClose: closeSheet,
          }
        : undefined;
  /** Keeps an arrangement the editor changed; an unchanged one is not written. */
  const arrange = (next: Arrangement) => {
    if (!sameArrangement(next, layoutColumns)) setArrangement(next);
  };
  const installedMods = (mods?.mods ?? []).map((mod) => mod.id);
  const environmentName = environmentById(environments, envId)?.name ?? null;
  /** *Export layout preset*: the layout that applies here, as a JSON file through the save dialog. */
  const exportPreset = () => {
    const preset = makePreset(shape, projectLayout && environmentName ? `${environmentName} layout` : "Layout", installedMods);
    saveTextFile(presetFileName(preset), presetText(preset)).then(
      (saved) => saved && setPresetNotice({ kind: "ok", text: `Saved “${preset.name}”.` }),
      (error: unknown) => setPresetNotice({ kind: "error", text: `Could not save the preset: ${error instanceof Error ? error.message : String(error)}` }),
    );
  };
  /** *Import layout preset*: a valid file waits for the user's confirmation; an invalid one is refused with a reason. */
  const importPreset = (text: string) => {
    const result = parsePreset(text);
    if (!result.ok) {
      setPendingPreset(null);
      setPresetNotice({ kind: "error", text: result.error });
      return;
    }
    setPresetNotice(null);
    setPendingPreset(result.preset);
  };
  /** The confirmed preset replaces the layout that applies here (the environment's own when it has one). */
  const applyPendingPreset = () => {
    const preset = pendingPreset;
    if (!preset) return;
    setPendingPreset(null);
    setShapes((all) => editShape(all, envIdRef.current, preset.shape));
    const missing = missingMods(preset, installedMods);
    setPresetNotice({
      kind: "ok",
      text:
        `Applied “${preset.name}”.` +
        (missing.length > 0 ? ` Its panels from ${missing.join(", ")} appear once ${missing.length === 1 ? "that mod is" : "those mods are"} installed and enabled.` : ""),
    });
  };
  /** A panel dropped in the editor: from a column or from its own window (which docks it first). */
  const dropInEditor = (panel: string, target: DropTarget) => {
    if (detached[panel]) dock(panel);
    commitPlacement(dropPanel({ arrangement: layoutColumns, modules }, panel, target, editingLayout, newColumnId, isModule), panel);
  };

  return (
    <SettingsContext.Provider value={settings}>
      <ChangeSettingsContext.Provider value={changeSettings}>
    <div className="app" ref={appRoot} tabIndex={-1} data-narrow={narrow ? "" : undefined}>
      <header className="titlebar">
        {navPanels.length > 0 && (
          <IconButton
            icon={PanelLeft}
            ref={sidebarButton}
            className="sidebar-toggle"
            onClick={() => setSheet(openSheet?.kind === "nav" ? null : { kind: "nav" })}
            aria-expanded={openSheet?.kind === "nav"}
            data-attention={approvalsWaiting ? "" : undefined}
            label={approvalsWaiting ? "Sidebar (approvals waiting)" : "Sidebar"}
            tooltip="Environments and sessions"
          />
        )}
        <strong className="brand">Imperium</strong>
        {projectLayout && (
          <Badge tone="accent" title={`${environmentName ?? "This environment"} uses its own layout; Settings → Panels switches back to the global one`}>
            Project layout
          </Badge>
        )}
        <RepoLayoutBadge state={repoLayout} environment={envId} using={usingRepoLayout(shapes, envId)} />
        <span className="muted connection" data-state={status.kind}>
          {status.kind === "connected"
            ? `${status.client.daemon?.daemon.name} ${status.client.daemon?.daemon.version}`
            : status.kind === "connecting"
              ? "Connecting…"
              : "Disconnected"}
        </span>
        <span className="spacer" />
        <UpdateControl updates={updates} onOpen={() => { setSettingsRequest({ section: "updates" }); setShowSettings(true); }} />
        {morePanels.length > 0 && (
          <Menu
            label="More panels"
            icon={PanelRight}
            className="more-panels"
            text={narrow ? undefined : "More panels"}
            items={morePanels.map((panel) => ({ label: panel.title, onSelect: () => setSheet({ kind: "panel", id: panel.id }) }))}
          />
        )}
        <div className="titlebar-tools">
          <HelpMenu onTour={startTour} onSettings={(section) => { setSettingsRequest({ section }); setShowSettings(true); }} />
          <IconButton
            icon={PackageSearch}
            onClick={() => setShowModelBrowser((open) => !open)}
            aria-expanded={showModelBrowser}
            data-tour="models"
            label="Model browser"
            tooltip="Model browser: find and download models from Hugging Face"
          />
          <IconButton
            icon={Cpu}
            // Closes the page when it is shown; otherwise opens it, or moves an open model dialog to it.
            onClick={() => (localPageOpen ? setModelDialog(null) : openLocalModels())}
            aria-expanded={localPageOpen}
            label="Local models"
            tooltip="Local models: folders, downloads, the runtime, and each model's settings"
          />
          <IconButton
            icon={Plug}
            onClick={() => setShowConnectors((open) => !open)}
            aria-expanded={showConnectors}
            label="Connectors"
            tooltip="Connectors: MCP servers, plugins, and skills"
          />
          <IconButton
            icon={Puzzle}
            onClick={() => setShowPlugins((open) => !open)}
            aria-expanded={showPlugins}
            label="Plugins"
            tooltip="Plugins: marketplaces and what they list"
          />
          <IconButton
            icon={PANELS_ICON}
            className="layout-toggle"
            onClick={() => setEditingLayout((editing) => !editing)}
            aria-pressed={editingLayout}
            disabled={narrow}
            data-tour="layout"
            label="Edit layout"
            tooltip={narrow ? "Editing the layout needs a window at least 600 px wide" : editingLayout ? "Done editing the layout (Esc)" : "Edit layout"}
          />
          <IconButton
            icon={Settings}
            onClick={() => setShowSettings((open) => !open)}
            aria-expanded={showSettings}
            data-tour="settings"
            label="Settings"
            tooltip={`Settings (${formatShortcut(bindingFor(settings.shortcuts, "settings.toggle"))})`}
          />
        </div>
      </header>
      {showConnectors && (
        <ConnectorsWindow
          client={client}
          environment={envId}
          onClose={() => setShowConnectors(false)}
          onManagePlugins={() => {
            setShowConnectors(false);
            setShowPlugins(true);
          }}
        />
      )}
      {showPlugins && <PluginsWindow client={client} environment={envId} environmentName={environmentName} onClose={() => setShowPlugins(false)} />}
      {showSettings && (
        <SettingsWindow
          settings={settings}
          onChange={updateSettings}
          updates={updates}
          daemon={daemon}
          client={client}
          mods={mods}
          panels={PANELS}
          hidden={hidden}
          detached={Object.keys(detached)}
          onTogglePanel={togglePanel}
          onDock={dock}
          onOpenConnectors={() => {
            setShowSettings(false);
            setShowConnectors(true);
          }}
          onOpenPlugins={() => {
            setShowSettings(false);
            setShowPlugins(true);
          }}
          onOpenModels={() => {
            setShowSettings(false);
            setModelDialog({ tab: "local" });
          }}
          onStartTour={startTour}
          onModelsChanged={refreshModels}
          onModsChanged={reloadMods}
          onResetLayout={() => {
            // The layout that applies here goes back to the default: the global one, or this environment's own.
            const next = editShape(shapes, envId, { ...DEFAULT_SHAPE, hidden: [...DEFAULT_CLOSED] });
            resetLayout({ arrangement: next.global.arrangement, hidden: next.global.hidden, modules: next.global.modules, overrides: next.overrides });
            window.location.reload();
          }}
          layoutControls={{
            environment: environmentName,
            projectLayout,
            notice: presetNotice,
            pending: pendingPreset && {
              name: pendingPreset.name,
              replaces: projectLayout && environmentName ? `${environmentName}'s project layout` : "the global layout",
              missingMods: missingMods(pendingPreset, installedMods),
            },
            onConfirmImport: applyPendingPreset,
            onCancelImport: () => setPendingPreset(null),
            onSaveProjectLayout: () => setShapes((all) => saveOverride(all, envIdRef.current)),
            onUseGlobalLayout: () => setShapes((all) => clearOverride(all, envIdRef.current)),
            onExport: exportPreset,
            onImport: importPreset,
          }}
          onClose={() => setShowSettings(false)}
          request={settingsRequest}
        />
      )}
      <CommandPalette detached={false} />
      {merging && sessions[merging.branch] && (
        <MergeDialog
          key={merging.branch}
          branchTitle={sessionTitle(sessions[merging.branch])}
          result={merging.result}
          error={merging.error}
          busy={merging.busy}
          onMerge={runMerge}
          onClose={() => setMerging(null)}
        />
      )}
      {!touring && !isDetached && <FirstUseTips settings={settings} changeSettings={changeSettings} />}
      {touring && <Tour hold={approvalsWaiting && tourAuto} onEnd={endTour} />}
      {deleting && sessions[deleting] && (
        <DeleteSessionDialog
          key={deleting}
          title={sessionTitle(sessions[deleting])}
          archived={!!sessions[deleting].summary.archived}
          onConfirm={eraseAsked}
          onClose={() => setDeleting(null)}
        />
      )}
      {cloudPicker && cloudCall && (
        <CloudModelPicker
          call={cloudCall}
          callAsUser={(method, params) => userCaller.call(method, params ?? {})}
          onClose={() => setCloudPicker(false)}
          onAdded={refreshModels}
        />
      )}
      {showModelBrowser && (
        <ModelBrowser
          client={client}
          listing={localModels}
          onClose={() => setShowModelBrowser(false)}
          onLocalChanged={refreshModels}
          onOpenLocalModels={() => {
            setShowModelBrowser(false);
            openLocalModels();
          }}
        />
      )}
      {modelDialog && (
        <ModelConfigDialog
          client={client}
          target={modelDialog}
          onClose={() => setModelDialog(null)}
          onSaved={refreshModels}
          listing={localModels}
          onRefreshLocal={refreshModels}
          onListing={(next) => {
            setLocalModels(next);
            // The model table shows local rows as off or on with the switches.
            refreshModelTable();
          }}
          onOpenBrowser={() => {
            setModelDialog(null);
            setShowModelBrowser(true);
          }}
          onLocalPage={setLocalPageOpen}
        />
      )}
      {envWindow && (envWindow.id === null || environments.some((env) => env.id === envWindow.id)) && (
        <EnvironmentWindow
          key={envWindow.id ?? "new"}
          environment={environmentById(environments, envWindow.id)}
          client={client}
          confirmDelete={envWindow.confirmDelete}
          onSaved={(env) => {
            const isNew = !environments.some((e) => e.id === env.id);
            replaceEnvironment(env);
            if (isNew) showEnvironment(env.id);
          }}
          onDeleted={(id) => {
            setEnvironments((all) => all.filter((env) => env.id !== id));
            setEnvId((current) => (current === id ? null : current));
          }}
          onClose={() => setEnvWindow(null)}
          onOpenSession={selectSession}
        />
      )}
      {status.kind !== "connected" && <ConnectionBanner status={status} onConnect={connect} daemon={daemon} />}
      <FailureToasts toasts={failureToasts} onDismiss={dismissFailureToast}>
        {/* Every model download, wherever it started, until it ends (models/downloads). */}
        {!isDetached && <DownloadTray client={client} />}
      </FailureToasts>
      {confirmDialog}
      {editingLayout && (
        <div className="layout-editor-bar" role="region" aria-label="Layout editor">
          <span className="muted">
            Drag a panel by its header to move it: to a column's edge for a new column, onto the middle of another panel to show a mod's panel inside it, or
            out to a window. The ⋯ menu's Move entries do the same from the keyboard.
          </span>
          {envId && !projectLayout && (
            <button className="ghost small" onClick={() => setShapes((all) => saveOverride(all, envIdRef.current))}>
              Save as project layout
            </button>
          )}
          {projectLayout && (
            <button className="ghost small" onClick={() => setShapes((all) => clearOverride(all, envIdRef.current))}>
              Use global layout
            </button>
          )}
          <button className="ghost small" onClick={() => arrange(addColumn(layoutColumns, editingLayout, newColumnId))}>
            <Plus aria-hidden="true" /> Column
          </button>
          <button className="primary small" onClick={() => setEditingLayout(false)}>
            <Check aria-hidden="true" /> Done
          </button>
        </div>
      )}
      <main
        className={`workspace${editingLayout ? " editing-layout" : ""}`}
        // Choosing a session ends the sidebar sheet's job; picking an environment only filters the sessions beside it.
        onClick={(event) => openSheet?.kind === "nav" && (event.target as HTMLElement).closest("[data-sheet] .session-row-main") && closeSheet()}
      >
        <Columns
          initial={arrangement === null && columns.length === 3 ? [0.2, 0.55, 0.25] : undefined}
          columns={columns}
          editing={editingLayout}
          away={fold.folded}
          sheet={sheetColumn}
          windows={Object.keys(detached).flatMap((id) => {
            const spec = findPanel(id);
            return spec ? [{ id, title: spec.title }] : [];
          })}
          onDrop={dropInEditor}
          onDock={dock}
          onRemoveColumn={(column) => arrange(removeColumn(layoutColumns, column, (id) => shownPanels.has(id), editingLayout))}
        />
        {sheetColumn && (
          <>
            <SheetScrim onClose={closeSheet} />
            <SheetBehaviour onClose={closeSheet} returnFocus={openSheet?.kind === "nav" ? sidebarButton : undefined} id={openSheet?.kind === "nav" ? "nav" : sheetPanel?.id} />
          </>
        )}
      </main>
    </div>
    </ChangeSettingsContext.Provider>
      </SettingsContext.Provider>
  );
}

