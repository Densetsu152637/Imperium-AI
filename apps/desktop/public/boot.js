// Sets the remembered theme and palettes before the first paint (index.html). Linked rather than
// inline so the release CSP needs no script hash. Kept in step with THEME_KEY and PALETTE_KEYS in
// src/shared/boot.ts and the palette names in src/settings/palettes.ts (test/boot.test.ts).
try {
  var root = document.documentElement;
  var theme = localStorage.getItem("imperium.theme");
  if (theme === "light" || theme === "dark") root.dataset.theme = theme;
  var dark = localStorage.getItem("imperium.palette.dark");
  if (["navy", "aubergine", "teal", "ember"].indexOf(dark) >= 0) root.dataset.dark = dark;
  var light = localStorage.getItem("imperium.palette.light");
  if (["lilac", "peach", "mint"].indexOf(light) >= 0) root.dataset.light = light;
} catch (error) {}
