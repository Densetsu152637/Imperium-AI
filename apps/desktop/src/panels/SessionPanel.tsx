// The main session panel: the title and status at the top, then the conversation, the composer,
// and under it a footer with the model selector (and the Ratio profile it runs, if any) at the left and the context meter at the right.
// The meter opens the context breakdown, session totals, and outputs above the composer; the
// options button opens Markdown rendering and the usage-limit policy there. Beside the meter, a
// small budget mark shows when a budget over the session (its environment, endpoint, or model, or
// all usage) has passed an alert threshold.

import { Bot, Gauge, GitBranch, GitCompare, Play, SlidersHorizontal, Square, X } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";

import type {
  BuiltinCommand,
  Attachment,
  BudgetStatus,
  LocalModelRow,
  ModelRow,
  PermissionDecision,
  PermissionRule,
  ResumePolicy,
  RuntimeInfo,
  RuntimeInstallJob,
  SendMode,
  SessionControlResult,
} from "@imperium/protocol";

import { ProjectIcon, projectName, type ProjectIcons } from "../environments/projectIcons";
import { entryForEvent } from "../sessions/sessionSearch";
import { describeUsage, formatShare, indicator, modelSpec } from "../models/budgets";

import { Badge, Notice, ToolGroup } from "@imperium/ui";
import { ProgramCard } from "./ProgramCard";
import { IconButton } from "../components/IconButton";

import { Switch } from "../components/Switch";
import { JumpToLatest } from "../components/JumpToLatest";
import { useFollowScroll } from "../sessions/useFollowScroll";
import { WaitLine } from "../components/WaitLine";
import { modelName, useModelNames } from "../models/modelNames";
import {
  type DaemonClient,
  ROOT,
  agentName,
  breakdownUsed,
  describeUse,
  formatCost,
  formatCount,
  formatResumeTime,
  formatTokens,
  sessionTitle,
  totals,
  type Entry,
  type SessionState,
  groupToolRuns,
  itemForEntry,
  describeWait,
  type Residency,
} from "@imperium/client";

import { reasoningAvailable } from "../sessions/effort";
import { sessionModeOf, type SessionMode } from "../sessions/sessionMode";
import { Composer } from "./Composer";
import { CommentLayer, useSessionComments } from "./CommentLayer";
import { comments as commentStore } from "../sessions/comments";
import { CompareForm } from "./ComparePanel";
import { ContextBreakdownView } from "./ContextBreakdown";
import { ModelSuggestionCard } from "./ModelSuggestionCard";
import { PullRequestCard } from "./PullRequestCard";
import {
  EffortSelect,
  SessionModeSelect,
  PermissionModeSelect,
  SessionModelSelect,
  type Effort,
  type PermissionMode,
} from "./ModelSelect";
import { StatusBadge } from "./StatusBadge";
import { ToolFailureCounter } from "./ToolFailureCounter";
import { formatShortcut } from "../commands/registry";
import { useSettings } from "../settings/settings";
import { bindingFor, isCapturing, triggers } from "../settings/shortcuts";
import { canStop, isStopped } from "../sessions/stop";
import { type QueueChange } from "../sessions/queue";

import { startedByNote } from "../sessions/agents";
import { branchNote } from "../sessions/branches";
import { activeProfile } from "../sessions/profiles";
import type { ToolEffects } from "../sessions/toolEffects";
import { QueueView } from "./QueueView";
import { ResumeControls, describePolicy } from "./ResumeControls";
import { EntryView, PlanView } from "./SessionEntries";

type Props = {
  session: SessionState;
  icons: ProjectIcons;
  /** Sends a message: `queue` starts a turn, or waits while one runs; `steer` joins the running turn. */
  onSend: (text: string, mode: SendMode, attachments: Attachment[]) => void | Promise<boolean | void>;
  /** A slash command: has the daemon send its built-in prompt (`session.builtin`). */
  onCommand?: (command: BuiltinCommand, args: string) => Promise<boolean>;
  /** Edits, removes, or steers a queued message (`session.queue`). */
  onChangeQueued: (id: string, change: QueueChange) => void;
  onRespond: (requestId: number, decision: PermissionDecision) => void;
  /** Saves `rule` (an allow rule the daemon suggested) and allows the request. */
  onAlwaysAllow?: (requestId: number, rule: PermissionRule) => void;
  /** One answer per question, in order. */
  onAnswer: (requestId: number, answers: string[]) => void;
  /** Resolves once the daemon accepted the policy. */
  onSetResumePolicy: (policy: ResumePolicy) => Promise<void>;
  onResumeNow: () => void;
  /** Stops all of the session's work (`true`) or resumes it (`false`): `session.control` `stop` / `resume`. */
  onStop: (stop: boolean) => void;
  /** The model table (`models.list`), offered in the model selector. */
  models: ModelRow[];
  /** Local models found in the model folders (`models.local`), offered after the table. */
  localModels: LocalModelRow[];
  /** The llama.cpp runtime (`models.local`), so choosing a llama.cpp model without one warns first. */
  localRuntime?: RuntimeInfo | null;
  /** Opens the model dialog's Local models page. */
  onOpenLocalModels?: () => void;
  /** Switches the session's model; resolves with the daemon's answer, rejects with its reason. */
  onSetModel: (model: string) => Promise<SessionControlResult>;
  /** Sets the session's reasoning effort; rejects with the daemon's reason. */
  onSetEffort?: (effort: Effort) => Promise<SessionControlResult>;
  /** Switches the session between chat and code; rejects with the daemon's reason. */
  onSetSessionMode?: (mode: SessionMode) => Promise<SessionControlResult>;
  /** Sets the session's permission mode; rejects with the daemon's reason. */
  onSetPermissionMode?: (mode: PermissionMode) => Promise<SessionControlResult>;
  /** For answering model download suggestions and following their downloads. */
  client?: DaemonClient | null;
  /** Resumes an archived session. */
  onUnarchive?: () => void;
  /** Where every budget stands (`budgets.get`), for the indicator beside the context meter. */
  budgets?: BudgetStatus[];
  /** Scrolls to the entry holding this history event (a session search hit); `nonce` repeats it. */
  focusEvent?: { index: number; nonce: number } | null;
  /** llama.cpp being installed, named in the status line while a model waits to load. */
  runtimeInstall?: RuntimeInstallJob | null;
  /** The latest `model.residency` move made for each local model, which the status line words. */
  residency?: Residency;
  /** What the own tools of the session's harness can do, said on its permission requests. */
  toolEffects?: ToolEffects;
  /** Answers the status line's budget question: send the waiting message anyway, or drop it. */
  onBudget?: (confirm: boolean) => void;
  /** Opens a subagent's log in this panel (from its line in the transcript). */
  onOpenAgent?: (agentId: string) => void;
  /** Branches the conversation at a history event (`session.branch`): a copy up to there, as a new session. */
  onBranch?: (eventIndex: number) => void;
  /** Starts a comparison of the same message on several models (`session.compare`); rejects with the daemon's reason. */
  onCompare?: (models: string[], message: string) => Promise<void>;
  /** Opens another session (the one this was branched from). */
  onOpenSession?: (sessionId: string) => void;
  /** Opens the side-by-side view of the comparison this session is a branch of. */
  onViewComparison?: () => void;
  /** Opens the merge dialog for this branch (`session.merge`): shown for a branch with a worktree of its own. */
  onMerge?: () => void;
  /** Text to put in the composer (a branched-from message to edit); `nonce` repeats it. */
  prefill?: { text: string; nonce: number } | null;
  /** The title of a session, for naming the one this was branched from. */
  titleOf?: (sessionId: string) => string | null;
  /** The daemon is unreachable: Send is disabled and says why. */
  offline?: boolean;
};

/** What the footer has opened above the composer. */
type Drawer = "context" | "options" | "compare" | null;

export function SessionPanel({
  session,
  icons,
  onSend,
  onCommand,
  onChangeQueued,
  onRespond,
  onAlwaysAllow,
  onAnswer,
  onSetResumePolicy,
  onResumeNow,
  onStop,
  models,
  localModels,
  localRuntime = null,
  onOpenLocalModels,
  onSetModel,
  onSetEffort,
  onSetSessionMode,
  onSetPermissionMode,
  client = null,
  onUnarchive,
  budgets = [],
  focusEvent = null,
  runtimeInstall = null,
  residency = {},
  toolEffects,
  onBudget,
  onOpenAgent,
  onBranch,
  onCompare,
  onOpenSession,
  onViewComparison,
  onMerge,
  prefill = null,
  titleOf = () => null,
  offline = false,
}: Props) {
  const aliases = useModelNames();
  const settings = useSettings();
  const [rendered, setRendered] = useState(settings.renderMarkdown);
  const [drawer, setDrawer] = useState<Drawer>(null);
  const drawerId = useId();
  useEffect(() => setRendered(settings.renderMarkdown), [settings.renderMarkdown]);
  const entryCount = session.entries.length;
  const last = session.entries.at(-1);
  const lastLength = last && "text" in last ? last.text.length : 0;
  const sessionId = session.summary.session_id;
  const items = useMemo(() => groupToolRuns(session.entries), [session.entries]);

  // Follows the newest output until the reader scrolls up.
  const follow = useFollowScroll({
    count: items.length,
    activity: `${entryCount}:${lastLength}`,
    enabled: settings.autoScroll,
    resetKey: sessionId,
  });
  const conversation = follow.ref;
  const send: Props["onSend"] = (text, mode, attachments) => {
    follow.resume();
    return onSend(text, mode, attachments);
  };
  const pendingComments = useSessionComments(sessionId);

  // A search hit: after any scroll to the end, bring its entry into view and mark it briefly.
  useEffect(() => {
    if (!focusEvent) return;
    const frame = window.requestAnimationFrame(() => {
      const index = entryForEvent(
        session.entries.map((entry) => entry.event),
        focusEvent.index,
      );
      // A hit on a call folded into a group of calls lands on the group's line.
      const item = index === null ? null : itemForEntry(groupToolRuns(session.entries), index);
      const target = item === null ? null : conversation.current?.children.item(item);
      if (!(target instanceof HTMLElement)) return;
      // The reader is looking at the hit now, not the newest output.
      follow.release();
      target.scrollIntoView({ block: "center" });
      target.classList.add("search-focus");
      window.setTimeout(() => target.classList.remove("search-focus"), 2000);
    });
    return () => window.cancelAnimationFrame(frame);
    // Only a new hit (or another session) scrolls; new entries do not.
  }, [focusEvent?.nonce, sessionId]);

  const sum = totals(session.calls);
  const outputs = session.entries.filter((entry): entry is Extract<Entry, { kind: "tool" }> => entry.kind === "tool");
  const archived = session.summary.archived;
  // The Ratio profile pinned when the session was created (the daemon's summary), none for the native loop.
  const profileName = activeProfile(session.summary.harness);
  const toggle = (next: Exclude<Drawer, null>) => setDrawer((open) => (open === next ? null : next));
  const stopped = isStopped(session);
  const runningTasks = Object.values(session.tasks).filter((task) => task.status === "running").length;
  const stoppable = !archived && canStop(session, runningTasks);
  // What the root agent waits on before its first output; the stopped banner says when it is
  // stopped (only a budget question still shows then, since it is about a message not yet sent).
  const described = archived
    ? null
    : describeWait({
        wait: session.waits[ROOT],
        sent: session.sent,
        pause:
          session.pause && !stopped
            ? { cause: session.pause.cause, until: session.pause.untilMs > 0 ? formatResumeTime(session.pause.untilMs) : null }
            : null,
        install: runtimeInstall,
        residency,
        name: (id) => modelName(aliases, id),
      });
  const stopKeys = formatShortcut(bindingFor(settings.shortcuts, "session.stop"));
  const wait = stopped && described?.action !== "budget" ? null : described;
  // The stop shortcut (Ctrl+. by default; Settings → Keyboard) stops a running session or resumes a stopped one.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (isCapturing() || !triggers(event, settings.shortcuts, "session.stop") || archived) return;
      if (stopped || stoppable) {
        event.preventDefault();
        onStop(!stopped);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [stopped, stoppable, archived, onStop, settings.shortcuts]);

  return (
    <div className="session">
      <header className="session-top">
        <div className="session-head">
          <ProjectIcon choice={icons.iconFor(session.summary.project_dir)} />
          <h3 className="session-title" title={sessionTitle(session)}>
            {sessionTitle(session)}
          </h3>
          <StatusBadge session={session} />
          <ToolFailureCounter session={session} />
          {stoppable && (
            <button
              className="stop-session ghost danger"
              onClick={() => onStop(true)}
              title={`Stop: pause the agent and its subagents at their next safe point (${stopKeys})`}
            >
              <Square aria-hidden="true" /> Stop
            </button>
          )}
          {stopped ? (
            <button className="resume-now primary" onClick={() => onStop(false)} title={`Resume all work (${stopKeys})`}>
              <Play aria-hidden="true" /> Resume
            </button>
          ) : (
            session.status === "paused" && (
              <button className="resume-now primary" onClick={onResumeNow}>
                Resume now
              </button>
            )
          )}
        </div>
      </header>

      {session.summary.isolation_notice && !archived && (
        // The default tier fell back to policy: commands run with the user's own rights.
        <Notice tone="warn" className="isolation-notice">
          {session.summary.isolation_notice}
        </Notice>
      )}

      {session.summary.branched_from && (
        <p className="branch-note muted">
          <GitBranch aria-hidden="true" />
          <span>{branchNote(session.summary, titleOf)}</span>
          {onOpenSession && (
            <button type="button" className="link" onClick={() => onOpenSession(session.summary.branched_from!.session_id)}>
              Open it
            </button>
          )}
          {session.summary.comparison_id && onViewComparison && (
            <button type="button" className="link" onClick={onViewComparison}>
              Compare side by side
            </button>
          )}
          {onMerge && !archived && session.summary.worktrees.length > 0 && (
            <button type="button" className="link" onClick={onMerge} disabled={session.busy} title="Apply this branch's file changes to the session it was branched from">
              Merge into source…
            </button>
          )}
        </p>
      )}

      {session.summary.started_by && (
        <p className="branch-note muted" title={startedByNote(session.summary.started_by)}>
          <Bot aria-hidden="true" />
          <span>{startedByNote(session.summary.started_by)}</span>
        </p>
      )}

      <PullRequestCard
        sessionId={sessionId}
        url={session.summary.pull_request_url ?? null}
        archived={archived}
        client={client}
      />

      {session.plan && <PlanView plan={session.plan} />}

      <div className="conversation" aria-live="polite" ref={conversation}>
        {items.map((item) =>
          item.kind === "tools" ? (
            <ToolGroup key={item.index} calls={item.calls} />
          ) : item.kind === "program" ? (
            <ProgramCard key={item.index} program={item.program} calls={item.calls} />
          ) : item.entry.kind === "suggestion" ? (
            <ModelSuggestionCard
              key={item.index}
              entry={item.entry}
              sessionId={session.summary.session_id}
              client={client}
              onSetModel={(model) => onSetModel(model).catch(() => null)}
            />
          ) : (
            <EntryView
              key={item.index}
              entry={item.entry}
              rendered={rendered}
              onRespond={onRespond}
              onAlwaysAllow={onAlwaysAllow}
              onAnswer={onAnswer}
              onOpenAgent={onOpenAgent}
              agentName={(id) => agentName(session, id)}
              onBranch={archived ? undefined : onBranch}
              capped={session.summary.capped === true}
              toolEffects={toolEffects}
            />
          ),
        )}
        {session.sent && <div className="message user prose pending">{session.sent.text}</div>}
        {wait ? (
          <WaitLine
            view={wait}
            onStop={stoppable || session.sent ? () => onStop(true) : undefined}
            onResume={() => onStop(false)}
            onResumeNow={onResumeNow}
            onBudget={onBudget}
          />
        ) : (
          session.busy && <p className="working">Working…</p>
        )}
      </div>
      <JumpToLatest follow={follow} />
      <CommentLayer sessionId={sessionId} container={conversation} />

      {archived && (
        <div className="archived-note" role="status">
          <span>This session is archived: it is not running and keeps its history. Unarchive it to continue.</span>
          {onUnarchive && (
            <button className="primary" onClick={onUnarchive}>
              Unarchive
            </button>
          )}
        </div>
      )}

      {session.summary.model === null && !archived && (
        <p className="needs-model" role="status">
          This session has no model yet. Pick one with the model selector under the message box (or set a default under
          Settings → Models);
          {session.status === "needs_model"
            ? " your messages are waiting and run as soon as it has one."
            : " messages you send wait until then."}
        </p>
      )}

      {stopped && !archived && (
        <div className="stopped-banner" role="status">
          <span>Stopped. The agent and its subagents are paused where they were; messages you send wait in the queue.</span>
          <button className="primary" onClick={() => onStop(false)}>
            <Play aria-hidden="true" /> Resume
          </button>
        </div>
      )}
      {session.queue.length > 0 && <QueueView queue={session.queue} busy={session.busy} onChange={onChangeQueued} />}

      {drawer && (
        <section
          id={drawerId}
          className="session-drawer"
          aria-label={drawer === "context" ? "Context and outputs" : drawer === "compare" ? "Compare models" : "Session options"}
        >
          <IconButton icon={X} label="Close" size="sm" className="session-drawer-close" onClick={() => setDrawer(null)} />
          {drawer === "compare" ? (
            onCompare && (
              <CompareForm
                models={models}
                localModels={localModels}
                onStart={onCompare}
                onClose={() => setDrawer(null)}
              />
            )
          ) : drawer === "context" ? (
            <div className="session-sections">
              <section className="context-window-section">
                <h3>Context window</h3>
                <ContextBreakdownView session={session} />
              </section>
              <section>
                <h3>Session totals</h3>
                <dl>
                  <dt>Prompt tokens</dt>
                  <dd>{formatCount(sum.prompt)}</dd>
                  <dt>Cached</dt>
                  <dd>{formatCount(sum.cached)}</dd>
                  <dt>Completion</dt>
                  <dd>{formatCount(sum.completion)}</dd>
                  <dt>Model calls</dt>
                  <dd>{session.calls.length}</dd>
                  <dt>Cost</dt>
                  <dd>{formatCost(sum.costUsd)}</dd>
                </dl>
              </section>
              <section>
                <h3>Outputs</h3>
                {outputs.length === 0 ? (
                  <p className="muted">No tool output yet.</p>
                ) : (
                  <ul className="outputs">
                    {outputs.slice(-8).map((tool, index) => (
                      <li key={index} className={tool.ok === false ? "failed" : undefined} title={tool.output}>
                        {tool.summary}
                      </li>
                    ))}
                  </ul>
                )}
              </section>
            </div>
          ) : (
            <div className="session-sections session-options">
              <section>
                <h3>Display</h3>
                <label className="option-row">
                  <Switch checked={rendered} onChange={setRendered} label="Render Markdown" />
                  Render Markdown
                </label>
                <p className="muted" title={session.summary.project_dir}>
                  {projectName(session.summary.project_dir)} · {session.summary.isolation}
                </p>
              </section>
              <section>
                <h3>Usage limits</h3>
                <ResumeControls
                  key={session.summary.session_id}
                  policy={session.summary.resume_policy}
                  onSave={onSetResumePolicy}
                />
              </section>
            </div>
          )}
        </section>
      )}

      <Composer
        sessionId={session.summary.session_id}
        busy={session.busy}
        hidden={archived}
        client={client}
        placeholder={composerHint(settings.sendKey === "enter", session.busy)}
        onSend={send}
        comments={pendingComments}
        onRemoveComment={(id) => commentStore.remove(sessionId, id)}
        onCommentsSent={(ids) => commentStore.drop(sessionId, ids)}
        onCommand={onCommand && ((command, args) => {
          follow.resume();
          return onCommand(command, args);
        })}
        prefill={prefill}
        offline={offline}
      />

      <footer className="session-footer" aria-label="Session status">
        <SessionModelSelect
          key={session.summary.session_id}
          current={session.summary.model}
          busy={session.busy}
          disabled={archived}
          models={models}
          local={localModels}
          runtime={localRuntime}
          onOpenLocalModels={onOpenLocalModels}
          onSwitch={onSetModel}
        />
        {profileName && (
          <Badge className="session-profile" title="The Ratio profile this session runs, chosen when it was started. A new session can run another.">
            {`${profileName} profile`}
          </Badge>
        )}
        {onSetSessionMode && (
          <SessionModeSelect
            key={`session-mode-${session.summary.session_id}`}
            current={sessionModeOf(session.summary)}
            busy={session.busy}
            disabled={archived}
            onChange={onSetSessionMode}
          />
        )}
        {onSetEffort && (
          <EffortSelect
            key={`effort-${session.summary.session_id}`}
            current={session.summary.effort}
            reasons={reasoningAvailable(session.summary)}
            hasModel={session.summary.model !== null}
            disabled={archived}
            onChange={onSetEffort}
          />
        )}
        {onSetPermissionMode && (
          <PermissionModeSelect
            key={`mode-${session.summary.session_id}`}
            current={session.summary.permission_mode}
            disabled={archived}
            onChange={onSetPermissionMode}
          />
        )}
        {session.summary.capped && (
          <Badge
            tone="warn"
            title="Every call that is not a read asks, whatever the mode or the rules say, and an approval covers one call only. A session started from review comments written by other people stays capped for good: start a new session, or branch, to work uncapped. A session woken by review comments is capped until the wake ends."
          >
            capped (review wake)
          </Badge>
        )}
        <span className="session-footer-spacer" />
        {sum.costUsd !== null && (
          <span className="session-cost muted" title="Session cost">
            {formatCost(sum.costUsd)}
          </span>
        )}
        {onCompare && !archived && (
          <IconButton
            icon={GitCompare}
            label="Compare models"
            tooltip="Compare models: send one message to a copy of this conversation on several models"
            size="sm"
            className="footer-button"
            onClick={() => toggle("compare")}
            aria-expanded={drawer === "compare"}
            aria-controls={drawer === "compare" ? drawerId : undefined}
            disabled={session.busy}
          />
        )}
        <IconButton
          icon={SlidersHorizontal}
          label="Session options"
          tooltip={`Session options: Markdown and usage limits (when usage runs out: ${describePolicy(session.summary.resume_policy)})`}
          size="sm"
          className="footer-button"
          onClick={() => toggle("options")}
          aria-expanded={drawer === "options"}
          aria-controls={drawer === "options" ? drawerId : undefined}
        />
        <BudgetMark
          budgets={budgets}
          environmentId={session.summary.environment_id ?? null}
          spec={modelSpec(session.summary.model, models)}
        />
        <ContextMeter
          session={session}
          promptTokens={sum.prompt}
          open={drawer === "context"}
          controls={drawer === "context" ? drawerId : undefined}
          onToggle={() => toggle("context")}
        />
      </footer>
    </div>
  );
}

/**
 * How full the root agent's context was on its latest call, as a small bar and `12.3k / 32.8k`;
 * pressing it opens the full breakdown.
 */
function ContextMeter({
  session,
  promptTokens,
  open,
  controls,
  onToggle,
}: {
  session: SessionState;
  promptTokens: number;
  open: boolean;
  controls?: string;
  onToggle: () => void;
}) {
  const breakdown = session.breakdowns[ROOT];
  const used = breakdown ? breakdownUsed(breakdown) : 0;
  const limit = breakdown?.contextWindow ?? null;
  const share = limit ? Math.min(used / limit, 1) : null;
  const text = breakdown
    ? limit
      ? `${formatTokens(used)} / ${formatTokens(limit)}`
      : `${formatTokens(used)} tokens`
    : promptTokens > 0
      ? `${formatTokens(promptTokens)} prompt tokens`
      : "Context";
  const level = share === null ? "" : share >= 0.9 ? " full" : share >= 0.7 ? " high" : "";
  return (
    <button
      type="button"
      className={`ghost context-meter${level}`}
      onClick={onToggle}
      aria-expanded={open}
      aria-controls={controls}
      title={
        breakdown
          ? `Context: ${describeUse(breakdown)}${share !== null ? ` (${Math.round(share * 100)}%)` : ""}. Show the breakdown, totals, and outputs.`
          : "Show the context breakdown, totals, and outputs"
      }
    >
      {share !== null && (
        <span className="context-meter-bar" aria-hidden="true">
          <span style={{ width: `${Math.max(share * 100, 2)}%` }} />
        </span>
      )}
      <span className="context-meter-text">{text}</span>
    </button>
  );
}

/**
 * A small mark when a budget over the session has passed an alert threshold: amber near the
 * limit, red when used up. Its title lists each such budget.
 */
function BudgetMark({
  budgets,
  environmentId,
  spec,
}: {
  budgets: BudgetStatus[];
  environmentId: string | null;
  spec: string | null;
}) {
  const shown = indicator(budgets, environmentId, spec);
  if (!shown) return null;
  const lines = shown.all.map(
    (status) =>
      `${status.label}: ${formatShare(status.share)} (${describeUsage(status, formatTokens)}), resets ${status.window_end}` +
      (status.exceeded && status.budget.action !== "warn"
        ? status.budget.action === "ask"
          ? "; new turns ask first"
          : "; new turns are blocked"
        : ""),
  );
  return (
    <span className={`budget-mark ${shown.level}`} role="status" title={lines.join("\n")}>
      <Gauge aria-hidden="true" />
      <span>{formatShare(shown.status.share)}</span>
      <span className="visually-hidden">of {shown.status.label}</span>
    </span>
  );
}

/** The composer's placeholder: what Enter does now, and how to steer while a turn runs. */
function composerHint(enterSends: boolean, busy: boolean): string {
  const key = enterSends ? "Enter" : "Ctrl+Enter";
  const newline = enterSends ? "Shift+Enter" : "Enter";
  return busy
    ? `${key} queues for after this turn · Steer a queued message to send it now (or Ctrl+Shift+Enter)`
    : `Message the agent (${key} to send, ${newline} for a new line)`;
}
