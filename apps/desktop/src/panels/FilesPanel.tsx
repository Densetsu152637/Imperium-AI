// The Files panel: a file of the open session read-only, with line numbers, search and go to
// line (CodeMirror, files/viewer.tsx). A search box over the session's files (`session.files`)
// opens a file; `openAt` (files/openAt.ts) opens one at a line. The states are drawn in the
// panel's own frame: no session, nothing open yet, reading, a read that failed, the daemon away,
// and the file kinds (text, binary, image, an image too large to show). The panel's actions
// (find, go to line, refresh, copy path) are its header's menu (files/menu.ts). A Markdown file
// shows its preview beside the source (editor/preview/, plan 66 stage E5).

import { File, FileImage, FileText, FolderOpen, Search } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type { DaemonClient } from "@imperium/client";
import type { FileContent, FilesLocateResult, SessionFile } from "@imperium/protocol";

import { EmptyState, Notice } from "@imperium/ui";
import { LoadingState } from "../components/LoadingState";
import { MentionPicker, mentionOptionId } from "../components/MentionPicker";
import { cutNotice, formatBytes, markerNotice, parseQuickOpen, visibleName, type FileView } from "../files/content.ts";
import type { FilesModel } from "../files/useFiles.ts";
import { Viewer } from "../files/viewer.tsx";
import { MarkdownSplit } from "../editor/preview/MarkdownSplit.tsx";
import { isMarkdownName } from "../editor/preview/paths.ts";
import type { PreviewActions } from "../editor/preview/Preview.tsx";

/** The most matches quick open lists. */
const QUICK_LIMIT = 50;

export function FilesPanel({ model, client, onNewSession }: { model: FilesModel; client?: DaemonClient | null; onNewSession?: () => void }) {
  const input = useRef<HTMLInputElement>(null);
  const preview = usePreviewActions(model, client ?? null);
  if (model.sessionId === null) {
    return (
      <div className="files">
        <EmptyState
          className="compact"
          icon={FolderOpen}
          title="No session open"
          body="The Files panel reads the folders of the open session."
          action={onNewSession && <button onClick={onNewSession}>New session</button>}
        />
      </div>
    );
  }
  return (
    <div className="files">
      <QuickOpen model={model} input={input} />
      {!model.connected && (
        <Notice tone="warn" title="Offline">
          {model.shown.kind === "file" ? "Showing the last content read. The file is read again when the connection returns." : "Files open again when the connection returns."}
        </Notice>
      )}
      {model.rootsError && (
        <Notice tone="danger" title="Could not read the session's folders" action={<button onClick={model.retryRoots}>Try again</button>}>
          {model.rootsError}
        </Notice>
      )}
      <Body model={model} preview={preview} focusSearch={() => input.current?.focus()} />
    </div>
  );
}

/** What a Markdown preview asks of the session: reads, locating a path, opening a file, moving to a line. */
function usePreviewActions(model: FilesModel, client: DaemonClient | null): PreviewActions {
  const { sessionId, open, file } = model;
  const root = file?.root.index;
  const path = file?.path;
  return useMemo<PreviewActions>(
    () => ({
      read: (fileRoot, filePath) =>
        client && sessionId ? client.call<FileContent>("files.read", { session_id: sessionId, root: fileRoot, path: filePath }) : Promise.reject(new Error("Imperium Core is not connected.")),
      locate: (absolute) =>
        client && sessionId ? client.call<FilesLocateResult>("files.locate", { session_id: sessionId, path: absolute }) : Promise.reject(new Error("Imperium Core is not connected.")),
      openFile: (fileRoot, filePath) => open(fileRoot, filePath),
      onLine: (line) => root !== undefined && path !== undefined && open(root, path, line),
    }),
    [client, sessionId, open, root, path],
  );
}

function Body({ model, preview, focusSearch }: { model: FilesModel; preview: PreviewActions; focusSearch: () => void }) {
  const { shown, file } = model;
  if (shown.kind === "none") {
    return (
      <EmptyState
        className="compact"
        icon={FileText}
        title="No file open"
        body="Find a file by name to read it here."
        action={
          <button onClick={focusSearch} disabled={!model.connected}>
            Find a file
          </button>
        }
      />
    );
  }
  if (shown.kind === "loading") return <LoadingState label="Reading the file…" />;
  const name = file ? visibleName(file.name) : "the file";
  if (shown.kind === "error") {
    return (
      <Notice tone="danger" title={`Could not read ${name}`} action={model.connected ? <button onClick={model.retry}>Try again</button> : undefined}>
        {shown.message}
      </Notice>
    );
  }
  return (
    <>
      {file && (
        <div className="files-file">
          <span className="files-name">{name}</span>
          {file.folder && <span className="files-folder muted">{visibleName(file.folder)}</span>}
          {model.copied && (
            <span role={model.copied.ok ? "status" : "alert"} className={`files-copied${model.copied.ok ? " muted" : " files-copied-failed"}`}>
              {model.copied.text}
            </span>
          )}
        </div>
      )}
      {model.refreshError && (
        <Notice tone="danger" title="Could not read the file again" action={model.connected ? <button onClick={model.refresh}>Try again</button> : undefined}>
          {model.refreshError} The content below is from the last read.
        </Notice>
      )}
      <Content view={shown.view} model={model} name={name} preview={preview} />
    </>
  );
}

function Content({ view, model, name, preview }: { view: FileView; model: FilesModel; name: string; preview: PreviewActions }) {
  const file = model.file;
  const [previewShown, setPreviewShown] = useState(true);
  if (view.kind === "text") {
    const markers = markerNotice(view.markers);
    const viewer = (
        <Viewer
          key={`${file?.root.index ?? 0}:${file?.path ?? ""}`}
          text={view.text}
          name={file?.name ?? ""}
          highlight={view.highlight}
          label={`Contents of ${name}`}
          target={model.viewerTarget}
          onReady={model.setViewerApi}
        />
    );
    return (
      <>
        {markers && <Notice tone="warn">{markers}</Notice>}
        {view.cut && <Notice tone="info">{cutNotice(view.cut)}</Notice>}
        {view.note && <Notice tone="info">{view.note}</Notice>}
        {file && isMarkdownName(file.name) ? (
          <MarkdownSplit
            size={view.size}
            text={view.text}
            name={name}
            file={{ root: file.root.index, rootPath: file.root.path, path: file.path }}
            actions={preview}
            shown={previewShown}
            onToggle={() => setPreviewShown((on) => !on)}
          >
            {viewer}
          </MarkdownSplit>
        ) : (
          viewer
        )}
        <p className="files-status muted">
          {view.lines} {view.lines === 1 ? "line" : "lines"} · {formatBytes(view.size)} · {view.encoding}
          {!view.highlight && " · highlighting off"}
        </p>
      </>
    );
  }
  if (view.kind === "binary") {
    return (
      <EmptyState className="compact" icon={File} title="Binary file" body={`${view.reason} ${formatBytes(view.size)}.`} />
    );
  }
  if (view.kind === "image-large") {
    return <EmptyState className="compact" icon={FileImage} title="Image too large to show" body={`${view.note} ${formatBytes(view.size)}.`} />;
  }
  return (
    <figure className="files-image">
      <img src={view.src} alt={name} />
      <figcaption className="muted">
        {formatBytes(view.size)} · {view.mime}
        {view.note ? ` · ${view.note}` : ""}
      </figcaption>
    </figure>
  );
}

/** The search box over the session's files: a combobox whose list is the mention picker's. */
function QuickOpen({ model, input }: { model: FilesModel; input: React.RefObject<HTMLInputElement | null> }) {
  const id = useId();
  const [query, setQuery] = useState("");
  const [found, setFound] = useState<{ query: string; files: SessionFile[]; truncated: boolean } | null>(null);
  const [index, setIndex] = useState(0);
  const [dismissed, setDismissed] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const { search, sessionId, connected } = model;

  // Matches follow the typing, a moment after it stops.
  const wanted = parseQuickOpen(query);
  const matching = wanted.query;
  useEffect(() => {
    setProblem(null);
    if (matching === "" || !connected) {
      setFound(null);
      return;
    }
    let live = true;
    const timer = window.setTimeout(() => {
      search(matching, QUICK_LIMIT)
        .then((result) => {
          if (!live) return;
          setFound({ query: matching, files: result.files.filter((file) => !file.directory), truncated: result.truncated });
          setIndex(0);
        })
        .catch((failure: unknown) => live && setProblem(failure instanceof Error ? failure.message : String(failure)));
    }, 80);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [matching, search, connected]);

  // Another session has other files.
  useEffect(() => {
    setQuery("");
    setFound(null);
  }, [sessionId]);

  const files = found?.files ?? [];
  const listed = files.length > 0 && !dismissed;
  const listId = `${id}-list`;

  const choose = (file: SessionFile) => {
    const failure = model.choose(file, wanted.line, wanted.column);
    setProblem(failure);
    if (failure === null) {
      setQuery("");
      setFound(null);
    }
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (files.length === 0) return;
      event.preventDefault();
      setDismissed(false);
      setIndex((at) => (event.key === "ArrowDown" ? (at + 1) % files.length : (at - 1 + files.length) % files.length));
    } else if (event.key === "Enter" && listed) {
      event.preventDefault();
      const file = files[index];
      if (file) choose(file);
    } else if (event.key === "Escape" && (query !== "" || listed)) {
      event.preventDefault();
      event.stopPropagation();
      if (listed) setDismissed(true);
      else setQuery("");
    }
  };

  return (
    <div className="files-quick">
      <div className="files-search">
        <Search aria-hidden="true" />
        <input
          ref={input}
          type="text"
          role="combobox"
          aria-label="Find a file"
          aria-autocomplete="list"
          aria-expanded={listed}
          aria-controls={listId}
          aria-activedescendant={listed ? mentionOptionId(listId, index) : undefined}
          placeholder="Find a file by name, or name:line"
          autoComplete="off"
          spellCheck={false}
          disabled={!connected}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setDismissed(false);
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      {listed && <MentionPicker id={listId} label="Matching files" files={files} index={index} truncated={found?.truncated ?? false} onChoose={choose} onHover={setIndex} />}
      {found && found.query === matching && files.length === 0 && !problem && (
        <p role="status" className="files-none muted">
          No files match this search.
        </p>
      )}
      {problem && (
        <p role="alert" className="files-problem">
          {problem}
        </p>
      )}
    </div>
  );
}
