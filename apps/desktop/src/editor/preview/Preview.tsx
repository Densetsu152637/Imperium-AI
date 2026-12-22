// The Markdown preview (plan 66, D11): the file parsed in a bounded worker (host.ts, parse.ts), the
// tree sanitised (sanitize.ts) and turned into React elements with `hast-util-to-jsx-runtime`, never
// HTML strings. Links are buttons (`PreviewLink`): an anchor scrolls the preview, a relative path
// inside the file's root opens that file in the Files panel (one outside it is text, never sent to
// Imperium Core), a web address opens after the confirmation
// (LinkDialog.tsx), anything else is text with the reason in a tooltip. Images are local only,
// lazy and capped (`PreviewImage`, images.ts). Code blocks are highlighted into spans
// (highlight.tsx). The text is parsed again 150 ms after it stops changing.

import { toJsxRuntime, type Components } from "hast-util-to-jsx-runtime";
import { FileImage, ImageOff } from "lucide-react";
import { createContext, useContext, useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from "react";
import { Fragment, jsx, jsxs } from "react/jsx-runtime";
import type { Root as HastRoot } from "hast";
import type { FileContent } from "@imperium/protocol";

import { Notice } from "@imperium/ui";
import { LoadingState } from "../../components/LoadingState";
import { Tooltip } from "../../components/Tooltip";
import type { ExternalLink } from "../../shared/links.ts";
import { openExternal } from "../../shared/openExternal.ts";
import { CodeBlock } from "./highlight.tsx";
import { browserWorker, createParseHost, type ParseHost } from "./host.ts";
import { ImageBudget, imageFromRead, planImage, MAX_IMAGES, type ImageResult } from "./images.ts";
import { LinkDialog } from "./LinkDialog.tsx";
import { TOO_COMPLEX, type ParseResult } from "./parse.ts";
import { previewLink, windowsRoot, type SessionRoot } from "./paths.ts";
import { sanitizeTree } from "./sanitize.ts";

/** How long the text rests before it is parsed again. */
export const REPARSE_MS = 150;

/** The Markdown file being previewed. */
export type PreviewFile = { root: number; path: string };

export type PreviewActions = {
  /** The session's folders (`files.roots`); empty until read. */
  roots: readonly SessionRoot[];
  /** Where an absolute path lies among the session's folders (`files.locate`). */
  locate(path: string): Promise<{ root: number; path: string }>;
  /** Reads a file of the session (`files.read`). */
  read(root: number, path: string): Promise<FileContent>;
  /** Opens a file of the session in the Files panel. */
  openFile(root: number, path: string): void;
  /** Moves the source's cursor to a line (a click on a block). */
  onLine(line: number): void;
};

type Context = PreviewActions & {
  file: PreviewFile;
  prefix: string;
  budget: ImageBudget;
  scroller: RefObject<HTMLDivElement | null>;
  confirm(link: ExternalLink, text: string): void;
  say(problem: string): void;
};

const PreviewContext = createContext<Context | null>(null);
const usePreview = (): Context => {
  const context = useContext(PreviewContext);
  if (!context) throw new Error("outside a preview");
  return context;
};

const previews = { count: 0 };

const textOf = (node: ReactNode): string => {
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (node && typeof node === "object" && "props" in node) return textOf((node.props as { children?: ReactNode }).children);
  return "";
};

/** Scrolls the preview to the element a fragment names, with the tab's prefix added if missing. */
function jumpTo(context: Context, fragment: string): boolean {
  let decoded = fragment;
  try {
    decoded = decodeURIComponent(fragment);
  } catch {
    // Kept as written.
  }
  const id = decoded.startsWith(context.prefix) ? decoded : `${context.prefix}${decoded.toLowerCase()}`;
  const target = context.scroller.current?.querySelector<HTMLElement>(`#${CSS.escape(id)}`) ?? context.scroller.current?.querySelector<HTMLElement>(`#${CSS.escape(`${context.prefix}${decoded}`)}`);
  if (!target) return false;
  if (!target.matches("button, [tabindex]")) target.setAttribute("tabindex", "-1");
  target.scrollIntoView({ block: "start" });
  target.focus({ preventScroll: true });
  return true;
}

function PreviewLink({ href, id, children, "aria-label": ariaLabel, "data-footnote-ref": footnoteRef }: { href?: string; id?: string; children?: ReactNode; "aria-label"?: string; "data-footnote-ref"?: boolean }) {
  const context = usePreview();
  const target = previewLink(context.file, href ?? "", context.roots);
  if (target.kind === "blocked") {
    return (
      <Tooltip text={target.reason}>
        <span className="md-link-blocked" tabIndex={0}>
          {children}
        </span>
      </Tooltip>
    );
  }
  const label = ariaLabel ?? (footnoteRef ? `Footnote ${textOf(children)}` : undefined);
  const follow = () => {
    if (target.kind === "anchor") {
      if (!jumpTo(context, target.fragment)) context.say(`Nothing in this file is named “${target.fragment}”.`);
      return;
    }
    if (target.kind === "external") {
      context.confirm(target.link, textOf(children));
      return;
    }
    if (target.kind === "locate") {
      context
        .locate(target.absolute)
        .then((found) => (found.path === "" ? context.say("This link names a folder, not a file.") : context.openFile(found.root, found.path)))
        .catch(() => context.say("This link leads outside the session's folders, so it does not open."));
      return;
    }
    context.openFile(context.file.root, target.path);
  };
  return (
    <button type="button" className="md-link" id={id} aria-label={label} onClick={follow}>
      {children}
    </button>
  );
}

function Placeholder({ text, children }: { text: string; children?: ReactNode }) {
  return (
    <span className="md-image-placeholder">
      <ImageOff aria-hidden="true" />
      <span>{text}</span>
      {children}
    </span>
  );
}

function PreviewImage({ src, alt }: { src?: string; alt?: string }) {
  const context = usePreview();
  const windows = windowsRoot(context.roots, context.file.root);
  const plan = useMemo(() => planImage(context.file.path, src ?? "", windows), [context.file.path, src, windows]);
  const [result, setResult] = useState<ImageResult | null>(null);
  const holder = useRef<HTMLSpanElement>(null);
  const name = alt?.trim() || "image";
  const { read, budget, file, scroller } = context;

  useEffect(() => {
    if (plan.kind !== "local" || !holder.current) return;
    let live = true;
    const load = () => {
      if (!budget.take()) {
        setResult({ kind: "placeholder", reason: `Not loaded: a preview shows at most ${MAX_IMAGES} images.` });
        return;
      }
      read(file.root, plan.path)
        .then((content) => live && setResult(imageFromRead(content, budget)))
        .catch(() => live && setResult({ kind: "placeholder", reason: "Could not read the image." }));
    };
    // Loaded when within one screen of the view.
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          observer.disconnect();
          load();
        }
      },
      { root: scroller.current, rootMargin: "100% 0px" },
    );
    observer.observe(holder.current);
    return () => {
      live = false;
      observer.disconnect();
    };
  }, [plan, read, budget, file.root, scroller]);

  if (plan.kind === "remote") {
    return (
      <Placeholder text={`Remote image not loaded: ${name} (${plan.host})`}>
        <button type="button" className="md-link" onClick={() => context.confirm({ href: plan.href, scheme: plan.href.startsWith("https:") ? "https:" : "http:", host: plan.host }, name)}>
          Open in browser
        </button>
      </Placeholder>
    );
  }
  if (plan.kind === "refused") return <Placeholder text={`Image not shown: ${name}. ${plan.reason}`} />;
  if (result?.kind === "shown") return <img className="md-image" src={result.src} alt={alt ?? ""} />;
  if (result?.kind === "placeholder") return <Placeholder text={`Image not shown: ${name}. ${result.reason}`} />;
  return (
    <span ref={holder} className="md-image-placeholder md-image-waiting">
      <FileImage aria-hidden="true" />
      <span>{name}</span>
    </span>
  );
}

function PreviewPre({ children, "data-line": line, "data-plain": plain }: { children?: ReactNode; "data-line"?: number; "data-plain"?: boolean }) {
  const code = Array.isArray(children) ? children[0] : children;
  const props = (code && typeof code === "object" && "props" in code ? code.props : {}) as { className?: string; children?: ReactNode };
  const language = /(?:^|\s)language-([\w+#.-]+)/.exec(props.className ?? "")?.[1] ?? null;
  return <CodeBlock code={textOf(props.children).replace(/\n$/, "")} language={plain ? null : language} line={line} />;
}

const COMPONENTS: Partial<Components> = { a: PreviewLink as never, img: PreviewImage as never, pre: PreviewPre as never };

export type PreviewState = { kind: "parsing" } | ParseResult;

/** Parses `text` in the worker, 150 ms after it last changed; `parsing` until the first answer. A null text is not parsed. */
export function useParsed(text: string | null, prefix: string, spawn = browserWorker): PreviewState {
  const host = useRef<ParseHost | null>(null);
  const [state, setState] = useState<PreviewState>({ kind: "parsing" });
  useEffect(() => {
    const created = createParseHost(spawn);
    host.current = created;
    return () => {
      created.dispose();
      host.current = null;
    };
  }, [spawn]);
  useEffect(() => {
    if (text === null) return;
    let live = true;
    const timer = window.setTimeout(() => {
      host.current
        ?.parse(text, prefix)
        .then((result) => live && result && setState(result))
        .catch(() => live && setState({ kind: "too-complex", reason: "The preview stopped while reading it." }));
    }, REPARSE_MS);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [text, prefix]);
  return state;
}

/** A prefix for the ids of one preview, unlike every other's. */
export const nextPrefix = (): string => `md-${++previews.count}-`;

/** A part of a tree parsed already (a slide), drawn in place of `text`; `prefix` is the one it was parsed with. */
export type PreviewPart = { tree: HastRoot; prefix: string; label: string };

export function Preview({ text, name, file, actions, scroller, part }: { text: string; name: string; file: PreviewFile; actions: PreviewActions; scroller: RefObject<HTMLDivElement | null>; part?: PreviewPart }) {
  const [own] = useState(nextPrefix);
  const prefix = part?.prefix ?? own;
  const parsed = useParsed(part ? null : text, prefix);
  const tree = part?.tree;
  const state = useMemo<PreviewState>(() => (tree ? { kind: "tree", tree } : parsed), [tree, parsed]);
  const [link, setLink] = useState<{ link: ExternalLink; text: string } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  // A new file (or a new parse of it) starts the image allowance again.
  const budget = useMemo(() => new ImageBudget(), [file.root, file.path, state]); // eslint-disable-line react-hooks/exhaustive-deps

  const context = useMemo<Context>(
    () => ({ ...actions, file, prefix, budget, scroller, confirm: (target, shown) => setLink({ link: target, text: shown }), say: setProblem }),
    [actions, file, prefix, budget, scroller],
  );

  const body = useMemo(() => {
    if (state.kind !== "tree") return null;
    return toJsxRuntime(sanitizeTree(state.tree, prefix), { Fragment, jsx, jsxs, components: COMPONENTS, tableCellAlignToStyle: false, ignoreInvalidStyle: true });
  }, [state, prefix]);

  // A click on a block moves the source's cursor to its first line; a link's own click does not.
  const onClick = (event: MouseEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement;
    if (target.closest("button, .md-link-blocked")) return;
    const block = target.closest<HTMLElement>("[data-line]");
    const line = Number(block?.dataset.line);
    if (Number.isInteger(line) && line > 0) actions.onLine(line);
  };

  return (
    <PreviewContext.Provider value={context}>
      <div ref={scroller} className="md-preview" role="document" aria-label={part?.label ?? `Preview of ${name}`} tabIndex={0} onClick={onClick}>
        {problem && (
          <Notice tone="danger" title="Link not opened" action={<button onClick={() => setProblem(null)}>Dismiss</button>}>
            {problem}
          </Notice>
        )}
        {state.kind === "parsing" && <LoadingState label="Preparing the preview…" />}
        {state.kind === "too-complex" && (
          <Notice tone="warn" title={TOO_COMPLEX}>
            {state.reason} The source is shown beside it.
          </Notice>
        )}
        {body && <div className="md-body">{body}</div>}
      </div>
      {link && (
        <LinkDialog
          link={link.link}
          text={link.text}
          onClose={() => setLink(null)}
          onOpen={() => {
            const target = link.link;
            setLink(null);
            openExternal(target.href).catch((failure: unknown) => setProblem(`Could not open ${target.href}: ${failure instanceof Error ? failure.message : String(failure)}`));
          }}
        />
      )}
    </PreviewContext.Provider>
  );
}
