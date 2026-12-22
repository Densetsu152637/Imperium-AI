import type { DaemonClient } from "@imperium/client";
import type { CloudStatusResult, PrStatus, SessionSummary } from "@imperium/protocol";
import { Badge, EmptyState, type BadgeTone } from "@imperium/ui";
import { Activity as ActivityIcon } from "lucide-react";
import { useEffect, useState } from "react";

import { ExternalLink } from "../content.tsx";
import type { ActivityItem } from "../state/phone.ts";

const PR_TONE: Record<PrStatus["state"], BadgeTone> = { open: "ok", draft: "neutral", merged: "accent", closed: "danger" };

/** The checks in words ("3 passed, 1 failed"); none is said so. */
export function checksText({ passed, failed, pending }: PrStatus["checks"]): string {
  const parts = [
    [passed, "passed"],
    [failed, "failed"],
    [pending, "running"],
  ] as const;
  return (
    parts
      .filter(([count]) => count > 0)
      .map(([count, word]) => `${count} ${word}`)
      .join(", ") || "No checks"
  );
}

type Loaded = { pullRequests: PrStatus[]; cloud: CloudStatusResult | null };

/**
 * The computer's cloud sign-in and the pull requests its sessions are bound to. The link carries
 * one call at a time and these can be slow, so they are asked one after the other and only while
 * this view is open; one that fails is left out.
 */
async function load(client: DaemonClient, sessions: readonly SessionSummary[], live: () => boolean, onLoaded: (loaded: Loaded) => void): Promise<void> {
  const cloud = await client.call<CloudStatusResult>("cloud.status").catch(() => null);
  let pullRequests: PrStatus[] = [];
  if (live()) onLoaded({ cloud, pullRequests });
  for (const { session_id, pull_request_url } of sessions) {
    if (!live()) return;
    if (!pull_request_url) continue;
    const status = await client.call<PrStatus>("pull_requests.status", { session_id }).catch(() => null);
    if (!status || pullRequests.some(({ url }) => url === status.url)) continue;
    pullRequests = [...pullRequests, status];
    if (live()) onLoaded({ cloud, pullRequests });
  }
}

export function Activity({ activity, sessions, client }: { activity: ActivityItem[]; sessions: SessionSummary[] | null; client: DaemonClient | null }) {
  const [loaded, setLoaded] = useState<Loaded>({ pullRequests: [], cloud: null });
  useEffect(() => {
    if (!client || !sessions) return;
    let live = true;
    void load(client, sessions, () => live, setLoaded);
    return () => {
      live = false;
    };
  }, [client, sessions]);

  const { cloud, pullRequests } = loaded;
  return (
    <>
      {cloud && (
        <p className="meta">Imperium Cloud: {cloud.signed_in ? `signed in${cloud.account ? ` as ${cloud.account.email}` : ""}` : "not signed in"}</p>
      )}
      {pullRequests.length > 0 && (
        <section className="stack">
          <h2>Pull requests</h2>
          <ul className="list">
            {pullRequests.map((status) => (
              <li key={status.url} className="card row">
                <span className="row-title">
                  <ExternalLink href={status.url}>
                    {status.repo}#{status.number}
                  </ExternalLink>
                </span>
                <Badge tone={PR_TONE[status.state] ?? "neutral"}>{status.state}</Badge>
                <span className="row-detail">
                  {status.title} · {checksText(status.checks)}
                </span>
              </li>
            ))}
          </ul>
        </section>
      )}
      <section className="stack">
        <h2>Recent</h2>
        {activity.length === 0 ? (
          <EmptyState icon={ActivityIcon} title="Nothing yet" body="Schedules, fixes and requests appear here as they happen." />
        ) : (
          <ul className="list">
            {activity.map(({ key, at, text }) => (
              <li key={key} className="card row">
                <span className="row-detail">{text}</span>
                <time className="meta" dateTime={new Date(at).toISOString()}>
                  {new Date(at).toLocaleTimeString([], { timeStyle: "short" })}
                </time>
              </li>
            ))}
          </ul>
        )}
      </section>
    </>
  );
}
