// The downloads card in the bottom-right corner of the main window: every model download the
// daemon reports (`models.downloads` when the app connects, then `models.download_progress`),
// wherever it was started (the model browser, the Local models page, the CLI), one row each with
// its model and quantisation, a progress bar, the bytes, the speed and time left, and Cancel. A
// row goes once its download ends (after a moment saying so); a failed one stays until it has been
// seen for 10 seconds, or is dismissed. The rules are trayRows.ts.

import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { DownloadJob, ModelDownloadsResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { IconButton } from "../../components/IconButton";
import { applyJob, dismiss, liveSummary, needsClock, percentOf, statusText, tick, type TrayRow } from "./trayRows";
import "./downloadTray.css";

/** How often the clock runs while a row needs it, in ms. */
const TICK_MS = 500;

export function DownloadTray({ client }: { client: DaemonClient | null }) {
  const [rows, setRows] = useState<TrayRow[]>([]);
  const card = useRef<HTMLElement>(null);
  /** The card is on screen (not scrolled away or covered by zero size). */
  const onScreen = useRef(true);

  useEffect(() => {
    if (!client) {
      setRows([]);
      return;
    }
    client.call<ModelDownloadsResult>("models.downloads").then(
      ({ jobs }) => setRows((current) => jobs.reduce((all, job) => applyJob(all, job, Date.now(), true), current)),
      () => {},
    );
    const off = client.onNotification((notification) => {
      if (notification.method !== "models.download_progress") return;
      const job = notification.params as DownloadJob;
      setRows((current) => applyJob(current, job, Date.now()));
    });
    return () => {
      off();
    };
  }, [client]);

  // Whether the card is on screen.
  const shown = rows.length > 0;
  useEffect(() => {
    const element = card.current;
    if (!shown || !element || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver((entries) => {
      onScreen.current = entries.some((entry) => entry.isIntersecting);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [shown]);

  // The clock: ended rows go after a moment; failed ones count only the time they can be seen.
  const clocked = needsClock(rows);
  useEffect(() => {
    if (!clocked) return;
    let last = Date.now();
    const timer = window.setInterval(() => {
      const now = Date.now();
      const seen = document.visibilityState === "visible" && document.hasFocus() && onScreen.current;
      setRows((current) => tick(current, now, now - last, seen));
      last = now;
    }, TICK_MS);
    return () => window.clearInterval(timer);
  }, [clocked]);

  if (!shown) return null;
  const cancel = (jobId: string) => {
    client?.call("models.download_cancel", { job_id: jobId }).catch(() => {});
  };
  return (
    <section ref={card} className="download-tray" aria-label="Model downloads">
      <h2 className="download-tray-title">Downloads</h2>
      <ul>
        {rows.map((row) => {
          const { job } = row;
          const label = `${job.repo} ${job.variant}`;
          return (
            <li key={job.job_id} className={`download-tray-row ${job.state}`}>
              <div className="download-tray-head">
                <span className="download-tray-name" title={label}>
                  <span className="download-tray-model">{job.repo.split("/").pop()}</span>
                  <span className="download-tray-quant">{job.variant}</span>
                </span>
                {job.state === "running" && (
                  <IconButton size="sm" icon={X} label={`Cancel download of ${label}`} tooltip="Cancel" onClick={() => cancel(job.job_id)} />
                )}
                {job.state === "failed" && (
                  <IconButton
                    size="sm"
                    icon={X}
                    label={`Dismiss the failed download of ${label}`}
                    tooltip="Dismiss"
                    onClick={() => setRows((current) => dismiss(current, job.job_id))}
                  />
                )}
              </div>
              {job.state !== "failed" && <progress max={100} value={percentOf(job)} aria-label={`${label} progress`} />}
              <p className={`download-tray-status${job.state === "failed" ? " failed" : ""}`}>{statusText(row)}</p>
            </li>
          );
        })}
      </ul>
      <p className="visually-hidden" aria-live="polite">
        {liveSummary(rows)}
      </p>
    </section>
  );
}
