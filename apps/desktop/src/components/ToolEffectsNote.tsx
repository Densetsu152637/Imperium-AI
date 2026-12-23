// What the tools a session's harness declares can do, on an approval card and above its buttons:
// one line per tool, and the authority they run with. Phrasing elements only: the card draws it in
// a paragraph.

import { Fragment, type ReactNode } from "react";

import { effectWords, type ToolEffects } from "../sessions/toolEffects.ts";
import { PERMISSION_MODES } from "../settings/permissionModes.ts";

/** A card's scope line for `effects`; none for a harness that declares no tool. */
export const toolEffectsScope = (effects: ToolEffects | undefined): ReactNode =>
  !effects || (effects.kind === "known" && effects.tools.length === 0) ? undefined : <ToolEffectsNote effects={effects} />;

/** For a harness that declares a tool, or that could not be read. */
export function ToolEffectsNote({ effects }: { effects: ToolEffects }) {
  if (effects.kind === "unknown") return <>What this harness’s own tools can do is not known: {effects.reason}.</>;
  const mode = PERMISSION_MODES.find(({ value }) => value === effects.authority)?.label;
  return (
    <>
      This session’s harness has tools of its own. Whichever the model calls, it does no more than the session may
      {mode && ` (permission mode: ${mode})`}:
      {effects.tools.map((tool) => (
        <Fragment key={tool.name}>
          <br />
          <strong>{tool.name}</strong> can {effectWords(tool).join("; ") || "only compute"}
        </Fragment>
      ))}
    </>
  );
}
