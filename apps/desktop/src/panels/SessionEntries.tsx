// One transcript entry (EntryView), the agent's questions inside one, and the plan the agent keeps;
// the session panel and a subagent's view (AgentView) both draw with them.

import { GitBranch, ShieldCheck, ShieldPlus } from "lucide-react";
import { useState } from "react";
import type { PermissionDecision, PermissionRule, Plan, Question } from "@imperium/protocol";
import { describeRule } from "../components/PermissionsEditor";
import { Badge, Markdown, Notice, ThinkingBlock, ToolCall } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { Menu } from "../components/Menu";
import { describeOutcome, formatCost, formatCount, type Entry } from "@imperium/client";
import { SentAttachments } from "../components/AttachmentChips";
import { COMMENT_TARGET } from "./CommentLayer";
import { steeredLabel } from "../sessions/queue";
import { ModelName } from "../components/ModelName";

/** A batch of questions from the agent; each starts at its recommended answer. */
function QuestionsView({
  entry,
  onAnswer,
}: {
  entry: Extract<Entry, { kind: "questions" }>;
  onAnswer: (requestId: number, answers: string[]) => void;
}) {
  const [answers, setAnswers] = useState<string[]>(() => entry.questions.map((question: Question) => question.recommended));
  const inputId = `question-${entry.requestId}`;
  const setAnswer = (index: number, value: string) =>
    setAnswers((all) => all.map((answer, at) => (at === index ? value : answer)));
  return (
    <form
      className="questions"
      aria-label="Questions from the agent"
      onSubmit={(event) => {
        event.preventDefault();
        if (!entry.answered) onAnswer(entry.requestId, answers);
      }}
    >
      {entry.questions.map((question: Question, index: number) => (
        <div key={index} className="question">
          <label htmlFor={`${inputId}-${index}`}>{question.question}</label>
          {question.options.length > 0 && (
            <span className="buttons">
              {question.options.map((option) => (
                <button
                  type="button"
                  key={option}
                  className={answers[index] === option ? "primary" : ""}
                  disabled={entry.answered}
                  onClick={() => setAnswer(index, option)}
                >
                  {option}
                </button>
              ))}
            </span>
          )}
          <input
            className="field"
            id={`${inputId}-${index}`}
            value={answers[index] ?? ""}
            disabled={entry.answered}
            onChange={(event) => setAnswer(index, event.target.value)}
          />
          <span className="muted">Suggested: {question.recommended}</span>
        </div>
      ))}
      {entry.answered ? (
        <span className="muted">{entry.closedReason ? `Closed: ${entry.closedReason}` : "Answered"}</span>
      ) : (
        <button type="submit" className="primary">
          Send answers
        </button>
      )}
    </form>
  );
}

/** One transcript entry; the session panel and a subagent's view (AgentView) both draw with it. */
export function EntryView({
  entry,
  rendered,
  onRespond,
  onAlwaysAllow,
  onAnswer,
  onOpenAgent,
  agentName = (id) => id,
  onBranch,
  capped = false,
}: {
  entry: Entry;
  rendered: boolean;
  /** The session is capped (review wake): an approval covers one call and cannot be kept for the session. */
  capped?: boolean;
  onRespond: (requestId: number, decision: PermissionDecision) => void;
  onAlwaysAllow?: (requestId: number, rule: PermissionRule) => void;
  onAnswer: (requestId: number, answers: string[]) => void;
  onOpenAgent?: (agentId: string) => void;
  /** A subagent's title by id, for lines that mention one. */
  agentName?: (agentId: string) => string;
  /** Branches the conversation from this message (hover action); not offered without it. */
  onBranch?: (eventIndex: number) => void;
}) {
  const branch = (title: string) =>
    onBranch &&
    entry.event !== undefined && (
      <IconButton
        icon={GitBranch}
        label="Branch from here"
        tooltip={title}
        size="sm"
        className="message-action"
        onClick={() => onBranch(entry.event!)}
      />
    );
  switch (entry.kind) {
    case "user":
      return (
        <div className="message user prose">
          {branch("Branch from here: continue a copy of the conversation as it was before this message, with the message ready to edit")}
          {entry.attachments && <SentAttachments attachments={entry.attachments} />}
          {entry.text}
        </div>
      );
    case "steer":
      return (
        <div className="message user steer prose" title="Steered: joined the running turn here">
          <span className="steer-label">{steeredLabel(entry.paused)}</span>
          {entry.attachments && <SentAttachments attachments={entry.attachments} />}
          {entry.text}
        </div>
      );
    case "assistant":
      return (
        <div className="message assistant prose" {...{ [COMMENT_TARGET]: "" }}>
          {branch("Branch from here: continue a copy of the conversation up to this reply")}
          {rendered ? <Markdown>{entry.text}</Markdown> : <pre>{entry.text}</pre>}
        </div>
      );
    case "thinking":
      return <ThinkingBlock entry={entry} />;
    case "tool":
      return <ToolCall entry={entry} />;
    case "task":
      return (
        <div className="task-line" title={`${entry.taskId}\n${entry.brief}`}>
          →{" "}
          {onOpenAgent ? (
            <button type="button" className="link task-open" onClick={() => onOpenAgent(entry.taskId)}>
              {entry.title}
            </button>
          ) : (
            <strong>{entry.title}</strong>
          )}{" "}
          <span className="muted">
            {entry.taskId} · <ModelName name={entry.model} />
          </span>
        </div>
      );
    case "permission":
      return (
        <div className="permission" role="group" aria-label="Permission request">
          <span>
            {entry.agentId !== "root" && (
              <Badge tone="accent" title={entry.agentId}>
                {agentName(entry.agentId)}
              </Badge>
            )}{" "}
            Allow{" "}
            <strong>{entry.summary}</strong>?
          </span>
          {entry.answered ? (
            <span className="muted permission-outcome" data-decision={entry.decision ?? "answered"}>
              {describeOutcome(entry)}
            </span>
          ) : (
            <span className="buttons">
              <button className="primary small" onClick={() => onRespond(entry.requestId, "allow")}>
                Allow
              </button>
              <button className="ghost danger small" onClick={() => onRespond(entry.requestId, "deny")}>
                Deny
              </button>
              <Menu
                label="More ways to allow"
                items={[
                  ...(capped
                    ? []
                    : [
                        entry.tool === "run_command"
                          ? {
                              // A command allowed for the session is that exact command line only.
                              label: "Always this command, this session",
                              icon: ShieldCheck,
                              title: "Runs this exact command line again without asking for the rest of the session; any other command still asks.",
                              onSelect: () => onRespond(entry.requestId, "allow_for_session"),
                            }
                          : { label: "Always this session", icon: ShieldCheck, onSelect: () => onRespond(entry.requestId, "allow_for_session") },
                      ]),
                  ...(entry.suggestedRule && onAlwaysAllow
                    ? [
                        {
                          label: `Always allow ${entry.suggestedRule.pattern ?? "this tool"}`,
                          icon: ShieldPlus,
                          title: `Adds an allow rule to this environment's permissions (Settings → Permissions for global rules): ${describeRule(entry.suggestedRule)}`,
                          onSelect: () => entry.suggestedRule && onAlwaysAllow(entry.requestId, entry.suggestedRule),
                        },
                      ]
                    : []),
                ]}
              />
            </span>
          )}
        </div>
      );
    case "questions":
      return <QuestionsView entry={entry} onAnswer={onAnswer} />;
    case "turn":
      return (
        <p className="turn-summary">
          {formatCount(entry.usage.prompt_tokens)} in ({formatCount(entry.usage.cached_tokens)} cached) ·{" "}
          {formatCount(entry.usage.completion_tokens)} out · {formatCost(entry.costUsd)} · {entry.steps} model calls
        </p>
      );
    case "error":
      return (
        <Notice tone="danger" title="Turn failed" className="entry-notice">
          {entry.message}
        </Notice>
      );
    case "notice":
      return (
        <Notice tone="info" className="entry-notice">
          {entry.message}
        </Notice>
      );
    case "suggestion":
      return null;
  }
}

const STEP_MARK: Record<Plan["steps"][number]["status"], string> = {
  pending: "○",
  in_progress: "▸",
  done: "✓",
  blocked: "!",
  skipped: "–",
};

export function PlanView({ plan }: { plan: Plan }) {
  const done = plan.steps.filter((step) => step.status === "done").length;
  return (
    <details className="plan" open>
      <summary>
        Plan{plan.goal ? `: ${plan.goal}` : ""}{" "}
        <span className="muted">
          {done}/{plan.steps.length}
        </span>
      </summary>
      <ol>
        {plan.steps.map((step, index) => (
          <li key={index} className={`step ${step.status}`}>
            <span className="mark">{STEP_MARK[step.status]}</span> {step.title}
            {step.depends_on.length > 0 && <span className="muted"> · after {step.depends_on.join(", ")}</span>}
            {step.owner && <span className="muted"> · {step.owner}</span>}
            {step.acceptance && <div className="muted">Done when: {step.acceptance}</div>}
          </li>
        ))}
      </ol>
      {plan.assumptions.length > 0 && <PlanNotes title="Assumptions" items={plan.assumptions} />}
      {plan.open_questions.length > 0 && <PlanNotes title="Open questions" items={plan.open_questions} />}
    </details>
  );
}

function PlanNotes({ title, items }: { title: string; items: string[] }) {
  return (
    <div className="muted">
      {title}:
      <ul>
        {items.map((item, index) => (
          <li key={index}>{item}</li>
        ))}
      </ul>
    </div>
  );
}
