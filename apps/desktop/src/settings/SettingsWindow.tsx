// The Settings window: a sidebar of sections and the selected section's settings, with search
// across all of them. App settings (appearance, chat, notifications, startup, panels) are kept
// in local files by the app; daemon settings (models, runtimes, tools, and the rest) are read
// and written through the daemon's config.describe / config.set into its config file. Both
// persist across versions.

import { Search, SlidersHorizontal } from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import type { ConfigDescribeResult, ConfigEntry, ConfigSetResult, ModListResult } from "@imperium/protocol";
import { ApiSection } from "../components/ApiSection";
import { BenchmarkSection } from "../components/BenchmarkSection";
import { BudgetsSection } from "../components/BudgetsEditor";
import { Badge, EmptyState, Notice, useConfirm } from "@imperium/ui";
import { LoadingState } from "../components/LoadingState";
import { matches, DialogNavGroup, DialogNavItem, Dialog } from "../components/Dialog";
import { ShortcutsSection } from "../components/ShortcutsSection";
import type { DaemonClient } from "@imperium/client";
import { type Daemon, DaemonSettings } from "../shared/DaemonControl";
import { addModelFolder } from "../panels/ModelSetup";
import { reservedChords, type AppSettings } from "./settings";
import { shortcutHolding } from "./shortcuts";
import { type Updates, UpdateSettings } from "../shared/UpdateControl";
import { type LayoutControls } from "./LayoutRows";
import { ConnectorsHead, ModelsHead, NotificationExtras, PanelsPane } from "./AppPanes";
import { RestartNotice } from "./RestartNotice";
import { groupEntries } from "./configGroups";
import { FIELDS, type Field } from "./fields";
import { CONFIG_SECTIONS, APP_SECTIONS, PERMISSIONS_SECTION, BUDGETS_SECTION, API_SECTION, AGENT_CHANGES_SECTION, TAIL_SECTIONS, SECTION_ICONS, OWN_CONTROL_PANES, paneEntries, paneLabel, paneOf, searchEntries, type Section } from "./sections";
import { WorktreeLocationNotice } from "./WorktreeLocationNotice";
import { FieldRow } from "./FieldRow";
import { WorkspacesRootRow } from "./WorkspacesRootRow";
import { DefaultProfileRow } from "./DefaultProfileRow";
import { PersonalityRow } from "./PersonalityRow";
import { ConfigRow } from "./ConfigRow";
import { userOnlySetting } from "./userOnlySettings";
import { userCaller } from "../daemon/userCall";
import { ModsSection } from "./ModsSection";
import { AgentChangesSection } from "./AgentChangesSection";
import { PermissionsSection } from "./PermissionsSection";
import { DataSection } from "./DataSection";
import { AboutSection } from "./AboutSection";
import { DRAFT_PANES, UnsavedEditsContext, UnsavedEditsQuestion, useSettingsGuard } from "./unsavedEdits";
import { pendingNames, saveAll } from "./pendingEdits";

type Props = {
  layoutControls: LayoutControls;
  settings: AppSettings;
  onChange: (settings: AppSettings) => void;
  updates: Updates | null;
  daemon: Daemon | null;
  client: DaemonClient | null;
  mods: ModListResult | null;
  panels: { id: string; title: string }[];
  hidden: string[];
  /** Panels that are in windows of their own. */
  detached: string[];
  onTogglePanel: (id: string, open: boolean) => void;
  onDock: (id: string) => void;
  /** Opens the Connectors window (MCP servers, plugins, skills). */
  onOpenConnectors: () => void;
  /** Opens the Plugins window (marketplaces, browse, project suggestions). */
  onOpenPlugins: () => void;
  /** Opens the model configuration dialog (local models and model-table rows). */
  onOpenModels: () => void;
  /** Closes Settings and starts the first-run tour again. */
  onStartTour: () => void;
  /** The model folders changed: refresh the model lists. */
  onModelsChanged?: () => void;
  /** The install dialog installed a mod: list the mods again. */
  onModsChanged?: () => void;
  onResetLayout: () => void;
  onClose: () => void;
  /** A section to show, as asked for (by the command palette); each new request switches to it. */
  request?: { section: string } | null;
};

export function SettingsWindow(props: Props) {
  const { settings, onChange, client, onClose } = props;
  const [section, setSection] = useState(props.request?.section ?? "general");
  const [query, setQuery] = useState("");

  useEffect(() => {
    if (!props.request) return;
    setSection(props.request.section);
    setQuery("");
  }, [props.request]);
  // Drafts not saved yet (S-06): the panes that hold one stay mounted, and closing asks first.
  const guard = useSettingsGuard(section, onClose, (pane) => {
    setSection(pane);
    setQuery("");
  });
  const { edits, visited } = guard;
  // The draft panes keep the connection they loaded with while they hold drafts, so a disconnect
  // or a restart does not unmount them and lose the drafts (their saves go through the app's own
  // connection, userCall.ts); with no drafts they follow the current connection.
  const [paneClient, setPaneClient] = useState(client);
  useEffect(() => {
    if (client && (!guard.dirty || !paneClient)) setPaneClient(client);
  }, [client, guard.dirty, paneClient]);
  // Restart now with drafts: save them first, or keep editing.
  const [restartQuestion, confirmRestart] = useConfirm();
  const saveBeforeRestart = async (): Promise<boolean> => {
    if (!guard.dirty) return true;
    const yes = await confirmRestart({
      title: "Save changes before restarting?",
      body: `${pendingNames(edits)} ${Object.keys(edits).length > 1 ? "have" : "has"} changes that are not saved. Save them, then restart imperium-core.`,
      confirmLabel: "Save and restart",
    });
    if (!yes) return false;
    const failed = await saveAll(edits);
    if (failed.length === 0) return true;
    setSection(failed[0]);
    setQuery("");
    return false;
  };

  const [config, setConfig] = useState<ConfigDescribeResult | null>(null);
  const [configError, setConfigError] = useState<string | null>(null);
  const [needsRestart, setNeedsRestart] = useState(false);

  const loadConfig = useCallback(() => {
    if (!client) return;
    client
      .call<ConfigDescribeResult>("config.describe", {})
      .then(setConfig)
      .catch((error: unknown) => setConfigError(String(error instanceof Error ? error.message : error)));
  }, [client]);
  useEffect(loadConfig, [loadConfig]);

  /** Picks a folder of models and adds it to `models.folders` (scanned at once). */
  const addFolder = async () => {
    if (!client) return;
    setConfigError(null);
    try {
      if (!(await addModelFolder(client))) return;
      loadConfig();
      props.onModelsChanged?.();
    } catch (error) {
      setConfigError(String(error instanceof Error ? error.message : error));
    }
  };

  const configSections: Section[] = useMemo(() => {
    const present = new Set((config?.entries ?? []).map(paneOf));
    return Object.entries(CONFIG_SECTIONS)
      .filter(([id]) => present.has(`config:${id}`) || !config)
      .map(([id, label]) => ({ id: `config:${id}`, label, group: "Agent and daemon" }));
  }, [config]);
  const sections = [...APP_SECTIONS, ...configSections, PERMISSIONS_SECTION, BUDGETS_SECTION, API_SECTION, AGENT_CHANGES_SECTION, ...TAIL_SECTIONS];

  // A push-to-talk key that a shortcut binding already uses is refused, so no binding is dropped later.
  const [pttNotice, setPttNotice] = useState<string | null>(null);
  const set = <K extends keyof AppSettings>(key: K, value: AppSettings[K]) => {
    if (key === "pushToTalkKey") {
      const taken = shortcutHolding(settings.shortcuts, reservedChords({ pushToTalkKey: value as AppSettings["pushToTalkKey"] }));
      if (taken) {
        setPttNotice(`${value as string} is used by the ${taken.label} shortcut. Change that shortcut in Keyboard first.`);
        return;
      }
      setPttNotice(null);
    }
    onChange({ ...settings, [key]: value });
  };

  const setConfigValue = async (key: string, value: unknown): Promise<void> => {
    if (!client) return;
    setConfigError(null);
    try {
      // Every setting but the few an agent may set is the user's own to change: the daemon
      // answers them only on the app's own connection (`runtime_user_call`), not the webview's.
      const result = userOnlySetting(key)
        ? await userCaller.call<ConfigSetResult>("config.set", { key, value })
        : await client.call<ConfigSetResult>("config.set", { key, value });
      setConfig((current) =>
        current && {
          ...current,
          entries: current.entries.map((entry) => (entry.key === key ? result.entry : entry)),
        },
      );
      if (result.restart) setNeedsRestart(true);
      if (result.overridden) setConfigError(`${result.entry.label} is set by an environment variable, a project file, or the model configuration, which wins over this change.`);
    } catch (error) {
      setConfigError(String(error instanceof Error ? error.message : error));
    }
  };

  const fieldRows = (fields: Field[]) =>
    fields.map((field) => (
      <Fragment key={field.key}>
        <FieldRow field={field} value={settings[field.key]} onChange={set} />
        {field.key === "pushToTalkKey" && pttNotice && (
          <Notice tone="warn">{pttNotice}</Notice>
        )}
      </Fragment>
    ));
  const configRow = (entry: ConfigEntry) =>
    entry.key === "policy.personality" && client ? (
      <PersonalityRow key={entry.key} entry={entry} client={client} onSet={setConfigValue} />
    ) : entry.key === "harness.select" && client ? (
      <DefaultProfileRow key={entry.key} entry={entry} client={client} onSet={setConfigValue} />
    ) : entry.key === "workspaces.root" && client ? (
      <WorkspacesRootRow key={entry.key} entry={entry} client={client} onSet={setConfigValue} />
    ) : (
      <ConfigRow key={entry.key} entry={entry} disabled={!client} onSet={setConfigValue} />
    );
  const configRows = (entries: ConfigEntry[]) => entries.map(configRow);
  /** A pane's daemon settings under their sub-headings (S-19). */
  const groupedRows = (pane: string) =>
    groupEntries(paneEntries(config?.entries ?? [], pane), paneLabel(pane)).map((group) =>
      group.heading === null ? (
        <Fragment key="rows">{configRows(group.entries)}</Fragment>
      ) : (
        <section key={group.heading} className="settings-section" aria-label={group.heading}>
          <h3 className="settings-subhead">{group.heading}</h3>
          {configRows(group.entries)}
        </section>
      ),
    );

  /** The daemon settings a pane with controls of its own shows below them. */
  const paneRows = (pane: string) => (config && !OWN_CONTROL_PANES.has(pane) ? groupedRows(pane) : null);

  /** A pane that edits a draft (Permissions, Budgets, API); kept mounted once opened. */
  const draftPane = (id: string): ReactNode => {
    if (!paneClient) return null;
    if (id === "permissions")
      return (
        <>
          <PermissionsSection client={paneClient} />
          {paneRows("permissions")}
        </>
      );
    if (id === "budgets") return <BudgetsSection client={paneClient} />;
    return <ApiSection client={paneClient} />;
  };
  const showing = query.trim() ? null : section;
  const keptPanes = paneClient
    ? [...new Set([...visited, ...(DRAFT_PANES.has(section) ? [section] : [])])].map((id) => (
        <div key={id} className="settings-kept-pane" hidden={id !== showing}>
          {draftPane(id)}
        </div>
      ))
    : null;

  const body = (): ReactNode => {
    if (query.trim()) {
      const fields = FIELDS.filter((field) => matches(query, field.label, field.description, field.section));
      const entries = searchEntries(config?.entries ?? [], query);
      if (fields.length + entries.length === 0) return <EmptyState title={`No settings match “${query}”.`} />;
      return (
        <>
          {fieldRows(fields)}
          {configRows(entries)}
        </>
      );
    }
    if (section.startsWith("config:")) {
      const id = section.slice("config:".length);
      if (!client) return <EmptyState title="Connect to imperium-core to change these settings." />;
      if (!config) return <LoadingState />;
      const rows = groupedRows(section);
      if (id === "worktrees")
        return (
          <>
            <WorktreeLocationNotice client={client} onMoved={loadConfig} />
            {rows}
          </>
        );
      if (id !== "models") return rows;
      return (
        <>
          <ModelsHead onOpenModels={guard.closeThen(props.onOpenModels)} onAddFolder={() => void addFolder()} />
          {rows}
          <BenchmarkSection client={client} />
        </>
      );
    }
    if (DRAFT_PANES.has(section) && paneClient) return null;
    switch (section) {
      case "panels":
        return (
          <PanelsPane
            panels={props.panels}
            hidden={props.hidden}
            detached={props.detached}
            layoutControls={props.layoutControls}
            onTogglePanel={props.onTogglePanel}
            onDock={props.onDock}
            onResetLayout={props.onResetLayout}
          />
        );
      case "mods":
        return <ModsSection mods={props.mods} settings={settings} onChange={onChange} client={client} onInstalled={props.onModsChanged} />;
      case "shortcuts":
        return <ShortcutsSection settings={settings} onChange={onChange} />;
      case "daemon":
        return (
          <>
            {fieldRows(FIELDS.filter((field) => field.section === "daemon"))}
            {props.daemon ? <DaemonSettings daemon={props.daemon} /> : <EmptyState title="imperium-core can be started, stopped and restarted here only in the desktop app." />}
            {paneRows("daemon")}
          </>
        );
      case "updates":
        return props.updates ? (
          <UpdateSettings updates={props.updates} settings={settings} onChange={onChange} />
        ) : (
          <EmptyState title="Updates are available in the desktop app." />
        );
      case "connectors":
        return (
          <>
            <ConnectorsHead onOpenConnectors={guard.closeThen(props.onOpenConnectors)} onOpenPlugins={guard.closeThen(props.onOpenPlugins)} />
            {paneRows("connectors")}
          </>
        );
      case "permissions":
        return <EmptyState title="Connect to imperium-core to change permissions." />;
      case "budgets":
        return <EmptyState title="Connect to imperium-core to manage budgets." />;
      case "api":
        return <EmptyState title="Connect to imperium-core to manage the API." />;
      case "agent-changes":
        return client ? (
          <AgentChangesSection client={client} onChanged={props.onModelsChanged} />
        ) : (
          <EmptyState title="Connect to imperium-core to see what agents changed." />
        );
      case "data":
        return (
          <>
            <DataSection userFile={config?.user_file ?? null} settings={settings} onChange={onChange} onResetLayout={props.onResetLayout} />
            {paneRows("data")}
          </>
        );
      case "about":
        return <AboutSection updates={props.updates} client={client} onStartTour={guard.closeThen(props.onStartTour)} />;
      default:
        return (
          <>
            {fieldRows(FIELDS.filter((field) => field.section === section))}
            {section === "notifications" && <NotificationExtras />}
          </>
        );
    }
  };

  const groups = [...new Set(sections.map((s) => s.group))];
  const title = query.trim() ? "Search" : (sections.find((s) => s.id === section)?.label ?? "Settings");

  const nav = (
    <>
      <label className="search-field settings-search">
        <Search aria-hidden="true" />
        <input
          type="search"
          placeholder="Search settings"
          aria-label="Search settings"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          autoFocus
        />
      </label>
      {groups.map((group) => (
        <DialogNavGroup key={group} label={group}>
          {sections
            .filter((s) => s.group === group)
            .map((s) => (
              <DialogNavItem
                key={s.id}
                icon={SECTION_ICONS[s.id] ?? SlidersHorizontal}
                active={s.id === section && !query.trim()}
                badges={edits[s.id] ? <Badge tone="warn">Unsaved</Badge> : undefined}
                onClick={() => {
                  setSection(s.id);
                  setQuery("");
                }}
              >
                {s.label}
              </DialogNavItem>
            ))}
        </DialogNavGroup>
      ))}
    </>
  );

  const notice = (
    <>
      {guard.asking && (
        <UnsavedEditsQuestion edits={edits} busy={guard.saving} onKeep={guard.keepEditing} onDiscard={guard.discard} onSave={() => void guard.saveAndClose()} />
      )}
      {!client && guard.dirty && (
        <Notice tone="warn" title="Not connected">
          imperium-core is not connected. Your unsaved changes are kept; save them once it is back.
        </Notice>
      )}
      {needsRestart && <RestartNotice daemon={props.daemon} beforeRestart={saveBeforeRestart} onRestarted={() => setNeedsRestart(false)} />}
      {configError && <Notice tone="danger">{configError}</Notice>}
    </>
  );

  return (
    <Dialog label="Settings" title={title} nav={nav} notice={notice} onClose={() => guard.requestClose()} onKeyDown={guard.onKeyDown}>
      {restartQuestion}
      <UnsavedEditsContext.Provider value={guard.report}>
        {body()}
        {keptPanes}
      </UnsavedEditsContext.Provider>
    </Dialog>
  );
}
