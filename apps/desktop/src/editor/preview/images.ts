// Images in a preview: what an `img` in a Markdown file may show. A remote address is never
// fetched; SVG is never shown (it can carry script and remote references); a local path must stay
// inside the file's root (paths.ts) and is read with `files.read`, and shows only when Imperium
// Core found image magic bytes in it (`kind: "image"`). A preview loads at most `MAX_IMAGES`
// images and `MAX_IMAGE_BYTES` in all; past either, the rest show a placeholder that says so.

import type { FileContent } from "@imperium/protocol";

import { classifyLink } from "../../shared/links.ts";
import { resolveInRoot } from "./paths.ts";

export const MAX_IMAGES = 50;
export const MAX_IMAGE_BYTES = 40 * 1024 * 1024;

/** What an `img` in the file is, before anything is read. */
export type ImagePlan =
  | { kind: "local"; path: string }
  | { kind: "remote"; host: string; href: string }
  | { kind: "refused"; reason: string };

/** Sorts an image's address; `file` is the Markdown file's root-relative path. */
export function planImage(file: string, src: string): ImagePlan {
  const target = classifyLink(src);
  if (target.kind === "external") {
    if (target.link.scheme === "mailto:") return { kind: "refused", reason: "Not an image address." };
    return { kind: "remote", host: target.link.host, href: target.link.href };
  }
  if (target.kind !== "relative") return { kind: "refused", reason: target.kind === "blocked" ? target.reason : "Not an image address." };
  if (/\.svgz?$/i.test(target.path)) return { kind: "refused", reason: "SVG images are not shown in a preview." };
  const resolved = resolveInRoot(file, target.path);
  if (!resolved.ok) return { kind: "refused", reason: resolved.reason };
  return { kind: "local", path: resolved.path };
}

/** The allowance of one preview: images started and bytes shown. */
export class ImageBudget {
  private images = 0;
  private bytes = 0;

  /** Takes a slot for one more image; false when the count is spent. */
  take(): boolean {
    if (this.images >= MAX_IMAGES) return false;
    this.images++;
    return true;
  }

  /** Counts an image's bytes; false (and nothing counted) when they would pass the total. */
  spend(size: number): boolean {
    if (this.bytes + size > MAX_IMAGE_BYTES) return false;
    this.bytes += size;
    return true;
  }
}

export type ImageResult = { kind: "shown"; src: string } | { kind: "placeholder"; reason: string };

const SHOWN_MIMES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp", "image/x-icon"]);

/** What a `files.read` of a local image gives the preview. */
export function imageFromRead(content: FileContent, budget: ImageBudget): ImageResult {
  if (content.kind !== "image" || !content.image) return { kind: "placeholder", reason: content.note ?? "Not an image." };
  if (!SHOWN_MIMES.has(content.image.mime)) return { kind: "placeholder", reason: "Images of this type are not shown in a preview." };
  if (!budget.spend(content.size)) return { kind: "placeholder", reason: "Not loaded: this file's images pass 40 MiB in all." };
  return { kind: "shown", src: `data:${content.image.mime};base64,${content.image.data}` };
}
