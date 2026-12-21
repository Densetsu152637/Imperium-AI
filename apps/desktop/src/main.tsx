import { LucideProvider } from "lucide-react";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import { armSplash, bootPalettes, bootTheme, THEME_KEY } from "./shared/boot";
import { applySettings, loadSettings, resolvedTheme } from "./settings/settings";
import { loadStore } from "./shared/store";
import "./styles/index.css";

// The loading screen in index.html stays until the panels render (App calls splashDone); the
// timer inside armSplash removes it anyway if they never do.
armSplash();

// Paint the last theme and palettes until the saved settings are read, so neither theme flashes the other.
// index.html already set it from the same key; this covers a stale or unavailable key.
const recall = (key: string): string | null => {
  try {
    return localStorage.getItem(key);
  } catch {
    // Unavailable storage: follow the operating system, with the default palettes.
    return null;
  }
};
const palettes = bootPalettes(recall);
document.documentElement.dataset.theme = bootTheme(recall(THEME_KEY), resolvedTheme("system") === "light");
document.documentElement.dataset.dark = palettes.darkPalette;
document.documentElement.dataset.light = palettes.lightPalette;

// Settings and layout come from local files; load them before the first paint so the window
// opens as it was left.
void loadStore().finally(() => {
  applySettings(loadSettings());
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      {/* One stroke for every icon; their size follows the text around them (styles/primitives.css). */}
      <LucideProvider strokeWidth={1.75}>
        <App />
      </LucideProvider>
    </StrictMode>,
  );
});
