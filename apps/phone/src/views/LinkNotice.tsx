import { Notice } from "@imperium/ui";

import type { ComputerView } from "../bridge/native.ts";

/**
 * Why the shown computer is not connected, and the one thing that helps. A changed certificate is
 * never accepted from here: the only way on is a new pairing, made on the computer itself.
 */
export function LinkNotice({ view, onRetry, onPairAgain }: { view: ComputerView; onRetry: () => void; onPairAgain: () => void }) {
  const retry = (
    <button type="button" className="small" onClick={onRetry}>
      Try again
    </button>
  );
  const pairAgain = (
    <button type="button" className="small" onClick={onPairAgain}>
      Pair again
    </button>
  );
  switch (view.status) {
    case "connected":
    case "connecting":
      return null;
    case "offline":
      return (
        <Notice tone="warn" title={`${view.name} is not connected`} action={retry}>
          Trying again by itself. What you see may be out of date.
        </Notice>
      );
    case "unpaired":
      return (
        <Notice tone="danger" title={`This phone is not paired with ${view.name}`} action={pairAgain}>
          The pairing was revoked or its key is gone from this phone.
        </Notice>
      );
    case "certificate_changed":
      return (
        <Notice tone="danger" title="This computer's certificate changed: re-pair" action={pairAgain}>
          Something else may be answering at {view.address}. If you made a new certificate on {view.name}, run <code>imperium phone pair --qr</code> there and pair again.
        </Notice>
      );
    case "stopped":
      return (
        <Notice tone="danger" title={`${view.name} cannot be used`} action={retry}>
          {view.message}
        </Notice>
      );
  }
}
