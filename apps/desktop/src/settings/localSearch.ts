// What the local search card (LocalSearchCard.tsx) says for a `local_search.status`: which state it
// shows, the paused engines in words, and what an install downloads. No calls are made here.

import type { LocalSearchEngine, LocalSearchOffer, LocalSearchStatusResult } from "@imperium/protocol";

/** The calls that change the install, each the user's own (`runtime_user_call` makes them). */
export type LocalSearchChange = "local_search.install" | "local_search.update" | "local_search.use" | "local_search.remove";

/** Shown before the install and with the card: where searches go and what the engines see. */
export const DISCLOSURE =
  "Local search runs SearXNG on this computer. Your searches do not go to an Imperium server or a search API: SearXNG sends each one from your internet address to the search engines that are on. " +
  "They see your address and the search, as when you search in a browser, but no cookies or account, and SearXNG presents itself to them as a web browser. " +
  "Upstream leaves Google, Bing and Brave off because they are the likeliest to block searches; an engine that does is paused for a while. Imperium says so and does not try to get around it.";

/** The states of the card, the most pressing first. */
export type CardState = "installing" | "failed" | "not-installed" | "unused" | "paused" | "starting" | "running" | "stopped";

/** The engines that are on and paused. */
export const pausedEngines = (status: LocalSearchStatusResult): LocalSearchEngine[] => status.engines.filter((engine) => engine.enabled && engine.suspended !== null);

export function cardState(status: LocalSearchStatusResult): CardState {
  if (status.job?.state === "running") return "installing";
  if (status.state === "not_installed") return status.selected ? "not-installed" : "unused";
  if (status.state === "failed") return "failed";
  if (pausedEngines(status).length > 0) return "paused";
  return status.state;
}

/** The card's badge: its words and tone. */
export const STATE_BADGES: Record<CardState, { text: string; tone: "ok" | "warn" | "danger" | "neutral" }> = {
  installing: { text: "installing", tone: "neutral" },
  failed: { text: "failed", tone: "danger" },
  "not-installed": { text: "not installed", tone: "warn" },
  unused: { text: "not used", tone: "neutral" },
  paused: { text: "engine paused", tone: "warn" },
  starting: { text: "starting", tone: "neutral" },
  running: { text: "running", tone: "ok" },
  stopped: { text: "ready", tone: "ok" },
};

const REASONS: Record<NonNullable<LocalSearchEngine["suspended"]>, string> = {
  captcha: "it asked for a CAPTCHA",
  too_many_requests: "too many requests",
  access_denied: "it denied access",
  other: "it kept failing",
};

/** Why an engine is paused and until when, in `locale`'s words for the time. */
export function pausedText(engine: LocalSearchEngine, locale?: string): string {
  if (engine.suspended === null) return "";
  const until = engine.suspended_until_ms === null ? "" : ` until ${new Date(engine.suspended_until_ms).toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" })}`;
  return `${engine.name} is paused${until}: ${REASONS[engine.suspended]}.`;
}

/** The first characters of a commit, as SearXNG's own pages show it. */
export const shortCommit = (commit: string): string => commit.slice(0, 12);

/** About how much an offer downloads, in MiB. */
export const downloadMib = (offer: LocalSearchOffer): number => offer.downloads.reduce((sum, download) => sum + download.approx_mib, 0);

/** The call the offer's button makes, with exactly the commit that is shown. */
export const approval = (status: LocalSearchStatusResult, offer: LocalSearchOffer): { method: LocalSearchChange; params: { commit: string } } => ({
  method: status.commit === null ? "local_search.install" : "local_search.update",
  params: { commit: offer.commit },
});
