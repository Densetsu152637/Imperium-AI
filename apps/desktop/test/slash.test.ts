// `/` in the composer (src/sessions/slash.ts): completing built-in commands and the session's skills
// (`session.skills`), and invoking a skill as an ordinary message. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { SessionSkill } from "@imperium/protocol";

import { activeSlash, insertSlash, parseSlash, skillInvocation, slashOptions } from "../src/sessions/slash.ts";

const skills: SessionSkill[] = [
  { name: "doctrine:debugging", description: "Investigate a failure", origin: "plugin:doctrine" },
  { name: "deploy", description: "Deploy the site", argument_hint: "[environment]", origin: "user" },
  // A project skill a built-in's name hides.
  { name: "init", description: "The project's own init", origin: "project" },
];

test("a / that starts the message completes while the caret is in the name", () => {
  assert.equal(activeSlash("/", 1), "");
  assert.equal(activeSlash("/deb", 4), "deb");
  assert.equal(activeSlash("/deploy staging", 15), null, "the arguments are being typed");
  assert.equal(activeSlash("please /deploy", 14), null);
  assert.equal(activeSlash("/deploy", 3), "de", "up to the caret");
});

test("the picker offers built-ins first, then matching skills, by full name or skill name", () => {
  const all = slashOptions("", skills).map((option) => `${option.kind}:${option.name}`);
  assert.deepEqual(all, [
    "builtin:init",
    "builtin:code-review",
    "builtin:security-review",
    "skill:doctrine:debugging",
    "skill:deploy",
  ]);
  assert.deepEqual(
    slashOptions("de", skills).map((option) => option.name),
    ["doctrine:debugging", "deploy"],
  );
  assert.deepEqual(
    slashOptions("doctrine:", skills).map((option) => option.name),
    ["doctrine:debugging"],
  );
  const deploy = slashOptions("dep", skills)[0];
  assert.equal(deploy.argumentHint, "[environment]");
  assert.equal(deploy.kind, "skill");
  // The built-in keeps `/init`; the skill of that name is not offered.
  assert.deepEqual(
    slashOptions("in", skills).map((option) => `${option.kind}:${option.name}`),
    ["builtin:init"],
  );
  assert.deepEqual(slashOptions("zzz", skills), []);
});

test("choosing an option completes the name and keeps what followed it", () => {
  const [debugging] = slashOptions("deb", skills);
  assert.deepEqual(insertSlash("/deb", debugging), { text: "/doctrine:debugging ", caret: 20 });
  assert.deepEqual(insertSlash("/deb the parser fails", debugging), {
    text: "/doctrine:debugging the parser fails",
    caret: 20,
  });
});

test("a skill is invoked as a message; a built-in stays a command", () => {
  assert.equal(skillInvocation("/doctrine:debugging the parser fails", skills)?.name, "doctrine:debugging");
  assert.equal(skillInvocation(" /deploy staging ", skills)?.name, "deploy");
  assert.equal(skillInvocation("/deploy", skills)?.name, "deploy");
  assert.equal(skillInvocation("/deployment", skills), null);
  assert.equal(skillInvocation("please /deploy", skills), null);
  // `/init` is the built-in command, whatever skills there are.
  assert.equal(skillInvocation("/init", skills), null);
  assert.deepEqual(parseSlash("/init"), { command: "init", rest: "" });
  assert.equal(parseSlash("/deploy staging"), null);
});
