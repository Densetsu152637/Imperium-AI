type Span = { top: number; bottom: number };

/** Find the last lower edge that does not cross any of the supplied lines or controls. */
export function wholePanelEdge(bottom: number, spans: Span[]): number {
  let edge = bottom;
  // A box crossed after moving the edge up can only start above the previous box.
  for (const span of spans.toSorted((a, b) => b.top - a.top)) {
    if (span.top < edge && span.bottom > edge) edge = span.top;
  }
  return edge;
}

type BorderedBox = Span & { contents: Span[] };

/**
 * Fit whole bordered boxes when that leaves useful content. Otherwise, let a box flow past
 * the edge if it encloses an independently fitting line or control. The edge never intersects an atomic span.
 */
export function restingPanelEdge(
  top: number,
  bottom: number,
  atoms: Span[],
  boxes: BorderedBox[],
  useful: Span[] = atoms,
): number {
  const fits = (atom: Span, edge: number) => atom.top >= top && atom.bottom <= edge;
  const strict = wholePanelEdge(bottom, [...atoms, ...boxes]);
  if (useful.some((atom) => fits(atom, strict))) return strict;
  const content = wholePanelEdge(bottom, atoms);
  const atomicBoxes = boxes.filter((box) => !box.contents.some((atom) => fits(atom, content)));
  return wholePanelEdge(content, atomicBoxes);
}
