// The environment window's sections: the open one is drawn, the Agents pane stays mounted (hidden)
// so switching away keeps an open agent form.

import { EnvironmentAgents } from "../../panels/EnvironmentAgents";
import { EnvironmentConfigSection } from "../../panels/EnvironmentConfigSection";
import { paneHidden, type EnvironmentSectionId } from "../environmentSections";
import { DangerSection } from "./DangerSection";
import { FoldersSection } from "./FoldersSection";
import { GeneralSection } from "./GeneralSection";
import { MemorySection } from "./MemorySection";
import { PermissionsSection } from "./PermissionsSection";
import type { WindowActions } from "./windowActions";
import type { WindowProps, WindowState } from "./windowState";

/** The pane of the section that is open (`current`). */
export function WindowSections({ w, a, props, current }: { w: WindowState; a: WindowActions; props: WindowProps; current: { id: EnvironmentSectionId } }) {
  const { environment, client, creating, builtin, busy, agentsRef, setAgentForm } = w;
  return (
    <>
      {current.id === "general" && <GeneralSection w={w} a={a} />}

      {current.id === "folders" && <FoldersSection w={w} a={a} />}

      {/* Always mounted, hidden from other sections: switching away keeps an open agent form. */}
      <div className="environment-section" hidden={paneHidden(current.id, "agents")}>
        <EnvironmentAgents
          ref={agentsRef}
          environment={environment}
          client={client}
          disabled={busy}
          onDraftChange={setAgentForm}
          onOpenSession={(sessionId) => {
            props.onOpenSession?.(sessionId);
            props.onClose();
          }}
        />
      </div>

      {current.id === "memory" && !creating && <MemorySection w={w} a={a} />}

      {current.id === "config" && !creating && (
        <div className="environment-section">
          <EnvironmentConfigSection environment={environment!} client={client} />
        </div>
      )}

      {current.id === "permissions" && <PermissionsSection w={w} />}

      {current.id === "danger" && !creating && !builtin && <DangerSection w={w} a={a} />}
    </>
  );
}
