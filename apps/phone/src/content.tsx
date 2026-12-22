// Session content on the phone. An agent wrote it, so it is untrusted: markdown with raw HTML off
// (the shared `Markdown` never parses it), no remote images (the CSP blocks them, so an image is
// its description), and links that go to the system browser and never load in the app.

import { Markdown, type MarkdownComponents } from "@imperium/ui";
import { createContext, use, type ReactNode } from "react";

/** The address a link may open, or `null`: `http` and `https` only. The native side checks again. */
export function webLink(href: string | undefined): string | null {
  if (!href) return null;
  // `URL.canParse` is missing from the web views of older phones.
  try {
    const { protocol, href: address } = new URL(href);
    return protocol === "http:" || protocol === "https:" ? address : null;
  } catch {
    return null;
  }
}

/** How the app opens a link: the native side hands it to the system browser. */
export const OpenLink = createContext<(url: string) => void>(() => undefined);

export function ExternalLink({ href, children }: { href?: string; children?: ReactNode }) {
  const open = use(OpenLink);
  const address = webLink(href);
  // A link that opens nothing is only its text.
  if (address === null) return <span>{children}</span>;
  return (
    <a
      href={address}
      rel="noreferrer"
      onClick={(event) => {
        event.preventDefault();
        open(address);
      }}
    >
      {children}
    </a>
  );
}

const COMPONENTS: MarkdownComponents = {
  a: ({ href, children }) => <ExternalLink href={href}>{children}</ExternalLink>,
  img: ({ alt }) => <span className="image-text">{alt ? `Image: ${alt}` : "Image"}</span>,
  table: ({ children }) => (
    <div className="table-scroll">
      <table className="table">{children}</table>
    </div>
  ),
};

export function Content({ children }: { children: string }) {
  return (
    <div className="prose">
      <Markdown components={COMPONENTS}>{children}</Markdown>
    </div>
  );
}
