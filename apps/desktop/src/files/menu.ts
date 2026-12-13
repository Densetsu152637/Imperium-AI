// The Files panel's header menu: what the user does with the open file. Pure, so the rules (an
// item needs a text file, or any file) are tested without a window (test/filesView.test.ts).

import { Copy, CopyCheck, Hash, RefreshCw, Search } from "lucide-react";

import type { MenuItem } from "../components/Menu";
import type { FilesModel } from "./useFiles.ts";

/** The items of the panel's ⋯ menu, for the state `model` holds. */
export function filesMenu(model: Pick<FilesModel, "shown" | "file" | "connected" | "find" | "goToLine" | "refresh" | "copy">): MenuItem[] {
  const text = model.shown.kind === "file" && model.shown.view.kind === "text";
  const open = model.file !== null;
  return [
    { label: "Find in file", icon: Search, onSelect: model.find, disabled: !text, reason: text ? undefined : "Open a text file to search it." },
    { label: "Go to line", icon: Hash, onSelect: model.goToLine, disabled: !text, reason: text ? undefined : "Open a text file to go to a line." },
    { label: "Refresh", icon: RefreshCw, onSelect: model.refresh, disabled: !open || !model.connected, reason: open ? (model.connected ? undefined : "The daemon is away.") : "Open a file first.", separatorBefore: true },
    { label: "Copy path", icon: Copy, onSelect: () => model.copy("absolute"), disabled: !open, reason: open ? undefined : "Open a file first.", separatorBefore: true },
    { label: "Copy relative path", icon: CopyCheck, onSelect: () => model.copy("relative"), disabled: !open, reason: open ? undefined : "Open a file first." },
  ];
}
