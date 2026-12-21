// The model browser's split Download control: the main button, the chevron and the list of every
// quantisation with the memory strip of the highlighted one.

import { Check, ChevronDown, Download, Sparkles, X } from "lucide-react";
import { useEffect, useId, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import type { HfVariant } from "@imperium/protocol";

import { Spinner } from "../../components/LoadingState";
import { bytesText, closesMenu, menuKey, percentOf, type KvType, type VariantEstimate, type variantStatus } from "./browserModel";
import { Compatibility, MemoryStrip } from "./MemoryParts";

type Status = ReturnType<typeof variantStatus>;

/** The quantisation list's state: open or not, the highlighted row, and the keys and clicks that drive them. */
function useQuantMenu(variants: HfVariant[], chosen: string, onChoose: (name: string) => void) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const chevron = useRef<HTMLButtonElement>(null);
  const listbox = useRef<HTMLUListElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  const id = useId();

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
  return { open, setOpen, active, setActive, chevron, listbox, popover, id, close, choose, onKey };
}

/** While the chosen quantisation downloads: its progress, with Cancel. */
function DownloadProgress({ name, job, onCancel }: { name: string; job: Extract<Status, { kind: "running" }>["job"]; onCancel: (jobId: string) => void }) {
  const percent = percentOf(job);
  return (
    <div className="model-download-split progress" role="group" aria-label={`Downloading ${name}`}>
      <progress max={100} value={percent} aria-label={`${name} progress`} />
      <span role="status">{percent}%</span>
      <button className="small" onClick={() => onCancel(job.job_id)} aria-label={`Cancel download of ${name}`}>
        <X aria-hidden="true" /> Cancel
      </button>
    </div>
  );
}

/** What `QuantMenu` shows and does for the highlighted and chosen quantisations. */
interface QuantMenuProps {
  menu: ReturnType<typeof useQuantMenu>;
  variants: HfVariant[];
  chosen: string;
  best: string | null;
  highlighted: HfVariant;
  estimateOf: (variant: HfVariant) => VariantEstimate;
  weightsOf: (name: string) => number;
  context: number;
  kvType: KvType;
  controls: ReactNode;
}

/** The open list: every quantisation with its size and fit, then the highlighted one's memory strip. */
function QuantMenu({ menu, variants, chosen, best, highlighted, estimateOf, weightsOf, context, kvType, controls }: QuantMenuProps) {
  const { id, active, popover, listbox, onKey, setActive, choose } = menu;
  return (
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
  );
}

/** What `DownloadOptions` needs from the repository's detail. */
interface DownloadOptionsProps {
  variants: HfVariant[];
  chosen: string;
  best: string | null;
  estimateOf: (variant: HfVariant) => VariantEstimate;
  status: Status;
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
}

/**
 * The split control: the main button downloads the chosen quantisation (its name, size and
 * "Download"); the chevron opens the list of every quantisation with its size and whether it fits,
 * the recommended one marked, and the memory strip of the highlighted one with the context and KV
 * cache controls. Up/Down/Home/End move, Enter or Space chooses, Esc closes; focus goes back to the
 * chevron. While the chosen one downloads the control is its progress with Cancel; once done it says
 * so and offers Local models.
 */
export function DownloadOptions({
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
}: DownloadOptionsProps) {
  const menu = useQuantMenu(variants, chosen, onChoose);
  const { open, setOpen, active, chevron, id, close } = menu;
  const current = variants.find((variant) => variant.name === chosen) ?? variants[0];
  const estimate = estimateOf(current);
  const tooLarge = estimate.fit === "none";

  if (status.kind === "running") return <DownloadProgress name={current.name} job={status.job} onCancel={onCancel} />;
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
        <QuantMenu
          menu={menu}
          variants={variants}
          chosen={chosen}
          best={best}
          highlighted={highlighted}
          estimateOf={estimateOf}
          weightsOf={weightsOf}
          context={context}
          kvType={kvType}
          controls={controls}
        />
      )}
    </div>
  );
}
