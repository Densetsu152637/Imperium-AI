// The live preview: the page the open session's project serves, shown beside
// the chat. An agent opens it with `preview_open` (a dev server it starts, or a localhost
// address); the user can also type an address. Only loopback pages are shown (preview.ts); the
// dev server reloads the page itself when files change, and Reload fetches it again.

import { RotateCw } from "lucide-react";
import { type FormEvent, useLayoutEffect, useRef, useState } from "react";

import { EmptyState, Notice } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { previewUrl, type SessionState } from "@imperium/client";

/** An address the user typed, and the agent's page it replaced (a newer agent page wins). */
type Typed = { url: string; over: string | null };

export function PreviewPanel({ session }: { session: SessionState | null }) {
  const sessionId = session?.summary.session_id ?? null;
  const [typed, setTyped] = useState<Record<string, Typed>>({});
  const [draft, setDraft] = useState<{ for: string | null; text: string } | null>(null);
  const [error, setError] = useState<{ reason: string } | null>(null);
  const [reloads, setReloads] = useState(0);
  const panel = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!error) return;
    const alert = panel.current?.querySelector(".preview-validation");
    const body = alert?.closest(".panel-body");
    // A short validation error can be revealed as a unit while the field still holds focus.
    // A longer message starts beside the field and stays available through body scrolling.
    if (alert && body && alert.getBoundingClientRect().height <= body.clientHeight) {
      alert.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
  }, [error]);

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
    <div ref={panel} className="preview">
      <form className="preview-bar" onSubmit={submit}>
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
      {checkedShown && !checkedShown.ok && <Notice tone="danger">{checkedShown.reason}</Notice>}
      {error && <Notice tone="danger" className="preview-validation">{error.reason}</Notice>}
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
