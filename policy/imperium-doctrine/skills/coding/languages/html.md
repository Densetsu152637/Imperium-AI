# Language guide: HTML

Role: shared. Lane: core. Load when: writing or reviewing HTML or HTML templates.

## Paradigm

- Declarative, semantic markup: structure and meaning in HTML, presentation in CSS, behaviour in JavaScript. Use the element that matches the meaning before adding ARIA.

## Conventions

- `<!DOCTYPE html>`, `lang` on `<html>`, `<meta charset="utf-8">` and a responsive viewport meta.
- Semantic elements (`header`, `nav`, `main`, `article`, `section`, `button`, `label`), one `h1` per page with ordered headings; lower-case elements and attributes, quoted attribute values.
- Accessibility to WCAG 2.2 AA: text alternatives for images, labels for every form control, visible focus, keyboard operation, sufficient contrast, ARIA only where native semantics are missing.
- Format with Prettier; validate with the Nu Html Checker (vnu) or html-validate.

## Safety

- Escape all untrusted data in templates (rely on the template engine's auto-escaping; never mark input as safe).
- Add `rel="noopener noreferrer"` to `target="_blank"` links to untrusted sites, and a Content Security Policy.
- Use `autocomplete` attributes correctly on credential fields; never put secrets in markup.

## Performance

- Prefer `width` and `height` attributes (or CSS `aspect-ratio`) on images and video, because reserved space prevents layout shift.
- Prefer `loading="lazy"` for off-screen images and iframes, and `fetchpriority="high"` for the main above-the-fold image.
- Prefer responsive images (`srcset`, `sizes`, `<picture>` with modern formats such as AVIF and WebP) over one large image.
- Prefer `defer` (or `type="module"`) on scripts over blocking scripts in `<head>`.
- Prefer `<link rel="preload">` for critical late-discovered resources and `preconnect` for critical third-party origins, sparingly.
- Prefer smaller DOM trees, because large DOMs slow style, layout and memory.

## Workloads

- Content sites: server-rendered or static HTML with minimal JavaScript; critical CSS inline.
- Forms: native validation attributes (`required`, `type`, `pattern`) plus server-side validation.

## Tooling

- `prettier --check`
- `vnu` (Nu Html Checker) or `html-validate`
- Accessibility: axe-core (for example through Playwright or browser extensions)
- Lighthouse for Core Web Vitals and accessibility audits
