// The part of a mod frame's bridge that sends requests. A `sessions.select` request and the user's
// gestures go over a private message port, which keeps them in order and out of the mod's reach:
// the port stays inside this block, and the token that lets the app accept it is in a script
// element the bridge removes before any mod code runs.

import { isUserGesture } from "./selectRequest.ts";

/** The message that hands the app a frame's port. */
export const GESTURE_PORT = "imperium.gesture-port";

/** Script that declares `request(method, params)`; it needs `waiting` (a Map) in scope. */
export const requestBridge = (token: string): string => `
const request = (() => {
  const channel = new MessageChannel();
  const send = channel.port1.postMessage.bind(channel.port1);
  window.parent.postMessage({ kind: ${JSON.stringify(GESTURE_PORT)}, token: ${JSON.stringify(token)} }, "*", [channel.port2]);
  const pressed = ${isUserGesture.toString()};
  const gesture = (event) => { if (pressed(event)) send({ kind: "gesture" }); };
  window.addEventListener("pointerup", gesture, true);
  window.addEventListener("keydown", gesture, true);
  let nextRequest = 1;
  return (method, params) => new Promise((resolve, reject) => {
    const id = nextRequest++;
    waiting.set(id, { resolve, reject });
    const message = { kind: "request", id, method, params };
    if (method === "sessions.select") send(message);
    else window.parent.postMessage(message, "*");
  });
})();`;
