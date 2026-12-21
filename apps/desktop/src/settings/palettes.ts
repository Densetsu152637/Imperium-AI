// The palettes of each theme: which there are, what the picker shows for each, and the `--bg` the
// loading screen and the native window paint before the stylesheet arrives. The colours themselves
// are token sets in packages/ui styles/tokens.css, selected with `data-dark` and `data-light` on
// the root; this file only names them. Pure: no browser, so the tests and boot.ts import it freely.
// test/palettes.test.ts and test/boot.test.ts hold it to tokens.css, boot.css, boot.js and main.rs.

/** One palette, as the picker shows it. `glow` and `base` are its backdrop's light and ground; `bg` is its `--bg`. */
export type PaletteInfo = { label: string; bg: string; glow: string; base: string };

/** Dark palettes, the default first. */
export const DARK_PALETTES = {
  navy: { label: "Navy", bg: "#040813", glow: "#132c7c", base: "#02040c" },
  aubergine: { label: "Aubergine", bg: "#0a0514", glow: "#3a1878", base: "#05020c" },
  teal: { label: "Deep teal", bg: "#030c0d", glow: "#06383c", base: "#010607" },
  ember: { label: "Ember", bg: "#0e0806", glow: "#5c1e0c", base: "#080403" },
} as const satisfies Record<string, PaletteInfo>;

/** Light palettes, the default first. */
export const LIGHT_PALETTES = {
  lilac: { label: "Lilac", bg: "#f1edfa", glow: "#c4b2f6", base: "#fbf9ff" },
  peach: { label: "Peach", bg: "#f8ede4", glow: "#ffb282", base: "#fffaf5" },
  mint: { label: "Mint", bg: "#e9f6f0", glow: "#78d896", base: "#f6fcf9" },
} as const satisfies Record<string, PaletteInfo>;

export type DarkPalette = keyof typeof DARK_PALETTES;
export type LightPalette = keyof typeof LIGHT_PALETTES;
export type Palettes = { darkPalette: DarkPalette; lightPalette: LightPalette };

export const DEFAULT_PALETTES: Palettes = { darkPalette: "navy", lightPalette: "lilac" };

const known = <T extends string>(table: Record<T, PaletteInfo>, value: unknown): value is T => typeof value === "string" && Object.hasOwn(table, value);

/** A saved or remembered value as a dark palette: itself when known, else the default. */
export const darkPalette = (value: unknown): DarkPalette => (known(DARK_PALETTES, value) ? value : DEFAULT_PALETTES.darkPalette);

/** A saved or remembered value as a light palette: itself when known, else the default. */
export const lightPalette = (value: unknown): LightPalette => (known(LIGHT_PALETTES, value) ? value : DEFAULT_PALETTES.lightPalette);

/** Both palettes of a settings document, each known or its default: an older document has neither. */
export const palettesOf = (saved: { darkPalette?: unknown; lightPalette?: unknown }): Palettes => ({
  darkPalette: darkPalette(saved.darkPalette),
  lightPalette: lightPalette(saved.lightPalette),
});

/** `--bg` for a theme and its palette: what is painted before the stylesheet loads. */
export const paletteBackground = (theme: "light" | "dark", palettes: Palettes): string =>
  theme === "light" ? LIGHT_PALETTES[palettes.lightPalette].bg : DARK_PALETTES[palettes.darkPalette].bg;

/** The picture of a palette in the picker: its glow over its ground, as the backdrop paints them. */
export const palettePreview = ({ glow, base }: PaletteInfo): string => `radial-gradient(circle at 30% 25%, ${glow} 0%, ${base} 75%)`;

/** A picker's options, in the table's order. */
export const paletteOptions = (table: Record<string, PaletteInfo>): { value: string; label: string; color: string; fill: string }[] =>
  Object.entries(table).map(([value, info]) => ({ value, label: info.label, color: info.glow, fill: palettePreview(info) }));
