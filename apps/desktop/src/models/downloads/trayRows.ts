// The downloads card in the bottom-right corner of the window (DownloadTray.tsx): which model
// downloads it lists and for how long, their speed and time left, and where the card sits so it
// does not cover the composer's send button. Pure, so the rules are tested without a window
// (test/downloadTray.test.ts).
//
// A running download stays until it ends. A finished or cancelled one shows *Downloaded* or
// *Cancelled* for a moment, then goes. A failed one stays until the user has had it in front of
// them for 10 seconds: its time counts only while the window is shown and focused and the card is
// on screen, and pauses otherwise; it can also be dismissed. The card hides once no row is left.

import type { DownloadJob } from "@imperium/protocol";

/** How long a finished or cancelled download stays listed, in ms. */
export const ENDED_SHOWN_MS = 2_000;
/** How long a failed download stays listed while it can be seen, in ms. */
export const FAILED_SEEN_MS = 10_000;
/**
 * The most one tick may add to a failed row's seen time, in ms: after a sleep or a long pause the
 * gap between ticks is not time the user spent looking at the card.
 */
export const MAX_TICK_CREDIT_MS = 1_000;
/** How far back the speed is measured, in ms. */
const SPEED_WINDOW_MS = 10_000;

export type TrayRow = {
  job: DownloadJob;
  /** Recent (time, bytes done) readings, for the speed. */
  samples: { at: number; bytes: number }[];
  /** When it finished, failed or was cancelled; null while it runs. */
  endedAt: number | null;
  /** How long a failed row has been seen (window shown and focused, card on screen), in ms. */
  seenMs: number;
};

const ended = (job: DownloadJob): boolean => job.state !== "running";

/**
 * The rows after a report about `job` at `now`. `initial` marks the jobs `models.downloads` lists
 * when the app connects: only running ones are shown then (the others ended before the user was
 * here). A live report of one not listed yet adds it, ended or not, so a quick failure still shows.
 */
export function applyJob(rows: TrayRow[], job: DownloadJob, now: number, initial = false): TrayRow[] {
  const index = rows.findIndex((row) => row.job.job_id === job.job_id);
  if (index < 0) {
    if (initial && ended(job)) return rows;
    return [...rows, { job, samples: [{ at: now, bytes: job.done_bytes }], endedAt: ended(job) ? now : null, seenMs: 0 }];
  }
  // The connect-time list can arrive after a live report that the job ended: never let that older
  // snapshot turn an ended row back into a running one.
  if (initial && rows[index].endedAt !== null && !ended(job)) return rows;
  return rows.map((row, i) => {
    if (i !== index) return row;
    const samples = [...row.samples, { at: now, bytes: job.done_bytes }].filter((sample) => now - sample.at <= SPEED_WINDOW_MS);
    // A download started again (a retry resumes under the same job) runs again.
    const endedAt = ended(job) ? (row.endedAt ?? now) : null;
    return { job, samples, endedAt, seenMs: job.state === "failed" ? row.seenMs : 0 };
  });
}

/**
 * The rows after `elapsed` ms: finished and cancelled ones go `ENDED_SHOWN_MS` after they ended;
 * a failed one counts `elapsed` towards `FAILED_SEEN_MS` only while `seen` (the window shown and
 * focused and the card on screen), and goes when that is reached.
 */
export function tick(rows: TrayRow[], now: number, elapsed: number, seen: boolean): TrayRow[] {
  const next: TrayRow[] = [];
  for (const row of rows) {
    if (row.job.state === "failed") {
      const seenMs = row.seenMs + (seen ? Math.min(MAX_TICK_CREDIT_MS, Math.max(0, elapsed)) : 0);
      if (seenMs < FAILED_SEEN_MS) next.push(seenMs === row.seenMs ? row : { ...row, seenMs });
    } else if (row.endedAt === null || now - row.endedAt < ENDED_SHOWN_MS) {
      next.push(row);
    }
  }
  return next.length === rows.length && next.every((row, i) => row === rows[i]) ? rows : next;
}

/** The rows without one the user dismissed. */
export const dismiss = (rows: TrayRow[], jobId: string): TrayRow[] => rows.filter((row) => row.job.job_id !== jobId);

/** Whether any row still needs the clock (an ended one to remove, a failed one to count). */
export const needsClock = (rows: TrayRow[]): boolean => rows.some((row) => row.endedAt !== null);

/** Bytes a second over the recent readings, or null until there is a second of them. */
export function speedOf(row: TrayRow): number | null {
  if (row.job.state !== "running" || row.samples.length < 2) return null;
  const first = row.samples[0];
  const last = row.samples[row.samples.length - 1];
  const seconds = (last.at - first.at) / 1000;
  if (seconds < 1 || last.bytes < first.bytes) return null;
  return (last.bytes - first.bytes) / seconds;
}

/** Seconds left at the current speed, or null when unknown. */
export function etaOf(row: TrayRow): number | null {
  const speed = speedOf(row);
  if (!speed || row.job.total_bytes <= 0) return null;
  return Math.max(0, (row.job.total_bytes - row.job.done_bytes) / speed);
}

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

const size = (bytes: number): string => (bytes >= GIB ? `${(bytes / GIB).toFixed(1)} GiB` : `${Math.round(bytes / MIB)} MiB`);

/** "1.2 GiB of 4.7 GiB". */
export const bytesDone = (job: Pick<DownloadJob, "done_bytes" | "total_bytes">): string =>
  job.total_bytes > 0 ? `${size(job.done_bytes)} of ${size(job.total_bytes)}` : size(job.done_bytes);

/** "12.3 MiB/s". */
export const speedText = (bytesPerSecond: number): string =>
  bytesPerSecond >= GIB ? `${(bytesPerSecond / GIB).toFixed(1)} GiB/s` : `${(bytesPerSecond / MIB).toFixed(1)} MiB/s`;

/** "about 40 s left", "about 3 min left", "about 1 h 5 min left". */
export function etaText(seconds: number): string {
  if (seconds < 60) return `about ${Math.max(1, Math.round(seconds))} s left`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `about ${minutes} min left`;
  return `about ${Math.floor(minutes / 60)} h ${minutes % 60} min left`;
}

/** A row's percentage, 0 to 100. */
export const percentOf = (job: Pick<DownloadJob, "done_bytes" | "total_bytes" | "state">): number =>
  job.state === "done" ? 100 : job.total_bytes > 0 ? Math.min(100, Math.floor((job.done_bytes / job.total_bytes) * 100)) : 0;

/** A row's status in words, for its live line. */
export function statusText(row: TrayRow): string {
  const { job } = row;
  switch (job.state) {
    case "done":
      return "Downloaded";
    case "cancelled":
      return "Cancelled";
    case "failed":
      return `Failed: ${job.message ?? "no reason given"}`;
    case "running": {
      const speed = speedOf(row);
      const eta = etaOf(row);
      return [`${percentOf(job)}%`, bytesDone(job), speed ? speedText(speed) : null, eta !== null ? etaText(eta) : null].filter(Boolean).join(" · ");
    }
  }
}

/**
 * What the card's live region says: each download and its state in words, without the
 * percentage, so a screen reader hears a download start, finish, fail or go, not every report.
 */
export function liveSummary(rows: TrayRow[]): string {
  const word = { running: "downloading", done: "downloaded", cancelled: "cancelled", failed: "failed" } as const;
  return rows.map((row) => `${row.job.repo} ${row.job.variant} ${word[row.job.state]}`).join("; ");
}

type Rect = { left: number; right: number; top: number; bottom: number };

/**
 * How far above the window's bottom edge the corner stack sits: its usual `margin`, or, when the
 * composer's send button would be under the stack (`width` wide at the right edge), just above that
 * button.
 */
export function cornerBottom(send: Rect | null, viewport: { width: number; height: number }, width: number, margin: number): number {
  if (!send) return margin;
  const stackLeft = viewport.width - margin - width;
  const underStack = send.right > stackLeft && send.left < viewport.width - margin;
  if (!underStack) return margin;
  return Math.max(margin, viewport.height - send.top + margin);
}
