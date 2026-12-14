// Sets the remembered theme, palettes and transparency before the first paint (index.html). Linked
// rather than inline so the release CSP needs no script hash. Kept in step with THEME_KEY,
// PALETTE_KEYS and GLASS_KEYS in src/shared/boot.ts and the palette names in
// src/settings/palettes.ts (test/boot.test.ts).
try {
  var root = document.documentElement;
  var theme = localStorage.getItem("imperium.theme");
  if (theme === "light" || theme === "dark") root.dataset.theme = theme;
  var dark = localStorage.getItem("imperium.palette.dark");
  if (["navy", "aubergine", "teal", "ember"].indexOf(dark) >= 0) root.dataset.dark = dark;
  var light = localStorage.getItem("imperium.palette.light");
  if (["lilac", "peach", "mint"].indexOf(light) >= 0) root.dataset.light = light;
  // The two sliders as fractions from 0 to 1, and whether the window was native glass.
  var fraction = /^(0(\.\d{1,3})?|1(\.0{1,3})?)$/;
  var glass = localStorage.getItem("imperium.glass");
  if (fraction.test(glass)) root.style.setProperty("--glass-t", glass);
  var through = localStorage.getItem("imperium.window");
  if (fraction.test(through)) root.style.setProperty("--window-t", through);
  if (localStorage.getItem("imperium.native") === "on") root.dataset.native = "on";
} catch (error) {}
