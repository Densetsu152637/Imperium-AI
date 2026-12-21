// A small picture of the window for Settings → Appearance: the backdrop with a rail, the reading
// column and a card on it, painted with the same tokens as the real ones (glass.css names these
// classes in their tiers), so it follows the palette and both transparency sliders as they move.

export function GlassPreview() {
  return (
    <div className="glass-preview" role="img" aria-label="Preview of the window with these transparency settings">
      <div className="glass-preview-pane">
        <span className="glass-preview-line" />
        <span className="glass-preview-line short" />
        <span className="glass-preview-line" />
      </div>
      <div className="glass-preview-reading">
        <div className="glass-preview-card">Aa</div>
        <span className="glass-preview-line" />
        <span className="glass-preview-line short" />
      </div>
    </div>
  );
}
