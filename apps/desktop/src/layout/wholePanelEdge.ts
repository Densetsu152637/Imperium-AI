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
