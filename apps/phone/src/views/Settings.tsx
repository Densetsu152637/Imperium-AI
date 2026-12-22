import { Badge, Notice, useConfirm } from "@imperium/ui";
import { useState } from "react";

import { describe } from "../bridge/errors.ts";
import type { ComputerView } from "../bridge/native.ts";
import { PairingForm, type PairingEntry } from "../pairing.tsx";
import { LINK_STATUS } from "./status.ts";

export function Settings({
  computers,
  onPair,
  onUnpair,
}: {
  computers: ComputerView[];
  onPair: (entry: PairingEntry, device: string) => Promise<void>;
  onUnpair: (computer: string) => Promise<void>;
}) {
  const [dialog, confirm] = useConfirm();
  const [failure, setFailure] = useState<string | null>(null);
  const unpair = async (computer: ComputerView) => {
    const agreed = await confirm({
      title: `Unpair ${computer.name}?`,
      body: "This phone forgets the computer and deletes its key. To remove the phone from the computer's list too, run imperium phone revoke there.",
      confirmLabel: "Unpair",
      tone: "danger",
    });
    if (!agreed) return;
    setFailure(null);
    await onUnpair(computer.id).catch((reason: unknown) => setFailure(describe(reason)));
  };
  return (
    <>
      {dialog}
      {failure !== null && (
        <Notice tone="danger" title="The computer was not unpaired">
          {failure}
        </Notice>
      )}
      {computers.length > 0 && (
        <section className="stack">
          <h2>Paired computers</h2>
          <ul className="list">
            {computers.map((computer) => (
              <li key={computer.id} className="card row">
                <span className="row-title">{computer.name}</span>
                <Badge tone={LINK_STATUS[computer.status].tone}>{LINK_STATUS[computer.status].label}</Badge>
                <span className="row-detail">{computer.address}</span>
                <button type="button" className="danger small" aria-label={`Unpair ${computer.name}`} onClick={() => void unpair(computer)}>
                  Unpair
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
      <section className="stack">
        <h2>Pair a computer</h2>
        <PairingForm onPair={onPair} />
      </section>
    </>
  );
}
