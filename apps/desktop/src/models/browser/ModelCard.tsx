// The model card of a repository: the uploader's Markdown with nothing live in it.

import type { HfCardResult } from "@imperium/protocol";

import { Markdown, type MarkdownComponents, Notice } from "@imperium/ui";
import { LoadingState } from "../../components/LoadingState";
import { cardBody } from "./browserModel";

/**
 * The card's Markdown with nothing live: raw HTML is dropped, images are not fetched (their alt text
 * shows), and links show as text with their address beside, so nothing in the card opens a page.
 */
const CARD_COMPONENTS: MarkdownComponents = {
  a: ({ children, href }) => (
    <span className="model-card-link" title={href ?? undefined}>
      {children}
      {href && <span className="muted"> ({href})</span>}
    </span>
  ),
  img: ({ alt }) => (alt ? <span className="muted">[image: {alt}]</span> : null),
};

/** The card's Markdown, or a line saying the repository has none. */
function ModelCard({ card }: { card: HfCardResult }) {
  const body = cardBody(card.text);
  if (!body) return <p className="muted">This repository has no model card.</p>;
  return (
    <div className="model-card" aria-label="Model card">
      <Markdown skipHtml components={CARD_COMPONENTS}>
        {body}
      </Markdown>
      {card.truncated && <p className="muted">The card is longer than 64 KiB; the rest is on the Hub.</p>}
    </div>
  );
}

/** The card's section: a note that the uploader wrote it, then the card once it has been read. */
export function ModelCardSection({ card, cardError }: { card: HfCardResult | null; cardError: string | null }) {
  return (
    <section className="model-browser-card" aria-labelledby="card-title">
      <h3 id="card-title" className="visually-hidden">
        Model card
      </h3>
      <p className="muted model-browser-card-note">Model card, written by the uploader and not checked by Imperium.</p>
      {cardError && <Notice tone="warn">{cardError}</Notice>}
      {!card && !cardError && <LoadingState label="Reading the model card…" />}
      {card && <ModelCard card={card} />}
    </section>
  );
}
