// The one card for a decision the user is asked for, wherever it is asked: a permission request in
// a transcript and a request from unattended work in the Approvals panel (and the phone). It says
// who asks, what exactly (the command or change in a code well), and its scope, then offers Allow
// and Deny with the "always" choices one step away under *Always…*, each with its effect in
// words. An answered card names the decision. A tier 2 surface (glass.css `.approval-card`).
//
// Two ways to use it: the general props (`summary`, `onAllow`, `onDeny` …), or `approval` with
// `onRespond`, which maps an `ApprovalInfo` onto them.

import { Check, ChevronDown, ShieldCheck, X } from "lucide-react";
import { useId, useState, type ReactNode } from "react";

import type { ApprovalInfo } from "@imperium/protocol";

import { COPY } from "../copy.ts";
import { Badge } from "./Badge.tsx";

/** What the user answered: allowed this once, allowed from now on, or denied. */
export type ApprovalDecision = "allow" | "allow_always" | "deny";

/** One of the "always" ways to allow, with what it does in a sentence. */
export type AlwaysChoice = { label: string; description: string; onSelect: () => void };

/** The words an answered card shows for each decision. */
export const DECISION_TEXT: Record<ApprovalDecision, string> = {
  allow: "Allowed once",
  allow_always: "Always allowed",
  deny: "Denied",
};

type CardProps = {
  /** What kind of request, as a short badge (`run_command`, `push`). */
  kind?: string;
  /** What is asked, in a sentence. */
  summary: ReactNode;
  /** The exact command line, or the exact text that will be posted, drawn in a code well. */
  command?: string;
  /** Who asks: the session, environment or agent. */
  origin?: ReactNode;
  /** What allowing covers ("This command only, this time"). */
  scope?: ReactNode;
  /** More, behind *Details*: the full arguments, the rule an "always" choice adds. */
  details?: ReactNode;
  /** The "always" choices; none hides *Always…*. */
  always?: readonly AlwaysChoice[];
  /** Set once answered: the card shows the decision instead of the buttons. */
  answered?: ApprovalDecision | null;
  onAllow?: () => void;
  onDeny?: () => void;
  /** The group's accessible name. */
  label?: string;
  /** `li` inside a list (the Approvals panel), `div` elsewhere (a transcript). */
  as?: "li" | "div";
  /** Extra classes for layout only. */
  className?: string;
};

type LegacyProps = {
  approval: Pick<ApprovalInfo, "id" | "kind" | "summary"> & Partial<Pick<ApprovalInfo, "text">>;
  /** Answers the request: `true` allows it, `false` denies it. */
  onRespond: (id: number, approve: boolean) => void;
  origin?: ReactNode;
  answered?: ApprovalDecision | null;
  className?: string;
};

export function ApprovalCard(props: CardProps | LegacyProps) {
  if ("approval" in props) {
    const { approval, onRespond, ...rest } = props;
    return (
      <ApprovalCardView
        {...rest}
        as="li"
        kind={approval.kind}
        summary={approval.summary}
        command={approval.text}
        onAllow={() => onRespond(approval.id, true)}
        onDeny={() => onRespond(approval.id, false)}
      />
    );
  }
  return <ApprovalCardView {...props} />;
}

function ApprovalCardView({
  kind,
  summary,
  command,
  origin,
  scope,
  details,
  always = [],
  answered = null,
  onAllow,
  onDeny,
  label = "Approval request",
  as = "div",
  className,
}: CardProps) {
  const [showAlways, setShowAlways] = useState(false);
  const alwaysId = useId();
  const card = (
    <div role="group" aria-label={label} className={`approval-card${answered ? " answered" : ""}${className ? ` ${className}` : ""}`}>
      {(kind || origin) && (
        <div className="approval-card-head">
          {kind && <Badge tone="accent">{kind}</Badge>}
          {origin && <span className="approval-card-origin">{origin}</span>}
        </div>
      )}
      <p className="approval-card-summary">{summary}</p>
      {command && (
        <pre className="approval-card-command">
          <code>{command}</code>
        </pre>
      )}
      {scope && <p className="approval-card-scope">{scope}</p>}
      {details && (
        <details className="approval-card-details">
          <summary>Details</summary>
          {details}
        </details>
      )}
      {answered ? (
        <p className={`approval-card-decision ${answered}`}>
          {answered === "deny" ? <X aria-hidden="true" /> : <Check aria-hidden="true" />}
          {DECISION_TEXT[answered]}
        </p>
      ) : (
        <>
          <div className="approval-card-actions">
            <button type="button" className="primary small" onClick={onAllow}>
              <Check aria-hidden="true" /> {COPY.allow}
            </button>
            <button type="button" className="ghost danger small" onClick={onDeny}>
              <X aria-hidden="true" /> {COPY.deny}
            </button>
            {always.length > 0 && (
              <button type="button" className="ghost small approval-card-more" aria-expanded={showAlways} aria-controls={alwaysId} onClick={() => setShowAlways(!showAlways)}>
                {COPY.always}
                <ChevronDown aria-hidden="true" />
              </button>
            )}
          </div>
          {always.length > 0 && showAlways && (
            <ul id={alwaysId} className="approval-card-always" aria-label="Ways to always allow">
              {always.map((choice) => (
                <li key={choice.label}>
                  <button type="button" className="ghost small" onClick={choice.onSelect}>
                    <ShieldCheck aria-hidden="true" /> {choice.label}
                  </button>
                  <p className="approval-card-always-text">{choice.description}</p>
                </li>
              ))}
            </ul>
          )}
        </>
      )}
    </div>
  );
  // In a list the item keeps its list semantics and the group sits inside it.
  return as === "li" ? <li className="approval-card-item">{card}</li> : card;
}
