// The model browser's effects and list state, one hook per concern, called in the order the effects
// must run. Hub text reaches them only as data; the rules they apply live in browserModel.ts.

import { useEffect, useRef, useState, type Dispatch, type KeyboardEvent as ReactKeyboardEvent, type RefObject, type SetStateAction } from "react";
import type { DaemonClient } from "@imperium/client";
import type { DownloadJob, HfModelSummary, ModelRecommendResult } from "@imperium/protocol";

import { DEFAULT_CONTEXT, mergeJob, moveIndex, type Filters, type ListItem } from "./browserModel";
import { message, type Api } from "./browserShared";

/** How long typing waits before searching. */
const SEARCH_DELAY_MS = 400;

/** Receives a failure's text, or null once a call worked. */
type ErrorSink = (text: string | null) => void;

/**
 * The recommendations, once: they are the list while the search box is empty, and they mark the
 * recommended cards and quantisation of a repository found by searching too.
 */
export function useRecommendations(api: Api | null, onError: ErrorSink): ModelRecommendResult | null {
  const [recommended, setRecommended] = useState<ModelRecommendResult | null>(null);
  useEffect(() => {
    if (!api) return;
    let live = true;
    api.recommend(DEFAULT_CONTEXT).then(
      (result) => live && setRecommended(result),
      (failure) => live && onError(message(failure)),
    );
    return () => {
      live = false;
    };
  }, [api, onError]);
  return recommended;
}

/** The search, a moment after the last change to the search box or the filters. */
export function useHubSearch(
  api: Api | null,
  filters: Filters,
  searching: boolean,
  onError: ErrorSink,
): { results: HfModelSummary[] | null; loading: boolean } {
  const [results, setResults] = useState<HfModelSummary[] | null>(null);
  const [loading, setLoading] = useState(false);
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
          onError(null);
          setLoading(false);
        },
        (failure) => {
          if (!live) return;
          onError(message(failure));
          setLoading(false);
        },
      );
    }, SEARCH_DELAY_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [api, filters, searching, onError]);
  return { results, loading };
}

/**
 * Every download, including ones started elsewhere (the CLI, the Local models page). `changed` is
 * called when one finishes.
 */
export function useDownloadJobs(
  api: Api | null,
  client: DaemonClient | null,
  changed: RefObject<() => void>,
): [DownloadJob[], Dispatch<SetStateAction<DownloadJob[]>>] {
  const [jobs, setJobs] = useState<DownloadJob[]>([]);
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
  }, [api, client, changed]);
  return [jobs, setJobs];
}

/** The list's open card and the one the arrow keys are on, with the keys that move them. */
export interface ListNavigation {
  /** The repository whose details show. */
  selected: string | null;
  /** The card the arrow keys are on. */
  active: number;
  list: RefObject<HTMLUListElement | null>;
  /** Opens the card at an index. */
  open: (index: number) => void;
  onListKey: (event: ReactKeyboardEvent<HTMLElement>) => void;
  /** The arrow keys in the search box go on into the list. */
  onSearchKey: (event: ReactKeyboardEvent<HTMLInputElement>) => void;
}

/** The open and active cards of `items`, kept in step as the list changes. */
export function useListNavigation(items: ListItem[]): ListNavigation {
  const [selected, setSelected] = useState<string | null>(null);
  const selectedRef = useRef(selected);
  selectedRef.current = selected;
  const [active, setActive] = useState(-1);
  const list = useRef<HTMLUListElement>(null);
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
  const onSearchKey = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    if (event.key !== "ArrowDown" || items.length === 0) return;
    event.preventDefault();
    setActive((index) => Math.max(index, 0));
    list.current?.focus();
  };
  useEffect(() => {
    if (active >= 0) list.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);
  return { selected, active, list, open, onListKey, onSearchKey };
}
