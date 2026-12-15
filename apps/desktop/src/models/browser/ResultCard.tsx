// One result card of the model browser's list.

import { Download, Heart, Lock, Star } from "lucide-react";

import { cardFacts, type ListItem } from "./browserModel";

/**
 * One compact card, two lines: the name (and, at the right, the gated lock and the Recommended
 * star); then, muted, owner · parameters · downloads · likes · updated. Its accessible name is
 * `cardLabel`, so the icons and short forms are hidden from screen readers.
 */
export function ResultCard({ item }: { item: ListItem }) {
  const facts = cardFacts(item);
  return (
    <>
      <span className="model-result-head" aria-hidden="true">
        <strong className="model-result-name">{item.name}</strong>
        {item.gated && <Lock className="model-result-lock" />}
        {item.recommended && (
          <span className="model-result-marker">
            <Star /> Recommended
          </span>
        )}
      </span>
      <span className="model-result-meta" aria-hidden="true">
        {facts.owner && <span className="model-result-owner">{facts.owner}</span>}
        {facts.parameters && <span>{facts.parameters}</span>}
        {facts.downloads && (
          <span>
            <Download /> {facts.downloads}
          </span>
        )}
        {facts.likes && (
          <span>
            <Heart /> {facts.likes}
          </span>
        )}
        {facts.updated && <span>{facts.updated}</span>}
      </span>
    </>
  );
}
