// The Agents section's form: name, role, model and permissions of one agent, and its initiative once saved.

import { ChevronLeft } from "lucide-react";
import type { DaemonClient } from "@imperium/client";
import type { EnvironmentAgent, ToolAccess } from "@imperium/protocol";

import { Notice } from "@imperium/ui";
import { Field } from "../../components/Field";
import { Select } from "../../components/Select";
import { Row } from "../../components/SettingsRow";
import { Switch } from "../../components/Switch";
import { AgentInitiative } from "../AgentInitiative";
import type { ModelMarks } from "../../models/modelPrefs";
import { type AgentModels, AgentModelField } from "./AgentModel";
import type { Draft } from "./agentHooks";

/** What the form shows and does. */
interface AgentFormProps {
  draft: Draft;
  onDraft: (draft: Draft | null) => void;
  /** The saved agent being edited, or null for a new one. */
  editing: EnvironmentAgent | null;
  busy: boolean;
  error: string | null;
  /** The composer's models, and the user's marks on them. */
  models: AgentModels;
  modelMarks?: ModelMarks;
  environmentId: string;
  client: DaemonClient | null;
  disabled?: boolean;
  onSave: () => void;
  onOpenSession?: (sessionId: string) => void;
}

/** The form of one agent: add, or edit with its initiative. */
export function AgentForm({ draft, onDraft, editing, busy, error, models, modelMarks, environmentId, client, disabled, onSave, onOpenSession }: AgentFormProps) {
  return (
    <>
      <Row
        label={draft.id === null ? "New agent" : `Edit ${editing?.name ?? draft.name}`}
        description="Name, role, model and permissions apply when you save the agent (Ctrl+S), not with the environment's Save. The Initiative select below applies as soon as you change it."
      >
        <button type="button" onClick={() => onDraft(null)} disabled={busy}>
          <ChevronLeft aria-hidden="true" /> Back to agents
        </button>
      </Row>
      {error && <Notice tone="danger">{error}</Notice>}
      <Field label="Name" hint="At most 60 characters; unique in this environment.">
        <input
          type="text"
          value={draft.name}
          placeholder="Planner"
          autoFocus
          onChange={(event) => onDraft({ ...draft, name: event.target.value })}
        />
      </Field>
      <Field
        label="Role"
        hint="What this agent is for, for example: keep the roadmap current and critique open designs."
      >
        <textarea
          value={draft.role}
          rows={3}
          onChange={(event) => onDraft({ ...draft, role: event.target.value })}
        />
      </Field>
      <AgentModelField
        value={draft.model}
        choices={models}
        marks={modelMarks}
        onChange={(model) => onDraft({ ...draft, model })}
      />
      <p className="muted environment-hint">
        Permissions only narrow what this environment already allows; its permission mode and safety checks still
        apply. They also bind the sessions this agent starts.
      </p>
      <Row
        label="Local files only"
        description="No web, browser, search, MCP, plugin or command tools; files stay inside this environment’s folders and the agent’s scratch folder."
      >
        <Switch
          label="Local files only"
          checked={draft.access.localOnly}
          onChange={(localOnly) => onDraft({ ...draft, access: { ...draft.access, localOnly } })}
        />
      </Row>
      <AccessRow
        label="MCP servers"
        namesLabel="MCP server names"
        placeholder="github, slack"
        access={draft.access.mcp}
        names={draft.access.mcpNames}
        disabled={draft.access.localOnly}
        onAccess={(mcp) => onDraft({ ...draft, access: { ...draft.access, mcp } })}
        onNames={(mcpNames) => onDraft({ ...draft, access: { ...draft.access, mcpNames } })}
      />
      <AccessRow
        label="Plugins"
        namesLabel="Plugin names"
        placeholder="docs, search"
        access={draft.access.plugins}
        names={draft.access.pluginNames}
        disabled={draft.access.localOnly}
        onAccess={(plugins) => onDraft({ ...draft, access: { ...draft.access, plugins } })}
        onNames={(pluginNames) => onDraft({ ...draft, access: { ...draft.access, pluginNames } })}
      />
      <div className="environment-actions">
        <button type="button" onClick={() => onDraft(null)} disabled={busy}>
          Cancel
        </button>
        <button type="button" className="primary" disabled={busy || !draft.name.trim()} onClick={() => onSave()}>
          {draft.id === null ? "Add" : "Save agent"}
        </button>
      </div>
      {editing && (
        <AgentInitiative
          environmentId={environmentId}
          agent={editing}
          client={client}
          disabled={disabled}
          onOpenSession={onOpenSession}
        />
      )}
    </>
  );
}

/** One allowlist: all, none, or only the named ones. */
function AccessRow({
  label,
  namesLabel,
  placeholder,
  access,
  names,
  disabled,
  onAccess,
  onNames,
}: {
  label: string;
  namesLabel: string;
  placeholder: string;
  access: ToolAccess;
  names: string;
  disabled: boolean;
  onAccess: (access: ToolAccess) => void;
  onNames: (names: string) => void;
}) {
  return (
    <>
      <Field label={label}>
        <Select
          value={access}
          disabled={disabled}
          options={[
            { value: "all", label: "All the environment allows" },
            { value: "none", label: "None" },
            { value: "named", label: "Only these" },
          ]}
          onChange={(value) => onAccess(value as ToolAccess)}
        />
      </Field>
      {access === "named" && !disabled && (
        <Field label={namesLabel} hint="Separated by commas.">
          <input
            type="text"
            value={names}
            placeholder={placeholder}
            onChange={(event) => onNames(event.target.value)}
          />
        </Field>
      )}
    </>
  );
}
