// The title of one repository in the model browser: its name, owner, chips and Hugging Face link.

import { ExternalLink, Lock } from "lucide-react";
import type { HfFilesResult, HfModelSummary, ModelRecommendResult } from "@imperium/protocol";

import { Badge } from "@imperium/ui";
import { openExternal } from "../../shared/openExternal";
import { refusalsRemovedTitle } from "../local/overview";
import { hubUrl, parametersText, splitRepo } from "./browserModel";

/** The format chip of a repository: what its quantisations run on. */
const formatOf = (files: HfFilesResult): string | null => {
  const gguf = files.variants.some((variant) => variant.runtime === "llamacpp");
  const other = files.variants.some((variant) => variant.runtime !== "llamacpp");
  return gguf && other ? "GGUF + safetensors" : gguf ? "GGUF" : other ? "safetensors" : null;
};

/** The repository's name, `by` its owner, and the chips (size, format, task, gated, publisher) and link. */
export function RepoTitle({
  repo,
  summary,
  recommendation,
  files,
}: {
  repo: string;
  summary: HfModelSummary | null;
  recommendation: ModelRecommendResult["recommendations"][number] | undefined;
  files: HfFilesResult | null;
}) {
  const { name, owner } = splitRepo(repo);
  const url = hubUrl(repo);
  const refusalsRemoved = summary?.refusals_removed ?? recommendation?.refusals_removed;
  return (
    <div className="model-browser-title">
      <h2>{name}</h2>
      <span className="muted">by {owner || summary?.author || "an unknown uploader"}</span>
      <div className="model-browser-chips">
        {(summary?.parameters ?? recommendation?.parameters) != null && (
          <span className="model-chip">{parametersText(summary?.parameters ?? recommendation?.parameters)}</span>
        )}
        {files && formatOf(files) && <span className="model-chip">{formatOf(files)}</span>}
        {summary?.task && <span className="model-chip">{summary.task}</span>}
        {refusalsRemoved && (
          <Badge tone="warn" title={refusalsRemovedTitle(refusalsRemoved)}>
            refusals removed
          </Badge>
        )}
        {summary?.gated && (
          <Badge tone="warn" icon={Lock}>
            gated
          </Badge>
        )}
        {recommendation && (
          <Badge tone={recommendation.known_publisher ? "ok" : "warn"}>
            {recommendation.known_publisher ? "known publisher" : "unknown publisher"}
          </Badge>
        )}
        {url && (
          <button type="button" className="ghost small model-browser-link" onClick={() => void openExternal(url)} title={url}>
            <ExternalLink aria-hidden="true" /> Hugging Face
          </button>
        )}
      </div>
    </div>
  );
}
