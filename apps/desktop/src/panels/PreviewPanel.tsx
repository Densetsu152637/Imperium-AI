// The live preview: the page the open session's project serves, shown beside
// the chat. An agent opens it with `preview_open` (a dev server it starts, or a localhost
// address); the user can also type an address. Only loopback pages are shown (preview.ts); the
// dev server reloads the page itself when files change, and Reload fetches it again.

import { RotateCw } from "lucide-react";
import { type FormEvent, useLayoutEffect, useRef, useState } from "react";

import { EmptyState, Notice } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { useScrollStop } from "../layout/scrollStop";
import { previewUrl, type SessionState } from "@imperium/client";

/** An address the user typed, and the agent's page it replaced (a newer agent page wins). */
type Typed = { url: string; over: string | null };

function PreviewValidation({ reason }: { reason: string }) {
  const text = useRef<HTMLDivElement>(null);
  const scrolls = useScrollStop(text);
  return (
    <Notice tone="danger">
      <div className="preview-validation-text" ref={text} tabIndex={scrolls ? 0 : undefined} role={scrolls ? "group" : undefined} aria-label={scrolls ? "Preview error text" : undefined}>
        {reason}
      </div>
    </Notice>
  );
}

export function PreviewPanel({ session }: { session: SessionState | null }) {
  const sessionId = session?.summary.session_id ?? null;
  const [typed, setTyped] = useState<Record<string, Typed>>({});
  const [draft, setDraft] = useState<{ for: string | null; text: string } | null>(null);
  const [error, setError] = useState<{ reason: string } | null>(null);
  const [reloads, setReloads] = useState(0);
  const entry = useRef<HTMLDivElement>(null);
  const focusFrame = useRef(0);
  useLayoutEffect(() => {
    if (error) entry.current?.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
  }, [error]);
  useLayoutEffect(() => () => cancelAnimationFrame(focusFrame.current), []);

  const revealFocusedEntry = () => {
    cancelAnimationFrame(focusFrame.current);
    // The browser can scroll the input into a nested rail as part of focusing it. After that
    // movement, expose the whole row, including the adjacent Show button.
    focusFrame.current = requestAnimationFrame(() => {
      const group = entry.current;
      if (group?.contains(document.activeElement) && group.closest(".split-column.rail")) {
        group.scrollIntoView({ block: "nearest", inline: "nearest", behavior: "instant" });
      }
    });
  };

  if (!session || !sessionId) {
    return <EmptyState className="compact" title="No session open" body="Open a session to preview what it builds." />;
  }

  const agent = session.preview;
  const own = typed[sessionId];
  const candidate = own && own.over === (agent?.url ?? null) ? own.url : (agent?.url ?? own?.url ?? null);
  // Whatever the source (an agent's event, a typed address), only a page that passes the rule is framed.
  const checkedShown = candidate ? previewUrl(candidate) : null;
  const shown = checkedShown?.ok ? checkedShown.url : null;
  const text = draft && draft.for === sessionId ? draft.text : (shown ?? "");

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const checked = previewUrl(text);
    if (!checked.ok) {
      setError({ reason: checked.reason });
      return;
    }
    setError(null);
    setDraft(null);
    setTyped({ ...typed, [sessionId]: { url: checked.url, over: agent?.url ?? null } });
  };

  return (
    <div className="preview" data-validation={error ? "" : undefined}>
      <div ref={entry} className="preview-entry">
        <form className="preview-bar" onFocus={revealFocusedEntry} onSubmit={submit}>
          <input
            className="field"
            type="text"
            value={text}
            placeholder="http://localhost:5173"
            aria-label="Preview address"
            spellCheck={false}
            onChange={(event) => setDraft({ for: sessionId, text: event.target.value })}
          />
          <button type="submit" className="ghost small">
            Show
          </button>
          {/* Reload is there once a page is shown: with nothing to reload it is absent, not disabled. */}
          {shown && <IconButton icon={RotateCw} label="Reload the preview" tooltip="Reload" onClick={() => setReloads((count) => count + 1)} />}
        </form>
        {error && <PreviewValidation reason={error.reason} />}
      </div>
      {checkedShown && !checkedShown.ok && <Notice tone="danger">{checkedShown.reason}</Notice>}
      {agent?.command && (
        <Notice tone="info">
          Started with <code>{agent.command}</code>; it stops when the session ends.
        </Notice>
      )}
      {shown ? (
        <iframe
          key={`${shown}#${reloads}`}
          className="preview-frame"
          src={shown}
          title="Live preview"
          sandbox="allow-scripts allow-same-origin allow-forms allow-modals"
          referrerPolicy="no-referrer"
        />
      ) : (
        <EmptyState
          className="compact"
          title="No preview yet"
          body={
            <>
              The preview appears here when an agent opens one with <code>preview_open</code>. You can also type a
              localhost address above.
            </>
          }
        />
      )}
    </div>
  );
}
