# 22 — UI consistency and design principles

The rules every Imperium interface follows: the desktop app, the phone app and anything served to
a browser. A feature with UI is built against this document; a brief says "follow docs/22" and a
reviewer checks the diff and screenshots against the [reviewer checks](#reviewer-checks).

**Must / should / may** carry their RFC 2119 meaning. A **must** is a merge blocker.

This document owns the rules. It does not describe screens: how the desktop interface is laid out
and behaves is [07, Desktop interface](07-desktop-ui.md), the phone is
[15, Mobile and remote](15-mobile-and-remote.md), and the tokens UI mods read are
[06, UI mods](06-extensibility.md#ui-mods).

## Status and sources

The chosen direction is **in-app glass**: the app paints its own navy backdrop, panes are
translucent tints over it, and only floating surfaces blur what is behind them. It was decided in
the UI touch-up plan (Imperium-Research, `docs/imperium-ai/plans/ui-touchup.md`, revision 3, signed
off by the owner on 2026-12-13) and drawn in its mock-ups (`ui-touchup/` beside the plan). The
plan lands in stages UIX/0 to UIX/8; UIX/0 (the journeys and checks) is merged.

**The token source of truth is `packages/ui/src/styles/tokens.css`.** Until stage UIX/1 lands,
that file holds the earlier graphite values and has no glass tokens; the names and values below
marked *target* are the plan's. When the file and this document disagree after UIX/1, the file
wins and this document is corrected in the same pull request.

Every rule ends with its source:

| Tag | Source |
| --- | --- |
| `[P Dn]`, `[P Xn]`, `[P Qn]` … | the plan: a decision, an audit finding, an owner answer, a goal or a node |
| `[M file]` | a mock-up page |
| `[07 Section]` | [07](07-desktop-ui.md), the named section (already implemented) |
| `[C path]` | code or a test in this repository |
| `[new]` | a rule first stated here; it follows from the others but no earlier source says it |

Rules marked *target* apply to new work as soon as the token or component they name exists; until
then use the nearest existing token or component, never a raw value, so the work picks the change
up when the stage lands. [Known differences](#known-differences-between-the-plan-and-todays-ui)
lists where today's interface does not yet match.

## Clients

| Client | Where | Notes |
| --- | --- | --- |
| Desktop | `apps/desktop` (Tauri 2 and React) | the reference client; every rule applies |
| Phone | the Tauri 2 mobile app of [15](15-mobile-and-remote.md#technology), not in the tree yet | same tokens and `@imperium/ui` components, touch sizing |
| Web | whatever a browser loads: the desktop interface in a plain browser, and the phone page the daemon serves (`crates/imperium-core/src/phone.html`) | a standalone page cannot import the token file, so it copies the values (see [consistency between clients](#consistency-between-clients)) |

## Principles, ranked

When two rules pull apart, the higher principle wins.

1. **Readable and operable by everyone, provably.** Contrast, keyboard use, names and target
   sizes are checked by tests, in every theme and mode. A look that cannot be proven accessible is
   not shipped. `[P goal 2, D1]`
2. **One system.** One token file, one set of components, one name per thing, on every client.
   A second way to draw something that exists is a defect. `[P goal 1, goal 7]`
3. **Content first, chrome quiet.** A view shows its content and at most one primary action;
   everything else is one click away, never removed. `[07 Quiet interface]`
4. **Depth has meaning.** A lighter, more opaque surface is nearer the user. Glass is a way to
   show that order, not decoration: it is never placed where text would sit on something
   unpredictable. `[P D3, D5]`
5. **State is always visible and never colour alone.** Empty, loading, failed, offline and
   waiting-for-you each have a designed state with words. `[07 Accessibility]` `[P D4]`
6. **Cheap to draw.** Nothing is blurred at rest. An effect that costs frames while a reply
   streams is removed before the look is weakened elsewhere. `[P Risks]`

## Layout and density

- **Grid.** Spacing uses `--sp-1` to `--sp-8` (4, 8, 12, 16, 24, 32, 48 px). No other gap or
  padding value. `[07 Theming]`
- **Units.** Every length derives from `--px`, and spacing, rows and controls also from
  `--space-scale`, so UI scale (50 to 300 %) and density (compact, comfortable, spacious) work.
  A length in raw `px`, `rem` or `em` is a defect outside the token file; the style guard does
  not catch raw lengths, so review does. `[07 Theming]`
- **Panes.** Panes are separate sheets with an 8 px gutter (`--pane-gap`, *target*) between them
  and around the window edge. The gutter comes out of the panes, not the column minimums.
  `[P D5, UIX/3]`
- **Column minimums.** Sidebar 220, session 360, side columns 280 layout pixels. A view must be
  usable at its column's minimum. `[07 Narrow windows and column minimums]`
- **Adapt to the pane, not the window.** Use container queries for a pane's own layout. When
  controls do not fit, drop them into a ⋯ menu by container query; never wrap a control row onto
  several lines and never shrink text to make room. `[07 Scaling and wide displays]` `[P C1, S9]`
- **Below 600 px** the window shows one column; other panels open as sheets and a dialog becomes
  a full-screen sheet. `[07 Narrow windows and column minimums]`
- **Reading measure.** Prose is capped at `--col-max` and centred; code blocks, diffs and tables
  may use the full width. `[07 Scaling and wide displays]`
- **One primary action** per panel header, dialog footer and view. A header is one height
  (`--panel-header-h`): fold chevron, title, the primary action, one ⋯ menu. `[07 Quiet interface]`
- **Secondary actions** go in a ⋯ menu or show on a row's hover and focus. A row's single ⋯
  button rests at reduced opacity (`--opacity-rest`, 55 %, *target*) rather than invisible;
  hover-only reveal is allowed only for third-level tools; under a coarse pointer every control
  is always visible. `[P X7]`
- **Dense views** (a panel that needs many actions) show a compact summary with one primary
  action in a narrow column and open wide as a sheet or window. `[P P1]` `[M dense-panel.html]`

Do: put *Test connection*, *Configure* and *Remove* in a row's ⋯ menu and keep its switch
visible. Don't: nine small buttons in one block, or a footer row that wraps at 360 px.

## Surfaces and elevation

Four tiers, each one step lighter and more opaque than the one below. *Target*; lands in UIX/1.
`[P D3]`

| Tier | Token | Use it for | May sit over | Blur | Shadow |
| --- | --- | --- | --- | --- | --- |
| 0 | `--glass-0` | the reading surface: the session column, tables, diffs | the backdrop only | none | none |
| 1 | `--glass-1` | panes: the title bar, the rails, detached panel windows | the backdrop only | none | none |
| 2 | `--glass-2` | raised: cards, the queue, approval cards, the docked composer | a tier 0 or 1 pane only; it scrolls with its content | none | `--elev-1`; the composer `--elev-2` |
| 3 | `--glass-3` | floating: menus, popovers, dialogs, sheets, toasts, tooltips, the palette | anything | `--glass-blur-3` | `--elev-3` |

- **Text never sits directly on the backdrop.** `[P D3]`
- **Nothing scrolls under tiers 0 to 2.** A raised surface scrolls with its pane. The composer is
  docked: the transcript's scroll area ends at the composer's top edge with a 24 px fade mask,
  and its bottom padding is at least the mask height. `[P D3, Q13]` `[M chat-composer.html]`
- **Only tier 3 blurs**, and only tier 3 may have arbitrary content behind it, so it is
  near-opaque (95 % dark, 94 % light). `[P D3]`
- **Scrolling code blocks, diffs and tables** use opaque `--code-bg` or tier 0, never their own
  blur or their own translucent tint. `[P D3]`
- **Feature CSS never writes `backdrop-filter` or a `--glass-*` token.** Glass is applied by
  `glass.css` in `packages/ui` to a fixed list of selectors. A feature gets its tier by using the
  shared component or class (`.card`, `Dialog`, `Menu`, `Sheet`, `Tooltip`); a new kind of surface
  is added to that list in `packages/ui`, with its tier named in the pull request.
  `[P D2, goal 3]` `[new]` (the wording; the mechanism is D2)
- **Opaque tokens stay opaque.** `--bg`, `--surface`, `--surface-raised`, `--surface-sunken` and
  `--surface-overlay` are opaque colours and stay the contract for mods, the loading screen, the
  native window and `color-mix`. Never make one translucent. `[P D2]`
- **Shadows** only on tiers 2 and 3. A pane has an edge (`--glass-edge`) and the top shine
  (`--glass-shine`), not a drop shadow. `[P D5]` (the mock-ups also give panes `--elev-1`; the
  plan's table is the rule, see [known differences](#known-differences-between-the-plan-and-todays-ui))
- **No nesting of the same tier.** A card inside a card, or a pane inside a pane, uses a border
  or a sunken well (`--surface-sunken`, `--code-bg`), not a second raised tint: tier 2's contrast
  is computed over tiers 0 and 1 only. `[new]` (follows from D3's "may sit over" column)

Do: a permission request as a tier 2 card in the transcript. Don't: a translucent sticky bar
with text that the transcript scrolls under.

## Colour and tokens

- **Never a raw colour, size, radius, shadow, duration, layer, opacity, blur or letter-spacing**
  outside the token file. `styleTokens.test.ts` fails on a literal colour, font size, font
  weight, radius, shadow, duration or `z-index` today, and on blur, opacity and letter-spacing
  from UIX/1. `[07 Theming]` `[P goal 1, X12, UIX/1]` `[C apps/desktop/test/styleTokens.test.ts]`
- **Use the token for its role**, not for its value: `--text`, `--text-muted`, `--text-subtle`
  for text; `--border` and `--border-strong` for decoration; `--border-control` for the edge of
  an input, select, checkbox or switch; `--danger`, `--ok`, `--warn` (with their `-soft` washes)
  for status; `--link` (*target*) for links; `--code-bg` (*target*) for code. `[07 Theming]`
  `[P D4]`
- **Contrast floors.** Text and secondary text 4.5:1; focus rings, control edges and meaningful
  icons 3:1. They hold in dark, light and reduced transparency, for every accent, on every opaque
  surface and on the worst-case composite of every glass tier, including a row that is selected,
  hovered or pressed. `tokenContrast.test.ts` computes them; a new token or a new surface pairing
  is added to that test in the same pull request. `[P goal 2]`
  `[C apps/desktop/test/tokenContrast.test.ts]`
- **The accent is white by default** (navy in light), with twelve other accents selectable, so
  the accent cannot carry meaning by hue. *Target.* `[P D4]`
  - A link is `--link`, never the accent.
  - A selected row is the accent wash (`--accent-soft`) **and** a 2 px accent bar **and** medium
    weight.
  - A filled accent button is the view's one primary action; never use the fill for selection.
    `[P Risks]`
- **State layers.** Hover, focus and press are `--state-hover`, `--state-focus` and
  `--state-press` (8, 10, 12 % of the on-surface colour in dark). On a selected row,
  `--selected-hover` or `--selected-press` **replaces** the wash; a state layer is never stacked
  on the wash. A selected row with keyboard focus paints `--selected-hover` and the focus ring.
  *Target.* `[P D4, D5]` `[M index.html, States]`
- **Status is never colour alone**: a badge or notice carries words and an icon, and a status dot
  has a label. `[07 Accessibility]`
- **Data colours** (the context chart's `--ctx-*`, project and accent pickers) are the only
  exemption from the one-accent rule; they still come from tokens. `[07 Theming]`
- **Mods** read `--bg`, `--panel`, `--fg`, `--muted`, `--border`, `--accent`, `--ok`, `--danger`,
  `--space` and `--radius`. These names and their meaning never change. `[P goal 6]`
  `[07 Theming]`

Do: `color: var(--text-muted)`. Don't: `color: #c0c8dc`, `opacity: 0.6` to mute text (it breaks
the computed contrast), or `color: var(--accent)` for a link.

## Typography

One family for the interface (`--font-ui`, Inter Variable, bundled) and one for code
(`--font-code`). Six sizes, three weights, three line heights. `[07 Theming]`
`[C packages/ui/src/styles/tokens.css]`

| Token | Size at 100 % | Role |
| --- | --- | --- |
| `--fs-xs` | 11 px | label, small: badges, captions, keyboard hints |
| `--fs-sm` | 12 px | label: secondary text, meta, table cells |
| `--fs-md` | 13 px | body, UI: controls, rows, field labels, panel header titles |
| `--fs-base` | 15 px | body, reading: transcript prose (as `--fs-prose`) |
| `--fs-lg` | 17 px | title: section titles |
| `--fs-xl` | 22 px (*target*; 21 today) | headline: dialog titles, empty-state headings |

- Titles are `--fw-semibold` (600); a selected row and emphasis are `--fw-medium`; everything
  else is `--fw-regular`. No other weight. `[P D5]`
- Prose uses `--fs-prose` and code `--fs-code`, never `--fs-base` or `--fs-md` directly, so the
  user's prose and code scales apply. `[C packages/ui/src/styles/tokens.css]`
- No text below `--fs-xs`. `[new]` (it is the smallest step of the scale)
- `--tracking-caps` on small uppercase group labels is the only letter-spacing, with
  `--tracking-brand` (*target*) for the wordmark. `[P X12]`
- Truncate with an ellipsis and keep the full text in a `Tooltip`; never truncate the only copy
  of an error, a command or a path the user must act on. `[P X2]` `[new]` (the second half)

## Spacing, shape and size

*Target* values; today's are in [known differences](#known-differences-between-the-plan-and-todays-ui).
`[P D5, Q9]` `[M mockup.css]` (which shape uses which step)

| Token | Value | Use |
| --- | --- | --- |
| `--radius-xs` | 6 px | badges, keys, inline code |
| `--radius-sm` | 8 px | inputs, selects, menu items |
| `--radius` | 12 px | rows, menus, popovers |
| `--radius-lg` | 16 px | panes, cards, message bubbles |
| `--radius-xl` | 22 px | dialogs, the composer |
| `--radius-full` | 999 px | buttons, chips, pills, switches |
| `--control-h-sm` / `--control-h` / `--control-h-lg` | 24 / 32 / 40 px | small, default and large controls; a row is a control tall (`--row-h`) |
| `--touch-min` | 44 px | `--control-h` and `--row-h` under `(pointer: coarse)` |

- Buttons and chips are pills. `[P Q9]`
- Radii follow the UI scale, not density. `[07 Theming]`
- A nested corner is smaller than its container's (a card in a pane, an input in a card).
  `[new]` (the scale above is ordered that way)
- No one-off size on a button: `.small`, `.icon-only`, `.panel-tool` and `.row-tool` cover the
  cases. `[07 Quiet interface]`

## Iconography

- Every icon is a Lucide line icon from `lucide-react`, at the one stroke width set by
  `LucideProvider`. No other icon set, no hand-drawn SVG for a control, no text symbol standing in
  for an icon (an arrow, a ×, a ✓). `[07 Theming]` `[P C9]`
- Size comes from `--icon-sm`, `--icon` or `--icon-lg` and follows the text beside it.
  `[07 Theming]`
- An icon beside a label is hidden from screen readers. An icon-only button is an `IconButton`,
  which cannot be built without a `label`; the label is its accessible name and its tooltip.
  `[07 Theming]`
- One icon means one thing across the app; reuse the icon an existing command already has.
  `[new]`
- An icon that carries meaning reaches 3:1; a status icon is paired with a word. `[P goal 2]`
- Content imagery (project glyphs, pet sprites, model and provider marks) is content, not
  iconography, and is exempt. `[new]`

## Component reuse

Look in this order before writing markup or CSS for a control: `[P goal 7]` `[07 Theming]`

1. `@imperium/ui` (`packages/ui/src/index.ts`): `ApprovalCard`, `Badge`, `EmptyState`,
   `Markdown`, `Notice`, `ThinkingBlock`, `ToolCall`, `ToolGroup`, `ToolState`, `WaitLine` today;
   the plan moves the remaining primitives there and adds `InfoTip`, `SegmentedControl`,
   `ConfirmDialog`, `Meter` and `ToastHost` (UIX/2).
2. The desktop primitives (`apps/desktop/src/components`): `Dialog`, `Menu`, `Select`, `Switch`,
   `Tabs`, `Tooltip`, `Field`, `IconButton`, `Kbd`, `LoadingState`; and the CSS classes
   `.table`, `.card`, and the button classes `primary`, `ghost`, `danger`, `small`.
3. Only then a new component.

Rules:

- **Never use** a native `<select>`, `window.alert`, `window.confirm`, or a native `title`
  attribute as the only carrier of information. Use `Select`, a toast or `Notice`, a dialog
  (`ConfirmDialog` once it exists), and `Tooltip` or `InfoTip` or inline helper text. `[P X1, X2,
  goal 4]` `[07 Theming]`
- **A component takes `className` for layout only**, never colour or size. `[07 Theming]`
- **Add a component when** the same markup and rules would otherwise exist in two places, or an
  interaction needs a WAI-ARIA pattern no existing component implements. A one-off arrangement
  of existing components is a view, not a component. `[new]`
- **Put it in `packages/ui`** when the phone needs it or two apps would draw it; otherwise beside
  its only user. A `packages/ui` component is presentational: data and callbacks in, no settings,
  command registry or daemon access. `[C packages/ui/src/index.ts]`
- **A new shared component** follows its WAI-ARIA pattern, has a `node --test` render test, uses
  tokens only, and is listed in [07](07-desktop-ui.md#theming) (Shared components) in the same
  pull request. `[P UIX/2]`
- **One of each.** One composer, one approval card, one meter, one toast host. A second
  implementation of something in the lists above is a defect. `[P C6, N1, P3]`
- While the touch-up is in flight, `packages/ui` is written only by its stages UIX/1, UIX/2 and
  UIX/8; other work that needs a change there asks root for it. `[P Path sub-areas]`

## States

Every view that loads or lists data designs all five. A missing state is a defect, not polish.

| State | Rule | Source |
| --- | --- | --- |
| Empty | `EmptyState` with an `icon`, one sentence and an `action` that does the next step. Never prose that tells the user where to click. | `[P X10]` |
| Loading | `LoadingState`: the spinner shows after 300 ms so fast loads do not flash. Keep the frame (header, toolbar) drawn while content loads; do not move layout when it arrives. | `[07 Theming]`; second sentence `[new]` |
| Error | Where it happened: a `Field` error on the input; a `danger` `Notice` (`role="alert"`) in the view; a toast for a failed action with no place of its own. Say what failed and offer the next step (retry, open settings). Never a native dialog, never only the console. One status area per card showing the most severe, not a stack of notices. | `[P X1, C11, journeys]` `[07 Theming]` |
| Offline | The connection banner: `role="alert"` on failure, one primary action, the rest under *Details*. An action tried while offline fails with a toast; it is never dropped silently. Views keep their last content; they do not blank. | `[P S6, J15]`; last sentence `[new]` |
| Waiting for the user | The shared `ApprovalCard` everywhere a decision is asked: who asks (session, environment), the exact command or change in a code well, the scope, then *Allow* and *Deny* with the "always" choices one step away. An answered card names the decision. A count of waiting approvals is visible at every window width. | `[P N1, C5, S5, Q7]` `[07 Quiet interface]` |

Also:

- **Disabled.** A disabled control shows its reason as visible text beside it or as helper text,
  not only in a tooltip. `[P X2, W4, UIX/5]`
- **In progress.** A control whose meaning changes while work runs changes its label (*Send*
  becomes *Queue*). `[P C8]`
- **Destructive.** A destructive action is a `danger` button, confirmed in an app dialog that
  names the thing; it is never the primary action of a view. `[P X1, J19]` `[07 Quiet interface]`
- **Saving.** Settings save each change at once and show *Saved*. A dialog that edits one object
  has *Save* and *Cancel*. There is no *Apply*. `[P X3]`
- **Overlays return.** Closing an overlay returns focus, and the user, to where they were;
  opening a window from a dialog does not lose the dialog. `[P X4]` `[07 Accessibility]`

## Motion

*Target* values; `[P D5, X8]` `[07 Theming]`

| Token | Value | Use |
| --- | --- | --- |
| `--dur-fast` | 120 ms | hover, press, colour, tooltips, scrims |
| `--dur-base` | 200 ms | menus, popovers, sheets, folding |
| `--dur-slow` | 300 ms | dialogs |
| `--ease-standard` | | state and position changes |
| `--ease-enter` | emphasized decelerate | dialogs and sheets entering |
| `--ease-exit` | | anything leaving |

- Things enter and leave with a transition. Exit uses `@starting-style` and
  `transition-behavior: allow-discrete` as progressive enhancement: where unsupported the element
  simply disappears, and a component is never kept mounted just to animate out. `[P X8]`
- Animate `opacity` and `transform` only. Never animate a blur radius, the size of a blurred
  surface, or a layout property on a list that can be long. `[new]` (from the blur budget)
- Motion explains a change (where a sheet came from); it never delays input. No animation longer
  than `--dur-slow` except the looping status indicators (`--dur-pulse`, `--dur-spin`). `[new]`
- **Reduced motion** (the system preference, or Settings → Appearance → Reduce motion, which sets
  `.reduce-motion` on the root): no animation, no transition, no smooth scrolling; elements settle
  in their final state at once. This is done once in `base.css`; a component must not need its own
  rule, and must not hide information behind an animation finishing. `[07 Theming]`
- **Reduced transparency** (`data-transparency="reduced"`, from the setting `system | glass |
  reduced`; `system` follows `prefers-reduced-transparency` and `prefers-contrast: more`; forced
  colours always reduce): every element computes `backdrop-filter: none` and every `--glass-*`
  token resolves to its opaque partner. Layout does not move: gutters and radii stay. Components
  never branch on the mode; they use the tokens. *Target.* `[P goal 3, Reduced transparency]`

## Accessibility floor

All of these are **must**. `[07 Accessibility]` unless tagged.

- **Keyboard.** Every control is reachable with Tab and works with the keys of its WAI-ARIA
  pattern. A dialog or sheet moves focus in, traps it, closes on Esc and returns focus to its
  trigger. A hover-revealed control appears when tabbed to. Every feature is usable with no
  pointer. `[P J14]`
- **Focus.** The one global rule draws the ring: 2 px `--focus`, offset 2 px. Do not write
  `outline: none`, except on a container that takes focus from script or whose child draws the
  ring. Use outlines, not shadows, so the ring survives forced colours.
- **Names.** Every control has an accessible name; `Field` ties label, hint and error to an
  input; an icon-only button is an `IconButton`. A control moved into a menu keeps its name.
- **Roles for live content.** A failure is `role="alert"`; progress and success are
  `role="status"`; a meter is `role="meter"` with value text. `[P S6, P3, UIX/2]`
- **Contrast.** The floors in [colour and tokens](#colour-and-tokens).
- **Target size.** At least 24 px on a fine pointer at every density; at least 44 px under
  `(pointer: coarse)`. `[P D5, F2, UIX/7]`
- **No hover-only or title-only information.** `[P X2, X7, goal 4]`
- **axe clean.** The axe pass (WCAG 2.1 A and AA) reports no serious or critical violation on
  every journey's end state. A new violation is fixed, not added to `KNOWN_VIOLATIONS`.
  `[C apps/desktop/e2e/a11y.ts]`
- **Forced colours.** `forced-colors.css` is the only place for `@media (forced-colors: active)`.
  A state drawn by a soft background gets a system-colour border or outline; each state must
  differ from its neighbour. `[C apps/desktop/e2e/forced-colours.spec.ts]`
- **Scale.** Nothing clips or overlaps at 200 % UI scale with compact density, or at 75 % with
  spacious. `[P J17]`

## Copy and tone

- **Plain, short, specific.** Say what the thing is or does in the user's words. No schema or
  internal names as labels (*Workflow*, *Isolation*, a panel id). `[P W1, X5]`
- **Sentence case** for every label, title, button and menu item (*New session*, *Jump to
  latest*). `[C apps/desktop/src]` (the convention in use)
- **British spelling** in interface text and docs (*colour*, *centre*), as the repository does.
  `[C apps/desktop/src/settings/fields.ts]`
- **One name per thing.** The background service is *Imperium Core* in the interface (not
  imperium-core, imperiumd or daemon). A permission decision is *Allow* / *Deny* (not Approve /
  Decline). Themes are *Dark* and *Light*. Before naming something, search the interface for the
  existing word. `[P Q7, Q10, X5]`
- **Buttons are verbs** naming the outcome (*Save*, *Install*, *Delete session*), not *OK* or
  *Yes*. A menu item that needs more input before it acts ends with an ellipsis (*Move…*).
  `[new]` (the convention in use: [07](07-desktop-ui.md#quiet-interface-implemented))
- **Errors** say what happened and what to do next, with no blame and no raw code as the only
  text; details (the exact error) are available on demand. `[new]`
- **Empty states** offer the action; they do not describe the interface ("Start one with +
  above"). `[P X10]`
- **Placeholders are examples or one short prompt** (*Filter models*), never the only label and
  never the home of shortcut hints, which get a hint row. `[P P6, C7]`
- **Unset values** read "Default: value", not "—" or "not set". `[P W3]`
- **Numbers and status** carry their unit and words (a cost, a size, *Loaded*), never a bare
  colour or figure. `[07 Accessibility]`
- **Tone:** calm and factual. No exclamation marks, no jokes in errors, no marketing voice.
  `[new]`

## Consistency between clients

- **Same tokens.** Every client imports `@imperium/ui/styles/tokens.css`. A standalone page that
  cannot import (the served phone page) copies the values into its own tokens with the same
  names and is updated when they change; it never has its own palette. `[P goal 7, F1]`
- **Same components** for the same job: an approval is the `ApprovalCard`, a tool call is
  `ToolCall`, a status is `Badge`, on every client. `[P goal 7]`
  `[C packages/ui/src/index.ts]`
- **Same words.** The [copy](#copy-and-tone) names apply everywhere. `[P Q7]`
- **Layout differs, the system does not.** The phone has its own layout: one column, sheets,
  touch sizes (44 px), no hover-revealed control. It does not get its own colours, type scale,
  radii or icons. `[P F2, UIX/7]`
- **Phone glass.** The phone uses the tier tints at higher opacity and blurs tier 3 only.
  *Target*; measured in UIX/7. `[P F3]`
- **Pointer, not platform.** Branch on capability (`(pointer: coarse)`, a container's width), not
  on which app is running, so the desktop interface in a narrow or touch window behaves like the
  phone. `[P D5, F2]` `[new]` (the wording)
- **Capability differences are stated, not hidden.** Where a client cannot do something (a phone
  has no Files or Terminal panel), the entry is absent, not present and broken.
  `[C docs/15-mobile-and-remote.md]`

## Theming

- **Themes are token sets** keyed on root attributes: `data-theme` (`dark`, `light`; *System*
  follows the OS), `data-accent` (thirteen accents, *target*), `data-transparency` (*target*),
  plus UI scale, density and the prose and code scales. A component never reads the theme in
  script to choose a colour and never branches on a mode. `[07 Theming]` `[P D2]`
- **Every UI change is checked in dark, light and reduced transparency**, at 1440 × 900,
  1024 × 700 and 560 × 800. `[P Usability journeys]` `[C apps/desktop/e2e/matrix.ts]`
- **Light is a first-class theme**, not an inversion: it has its own values for every token and
  its own contrast table. A colour that only works in dark is a defect. `[P Design tokens]`
- **A new token** is added in the token file with a dark value, a light value and, if it is
  translucent, a reduced-transparency value; with a comment naming its role; and with its
  contrast pairings in `tokenContrast.test.ts`. `[P D2, UIX/1]`
- **No white flash.** The theme is applied before first paint; the loading screen, `boot.ts`,
  `main.rs` and `tauri.conf.json` repeat `--bg` and are held together by `boot.test.ts`. A change
  to `--bg` changes all of them. `[07 Loading screen and no white flash]`
- **Mod frames** are built with opaque token values and the resolved `color-scheme`. `[P D2]`
  `[07 Theming]`

## Performance budget for blur

*Target*; `[P Risks, UIX/1]` unless tagged.

- **Budget:** p95 frame time at or under 16.7 ms while a reply streams, at 1440 × 900 and
  3840 × 2160, with glass on. A change that adds or enlarges a blurred surface records this
  measurement, glass against reduced, in its pull request.
- **Nothing is blurred at rest.** Tiers 0, 1 and 2 have no `backdrop-filter`. Only tier 3 blurs,
  and only while it is open.
- **Never blur over streaming or scrolling content at rest.** If a design needs a surface that
  content scrolls under, it is tier 3 (transient) or it is docked so nothing scrolls under it.
- **One blur radius** (`--glass-blur-3`, 36 px). No per-component blur value.
- **Blurred surfaces stay small and transient**: a menu, a popover, a dialog, a toast. A
  full-window blurred layer other than a dialog's own surface is not allowed; a dialog dims the
  window with `--scrim`, which is a tint, not a blur. `[new]` `[M settings.html]`
- **The fallback order** when the budget fails: remove the blur from the offending surface (at
  95 % opacity the difference is small), then dock it. Never weaken contrast to keep a blur.
- **Where `backdrop-filter` is unsupported or unverified** (WebKitGTK), `system` resolves to
  reduced transparency.

## UI feature checklist

Paste into a brief or a pull-request description and tick each line, or write why it does not
apply.

```markdown
### UI checklist (docs/22)
- [ ] Reused `@imperium/ui` and the desktop primitives; any new component is justified, has a
      render test, follows its WAI-ARIA pattern and is listed in docs/07
- [ ] Tokens only: no raw colour, length, radius, shadow, duration, opacity, blur or
      letter-spacing; `styleTokens.test.ts` passes
- [ ] Each surface is on a named tier (0 to 3) through a shared component or class; no
      `backdrop-filter` or `--glass-*` in feature CSS; nothing scrolls under tiers 0 to 2
- [ ] New tokens or surface pairings are in `tokenContrast.test.ts`; text 4.5:1, edges, focus
      and icons 3:1
- [ ] One primary action per header, footer and view; secondary actions in a ⋯ menu
- [ ] Works at the column minimum (220 / 360 / 280), below 600 px, at 200 % compact and 75 %
      spacious; overflow goes to a menu by container query
- [ ] Empty, loading, error, offline and (if it asks for a decision) approval states are
      designed and shown in screenshots
- [ ] Disabled controls show a visible reason; no native `title`, `alert`, `confirm` or
      `<select>`
- [ ] Keyboard only: reachable, operable, focus visible, focus returns after every overlay
- [ ] Every control has an accessible name; status is never colour alone; failures are
      `role="alert"`
- [ ] Targets at least 24 px, and 44 px under `(pointer: coarse)`; nothing is hover-only
- [ ] Reduced motion: nothing moves and nothing is lost; reduced transparency: no blur, no
      layout shift
- [ ] Copy: sentence case, British spelling, existing names (*Imperium Core*, *Allow* / *Deny*),
      verb buttons, errors say what to do next
- [ ] Lucide icons only, sized by token; icon-only buttons are `IconButton`
- [ ] Checked in dark, light and reduced transparency at 1440 × 900, 1024 × 700 and 560 × 800;
      screenshots attached
- [ ] A journey spec covers the feature (selecting by role and name), with the axe pass and the
      transparency check on its end state; no new entry in a known-failures list
- [ ] Any new or larger blurred surface has a frame-time measurement
- [ ] Phone and web: same tokens, components and words; touch layout considered or stated as
      out of scope
- [ ] docs/07 (or the owning document) describes the new behaviour
```

## Reviewer checks

What a critic can verify from the diff and the screenshots, without running the app.

From the diff:

1. No colour, `px`, `rem`, `ms`, `z-index`, `opacity`, `blur(` or `letter-spacing` literal in
   any CSS or inline style outside the token file. No inline `style` that sets colour or size.
2. No `backdrop-filter`, `-webkit-backdrop-filter` or `--glass-` outside `packages/ui`.
3. No `window.alert`, `window.confirm`, `<select`, or `title=` carrying information.
4. No `outline: none` except on a script-focused container; no `:hover` rule that is the only way
   to reveal a control without a matching `:focus-visible` / `:focus-within` and coarse-pointer
   rule.
5. No `@media (forced-colors` outside `forced-colors.css`; no `prefers-reduced-motion` or
   reduced-transparency branch in a component's own rules.
6. Every new `<button>` with only an icon is an `IconButton`; every input is inside a `Field` or
   has a label; every icon import is from `lucide-react`.
7. New markup that duplicates an existing component (a hand-built menu, dialog, badge, meter,
   toast, approval prompt, empty or loading placeholder) is a finding.
8. A new token has dark and light values (and a reduced value if translucent) and appears in
   `tokenContrast.test.ts`; a new shared component has a render test.
9. New tests select by role and accessible name, never by class; nothing was added to
   `KNOWN_GAPS`, `KNOWN_VIOLATIONS` or `KNOWN` to make a run pass.
10. Layout rules for a pane use container queries; width breakpoints are the documented ones
    (600 px, the column minimums).
11. New interface strings: sentence case, British spelling, the agreed names, verb buttons, no
    internal identifiers.
12. `tokens.css` changes to `--bg` also change `boot.css`, `boot.ts`, `main.rs` and
    `tauri.conf.json`; the mod token names are untouched.
13. The owning document (07, 15 or 06) is updated in the same pull request.

From the screenshots (dark, light, reduced transparency; three sizes):

1. Each view has one visually primary (filled) action at most.
2. No text sits on the backdrop; no translucent surface has text or content showing through
   behind its own text.
3. Depth order is right: panes, then raised cards, then floating surfaces, each lighter than
   the last; shadows on raised and floating things only.
4. A selected row shows wash, bar and weight; a link is distinguishable from body text without
   hue from the accent.
5. Reduced transparency has the same layout as glass: same gutters, radii and positions.
6. At 560 × 800 the view is one column with nothing clipped, wrapped into several control rows,
   or overlapping.
7. The empty, loading, error and offline states are present in the set and each offers a next
   step in words.
8. A disabled control has its reason visible beside it.
9. Spacing sits on the 4 px grid and radii nest (inner smaller than outer); buttons and chips
   are pills.
10. The focus ring is visible in the keyboard-state screenshot against every surface it appears
    on.

A reviewer who cannot verify a line from the diff and screenshots asks for the missing evidence
rather than passing it.

## Known differences between the plan and today's UI

Recorded on 2026-12-14 against `experimental` at `b7f58e84`. Each closes in the named stage; new
work follows the rule above, not today's behaviour.

| Area | Today | Rule here | Closes in |
| --- | --- | --- | --- |
| Token values | graphite and cyan; no `--glass-*`, `--state-*`, `--link`, `--code-bg`, `--touch-min`, `--radius-xl`, `--pane-gap` | navy and white, glass tiers | UIX/1 |
| Shape and size | radii 4 / 6 / 8 / 12 px; `--control-h` 30 px; `--fs-xl` 21 px | 6 / 8 / 12 / 16 / 22 px; 32 px; 22 px | UIX/1, UIX/2 |
| Motion | `--dur-base` 180 ms, `--dur-slow` 260 ms; no exit transitions ([07](07-desktop-ui.md#theming), Motion) | 200 / 300 ms; enter and exit | UIX/1, UIX/2 |
| State layers | hover 4 %, press 7 % (`--surface-hover`, `--surface-active`) | 8 / 10 / 12 % | UIX/1 |
| Elevation | "surfaces are flat; only floating things have a shadow" ([07](07-desktop-ui.md#theming)) | four tiers, shadows on tiers 2 and 3 | UIX/1, UIX/3 |
| Pane shadow | the mock-ups give every tier, panes included, `--elev-1`; the plan's D5 says shadows on tiers 2 and 3 only | D5 | UIX/1 decides in `glass.css` |
| Style guard | covers colour, font size and weight, radius, shadow, duration and `z-index`; not opacity, blur, letter-spacing or raw lengths | all tokenised | UIX/1 (lengths stay a review check) |
| Hover-revealed controls | a panel's ⋯ menu is invisible until hover ([07](07-desktop-ui.md#quiet-interface-implemented)) | rests at 55 % opacity | UIX/2 |
| Touch | 24 px floor everywhere; touch detected with `(hover: none)` in five stylesheets | 44 px and always-visible controls under `(pointer: coarse)` | UIX/1, UIX/2 |
| Native dialogs and titles | `window.alert` / `window.confirm` in `App.tsx`, `ApiSection.tsx`, `exportSession.ts`; information in `title` attributes | none | UIX/2 |
| Names | *imperium-core*, *imperiumd* and *daemon*; the served phone page says *Approve* / *Decline* ([15](15-mobile-and-remote.md)) | *Imperium Core*; *Allow* / *Deny* | UIX/2, UIX/7 |
| Approval prompt | a sentence with small buttons; the Approvals panel shows less than the inline prompt | one `ApprovalCard` | UIX/2 to UIX/4 |
| Composer | a footer row of up to nine controls; a second composer for new sessions | one composer bar with chips, docked | UIX/4 |
| Phone page palette | its own amber palette | the shared values | UIX/7 |
| Forced colours | [07](07-desktop-ui.md#accessibility-implemented) says the rules were never run | J18 runs them under emulation (`forced-colours.spec.ts`); 07's note is stale | UIX/8 |
| `packages/ui` contents | ten components and two stylesheets; most primitives are still in `apps/desktop/src/components` | the shared primitives live in `packages/ui` | UIX/2 |

Two points where the plan's text is out of date against the tree, for whoever next edits the
plan: it says `packages/ui` does not exist (it does, since PH/1b), and it says the command
palette's stylesheet should stay in the desktop app (PH/1b moved it; `@imperium/ui` exports
`styles/palette.css`).
