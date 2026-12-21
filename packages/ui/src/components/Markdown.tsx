// Markdown (with GitHub tables, task lists and strikethrough) as React elements, with raw HTML off:
// a `<script>` or `<img onerror=…>` in the text shows as text and is never parsed into markup, so
// untrusted model or catalogue text cannot inject elements or handlers. There is no `rehype-raw`
// here, and links go through react-markdown's default URL filter (no `javascript:` links).

import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";

export type { Components as MarkdownComponents };

export function Markdown({
  children,
  components,
  skipHtml = false,
}: {
  children: string;
  /** Replacements for the elements it draws (a table wrapper, link handling). */
  components?: Components;
  /** Drop raw HTML from the output instead of showing it as text. */
  skipHtml?: boolean;
}) {
  return (
    <ReactMarkdown remarkPlugins={[remarkGfm]} skipHtml={skipHtml} components={components}>
      {children}
    </ReactMarkdown>
  );
}
