// The notice after a change to a setting that applies only once imperium-core restarts (F-03):
// with a Restart now button where this app runs imperium-core, and the way to do it elsewhere.

import { Notice } from "@imperium/ui";

import type { Daemon } from "../shared/DaemonControl";

export function RestartNotice({
  daemon,
  beforeRestart,
  onRestarted,
}: {
  daemon: Daemon | null;
  /** Resolves false to hold the restart back (drafts not saved). */
  beforeRestart: () => Promise<boolean>;
  onRestarted: () => void;
}) {
  const canRestart = Boolean(daemon?.status.can_start);
  return (
    <Notice
      tone="warn"
      title="Restart to apply"
      action={
        canRestart ? (
          <button
            className="primary"
            onClick={() =>
              void beforeRestart().then((go) => {
                if (!go) return;
                daemon?.run("restart");
                onRestarted();
              })
            }
          >
            Restart now
          </button>
        ) : undefined
      }
    >
      {canRestart
        ? "Settings marked Needs restart apply once imperium-core restarts. This window reconnects when it is back."
        : "Settings marked Needs restart apply once imperium-core restarts. Restart it from the desktop app or where it runs."}
    </Notice>
  );
}
