// What a mod frame is handed once when it starts: its document (desktop app) and the acceptance of
// its private port. Both carry the frame's token and happen before any mod code runs, so a later
// request is never the frame's own start and is refused.
//
// "Once" is per frame window and token. Mod code cannot change either: reloading itself keeps the
// window. A new token is a new document, and the app moving the iframe in the DOM (a panel
// reordered) discards the window, so both start over.

type Port = { close: () => void };

export type FrameHandshake = {
  /** Whether to send `target` its document now: only the first time for this `token`. */
  takeDocument: (target: object, token: string) => boolean;
  /** Whether to listen to `port`: only the first one offered with the right token; others are closed. */
  takePort: (target: object, token: string, offered: unknown, port: Port) => boolean;
};

export function createFrameHandshake(): FrameHandshake {
  const documents = new WeakMap<object, string>();
  const ports = new WeakMap<object, string>();
  const first = (taken: WeakMap<object, string>, target: object, token: string): boolean => {
    if (taken.get(target) === token) return false;
    taken.set(target, token);
    return true;
  };
  return {
    takeDocument: (target, token) => first(documents, target, token),
    takePort: (target, token, offered, port) => {
      if (offered === token && first(ports, target, token)) return true;
      port.close();
      return false;
    },
  };
}
