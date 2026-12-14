// One repository in the model browser: the header with its chips, link and Download options, the
// memory strip and the model card.

import { useEffect, useState } from "react";
import type { DownloadJob, HfCardResult, HfFilesResult, HfModelSummary, HfVariant, LocalModelListResult, ModelRecommendResult } from "@imperium/protocol";

import { Notice } from "@imperium/ui";
import { LoadingState } from "../../components/LoadingState";
import {
  CONTEXT_STEPS,
  budgetOf,
  contextSteps,
  estimateVariant,
  isLinux,
  recommendedVariant,
  variantStatus,
  type KvType,
} from "./browserModel";
import { message, type Api } from "./browserShared";
import { DownloadOptions } from "./DownloadOptions";
import { MemoryControls, MemoryStrip } from "./MemoryParts";
import { ModelCardSection } from "./ModelCard";
import { RepoTitle } from "./RepoTitle";

/** The repository's quantisations and its model card, each fetched once for `repo`. */
function useRepoData(api: Api, repo: string) {
  const [files, setFiles] = useState<HfFilesResult | null>(null);
  const [card, setCard] = useState<HfCardResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cardError, setCardError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    api.files(repo).then(
      (result) => live && setFiles(result),
      (failure) => live && setError(message(failure)),
    );
    api.card(repo).then(
      (result) => live && setCard(result),
      (failure) => live && setCardError(message(failure)),
    );
    return () => {
      live = false;
    };
  }, [api, repo]);
  return { files, card, error, setError, cardError };
}

/** The notices above the memory strip: gated terms, errors, a failed download, loading and no weights. */
function RepoNotices({
  summary,
  files,
  error,
  status,
  onDismiss,
}: {
  summary: HfModelSummary | null;
  files: HfFilesResult | null;
  error: string | null;
  status: ReturnType<typeof variantStatus> | { kind: "idle" };
  onDismiss: (jobId: string) => void;
}) {
  return (
    <>
    {summary?.gated && (
      <Notice tone="warn">
        Downloading needs a Hugging Face token whose account accepted the repository's terms: run <code>imperium secret set huggingface</code>.
      </Notice>
    )}
    {error && <Notice tone="danger">{error}</Notice>}
    {status.kind === "failed" && (
      <Notice tone="danger" action={<button className="small" onClick={() => onDismiss(status.job.job_id)}>Dismiss</button>}>
        {`Downloading ${status.job.variant} failed: ${status.job.message ?? "no reason given"}`}
      </Notice>
    )}
    {!files && !error && <LoadingState label="Listing the quantisations…" />}
    {files && files.variants.length === 0 && <Notice tone="info">{files.repo} has no GGUF or safetensors weights to download.</Notice>}
    </>
  );
}

/** The Download button's action: starts the chosen quantisation, showing a failure as the pane's error. */
function useDownload(
  api: Api,
  files: HfFilesResult | null,
  variant: HfVariant | null,
  mmproj: boolean,
  on: { setStarting: (starting: boolean) => void; setError: (text: string | null) => void; onJob: (job: DownloadJob) => void },
) {
  return async () => {
    if (!files || !variant) return;
    on.setStarting(true);
    on.setError(null);
    try {
      on.onJob(await api.download(files, variant.name, mmproj));
    } catch (failure) {
      on.setError(message(failure));
    } finally {
      on.setStarting(false);
    }
  };
}

/** What `RepoDetail` is given by the browser. */
interface RepoDetailProps {
  api: Api;
  repo: string;
  summary: HfModelSummary | null;
  listing: LocalModelListResult | null;
  recommendations: ModelRecommendResult["recommendations"];
  /** Where the context slider opens (`startContext`): the recommendation's context for a recommended repository. */
  openContext: number;
  jobs: DownloadJob[];
  dismissed: ReadonlySet<string>;
  /** Downloads are off (local models are off). */
  blocked: boolean;
  onJob: (job: DownloadJob) => void;
  onCancel: (jobId: string) => void;
  onDismiss: (jobId: string) => void;
  onOpenLocalModels?: () => void;
}

/** One repository: the header with its chips, link and Download options, the memory strip, the card. */
export function RepoDetail({
  api,
  repo,
  summary,
  listing,
  recommendations,
  openContext,
  jobs,
  dismissed,
  blocked,
  onJob,
  onCancel,
  onDismiss,
  onOpenLocalModels,
}: RepoDetailProps) {
  const [context, setContext] = useState(openContext);
  /** The user moved the slider: their choice stays when the recommendations arrive later. */
  const [contextChosen, setContextChosen] = useState(false);
  useEffect(() => {
    if (!contextChosen) setContext(openContext);
  }, [openContext, contextChosen]);
  const [kvType, setKvType] = useState<KvType>("f16");
  const [mmproj, setMmproj] = useState(false);
  /** The quantisation the Download button names; the recommended one until another is chosen. */
  const [chosen, setChosen] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  const { files, card, error, setError, cardError } = useRepoData(api, repo);

  const budget = budgetOf(listing?.hardware);
  const linux = isLinux(navigator.userAgent);
  const best = files ? recommendedVariant(files, recommendations) : null;
  const variant = files?.variants.find((candidate) => candidate.name === (chosen ?? best)) ?? files?.variants[0] ?? null;
  const recommendation = recommendations.find((rec) => rec.repo === repo);
  const steps = files ? contextSteps(files) : CONTEXT_STEPS;
  const found = steps.findIndex((step) => step >= context);
  const stepIndex = found < 0 ? steps.length - 1 : found;
  const shownContext = steps[stepIndex];
  const estimateOf = (candidate: HfVariant) => estimateVariant(candidate, shownContext, kvType, budget, linux);

  const download = useDownload(api, files, variant, mmproj, { setStarting, setError, onJob });
  const status = files && variant ? variantStatus(jobs, dismissed, listing?.models ?? [], files.repo, variant) : { kind: "idle" as const };
  const estimate = variant ? estimateOf(variant) : null;
  const controls = (
    <MemoryControls
      steps={steps}
      stepIndex={stepIndex}
      kvType={kvType}
      onContext={(index) => {
        setContextChosen(true);
        setContext(steps[index]);
      }}
      onKvType={setKvType}
    />
  );

  return (
    <div className="model-browser-repo">
      <header className="model-browser-header">
        <RepoTitle repo={repo} summary={summary} recommendation={recommendation} files={files} />
        {files && variant && estimate && (
          <DownloadOptions
            variants={files.variants}
            chosen={variant.name}
            best={best}
            estimateOf={estimateOf}
            status={status}
            blocked={blocked}
            starting={starting}
            weightsOf={(name) => files.variants.find((candidate) => candidate.name === name)?.size_bytes ?? 0}
            context={shownContext}
            kvType={kvType}
            controls={controls}
            onChoose={setChosen}
            onDownload={() => void download()}
            onCancel={onCancel}
            onOpenLocalModels={onOpenLocalModels}
          />
        )}
      </header>
      <RepoNotices summary={summary} files={files} error={error} status={status} onDismiss={onDismiss} />
      {variant && estimate && (
        <div className="model-browser-strip" role="group" aria-label="Memory of the chosen quantisation">
          <MemoryStrip weights={variant.size_bytes} estimate={estimate} context={shownContext} kvType={kvType} name={variant.name} />
          {controls}
          {files && files.projectors.length > 0 && (
            <label className="check-label">
              <input type="checkbox" checked={mmproj} onChange={(event) => setMmproj(event.target.checked)} /> Vision projector
            </label>
          )}
        </div>
      )}
      <ModelCardSection card={card} cardError={cardError} />
    </div>
  );
}
