# Language guide: CSS and SCSS

Role: shared. Lane: core. Load when: writing or reviewing CSS, SCSS or Sass, or CSS-in-JS styles.

## Paradigm

- Declarative and component-scoped: styles owned by components (CSS Modules, scoped styles, or a naming method such as BEM), design tokens as custom properties, layout with Flexbox and Grid.

## Conventions

- Lint with Stylelint using `stylelint-config-standard` (or `stylelint-config-standard-scss` for SCSS); format with Prettier.
- Low, flat specificity: classes over IDs and element chains; no `!important` except for utilities that must win.
- Custom properties for colours, spacing and typography tokens; logical properties (`margin-inline`, `padding-block`) for internationalisation.
- Sass: `@use` and `@forward` instead of the deprecated `@import`; limit nesting depth (about three levels).
- Mobile-first media queries or container queries; respect `prefers-reduced-motion` and `prefers-color-scheme`.

## Safety

- Never insert untrusted values into style attributes or CSS strings; CSS injection can exfiltrate data through selectors and URLs.
- Hidden content must stay hidden from assistive technology too (`display: none` or `hidden`), or visible to it deliberately (a visually-hidden class).

## Performance

- Prefer animating `transform` and `opacity` over layout properties (`top`, `width`, `margin`), because they run on the compositor without layout.
- Prefer `content-visibility: auto` with `contain-intrinsic-size` for long off-screen sections, because the browser skips their rendering.
- Prefer `contain` on independent widgets to limit layout and paint scope.
- Prefer `will-change` only on elements about to animate, because each promoted layer costs memory.
- Prefer removing unused CSS and splitting critical CSS from the rest, because CSS blocks rendering.
- Prefer `font-display: swap` (or `optional`) and subsetted, preloaded fonts over blocking font loads.
- Prefer simple class selectors; selector micro-optimisation is a non-finding unless a profile shows style recalculation cost.

## Workloads

- Design systems: tokens as custom properties, component-level styles, a small utility layer.
- Large pages: avoid layout thrashing from scripts that read layout after writing styles in loops.

## Tooling

- `stylelint "**/*.{css,scss}"`
- `prettier --check`
- Browser DevTools Performance and Rendering panels (paint flashing, layout shift regions); Lighthouse
