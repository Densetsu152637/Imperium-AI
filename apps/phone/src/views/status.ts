import type { BadgeTone } from "@imperium/ui";
import type { SessionStatus, SessionSummary } from "@imperium/protocol";

import type { LinkStatus } from "../bridge/native.ts";

type Words = { label: string; tone: BadgeTone };

export const LINK_STATUS: Record<LinkStatus, Words> = {
  connecting: { label: "Connecting", tone: "neutral" },
  connected: { label: "Connected", tone: "ok" },
  offline: { label: "Offline", tone: "warn" },
  unpaired: { label: "Not paired", tone: "danger" },
  certificate_changed: { label: "Certificate changed", tone: "danger" },
  stopped: { label: "Stopped", tone: "danger" },
};

const SESSION_STATUS: Record<SessionStatus, Words> = {
  idle: { label: "Idle", tone: "neutral" },
  working: { label: "Working", tone: "accent" },
  needs_attention: { label: "Needs attention", tone: "danger" },
  paused: { label: "Paused", tone: "warn" },
  needs_model: { label: "Needs a model", tone: "warn" },
  watching: { label: "Watching", tone: "ok" },
  merged: { label: "Merged", tone: "ok" },
};

/** The words for a session's status; a newer computer may send one this app does not know. */
export const sessionStatus = (status: SessionStatus): Words => SESSION_STATUS[status] ?? { label: status, tone: "neutral" };

/** The session's name: its title, else the folder it works in. */
export const sessionName = (session: SessionSummary): string =>
  session.title.trim() || session.project_dir.split(/[\\/]/).filter(Boolean).at(-1) || "Session";
