// Where focus goes when a dialog closes (src/focusHome.ts chooseReturn): back to the opener while
// it is still a control, else never to the page while a dialog or a focus home can take it.
// Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { chooseReturn, type FocusScene } from "../src/focusHome.ts";

/** A stand-in for an element: whether it is in the document, and what is inside it. */
type Fake = { name: string; isConnected: boolean; inside: Fake[]; contains(other: Fake): boolean };

const node = (name: string, inside: Fake[] = [], isConnected = true): Fake => ({
  name,
  isConnected,
  inside,
  contains(other) {
    return other === this || this.inside.some((child) => child.contains(other));
  },
});

const body = node("body");
const root = node("html");

/** A window with a session pane as its focus home, inside the app's root element. */
function mainWindow() {
  const sendButton = node("send");
  const home = node("session pane", [sendButton]);
  const helpButton = node("help");
  const app = node("app", [helpButton, home]);
  const scene = (over: Partial<FocusScene<Fake>>): FocusScene<Fake> => ({ opener: null, active: body, page: [body, root], home, modal: null, ...over });
  return { sendButton, home, helpButton, app, scene };
}

test("focus goes back to the control that opened the dialog", () => {
  const { helpButton, sendButton, scene } = mainWindow();
  assert.equal(chooseReturn(scene({ opener: helpButton })), "opener");
  // A control inside the focus home is a control like any other.
  assert.equal(chooseReturn(scene({ opener: sendButton })), "opener");
});

test("an opener that is gone sends focus to the focus home, not to the page", () => {
  const { scene } = mainWindow();
  const searchBox = node("the palette's search box", [], false);
  assert.equal(chooseReturn(scene({ opener: searchBox })), "home");
  assert.equal(chooseReturn(scene({ opener: null })), "home");
});

test("the page is not a control: the body, the root element and a container round the focus home send focus home", () => {
  const { app, home, scene } = mainWindow();
  assert.equal(chooseReturn(scene({ opener: body })), "home");
  assert.equal(chooseReturn(scene({ opener: root, active: root })), "home");
  // The app's root takes focus at launch; it holds the focus home, so it is the page too.
  assert.equal(chooseReturn(scene({ opener: app, active: app })), "home");
  // The focus home itself is where focus was: it goes back there.
  assert.equal(chooseReturn(scene({ opener: home })), "opener");
});

test("what has taken focus since keeps it when the opener cannot", () => {
  const { helpButton, scene } = mainWindow();
  const gone = node("gone", [], false);
  assert.equal(chooseReturn(scene({ opener: gone, active: helpButton })), "keep");
});

test("focus never leaves a dialog that is still open", () => {
  const { helpButton, scene } = mainWindow();
  const confirmOpener = node("delete button");
  const field = node("search field");
  const settings = node("settings", [confirmOpener, field]);
  // A question over Settings, opened from inside it: back to its opener.
  assert.equal(chooseReturn(scene({ opener: confirmOpener, modal: settings })), "opener");
  // The palette closes as Settings opens: the palette's opener is under the new dialog.
  assert.equal(chooseReturn(scene({ opener: helpButton, modal: settings })), "modal");
  // The new dialog's own field took focus already.
  assert.equal(chooseReturn(scene({ opener: helpButton, active: field, modal: settings })), "keep");
  // Focus that is outside the open dialog does not stay there.
  assert.equal(chooseReturn(scene({ opener: null, active: helpButton, modal: settings })), "modal");
});

test("a window without a focus home behaves as before: the opener while it is in the document", () => {
  const panelRoot = node("panel window root");
  const none = { page: [body, root], home: null, modal: null } as const;
  assert.equal(chooseReturn<Fake>({ ...none, opener: panelRoot, active: body }), "opener");
  assert.equal(chooseReturn<Fake>({ ...none, opener: body, active: body }), "opener");
  assert.equal(chooseReturn<Fake>({ ...none, opener: node("gone", [], false), active: body }), "none");
  assert.equal(chooseReturn<Fake>({ ...none, opener: null, active: body }), "none");
});
