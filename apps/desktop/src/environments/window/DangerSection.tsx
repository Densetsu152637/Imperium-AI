// The environment window's Danger zone.

import { Trash } from "lucide-react";

import type { EnvironmentInfo } from "@imperium/protocol";

import { Notice } from "@imperium/ui";
import type { WindowActions } from "./windowActions";
import type { WindowState } from "./windowState";

/** The Danger zone: delete the environment, after asking. */
export function DangerSection({ w, a, environment }: { w: WindowState; a: WindowActions; environment: EnvironmentInfo }) {
  const { deleting, setDeleting, busy, disabled } = w;
  const { remove } = a;
  return (
    <div className="environment-section">
      <Notice
        tone="danger"
        title={deleting ? `Delete ${environment.name}?` : "Delete environment"}
        action={
          deleting ? (
            <span className="environment-notice-actions" role="group" aria-label="Confirm delete">
              <button type="button" className="danger" onClick={() => void remove()} disabled={busy} autoFocus>
                Delete
              </button>
              <button type="button" onClick={() => setDeleting(false)}>
                Keep
              </button>
            </span>
          ) : (
            <button
              type="button"
              className="danger"
              onClick={() => setDeleting(true)}
              disabled={disabled}
              aria-label="Delete environment"
              title="Delete environment (folders on disk are untouched)"
            >
              <Trash aria-hidden="true" /> Delete…
            </button>
          )
        }
      >
        Removes the environment and its settings. Its folders on disk are untouched.
      </Notice>
    </div>
  );
}
