// Mods' palette commands (src/mods/modCommands.ts): registered from `contributes.commands`,
// offered only while the mod is on and running, and run by the handlers it registered. Run with
// `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { ModCommands, modCommandEntries, modCommandTitle } from "../src/mods/modCommands.ts";

const mods = [
  { id: "counter", name: "Counter", commands: [{ id: "reset", title: "Reset the count" }] },
  { id: "quiet", name: "Quiet", commands: [{ id: "x", title: "X" }] },
  { id: "none", name: "None" },
];

test("a command is offered while its mod is on and something of it is running", () => {
  const commands = new ModCommands();
  const on = (mod: { id: string }) => mod.id !== "quiet";
  assert.deepEqual(modCommandEntries(mods, on, commands), [], "nothing is running yet");
  const detach = commands.attach("counter");
  commands.attach("quiet");
  const entries = modCommandEntries(mods, on, commands);
  assert.deepEqual(
    entries.map(({ id, title, subtitle, group }) => ({ id, title, subtitle, group })),
    [{ id: "mod:counter:reset", title: "Mod Counter: Reset the count", subtitle: "Mod counter", group: "actions" }],
  );
  detach();
  detach();
  assert.deepEqual(modCommandEntries(mods, on, commands), [], "detaching twice counts once");
});

test("running a command calls every handler registered for it, and a failing one does not stop the rest", () => {
  const commands = new ModCommands();
  commands.attach("counter");
  const calls: string[] = [];
  const off = commands.on("counter", "reset", () => calls.push("first panel"));
  commands.on("counter", "reset", () => {
    throw new Error("broken");
  });
  commands.on("counter", "reset", () => calls.push("second panel"));
  const [entry] = modCommandEntries(mods, () => true, commands);
  entry.run();
  assert.deepEqual(calls, ["first panel", "second panel"]);
  off();
  assert.equal(commands.run("counter", "reset"), 2);
  assert.equal(commands.run("counter", "other"), 0);
  assert.equal(commands.run("quiet", "reset"), 0, "a command of another mod");
});

test("a mod's command is labelled with the mod, so it cannot pose as a built-in command", () => {
  const commands = new ModCommands();
  const posing = [{ id: "posing", name: "Imperium", commands: [{ id: "s", title: "Open Settings" }] }];
  commands.attach("posing");
  const [entry] = modCommandEntries(posing, () => true, commands);
  assert.equal(entry.title, "Mod Imperium: Open Settings");
  assert.notEqual(entry.title, "Open Settings", "the built-in command's title");
  assert.ok(entry.title.startsWith("Mod "));
  assert.equal(entry.subtitle, "Mod posing");
  assert.equal(modCommandTitle("Counter", "Reset"), "Mod Counter: Reset");
});
