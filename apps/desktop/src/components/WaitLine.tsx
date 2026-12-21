// The desktop's wait line: the shared one (@imperium/ui) with the stop shortcut the user bound and
// the model aliases of this machine's catalogue, which the shared component takes as props.

import { WaitLine as SharedWaitLine, type WaitLineProps } from "@imperium/ui";

import { formatShortcut } from "../commands/registry";
import { modelAliases } from "../models/modelNames";
import { useSettings } from "../settings/settings";
import { bindingFor } from "../settings/shortcuts";

export function WaitLine(props: Omit<WaitLineProps, "stopShortcut" | "modelAliases">) {
  const stopShortcut = formatShortcut(bindingFor(useSettings().shortcuts, "session.stop"));
  return <SharedWaitLine {...props} stopShortcut={stopShortcut} modelAliases={modelAliases()} />;
}
