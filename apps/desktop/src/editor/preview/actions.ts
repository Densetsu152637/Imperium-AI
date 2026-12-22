// What a Markdown preview asks of the open session: reads (`files.read`), the session's folders
// (`files.roots`, read once a session, for links into another folder), where such a link lies
// (`files.locate`), opening a file in the Files panel and moving the source to a line.

import { useEffect, useMemo, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { FileContent, FilesLocateResult, FilesRootsResult } from "@imperium/protocol";

import { fileCaller } from "../../files/caller.ts";
import type { FilesModel } from "../../files/useFiles.ts";
import type { PreviewActions } from "./Preview.tsx";
import type { SessionRoot } from "./paths.ts";

const NO_ROOTS: SessionRoot[] = [];
const away = () => Promise.reject(new Error("Imperium Core is not connected."));

export function usePreviewActions(model: FilesModel, client: DaemonClient | null): PreviewActions {
  const { sessionId, open, file } = model;
  const own = useMemo(() => (client ? fileCaller(client) : null), [client]);
  const root = file?.root.index;
  const path = file?.path;
  const [roots, setRoots] = useState<{ sessionId: string; roots: SessionRoot[] } | null>(null);

  useEffect(() => {
    if (!own || !sessionId || roots?.sessionId === sessionId) return;
    let live = true;
    own
      .call<FilesRootsResult>("files.roots", { session_id: sessionId })
      .then((result) => live && setRoots({ sessionId, roots: result.roots.map(({ index, path: folder }) => ({ index, path: folder })) }))
      // Without the list, links into another folder stay text.
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [own, sessionId, roots?.sessionId]);

  const known = roots && roots.sessionId === sessionId ? roots.roots : NO_ROOTS;
  return useMemo<PreviewActions>(
    () => ({
      roots: known,
      read: (fileRoot, filePath) => (own && sessionId ? own.call<FileContent>("files.read", { session_id: sessionId, root: fileRoot, path: filePath }) : away()),
      locate: (absolute) => (own && sessionId ? own.call<FilesLocateResult>("files.locate", { session_id: sessionId, path: absolute }) : away()),
      openFile: (fileRoot, filePath) => open(fileRoot, filePath),
      onLine: (line) => root !== undefined && path !== undefined && open(root, path, line),
    }),
    [known, own, sessionId, open, root, path],
  );
}
