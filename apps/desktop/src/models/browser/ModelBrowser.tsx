// The model browser: find a model on the Hugging Face Hub and download it. The filter bar (search,
// format, task, sort) and the results sit in the left column; the right shows the selected
// repository: its facts, the quantisation variants with weights, the KV cache at the chosen
// context length and cache type, the total and whether it fits this machine, the recommended
// variant marked, Download with progress, and the model card. With the search box empty it lists
// what the daemon recommends for this machine (`models.recommend`). Downloads in progress show at
// the top whatever is selected. While local models are off it says so and offers to turn them on;
// nothing downloads until they are.
//
// Hub text (names, tags, the card) is untrusted: it is shown as text, and the card as Markdown
// without HTML, images or live links. The rules live in browserModel.ts (test/modelBrowser.test.ts).

import { Download, ExternalLink, Lock, PackageSearch, Search, Sparkles, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import type { DownloadJob, HfCardResult, HfFilesResult, HfModelSummary, LocalModelListResult, ModelRecommendResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { Badge } from "../../components/Badge";
import { Dialog, DialogNavGroup, DialogNavItem } from "../../components/Dialog";
import { EmptyState } from "../../components/EmptyState";
import { LoadingState, Spinner } from "../../components/LoadingState";
import { Notice } from "../../components/Notice";
import { Select } from "../../components/Select";
import { callAsUser } from "../../daemon/userCall";
import { setLocalEnabled } from "../localModels";
import {
  CONTEXT_STEPS,
  DEFAULT_CONTEXT,
  DEFAULT_FILTERS,
  fitText,
  FIT_TONE,
  KV_TYPES,
  LIBRARY_OPTIONS,
  SORT_OPTIONS,
  TASK_OPTIONS,
  browserApi,
  budgetOf,
  bytesText,
  cardBody,
  contextSteps,
  contextText,
  countText,
  downloadBlock,
  estimateVariant,
  isLinux,
  isSearch,
  shownJobs,
  mergeJob,
  parametersText,
  percentOf,
  recommendedVariant,
  runningJob,
  summaryFacts,
  updatedText,
  type Filters,
  type KvType,
  type Library,
  type Sort,
} from "./browserModel";
import "./modelBrowser.css";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** How long typing waits before searching. */
const SEARCH_DELAY_MS = 400;

export function ModelBrowser({
  client,
  listing,
  onClose,
  onLocalChanged,
}: {
  client: DaemonClient | null;
  /** The local models listing: the hardware the fit is worked out for, and the global switch. */
  listing: LocalModelListResult | null;
  onClose: () => void;
  /** Called when local models were turned on or a download finished, to refresh the listings. */
  onLocalChanged: () => void;
}) {
  const api = useMemo(() => (client ? browserApi((method, params) => client.call(method, params)) : null), [client]);
  const [filters, setFilters] = useState<Filters>(DEFAULT_FILTERS);
  const [results, setResults] = useState<HfModelSummary[] | null>(null);
  const [recommended, setRecommended] = useState<ModelRecommendResult | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [jobs, setJobs] = useState<DownloadJob[]>([]);
  /** Failed downloads the user dismissed. */
  const [dismissed, setDismissed] = useState<ReadonlySet<string>>(new Set());
  const changed = useRef(onLocalChanged);
  changed.current = onLocalChanged;
  const searching = isSearch(filters);

  // The recommendations, once: they are the view while the search box is empty, and they mark
  // the recommended variant of a repository found by searching too.
  useEffect(() => {
    if (!api) return;
    let live = true;
    api.recommend(DEFAULT_CONTEXT).then(
      (result) => live && setRecommended(result),
      (failure) => live && setError(message(failure)),
    );
    return () => {
      live = false;
    };
  }, [api]);

  // The search, a moment after the last change to the filter bar.
  useEffect(() => {
    if (!api || !searching) {
      setResults(null);
      return;
    }
    let live = true;
    setLoading(true);
    const timer = setTimeout(() => {
      api.search(filters).then(
        (models) => {
          if (!live) return;
          setResults(models);
          setError(null);
          setLoading(false);
        },
        (failure) => {
          if (!live) return;
          setError(message(failure));
          setLoading(false);
        },
      );
    }, SEARCH_DELAY_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [api, filters, searching]);

  // Every download, including ones started elsewhere (the CLI, the Local models page).
  useEffect(() => {
    if (!api || !client) return;
    api.downloads().then(setJobs, () => {});
    const off = client.onNotification((notification) => {
      if (notification.method !== "models.download_progress") return;
      const job = notification.params as DownloadJob;
      setJobs((current) => mergeJob(current, job));
      if (job.state === "done") changed.current();
    });
    return () => {
      off();
    };
  }, [api, client]);

  const set = (patch: Partial<Filters>) => setFilters((current) => ({ ...current, ...patch }));
  const blocked = downloadBlock(listing);
  const running = shownJobs(jobs, dismissed, false);
  const recommendations = recommended?.recommendations ?? [];

  const nav = (
    <div className="model-browser-filters">
      <label className="search-field settings-search">
        <Search aria-hidden="true" />
        <input
          type="search"
          placeholder="Search the Hugging Face Hub"
          aria-label="Search models"
          value={filters.query}
          onChange={(event) => set({ query: event.target.value })}
          spellCheck={false}
          autoFocus
        />
      </label>
      <div className="model-browser-filter-row" role="group" aria-label="Filters">
        <Select aria-label="Format" size="small" value={filters.library} onChange={(value) => set({ library: value as Library })} options={LIBRARY_OPTIONS} />
        <Select aria-label="Task" size="small" value={filters.task} onChange={(task) => set({ task })} options={TASK_OPTIONS} />
        <Select aria-label="Sort" size="small" value={filters.sort} onChange={(value) => set({ sort: value as Sort })} options={SORT_OPTIONS} />
      </div>
      {searching ? (
        <DialogNavGroup label={loading ? "Searching…" : results ? `${results.length} results` : "Results"}>
          {results?.map((model) => (
            <DialogNavItem
              key={model.repo}
              icon={model.gated ? Lock : PackageSearch}
              active={selected === model.repo}
              onClick={() => setSelected(model.repo)}
              title={model.repo}
              badges={
                <>
                  {model.gated && <Badge tone="warn">gated</Badge>}
                  {recommendations.some((rec) => rec.repo === model.repo) && <Badge tone="ok">recommended</Badge>}
                  <span className="muted model-browser-facts">{summaryFacts(model)}</span>
                </>
              }
            >
              {model.repo}
            </DialogNavItem>
          ))}
          {results && results.length === 0 && !loading && <span className="settings-nav-empty">No models match.</span>}
        </DialogNavGroup>
      ) : (
        <DialogNavGroup label="Recommended for this machine">
          {recommendations.map((rec) => (
            <DialogNavItem
              key={`${rec.repo}:${rec.variant}`}
              icon={Sparkles}
              active={selected === rec.repo}
              onClick={() => setSelected(rec.repo)}
              title={rec.reason}
              badges={
                <>
                  <Badge tone={FIT_TONE[rec.fit]}>{fitText(rec.fit, rec.cpu_moe_layers)}</Badge>
                  {!rec.known_publisher && (
                    <Badge tone="warn" title="Not one of the publishers Imperium knows: check the repository before trusting it">
                      unknown publisher
                    </Badge>
                  )}
                  <span className="muted model-browser-facts">
                    {[rec.variant, bytesText(rec.size_bytes), parametersText(rec.parameters)].filter(Boolean).join(" · ")}
                  </span>
                </>
              }
            >
              {rec.repo}
            </DialogNavItem>
          ))}
          {!recommended && client && <span className="settings-nav-empty">Working out what fits…</span>}
          {recommended && recommendations.length === 0 && <span className="settings-nav-empty">Nothing to recommend; search instead.</span>}
        </DialogNavGroup>
      )}
    </div>
  );

  const enable = async () => {
    if (!client) return;
    try {
      // `models.local.enabled` is the user's own setting: made through the app's own connection.
      await setLocalEnabled((method, params) => callAsUser(client, method, params), true);
      changed.current();
    } catch (failure) {
      setError(message(failure));
    }
  };

  const notice = (
    <>
      {blocked && (
        <Notice
          tone="info"
          className="model-browser-off"
          action={
            <button className="small primary" onClick={() => void enable()} disabled={!client}>
              Turn on local models
            </button>
          }
        >
          {blocked}
        </Notice>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {running.length > 0 && <DownloadList
          jobs={running}
          onCancel={(id) => api?.cancel(id).catch((failure) => setError(message(failure)))}
          onDismiss={(id) => setDismissed((all) => new Set(all).add(id))}
        />}
    </>
  );

  return (
    <Dialog label="Model browser" title={selected ?? "Model browser"} nav={nav} notice={notice} onClose={onClose}>
      <div className="model-browser-detail">
        {!client && <EmptyState title="Not connected" body="The model browser needs imperium-core." />}
        {client && !selected && (
          <EmptyState
            icon={PackageSearch}
            title={searching ? "Choose a model" : "Recommended for this machine"}
            body={
              searching
                ? "Pick a repository on the left to see its variants, what fits this machine, and its model card."
                : "These fit this machine's memory and are ranked by fit, then size. Type in the search box to look for others."
            }
          />
        )}
        {api && selected && (
          <RepoDetail
            key={selected}
            api={api}
            repo={selected}
            summary={results?.find((model) => model.repo === selected) ?? null}
            listing={listing}
            recommendations={recommendations}
            jobs={jobs}
            blocked={blocked !== null}
            onJob={(job) => setJobs((current) => mergeJob(current, job))}
          />
        )}
      </div>
    </Dialog>
  );
}

/** Downloads running or failed, each with its progress and a Cancel, or a Dismiss once it failed. */
function DownloadList({ jobs, onCancel, onDismiss }: { jobs: DownloadJob[]; onCancel: (jobId: string) => void; onDismiss: (jobId: string) => void }) {
  return (
    <ul className="model-browser-downloads" aria-label="Downloads">
      {jobs.map((job) => {
        const label = `${job.repo} ${job.variant}`;
        const percent = percentOf(job);
        return (
          <li key={job.job_id} className={`download ${job.state}`}>
            <span className="model-browser-download-name">{label}</span>
            <progress max={100} value={percent} aria-label={`${label} progress`} />
            <span className="muted" role="status">
              {job.state === "failed" ? `failed: ${job.message ?? "no reason given"}` : `${percent}% of ${bytesText(job.total_bytes)}`}
            </span>
            {job.state === "running" && (
              <button className="small" onClick={() => onCancel(job.job_id)} aria-label={`Cancel download of ${label}`}>
                <X aria-hidden="true" /> Cancel
              </button>
            )}
            {job.state === "failed" && (
              <button className="small" onClick={() => onDismiss(job.job_id)} aria-label={`Dismiss the failed download of ${label}`}>
                <X aria-hidden="true" /> Dismiss
              </button>
            )}
          </li>
        );
      })}
    </ul>
  );
}

/**
 * The card's Markdown with nothing live: raw HTML is dropped, images are not fetched (their alt text
 * shows), and links show as text with their address beside, so nothing in the card opens a page.
 */
const CARD_COMPONENTS: Components = {
  a: ({ children, href }) => (
    <span className="model-card-link" title={href ?? undefined}>
      {children}
      {href && <span className="muted"> ({href})</span>}
    </span>
  ),
  img: ({ alt }) => (alt ? <span className="muted">[image: {alt}]</span> : null),
};

function ModelCard({ card }: { card: HfCardResult }) {
  const body = cardBody(card.text);
  if (!body) return <p className="muted">This repository has no model card.</p>;
  return (
    <div className="model-card" aria-label="Model card">
      <ReactMarkdown remarkPlugins={[remarkGfm]} skipHtml components={CARD_COMPONENTS}>
        {body}
      </ReactMarkdown>
      {card.truncated && <p className="muted">The card is longer than 64 KiB; the rest is on the Hub.</p>}
    </div>
  );
}

type Api = ReturnType<typeof browserApi>;

/** One repository: facts, the variants table with the context and KV controls, Download, the card. */
function RepoDetail({
  api,
  repo,
  summary,
  listing,
  recommendations,
  jobs,
  blocked,
  onJob,
}: {
  api: Api;
  repo: string;
  summary: HfModelSummary | null;
  listing: LocalModelListResult | null;
  recommendations: ModelRecommendResult["recommendations"];
  jobs: DownloadJob[];
  /** Downloads are off (local models are off). */
  blocked: boolean;
  onJob: (job: DownloadJob) => void;
}) {
  const [files, setFiles] = useState<HfFilesResult | null>(null);
  const [card, setCard] = useState<HfCardResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cardError, setCardError] = useState<string | null>(null);
  const [context, setContext] = useState(DEFAULT_CONTEXT);
  const [kvType, setKvType] = useState<KvType>("f16");
  const [mmproj, setMmproj] = useState(false);
  const [starting, setStarting] = useState<string | null>(null);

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

  const budget = budgetOf(listing?.hardware);
  const linux = isLinux(navigator.userAgent);
  const best = files ? recommendedVariant(files, recommendations) : null;
  const recommendation = recommendations.find((rec) => rec.repo === repo);
  const download = async (variant: string) => {
    if (!files) return;
    setStarting(variant);
    setError(null);
    try {
      onJob(await api.download(files, variant, mmproj));
    } catch (failure) {
      setError(message(failure));
    } finally {
      setStarting(null);
    }
  };
  const steps = files ? contextSteps(files) : CONTEXT_STEPS;
  const found = steps.findIndex((step) => step >= context);
  const stepIndex = found < 0 ? steps.length - 1 : found;
  const shownContext = steps[stepIndex];

  return (
    <div className="model-browser-repo">
      <div className="model-browser-head">
        <div className="model-browser-meta">
          {summary && <span className="muted">{summaryFacts(summary)}</span>}
          {!summary && recommendation && <span className="muted">{recommendation.reason}</span>}
          {summary?.task && <Badge>{summary.task}</Badge>}
          {summary?.chat && <Badge>chat</Badge>}
          {summary?.gated && (
            <Badge tone="warn" icon={Lock}>
              gated
            </Badge>
          )}
        </div>
        <span className="muted model-browser-link" title={`https://huggingface.co/${repo}`}>
          <ExternalLink aria-hidden="true" /> huggingface.co/{repo}
        </span>
      </div>
      {summary?.gated && (
        <Notice tone="warn">
          Downloading needs a Hugging Face token whose account accepted the repository's terms: run <code>imperium secret set huggingface</code>.
        </Notice>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {!files && !error && <LoadingState label="Listing the variants…" />}
      {files && files.variants.length === 0 && <Notice tone="info">{files.repo} has no GGUF or safetensors weights to download.</Notice>}
      {files && files.variants.length > 0 && (
        <section className="model-browser-variants" aria-labelledby="variants-title">
          <div className="model-browser-controls">
            <h3 id="variants-title">Variants</h3>
            <label className="model-browser-context">
              <span>
                Context <strong>{contextText(shownContext)}</strong>
              </span>
              <input
                type="range"
                min={0}
                max={steps.length - 1}
                step={1}
                value={stepIndex}
                aria-label="Context length"
                aria-valuetext={`${contextText(shownContext)} tokens`}
                onChange={(event) => setContext(steps[Number(event.target.value)])}
              />
            </label>
            <Select aria-label="KV cache type" size="small" value={kvType} onChange={(value) => setKvType(value as KvType)} options={KV_TYPES} />
            {files.projectors.length > 0 && (
              <label className="check-label">
                <input type="checkbox" checked={mmproj} onChange={(event) => setMmproj(event.target.checked)} /> Include vision projector
              </label>
            )}
          </div>
          <table className="table compact model-browser-table">
            <thead>
              <tr>
                <th>Variant</th>
                <th>Weights</th>
                <th>KV cache</th>
                <th>Total</th>
                <th>Fit</th>
                <th>
                  <span className="visually-hidden">Download</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {files.variants.map((variant) => {
                const estimate = estimateVariant(variant, shownContext, kvType, budget, linux);
                const job = runningJob(jobs, files.repo, variant.name);
                return (
                  <tr key={variant.name} className={variant.name === best ? "recommended" : undefined}>
                    <td>
                      <span className="model-browser-variant">{variant.name}</span>
                      {variant.name === best && (
                        <Badge tone="ok" icon={Sparkles}>
                          recommended
                        </Badge>
                      )}
                      {variant.runtime !== "llamacpp" && <Badge>{variant.runtime}</Badge>}
                    </td>
                    <td>{bytesText(variant.size_bytes)}</td>
                    <td title={variant.kv_reason ?? undefined}>
                      {estimate.kv === null ? (
                        <span className="muted">unknown</span>
                      ) : (
                        <>
                          {bytesText(estimate.kv)}
                          {estimate.estimate && <span className="muted"> estimate</span>}
                        </>
                      )}
                    </td>
                    <td title="Weights, KV cache and about 512 MiB for the runtime">{bytesText(estimate.total)}</td>
                    <td>
                      <Badge
                        tone={FIT_TONE[estimate.fit]}
                        title={
                          estimate.fit === "gpu_experts_in_ram"
                            ? `Every layer on the GPU, with the expert tensors of the first ${estimate.moeLayers} in RAM (llama.cpp --n-cpu-moe)`
                            : undefined
                        }
                      >
                        {fitText(estimate.fit, estimate.moeLayers)}
                      </Badge>
                    </td>
                    <td>
                      {job ? (
                        <span className="model-browser-progress" role="status">
                          <progress max={100} value={percentOf(job)} aria-label={`${variant.name} progress`} /> {percentOf(job)}%
                        </span>
                      ) : (
                        <button
                          className={variant.name === best ? "small primary" : "small"}
                          onClick={() => void download(variant.name)}
                          disabled={blocked || starting !== null || estimate.fit === "none"}
                          title={blocked ? "Turn on local models first" : estimate.fit === "none" ? "Too large for this machine" : `Download to ${files.download_dir}`}
                        >
                          {starting === variant.name ? <Spinner /> : <Download aria-hidden="true" />} Download
                        </button>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
          <p className="muted">
            Saves to {files.download_dir}. The fit counts the weights, the KV cache at {contextText(shownContext)} tokens ({kvType}) and the runtime
            {budget ? `, against ${bytesText(budget.vram)} of VRAM and ${bytesText(budget.ram)} of RAM` : ""}.
          </p>
        </section>
      )}
      <section className="model-browser-card" aria-labelledby="card-title">
        <h3 id="card-title">Model card</h3>
        <p className="muted">Written by the uploader, not checked by Imperium.</p>
        {cardError && <Notice tone="warn">{cardError}</Notice>}
        {!card && !cardError && <LoadingState label="Reading the model card…" />}
        {card && <ModelCard card={card} />}
      </section>
      {summary && summary.tags.length > 0 && (
        <p className="muted model-browser-tags">
          Tags: {summary.tags.slice(0, 20).join(", ")}
          {summary.tags.length > 20 ? ` and ${countText(summary.tags.length - 20)} more` : ""}
        </p>
      )}
      {summary?.updated && <p className="muted">Updated {updatedText(summary.updated)}</p>}
    </div>
  );
}
