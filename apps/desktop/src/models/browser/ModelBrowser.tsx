// The model browser: find a model on the Hugging Face Hub and download it. A large sheet in two
// columns, laid out like a desktop model-search window: on the left the search box, a compact filter
// row (format, task, sort) and the results as cards (name, owner, a line about it, parameters,
// downloads, likes, last change), "Recommended for this machine" while the search box is empty; on
// the right the selected repository: its name, owner, chips and Hugging Face link, a split
// *Download* control whose menu lists every quantisation with its size and whether it fits this
// machine, a memory strip (weights, KV cache at the chosen context and cache type, runtime, total)
// with the context slider and the KV cache type, and the model card filling the rest. While a
// quantisation downloads its button is a progress bar with Cancel; once done it offers Local models.
// While local models are off it says so and offers to turn them on; nothing downloads until they are.
//
// Hub text (names, tags, the card) is untrusted: it is shown as text, and the card as Markdown
// without HTML, images or live links. The rules live in browserModel.ts (test/modelBrowser.test.ts).

import { Check, ChevronDown, Download, ExternalLink, Heart, Lock, PackageSearch, Search, Sparkles, Star, X } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import type { DownloadJob, HfCardResult, HfFilesResult, HfModelSummary, HfVariant, LocalModelListResult, ModelRecommendResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { Badge } from "../../components/Badge";
import { Dialog } from "../../components/Dialog";
import { EmptyState } from "../../components/EmptyState";
import { LoadingState, Spinner } from "../../components/LoadingState";
import { Notice } from "../../components/Notice";
import { Select } from "../../components/Select";
import { callAsUser } from "../../daemon/userCall";
import { openExternal } from "../../shared/openExternal";
import { setLocalEnabled } from "../localModels";
import {
  CONTEXT_STEPS,
  DEFAULT_CONTEXT,
  DEFAULT_FILTERS,
  KV_TYPES,
  LIBRARY_OPTIONS,
  SORT_OPTIONS,
  TASK_OPTIONS,
  browserApi,
  budgetOf,
  bytesText,
  cardBody,
  cardFacts,
  cardLabel,
  compatibility,
  contextSteps,
  contextText,
  downloadBlock,
  estimateVariant,
  hubUrl,
  isLinux,
  isSearch,
  memoryStrip,
  mergeJob,
  moveIndex,
  parametersText,
  percentOf,
  recommendationItems,
  recommendedVariant,
  searchItems,
  closesMenu,
  footJobs,
  menuKey,
  splitRepo,
  startContext,
  variantStatus,
  type Filters,
  type KvType,
  type Library,
  type ListItem,
  type Sort,
  type VariantEstimate,
} from "./browserModel";
import "./modelBrowser.css";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** How long typing waits before searching. */
const SEARCH_DELAY_MS = 400;

type Api = ReturnType<typeof browserApi>;

export function ModelBrowser({
  client,
  listing,
  onClose,
  onLocalChanged,
  onOpenLocalModels,
}: {
  client: DaemonClient | null;
  /** The local models listing: the hardware the fit is worked out for, and the global switch. */
  listing: LocalModelListResult | null;
  onClose: () => void;
  /** Called when local models were turned on or a download finished, to refresh the listings. */
  onLocalChanged: () => void;
  /** Opens the model dialog's Local models page (after a download is done). */
  onOpenLocalModels?: () => void;
}) {
  const api = useMemo(() => (client ? browserApi((method, params) => client.call(method, params)) : null), [client]);
  const [filters, setFilters] = useState<Filters>(DEFAULT_FILTERS);
  const [results, setResults] = useState<HfModelSummary[] | null>(null);
  const [recommended, setRecommended] = useState<ModelRecommendResult | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** The repository whose details show. */
  const [selected, setSelected] = useState<string | null>(null);
  const selectedRef = useRef(selected);
  selectedRef.current = selected;
  /** The card the arrow keys are on. */
  const [active, setActive] = useState(-1);
  const [jobs, setJobs] = useState<DownloadJob[]>([]);
  /** The quantisation the open repository's Download control shows; its download is not repeated at the foot of the list. */
  const [shownVariant, setShownVariant] = useState<string | null>(null);
  /** Failed downloads the user dismissed. */
  const [dismissed, setDismissed] = useState<ReadonlySet<string>>(new Set());
  const changed = useRef(onLocalChanged);
  changed.current = onLocalChanged;
  const list = useRef<HTMLUListElement>(null);
  const listId = useId();
  const searching = isSearch(filters);

  // The recommendations, once: they are the list while the search box is empty, and they mark the
  // recommended cards and quantisation of a repository found by searching too.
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

  // The search, a moment after the last change to the search box or the filters.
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

  const recommendations = useMemo(() => recommended?.recommendations ?? [], [recommended]);
  const items: ListItem[] = useMemo(
    () => (searching ? searchItems(results ?? [], recommendations) : recommendationItems(recommendations)),
    [searching, results, recommendations],
  );
  // A new list opens its first card unless the open one is in it, and the arrow keys start there.
  useEffect(() => {
    if (items.length === 0) {
      setActive(-1);
      return;
    }
    const current = selectedRef.current;
    const next = current !== null && items.some((item) => item.repo === current) ? current : items[0].repo;
    setSelected(next);
    setActive(items.findIndex((item) => item.repo === next));
  }, [items]);

  const set = (patch: Partial<Filters>) => setFilters((current) => ({ ...current, ...patch }));
  const blocked = downloadBlock(listing);
  // Downloads of other repositories show at the foot of the list; the open one's in its button.
  const others = footJobs(jobs, dismissed, selected, shownVariant);

  const open = (index: number) => {
    const item = items[index];
    if (!item) return;
    setActive(index);
    setSelected(item.repo);
  };
  const onListKey = (event: ReactKeyboardEvent<HTMLElement>) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      setActive((index) => moveIndex(index, event.key === "ArrowDown" ? 1 : -1, items.length));
    } else if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      setActive(items.length === 0 ? -1 : event.key === "Home" ? 0 : items.length - 1);
    } else if (event.key === "Enter") {
      event.preventDefault();
      open(active);
    }
  };
  // The arrow keys in the search box go on into the list.
  const onSearchKey = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    if (event.key !== "ArrowDown" || items.length === 0) return;
    event.preventDefault();
    setActive((index) => Math.max(index, 0));
    list.current?.focus();
  };
  useEffect(() => {
    if (active >= 0) list.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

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

  const optionId = (index: number) => `${listId}-option-${index}`;
  const heading = searching ? (loading ? "Searching…" : results ? `${results.length} result${results.length === 1 ? "" : "s"}` : "Results") : "Recommended for this machine";

  return (
    <Dialog label="Model browser" title="Model browser" bare className="model-browser-window" onClose={onClose}>
      <div className="model-browser">
        <aside className="model-browser-list" aria-label="Find a model">
          <label className="search-field model-browser-search">
            <Search aria-hidden="true" />
            <input
              type="search"
              placeholder="Search models on Hugging Face"
              aria-label="Search models on Hugging Face"
              aria-controls={listId}
              value={filters.query}
              onChange={(event) => set({ query: event.target.value })}
              onKeyDown={onSearchKey}
              spellCheck={false}
              autoFocus
            />
          </label>
          <div className="model-browser-filter-row" role="group" aria-label="Filters">
            <Select aria-label="Format" size="small" value={filters.library} onChange={(value) => set({ library: value as Library })} options={LIBRARY_OPTIONS} />
            <Select aria-label="Task" size="small" value={filters.task} onChange={(task) => set({ task })} options={TASK_OPTIONS} />
            <Select aria-label="Sort" size="small" value={filters.sort} onChange={(value) => set({ sort: value as Sort })} options={SORT_OPTIONS} />
          </div>
          <h3 className="model-browser-section" id={`${listId}-heading`}>
            {!searching && <Sparkles aria-hidden="true" />} {heading}
          </h3>
          <ul
            ref={list}
            id={listId}
            className="model-browser-results"
            role="listbox"
            tabIndex={0}
            aria-labelledby={`${listId}-heading`}
            aria-activedescendant={active >= 0 && items[active] ? optionId(active) : undefined}
            onKeyDown={onListKey}
          >
            {items.map((item, index) => (
              <li
                key={item.repo}
                id={optionId(index)}
                data-index={index}
                role="option"
                aria-selected={item.repo === selected}
                className={`model-result${item.repo === selected ? " selected" : ""}${index === active ? " active" : ""}`}
                aria-label={cardLabel(item)}
                title={item.reason ?? undefined}
                onClick={() => open(index)}
              >
                <ResultCard item={item} />
              </li>
            ))}
          </ul>
          {!searching && !recommended && client && <p className="muted model-browser-empty">Working out what fits…</p>}
          {!searching && recommended && items.length === 0 && <p className="muted model-browser-empty">Nothing to recommend; search instead.</p>}
          {searching && results && results.length === 0 && !loading && <p className="muted model-browser-empty">No models match.</p>}
          {others.length > 0 && (
            <DownloadList
              jobs={others}
              onCancel={(id) => api?.cancel(id).catch((failure) => setError(message(failure)))}
              onDismiss={(id) => setDismissed((all) => new Set(all).add(id))}
            />
          )}
        </aside>
        <section className="model-browser-detail" aria-label="Model details">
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
          {!client && <EmptyState title="Not connected" body="The model browser needs imperium-core." />}
          {client && !selected && (
            <EmptyState
              icon={PackageSearch}
              title={searching ? "Choose a model" : "Recommended for this machine"}
              body={
                searching
                  ? "Pick a model on the left to see its quantisations, what fits this machine, and its model card."
                  : "These fit this machine's memory, ranked by fit, then size. Search to look for others."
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
              openContext={startContext(selected, recommended)}
              jobs={jobs}
              dismissed={dismissed}
              blocked={blocked !== null}
              onJob={(job) => setJobs((current) => mergeJob(current, job))}
              onCancel={(id) => api.cancel(id).catch((failure) => setError(message(failure)))}
              onDismiss={(id) => setDismissed((all) => new Set(all).add(id))}
              onOpenLocalModels={onOpenLocalModels}
              onShownVariant={setShownVariant}
            />
          )}
        </section>
      </div>
    </Dialog>
  );
}

/** One result: the name in bold, the owner under it, a line about it, and its numbers. */
/**
 * One compact card, two lines: the name (and, at the right, the gated lock and the Recommended
 * star); then, muted, owner · parameters · downloads · likes · updated. Its accessible name is
 * `cardLabel`, so the icons and short forms are hidden from screen readers.
 */
function ResultCard({ item }: { item: ListItem }) {
  const facts = cardFacts(item);
  return (
    <>
      <span className="model-result-head" aria-hidden="true">
        <strong className="model-result-name">{item.name}</strong>
        {item.gated && <Lock className="model-result-lock" />}
        {item.recommended && (
          <span className="model-result-marker">
            <Star /> Recommended
          </span>
        )}
      </span>
      <span className="model-result-meta" aria-hidden="true">
        {facts.owner && <span className="model-result-owner">{facts.owner}</span>}
        {facts.parameters && <span>{facts.parameters}</span>}
        {facts.downloads && (
          <span>
            <Download /> {facts.downloads}
          </span>
        )}
        {facts.likes && (
          <span>
            <Heart /> {facts.likes}
          </span>
        )}
        {facts.updated && <span>{facts.updated}</span>}
      </span>
    </>
  );
}

/** Downloads of other repositories, running or failed, each with its progress and a Cancel, or a Dismiss once it failed. */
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
              {job.state === "failed" ? `failed: ${job.message ?? "no reason given"}` : `${percent}%`}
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

/** The format chip of a repository: what its quantisations run on. */
const formatOf = (files: HfFilesResult): string | null => {
  const gguf = files.variants.some((variant) => variant.runtime === "llamacpp");
  const other = files.variants.some((variant) => variant.runtime !== "llamacpp");
  return gguf && other ? "GGUF + safetensors" : gguf ? "GGUF" : other ? "safetensors" : null;
};

/** One repository: the header with its chips, link and Download options, the memory strip, the card. */
function RepoDetail({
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
  onShownVariant,
}: {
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
  /** Says which quantisation the Download control shows. */
  onShownVariant: (name: string | null) => void;
}) {
  const [files, setFiles] = useState<HfFilesResult | null>(null);
  const [card, setCard] = useState<HfCardResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cardError, setCardError] = useState<string | null>(null);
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
  const variant = files?.variants.find((candidate) => candidate.name === (chosen ?? best)) ?? files?.variants[0] ?? null;
  const recommendation = recommendations.find((rec) => rec.repo === repo);
  const shownName = variant?.name ?? null;
  useEffect(() => onShownVariant(shownName), [shownName, onShownVariant]);
  const { name, owner } = splitRepo(repo);
  const url = hubUrl(repo);
  const steps = files ? contextSteps(files) : CONTEXT_STEPS;
  const found = steps.findIndex((step) => step >= context);
  const stepIndex = found < 0 ? steps.length - 1 : found;
  const shownContext = steps[stepIndex];
  const estimateOf = (candidate: HfVariant) => estimateVariant(candidate, shownContext, kvType, budget, linux);

  const download = async () => {
    if (!files || !variant) return;
    setStarting(true);
    setError(null);
    try {
      onJob(await api.download(files, variant.name, mmproj));
    } catch (failure) {
      setError(message(failure));
    } finally {
      setStarting(false);
    }
  };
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
        <div className="model-browser-title">
          <h2>{name}</h2>
          <span className="muted">by {owner || summary?.author || "an unknown uploader"}</span>
          <div className="model-browser-chips">
            {(summary?.parameters ?? recommendation?.parameters) != null && (
              <span className="model-chip">{parametersText(summary?.parameters ?? recommendation?.parameters)}</span>
            )}
            {files && formatOf(files) && <span className="model-chip">{formatOf(files)}</span>}
            {summary?.task && <span className="model-chip">{summary.task}</span>}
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
      <section className="model-browser-card" aria-labelledby="card-title">
        <h3 id="card-title" className="visually-hidden">
          Model card
        </h3>
        <p className="muted model-browser-card-note">Model card, written by the uploader and not checked by Imperium.</p>
        {cardError && <Notice tone="warn">{cardError}</Notice>}
        {!card && !cardError && <LoadingState label="Reading the model card…" />}
        {card && <ModelCard card={card} />}
      </section>
    </div>
  );
}

/** The memory strip's words, for the chosen (or, in the menu, the highlighted) quantisation. */
function MemoryStrip({ weights, estimate, context, kvType, name }: { weights: number; estimate: VariantEstimate; context: number; kvType: KvType; name: string }) {
  return (
    <p className="model-browser-memory" aria-label={`Memory of ${name}`}>
      {memoryStrip(weights, estimate, context, kvType)}
    </p>
  );
}

/** The context slider (2K up to the trained context) and the KV cache type. */
function MemoryControls({
  steps,
  stepIndex,
  kvType,
  onContext,
  onKvType,
}: {
  steps: number[];
  stepIndex: number;
  kvType: KvType;
  onContext: (index: number) => void;
  onKvType: (type: KvType) => void;
}) {
  return (
    <span className="model-browser-controls">
      <label className="model-browser-context">
        <span>
          Context <strong>{contextText(steps[stepIndex])}</strong>
        </span>
        <input
          type="range"
          min={0}
          max={steps.length - 1}
          step={1}
          value={stepIndex}
          aria-label="Context length"
          aria-valuetext={`${contextText(steps[stepIndex])} tokens`}
          onChange={(event) => onContext(Number(event.target.value))}
        />
      </label>
      <Select aria-label="KV cache type" size="small" value={kvType} onChange={(value) => onKvType(value as KvType)} options={KV_TYPES} />
    </span>
  );
}

/** A quantisation's compatibility line: an icon and words in the fit's colour. */
function Compatibility({ estimate }: { estimate: VariantEstimate }) {
  const { tone, text } = compatibility(estimate.fit, estimate.moeLayers);
  return (
    <span className={`model-compat tone-${tone}`}>
      <span className="model-compat-dot" aria-hidden="true" />
      {text}
    </span>
  );
}

/**
 * The split control: the main button downloads the chosen quantisation (its name, size and
 * "Download"); the chevron opens the list of every quantisation with its size and whether it fits,
 * the recommended one marked, and the memory strip of the highlighted one with the context and KV
 * cache controls. Up/Down/Home/End move, Enter or Space chooses, Esc closes; focus goes back to the
 * chevron. While the chosen one downloads the control is its progress with Cancel; once done it says
 * so and offers Local models.
 */
function DownloadOptions({
  variants,
  chosen,
  best,
  estimateOf,
  status,
  blocked,
  starting,
  weightsOf,
  context,
  kvType,
  controls,
  onChoose,
  onDownload,
  onCancel,
  onOpenLocalModels,
}: {
  variants: HfVariant[];
  chosen: string;
  best: string | null;
  estimateOf: (variant: HfVariant) => VariantEstimate;
  status: ReturnType<typeof variantStatus>;
  blocked: boolean;
  starting: boolean;
  weightsOf: (name: string) => number;
  context: number;
  kvType: KvType;
  controls: ReactNode;
  onChoose: (name: string) => void;
  onDownload: () => void;
  onCancel: (jobId: string) => void;
  onOpenLocalModels?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const chevron = useRef<HTMLButtonElement>(null);
  const listbox = useRef<HTMLUListElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  const id = useId();
  const current = variants.find((variant) => variant.name === chosen) ?? variants[0];
  const estimate = estimateOf(current);
  const tooLarge = estimate.fit === "none";

  const close = (focus = true) => {
    setOpen(false);
    if (focus) chevron.current?.focus();
  };
  const choose = (index: number) => {
    const variant = variants[index];
    if (variant) onChoose(variant.name);
    close();
  };
  useEffect(() => {
    if (!open) return;
    setActive(Math.max(0, variants.findIndex((variant) => variant.name === chosen)));
    listbox.current?.focus();
    // A click outside closes it (a Select's list, drawn in the body, counts as inside).
    const onDown = (event: MouseEvent) => {
      const target = event.target as Element | null;
      if (closesMenu(target, !!popover.current?.contains(target), !!chevron.current?.contains(target))) setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
    // Opening reads the choice once; later choices close the menu.
  }, [open]);
  useEffect(() => {
    if (open) listbox.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [open, active]);

  // The keys' effects are `menuKey` (browserModel.ts, tested); Esc is consumed so the dialog stays open.
  const onKey = (event: ReactKeyboardEvent<HTMLElement>) => {
    const action = menuKey(event.key, active, variants.length);
    if (!action) return;
    if (action.kind !== "close" || action.consume) {
      event.preventDefault();
      event.stopPropagation();
    }
    if (action.kind === "move") setActive(action.active);
    else if (action.kind === "choose") choose(action.index);
    else close(action.focusChevron);
  };

  if (status.kind === "running") {
    const percent = percentOf(status.job);
    return (
      <div className="model-download-split progress" role="group" aria-label={`Downloading ${current.name}`}>
        <progress max={100} value={percent} aria-label={`${current.name} progress`} />
        <span role="status">{percent}%</span>
        <button className="small" onClick={() => onCancel(status.job.job_id)} aria-label={`Cancel download of ${current.name}`}>
          <X aria-hidden="true" /> Cancel
        </button>
      </div>
    );
  }
  const highlighted = variants[active] ?? current;
  return (
    <div className="model-download-split">
      {status.kind === "done" ? (
        <span className="model-download-done">
          <span className="model-download-main done" role="status">
            <Check aria-hidden="true" /> Downloaded {current.name}
          </span>
          {onOpenLocalModels && (
            <button className="small" onClick={onOpenLocalModels}>
              Open Local models
            </button>
          )}
        </span>
      ) : (
        <button
          className="primary model-download-main"
          onClick={onDownload}
          disabled={blocked || starting || tooLarge}
          title={blocked ? "Turn on local models first" : tooLarge ? "Likely too large for this machine" : undefined}
          aria-label={`Download ${current.name}, ${bytesText(current.size_bytes)}`}
        >
          {starting ? <Spinner /> : <Download aria-hidden="true" />}
          <span className="model-download-quant">{current.name}</span>
          <span className="model-download-size">{bytesText(current.size_bytes)}</span>
          <span>Download</span>
        </button>
      )}
      <button
        ref={chevron}
        type="button"
        className={`model-download-chevron${status.kind === "done" ? "" : " primary"}`}
        aria-label="Download options"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? `${id}-list` : undefined}
        onClick={() => (open ? close() : setOpen(true))}
        onKeyDown={(event) => {
          if (!open && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
            event.preventDefault();
            setOpen(true);
          }
        }}
      >
        <ChevronDown aria-hidden="true" />
      </button>
      {open && (
        <div ref={popover} className="model-download-menu" onKeyDown={(event) => event.key === "Escape" && !event.defaultPrevented && onKey(event)}>
          <ul
            ref={listbox}
            id={`${id}-list`}
            role="listbox"
            tabIndex={0}
            aria-label="Quantizations"
            aria-activedescendant={`${id}-option-${active}`}
            onKeyDown={onKey}
          >
            {variants.map((variant, index) => (
              <li
                key={variant.name}
                id={`${id}-option-${index}`}
                data-index={index}
                role="option"
                aria-selected={variant.name === chosen}
                className={`model-quant${index === active ? " active" : ""}${variant.name === chosen ? " chosen" : ""}`}
                onMouseEnter={() => setActive(index)}
                onClick={() => choose(index)}
              >
                <span className="model-quant-head">
                  <span className="model-quant-name">{variant.name}</span>
                  {variant.name === best && (
                    <span className="model-result-marker">
                      <Sparkles aria-hidden="true" /> Recommended
                    </span>
                  )}
                  <span className="model-quant-size">{bytesText(variant.size_bytes)}</span>
                </span>
                <Compatibility estimate={estimateOf(variant)} />
              </li>
            ))}
          </ul>
          <div className="model-download-menu-strip">
            <MemoryStrip weights={weightsOf(highlighted.name)} estimate={estimateOf(highlighted)} context={context} kvType={kvType} name={highlighted.name} />
            {controls}
          </div>
        </div>
      )}
    </div>
  );
}
