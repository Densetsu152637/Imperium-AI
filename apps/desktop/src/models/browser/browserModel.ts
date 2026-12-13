// The model browser's data and rules, free of React so tests drive them without a window
// (test/modelBrowser.test.ts): the Hub search the filter bar asks for, the KV cache of a variant at
// the context length and cache type the user picks (recomputed here from the per-token figures the
// daemon reports, so moving the slider needs no daemon call), the total and the fit badge, the
// variant to recommend, the downloads list as progress reports arrive, and the model card's text.
//
// Everything that comes from the Hub (names, tags, the card) is untrusted text: it is shown as
// text, never as HTML, and never acted on.

import type {
  DownloadJob,
  HardwareInfo,
  HfCardResult,
  HfFilesResult,
  HfModelSummary,
  HfSearchParams,
  HfSearchResult,
  HfVariant,
  LocalModelListResult,
  ModelRecommendResult,
  ModelRecommendation,
} from "@imperium/protocol";

/** Calls a daemon method; the app's `DaemonClient.call` fits. */
export type Call = <T>(method: string, params?: unknown) => Promise<T>;

// ---- Search ---------------------------------------------------------------------------------------

export type Library = NonNullable<HfSearchParams["library"]>;
export type Sort = NonNullable<HfSearchParams["sort"]>;

/** What the filter bar holds. An empty query shows the recommendations instead of a search. */
export type Filters = { query: string; library: Library; task: string; sort: Sort };

export const DEFAULT_FILTERS: Filters = { query: "", library: "gguf", task: "", sort: "downloads" };

/** How many results one search asks for. */
export const SEARCH_LIMIT = 40;

export const LIBRARY_OPTIONS: { value: Library; label: string }[] = [
  { value: "gguf", label: "GGUF (llama.cpp)" },
  { value: "safetensors", label: "Safetensors (vLLM)" },
];

/** Hub tasks (`pipeline_tag`) worth filtering a model search by; "" is any task. */
export const TASK_OPTIONS: { value: string; label: string }[] = [
  { value: "", label: "Any task" },
  { value: "text-generation", label: "Text generation" },
  { value: "image-text-to-text", label: "Vision (image and text)" },
  { value: "feature-extraction", label: "Embeddings" },
];

export const SORT_OPTIONS: { value: Sort; label: string }[] = [
  { value: "downloads", label: "Most downloaded" },
  { value: "likes", label: "Most liked" },
  { value: "trending", label: "Trending" },
  { value: "updated", label: "Recently updated" },
];

/** Whether the filter bar asks for a search (some words typed) rather than the recommendations. */
export const isSearch = (filters: Filters): boolean => filters.query.trim() !== "";

/** The `models.hf_search` parameters for the filter bar: blank fields are left out. */
export function searchParams(filters: Filters): HfSearchParams {
  const params: HfSearchParams = { library: filters.library, sort: filters.sort, limit: SEARCH_LIMIT };
  const query = filters.query.trim();
  if (query) params.query = query;
  if (filters.task) params.task = filters.task;
  return params;
}

/** The daemon calls the browser makes, over an injected `call`. */
export function browserApi(call: Call) {
  return {
    search: (filters: Filters) => call<HfSearchResult>("models.hf_search", searchParams(filters)).then((result) => result.models),
    recommend: (context: number) => call<ModelRecommendResult>("models.recommend", { need: "chat", limit: 10, context }),
    files: (repo: string) => call<HfFilesResult>("models.hf_files", { repo, revision: null }),
    card: (repo: string) => call<HfCardResult>("models.hf_card", { repo }),
    download: (files: Pick<HfFilesResult, "repo" | "revision">, variant: string, mmproj: boolean) =>
      call<DownloadJob>("models.download", { repo: files.repo, revision: files.revision, quant: variant, file: null, mmproj }),
    downloads: () => call<{ jobs: DownloadJob[] }>("models.downloads").then((result) => result.jobs),
    cancel: (jobId: string) => call("models.download_cancel", { job_id: jobId }),
  };
}

// ---- KV cache, total and fit ----------------------------------------------------------------------

export type KvType = "f16" | "q8_0" | "q4_0";

export const KV_TYPES: { value: KvType; label: string; description: string }[] = [
  { value: "f16", label: "f16", description: "Full precision (llama.cpp's default)" },
  { value: "q8_0", label: "q8_0", description: "About half the memory, near-identical output" },
  { value: "q4_0", label: "q4_0", description: "About a quarter of the memory, some loss" },
];

/** Context lengths the slider offers, in tokens. */
export const CONTEXT_STEPS = [2048, 4096, 8192, 16384, 32768, 65536, 131072];

/** The context the slider starts at: what the daemon reported its estimate for. */
export const DEFAULT_CONTEXT = 8192;

/**
 * The context lengths the slider offers for a repository. The daemon reports Hub variants at the
 * smaller of the trained context and 8192, so a figure below 8192 is the trained context: the
 * slider stops there. Above it nothing is known, and every step is offered.
 */
export function contextSteps(files: Pick<HfFilesResult, "variants">): number[] {
  const reported = files.variants.map((variant) => variant.kv_context).filter((tokens): tokens is number => tokens != null && tokens > 0);
  const trained = reported.length > 0 ? Math.min(...reported) : null;
  if (trained === null || trained >= DEFAULT_CONTEXT) return CONTEXT_STEPS;
  return [...CONTEXT_STEPS.filter((step) => step < trained), trained];
}

/** Compute buffers and runtime state beyond weights and KV cache: the daemon's planner uses the same. */
export const RUNTIME_OVERHEAD_BYTES = 512 * 1024 ** 2;

type KvShape = Pick<HfVariant, "kv_bytes_per_token" | "kv_window" | "kv_window_bytes_per_token">;

/**
 * The KV cache of a variant at `context` tokens with a `type` cache, from the per-token figures:
 * `full × context + window × min(context, kv_window)`. Null when the daemon could not work them out.
 */
export function kvBytes(variant: KvShape, context: number, type: KvType): number | null {
  const full = variant.kv_bytes_per_token;
  if (!full) return null;
  const windowed = variant.kv_window_bytes_per_token && variant.kv_window != null ? variant.kv_window_bytes_per_token[type] * Math.min(context, variant.kv_window) : 0;
  return full[type] * context + windowed;
}

export type Fit = HfVariant["fit"];

/** Memory a model may use with nothing else loaded. */
export type Budget = { vram: number; ram: number; unified: boolean };

/**
 * The budget from the machine's hardware: every GPU's VRAM, and the RAM less the headroom the
 * daemon keeps for everything else (the difference between what is free and what it allows).
 */
export function budgetOf(hardware: HardwareInfo | null | undefined): Budget | null {
  if (!hardware) return null;
  const headroom = Math.max(0, hardware.ram_available_bytes - hardware.budget_ram_bytes);
  return {
    vram: hardware.gpus.reduce((sum, gpu) => sum + gpu.vram_total_bytes, 0),
    ram: Math.max(0, hardware.ram_total_bytes - headroom),
    unified: hardware.unified_memory,
  };
}

/** Whether the app runs on Linux, from the webview's user agent (Android is not Linux here). */
export const isLinux = (userAgent: string): boolean => /linux/i.test(userAgent) && !/android/i.test(userAgent);

/**
 * How `total` bytes would load: all on the GPU, split, on the CPU, or not at all. As in the
 * daemon (`suggest::fit_footprint`): GGUF (llama.cpp) can split across GPU and RAM or run on the
 * CPU; safetensors (vLLM, NCM) run only on Linux and only all on the GPU.
 */
export function fitOf(total: number, budget: Budget, runtime: HfVariant["runtime"], linux: boolean): Fit {
  if (runtime !== "llamacpp") return linux && budget.vram > 0 && total <= budget.vram ? "gpu" : "none";
  if (budget.unified) return total <= Math.max(budget.vram, budget.ram) ? "gpu" : "none";
  if (budget.vram > 0 && total <= budget.vram) return "gpu";
  if (total <= budget.vram + budget.ram) return budget.vram > 0 ? "partial" : "cpu";
  return "none";
}

export type VariantEstimate = {
  /** The KV cache at the chosen context and type; null when unknown. */
  kv: number | null;
  /** Weights, KV cache and runtime overhead. */
  total: number;
  fit: Fit;
  /** The KV figure is an estimate (an attention kind counted as full attention) or missing. */
  estimate: boolean;
};

/**
 * A variant at the chosen context and cache type. At the daemon's own figures (its context, f16)
 * the daemon's fit is used as it is; elsewhere the fit is worked out here against `budget` by the
 * daemon's rules for the variant's runtime (`linux`: the app runs on Linux), and without a budget
 * the daemon's stands.
 */
export function estimateVariant(variant: HfVariant, context: number, type: KvType, budget: Budget | null, linux: boolean): VariantEstimate {
  const kv = kvBytes(variant, context, type);
  const total = variant.size_bytes + (kv ?? 0) + RUNTIME_OVERHEAD_BYTES;
  const daemonFigures = type === "f16" && context === (variant.kv_context ?? DEFAULT_CONTEXT);
  const fit = daemonFigures || !budget || kv === null ? variant.fit : fitOf(total, budget, variant.runtime, linux);
  return { kv, total, fit, estimate: kv === null || variant.kv_estimate === "estimate" };
}

/** The fit in words: the badge never relies on colour alone. */
export const FIT_LABEL: Record<Fit, string> = {
  gpu: "GPU",
  partial: "partial GPU",
  cpu: "CPU",
  none: "too large",
};

export const FIT_TONE: Record<Fit, "ok" | "accent" | "neutral" | "danger"> = {
  gpu: "ok",
  partial: "accent",
  cpu: "neutral",
  none: "danger",
};

/**
 * The variant to recommend in a repository: the one `models.recommend` chose for it, else the
 * daemon's default pick (`hf_files.default`) when that fits, else the first that fits on the GPU.
 */
export function recommendedVariant(files: HfFilesResult, recommendations: ModelRecommendation[]): string | null {
  const names = files.variants.map((variant) => variant.name);
  const chosen = recommendations.find((rec) => rec.repo === files.repo && names.includes(rec.variant));
  if (chosen) return chosen.variant;
  const byName = (name: string | null) => files.variants.find((variant) => variant.name === name);
  const fallback = byName(files.default);
  if (fallback && fallback.fit !== "none") return fallback.name;
  return files.variants.find((variant) => variant.fit === "gpu")?.name ?? null;
}

// ---- Downloads ------------------------------------------------------------------------------------

/** The downloads list with `job` added or replaced (progress reports arrive one job at a time). */
export function mergeJob(jobs: DownloadJob[], job: DownloadJob): DownloadJob[] {
  const index = jobs.findIndex((other) => other.job_id === job.job_id);
  return index < 0 ? [...jobs, job] : jobs.map((other, i) => (i === index ? job : other));
}

/**
 * The downloads a list shows: every running one, and the finished ones (failed, cancelled, done)
 * the user has not dismissed. With `finished: false` only running and failed ones, as the model
 * browser shows them.
 */
export function shownJobs(jobs: DownloadJob[], dismissed: ReadonlySet<string>, finished = true): DownloadJob[] {
  return jobs.filter(
    (job) => job.state === "running" || (!dismissed.has(job.job_id) && (finished || job.state === "failed")),
  );
}

/** How far a download has got, 0 to 100. */
export const percentOf = (job: Pick<DownloadJob, "done_bytes" | "total_bytes" | "state">): number =>
  job.state === "done" ? 100 : job.total_bytes > 0 ? Math.floor((job.done_bytes / job.total_bytes) * 100) : 0;

/** The running download of `variant` in `repo`, if any. */
export const runningJob = (jobs: DownloadJob[], repo: string, variant: string): DownloadJob | undefined =>
  jobs.find((job) => job.repo === repo && job.variant.toLowerCase() === variant.toLowerCase() && job.state === "running");

/**
 * Why downloads are not possible now, or null when they are: local models are off
 * (`models.local.enabled`), and the browser offers to turn them on.
 */
export function downloadBlock(listing: Pick<LocalModelListResult, "local_enabled"> | null): string | null {
  if (listing && listing.local_enabled === false) {
    return "Local models are off, so nothing is downloaded. Turn them on to download models; you can still search and compare.";
  }
  return null;
}

// ---- Words ----------------------------------------------------------------------------------------

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

/** "4.7 GiB", or "512 MiB" below one GiB. */
export const bytesText = (bytes: number): string => (bytes >= GIB ? `${(bytes / GIB).toFixed(1)} GiB` : `${Math.round(bytes / MIB)} MiB`);

/** 1234 → "1.2K", 1234567 → "1.2M". */
export function countText(count: number): string {
  if (count >= 1e6) return `${(count / 1e6).toFixed(1).replace(/\.0$/, "")}M`;
  if (count >= 1e3) return `${(count / 1e3).toFixed(1).replace(/\.0$/, "")}K`;
  return String(count);
}

/** 8_030_000_000 → "8B", 494_000_000 → "494M". */
export function parametersText(parameters: number | null | undefined): string | null {
  if (!parameters) return null;
  if (parameters >= 1e9) return `${(parameters / 1e9).toFixed(1).replace(/\.0$/, "")}B`;
  return `${Math.round(parameters / 1e6)}M`;
}

/** 8192 → "8K". */
export const contextText = (tokens: number): string => (tokens >= 1024 ? `${Math.round(tokens / 1024)}K` : String(tokens));

/** When a repository last changed, in words relative to `now`: "today", "3 days ago", "2 months ago". */
export function updatedText(iso: string | undefined, now: number = Date.now()): string | null {
  if (!iso) return null;
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return null;
  const days = Math.floor((now - then) / 86_400_000);
  if (days < 1) return "today";
  if (days < 31) return `${days} day${days === 1 ? "" : "s"} ago`;
  const months = Math.floor(days / 30);
  if (months < 12) return `${months} month${months === 1 ? "" : "s"} ago`;
  const years = Math.floor(days / 365);
  return `${years} year${years === 1 ? "" : "s"} ago`;
}

/** A result's one-line facts: uploader, downloads, likes, parameters, last change. */
export function summaryFacts(model: HfModelSummary, now?: number): string {
  return [
    model.author,
    `${countText(model.downloads)} downloads`,
    `${countText(model.likes)} likes`,
    parametersText(model.parameters),
    updatedText(model.updated, now),
  ]
    .filter(Boolean)
    .join(" · ");
}

/**
 * The card's text to show: the YAML front matter (metadata for the Hub's own page) is left out.
 * It stays untrusted text: the caller renders it as Markdown without HTML, images or live links.
 */
export function cardBody(text: string): string {
  const match = /^﻿?---\r?\n[\s\S]*?\r?\n---\r?\n?/.exec(text);
  return (match ? text.slice(match[0].length) : text).trim();
}
