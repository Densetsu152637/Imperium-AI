// The phone follows the system's theme. The tokens key on root attributes, as on the desktop:
// `data-theme`, and `data-transparency`, which stays reduced (opaque surfaces, no blur) until the
// phone's own glass values are set and measured (docs/22, phone glass).

const LIGHT = "(prefers-color-scheme: light)";

/** Sets the root attributes now and whenever the system's theme changes. */
export function followSystemTheme(root: HTMLElement): void {
  const light = window.matchMedia(LIGHT);
  const apply = () => {
    root.setAttribute("data-theme", light.matches ? "light" : "dark");
  };
  root.setAttribute("data-transparency", "reduced");
  apply();
  light.addEventListener("change", apply);
}
