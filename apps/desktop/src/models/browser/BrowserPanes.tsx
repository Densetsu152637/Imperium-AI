// The model browser's two columns: the search, filters and results on the left, the selected
// repository on the right.

import { PackageSearch, Search, Sparkles } from "lucide-react";
import type { Dispatch, SetStateAction } from "react";
import type { DownloadJob, HfModelSummary, LocalModelListResult, ModelRecommendResult } from "@imperium/protocol";

import { EmptyState, Notice } from "@imperium/ui";
import { Select } from "../../components/Select";
import { LIBRARY_OPTIONS, SORT_OPTIONS, TASK_OPTIONS, cardLabel, mergeJob, startContext, type Filters, type Library, type ListItem, type Sort } from "./browserModel";
import { message, type Api } from "./browserShared";
import type { ListNavigation } from "./browserHooks";
import { RepoDetail } from "./RepoDetail";
import { ResultCard } from "./ResultCard";

/** What the results column shows: the search state and the list with its keyboard state. */
interface ResultsPaneProps {
  listId: string;
  filters: Filters;
  onFilters: (patch: Partial<Filters>) => void;
  searching: boolean;
  loading: boolean;
  results: HfModelSummary[] | null;
  recommended: ModelRecommendResult | null;
  /** Whether the daemon connection exists. */
  connected: boolean;
  items: ListItem[];
  nav: ListNavigation;
}

/** The left column: the search box, the format, task and sort filters, and the result cards. */
export function ResultsPane({ listId, filters, onFilters, searching, loading, results, recommended, connected, items, nav }: ResultsPaneProps) {
  const { selected, active, list, open, onListKey, onSearchKey } = nav;
  const optionId = (index: number) => `${listId}-option-${index}`;
  const heading = searching ? (loading ? "Searching…" : results ? `${results.length} result${results.length === 1 ? "" : "s"}` : "Results") : "Recommended for this machine";
  return (
    <aside className="model-browser-list" aria-label="Find a model">
      <label className="search-field model-browser-search">
        <Search aria-hidden="true" />
        <input
          type="search"
          placeholder="Search models on Hugging Face"
          aria-label="Search models on Hugging Face"
          aria-controls={listId}
          value={filters.query}
          onChange={(event) => onFilters({ query: event.target.value })}
          onKeyDown={onSearchKey}
          spellCheck={false}
          autoFocus
        />
      </label>
      <div className="model-browser-filter-row" role="group" aria-label="Filters">
        <Select aria-label="Format" size="small" value={filters.library} onChange={(value) => onFilters({ library: value as Library })} options={LIBRARY_OPTIONS} />
        <Select aria-label="Task" size="small" value={filters.task} onChange={(task) => onFilters({ task })} options={TASK_OPTIONS} />
        <Select aria-label="Sort" size="small" value={filters.sort} onChange={(value) => onFilters({ sort: value as Sort })} options={SORT_OPTIONS} />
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
      {!searching && !recommended && connected && <p className="muted model-browser-empty">Working out what fits…</p>}
      {!searching && recommended && items.length === 0 && <p className="muted model-browser-empty">Nothing to recommend; search instead.</p>}
      {searching && results && results.length === 0 && !loading && <p className="muted model-browser-empty">No models match.</p>}
    </aside>
  );
}

/** What the detail column shows and the state it changes. */
interface DetailPaneProps {
  api: Api | null;
  /** Whether the daemon connection exists. */
  connected: boolean;
  /** Why downloads are off, or null. */
  blocked: string | null;
  onEnable: () => void;
  error: string | null;
  onError: (text: string | null) => void;
  searching: boolean;
  selected: string | null;
  results: HfModelSummary[] | null;
  listing: LocalModelListResult | null;
  recommended: ModelRecommendResult | null;
  recommendations: ModelRecommendResult["recommendations"];
  jobs: DownloadJob[];
  onJobs: Dispatch<SetStateAction<DownloadJob[]>>;
  dismissed: ReadonlySet<string>;
  onDismissed: Dispatch<SetStateAction<ReadonlySet<string>>>;
  onOpenLocalModels?: () => void;
}

/** The right column: the notices, then the selected repository (or what to do to get one). */
export function DetailPane({
  api,
  connected,
  blocked,
  onEnable,
  error,
  onError,
  searching,
  selected,
  results,
  listing,
  recommended,
  recommendations,
  jobs,
  onJobs,
  dismissed,
  onDismissed,
  onOpenLocalModels,
}: DetailPaneProps) {
  return (
    <section className="model-browser-detail" aria-label="Model details">
      {blocked && (
        <Notice
          tone="info"
          className="model-browser-off"
          action={
            <button className="small primary" onClick={onEnable} disabled={!connected}>
              Turn on local models
            </button>
          }
        >
          {blocked}
        </Notice>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {!connected && <EmptyState title="Not connected" body="The model browser needs Imperium Core. Reconnect from the bar at the top of the window." />}
      {connected && !selected && (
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
          onJob={(job) => onJobs((current) => mergeJob(current, job))}
          onCancel={(id) => api.cancel(id).catch((failure) => onError(message(failure)))}
          onDismiss={(id) => onDismissed((all) => new Set(all).add(id))}
          onOpenLocalModels={onOpenLocalModels}
        />
      )}
    </section>
  );
}
