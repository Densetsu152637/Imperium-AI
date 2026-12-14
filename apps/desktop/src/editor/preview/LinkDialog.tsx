// The confirmation before a link in a preview leaves the app: the full address, the host as the
// browser will see it (punycode for an international name), and the link's visible text when it
// differs from the address. *Open in browser* (or *Open in mail app*) hands the exact address to
// the opener; Cancel or Esc does nothing.

import type { ExternalLink } from "../../shared/links.ts";
import { Dialog } from "../../components/Dialog";

export function LinkDialog({ link, text, onOpen, onClose }: { link: ExternalLink; text: string; onOpen: () => void; onClose: () => void }) {
  const mail = link.scheme === "mailto:";
  const shownText = text.trim();
  const differs = shownText !== "" && shownText !== link.href && shownText !== link.href.replace(/\/$/, "");
  return (
    <Dialog
      label="Open link"
      title={mail ? "Write to this address?" : "Open this address?"}
      className="md-link-dialog"
      onClose={onClose}
      footer={
        <>
          <button className="ghost" onClick={onClose}>
            Cancel
          </button>
          <button className="primary" onClick={onOpen}>
            {mail ? "Open in mail app" : "Open in browser"}
          </button>
        </>
      }
    >
      <p>{mail ? "The file links to a mail address. Your mail app opens with it." : "The file links to a web address. Your browser opens it outside Imperium."}</p>
      <dl className="md-link-facts">
        <dt>Address</dt>
        <dd>
          <code className="md-link-address">{link.href}</code>
        </dd>
        {!mail && (
          <>
            <dt>Host</dt>
            <dd>
              <code>{link.host}</code>
            </dd>
          </>
        )}
        {differs && (
          <>
            <dt>Link text</dt>
            <dd>{shownText}</dd>
          </>
        )}
      </dl>
    </Dialog>
  );
}
