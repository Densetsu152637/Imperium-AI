// The title-bar marker for the repository's layout (`.imperium/layout.json`): "Repo layout" while
// it is the one in use, and a warning when the file is there but was ignored, with the reason.

import { Badge } from "../components/Badge";
import type { RepoLayoutState } from "./useRepoLayout";

export function RepoLayoutBadge({ state, environment, using }: { state: RepoLayoutState; environment: string | null; using: boolean }) {
  if (!state || state.environment !== environment) return null;
  if (state.read.kind === "invalid") {
    return (
      <Badge tone="warn" title={`The repository's .imperium/layout.json was ignored: ${state.read.reason}`}>
        Repo layout ignored
      </Badge>
    );
  }
  if (state.read.kind !== "found" || !using) return null;
  return (
    <Badge tone="accent" title={`“${state.read.name}”, from .imperium/layout.json in the repository. Changing the panels makes a project layout of your own over it.`}>
      Repo layout
    </Badge>
  );
}
