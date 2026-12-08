// The Agent files view's rules and daemon calls (agentFiles/model.ts) against a mocked daemon.

import assert from "node:assert/strict";
import { test } from "node:test";
import type { AgentFileEntry, AgentFileRef, AgentFilesListResult, AgentFilesSaveResult } from "@imperium/protocol";

import {
  AgentFilesModel,
  NEW_AGENT_TEXT,
  checkFileName,
  checkText,
  filesOf,
  fileToWrite,
  isDirty,
  keyOf,
  matches,
  nameOf,
  notLoadedReason,
  summary,
  type Callers,
} from "../src/agentFiles/model.ts";

const REVIEWER = "---\nname: reviewer\ndescription: Reviews a diff for bugs.\ntools: read_file, grep\n---\nYou review code.\n";

const entry = (over: Partial<AgentFileEntry>): AgentFileEntry => ({
  scope: "user",
  folder: "agents",
  file: "reviewer.md",
  path: "/config/agents/reviewer.md",
  text: REVIEWER,
  name: "reviewer",
  description: "Reviews a diff for bugs.",
  tools: ["read_file", "grep"],
  model: null,
  problem: null,
  ignored_keys: [],
  loaded: true,
  editable: true,
  ...over,
});

/** A daemon with a few files in memory; the calls made on it are kept in order. */
function daemon(files: AgentFileEntry[], opts: { projectDir?: string | null; trusted?: boolean; refuse?: string[] } = {}) {
  const calls: { via: "read" | "write"; method: string; params: unknown }[] = [];
  const handle = (via: "read" | "write") => ({
    async call<Result>(method: string, params?: unknown): Promise<Result> {
      calls.push({ via, method, params });
      if (method === "agent_files.list") {
        const list: AgentFilesListResult = {
          files: files.map((file) => ({ ...file })),
          user_dir: "/config/agents",
          project_dir: opts.projectDir === undefined ? "/repo" : opts.projectDir,
          project_trusted: opts.trusted ?? false,
          problems: [],
        };
        return list as Result;
      }
      if (method === "agent_files.save") {
        const { target, text, create } = params as { target: AgentFileRef; text: string; create: boolean };
        if (opts.refuse) return { saved: false, problems: opts.refuse, file: null } satisfies AgentFilesSaveResult as Result;
        const folder = target.folder ?? (target.scope === "user" ? "agents" : ".imperium/agents");
        const saved = entry({ scope: target.scope, folder, file: target.file, text, name: nameOf(text), loaded: target.scope === "user" || Boolean(opts.trusted) });
        const at = files.findIndex((file) => keyOf(file) === keyOf(saved));
        assert.equal(create, at < 0, "create is set exactly for a new file");
        if (at < 0) files.push(saved);
        else files[at] = saved;
        return { saved: true, problems: [], file: saved } satisfies AgentFilesSaveResult as Result;
      }
      if (method === "agent_files.delete") {
        const target = params as AgentFileRef;
        const at = files.findIndex((file) => file.scope === target.scope && file.file === target.file && file.folder === (target.folder ?? file.folder));
        if (at >= 0) files.splice(at, 1);
        return { removed: at >= 0 } as Result;
      }
      throw new Error(`unexpected ${method}`);
    },
  });
  const callers: Callers = { read: handle("read"), write: handle("write") };
  return { callers, calls, files };
}

test("a file name is plain, shallow and ends in .md", () => {
  for (const good of ["reviewer.md", "team/reviewer.md", "a_b-c.1.md", "a/b/c/d.md"]) assert.equal(checkFileName(good), null, good);
  for (const bad of ["", ".md", "reviewer", "reviewer.txt", "../x.md", ".hidden.md", "a b.md", "a//b.md", "a/b/c/d/e.md"]) {
    assert.notEqual(checkFileName(bad), null, bad);
  }
});

test("Windows device names and trailing dots are refused", () => {
  for (const bad of ["con.md", "CON.md", "nul.txt.md", "com1.md", "COM0.md", "lpt9.md", "a/aux.md", "a./b.md"]) {
    assert.notEqual(checkFileName(bad), null, bad);
  }
  for (const good of ["com10.md", "console.md", "a.con.md"]) assert.equal(checkFileName(good), null, good);
});

test("a file whose name is not editable cannot be opened or deleted", async () => {
  const { callers } = daemon([entry({ file: "con.md", editable: false })]);
  const model = new AgentFilesModel(callers, null);
  await model.load();
  const [file] = model.state.list!.files;
  model.open(file);
  assert.equal(model.state.editor, null);
  model.askDelete(file);
  assert.equal(model.state.confirming, null);
});

test("the text is checked for a name, a description and instructions", () => {
  assert.deepEqual(checkText(REVIEWER), []);
  assert.deepEqual(checkText(NEW_AGENT_TEXT), []);
  assert.deepEqual(checkText("no front matter"), ["The file must start with front matter between two --- lines."]);
  assert.deepEqual(checkText("---\ndescription: d\n---\nbody"), ["The front matter has no name."]);
  assert.match(checkText("---\nname: Bad Name\ndescription: d\n---\nbody")[0], /not kebab-case/);
  assert.deepEqual(checkText("---\nname: ok\n---\nbody"), ["The front matter has no description."]);
  assert.deepEqual(checkText("---\nname: ok\ndescription: d\n---\n   \n"), ["There are no instructions after the front matter."]);
  assert.equal(checkText("---\nname: ok\ndescription: d\n---").length, 1);
  // CRLF files and a quoted name read the same.
  assert.deepEqual(checkText('---\r\nname: "ok"\r\ndescription: d\r\n---\r\nbody\r\n'), []);
  assert.equal(nameOf("---\nname: 'quoted'\ndescription: d\n---\nx"), "quoted");
  assert.equal(nameOf("nothing"), null);
});

test("the files are listed by scope, and the project's come from the environment", async () => {
  const { callers, calls } = daemon([entry({}), entry({ scope: "project", folder: ".claude/agents", file: "planner.md", name: "planner", loaded: false })]);
  const model = new AgentFilesModel(callers, "env-1");
  await model.load();
  assert.deepEqual(calls, [{ via: "read", method: "agent_files.list", params: { environment: "env-1" } }]);
  assert.equal(model.state.loading, false);
  assert.deepEqual(filesOf(model.state.list, "user").map((file) => file.name), ["reviewer"]);
  assert.deepEqual(filesOf(model.state.list, "project").map((file) => file.name), ["planner"]);

  const alone = daemon([]);
  await new AgentFilesModel(alone.callers, null).load();
  assert.deepEqual(alone.calls[0].params, {});
});

test("a failing list shows the failure and keeps what it had", async () => {
  const broken: Callers = { read: { call: () => Promise.reject(new Error("imperium-core closed the connection")) }, write: { call: () => Promise.reject(new Error("no")) } };
  const model = new AgentFilesModel(broken, null);
  await model.load();
  assert.equal(model.state.error, "imperium-core closed the connection");
  assert.equal(model.state.list, null);
  assert.equal(model.state.loading, false);
});

test("editing: problems from the check stop the save, problems from the daemon are shown, then it saves", async () => {
  const { callers, calls, files } = daemon([entry({})]);
  const model = new AgentFilesModel(callers, null);
  await model.load();
  model.open(model.state.list!.files[0]);
  assert.equal(isDirty(model.state.editor!), false);

  // Broken text never reaches the daemon.
  model.setText("---\nname: Reviewer\ndescription: d\n---\nbody\n");
  assert.equal(isDirty(model.state.editor!), true);
  assert.equal(await model.save(), false);
  assert.match(model.state.editor!.problems[0], /not kebab-case/);
  assert.equal(calls.filter((call) => call.via === "write").length, 0);

  // Typing again clears what was shown.
  model.setText(REVIEWER.replace("Reviews", "Checks"));
  assert.deepEqual(model.state.editor!.problems, []);

  // What the daemon refuses is shown on the editor and nothing changes on disk.
  const refusing = daemon([entry({})], { refuse: ["Another.md already defines an agent named reviewer."] });
  const refused = new AgentFilesModel(refusing.callers, null);
  await refused.load();
  refused.open(refused.state.list!.files[0]);
  refused.setText(REVIEWER.replace("Reviews", "Checks"));
  assert.equal(await refused.save(), false);
  assert.deepEqual(refused.state.editor!.problems, ["Another.md already defines an agent named reviewer."]);
  assert.equal(refused.state.editor!.busy, false);
  assert.equal(refusing.files[0].text, REVIEWER);

  // A good save goes through the user's own connection, keeps the folder, and reloads.
  assert.equal(await model.save(), true);
  const save = calls.find((call) => call.method === "agent_files.save")!;
  assert.equal(save.via, "write");
  assert.deepEqual(save.params, { target: { scope: "user", file: "reviewer.md", folder: "agents" }, text: REVIEWER.replace("Reviews", "Checks"), create: false });
  assert.equal(files[0].description, "Reviews a diff for bugs.");
  assert.equal(files[0].text, REVIEWER.replace("Reviews", "Checks"));
  assert.equal(model.state.editor!.saved, true);
  assert.equal(isDirty(model.state.editor!), false);
  assert.equal(calls.at(-1)!.method, "agent_files.list");
});

test("a daemon failure on save is shown as a problem and the editor stays open", async () => {
  const callers: Callers = {
    read: daemon([entry({})]).callers.read,
    write: { call: () => Promise.reject(new Error("permission denied: only the user's own process may save an agent file")) },
  };
  const model = new AgentFilesModel(callers, null);
  await model.load();
  model.open(model.state.list!.files[0]);
  model.setText(REVIEWER + "More.\n");
  assert.equal(await model.save(), false);
  assert.match(model.state.editor!.problems[0], /only the user's own process/);
  assert.equal(model.state.editor!.busy, false);
});

test("a new file takes its name from the agent unless one is typed, and is created", async () => {
  const { callers, calls, files } = daemon([], { trusted: true });
  const model = new AgentFilesModel(callers, "env-1");
  await model.load();
  model.startNew("user");
  assert.equal(model.state.editor!.text, NEW_AGENT_TEXT);
  assert.equal(isDirty(model.state.editor!), true);
  assert.equal(fileToWrite(model.state.editor!), "my-agent.md");
  model.setFile("team/helper");
  assert.equal(fileToWrite(model.state.editor!), "team/helper.md");

  // A bad typed name is caught before the call.
  model.setFile("../escape");
  assert.equal(await model.save(), false);
  assert.equal(calls.filter((call) => call.via === "write").length, 0);

  model.setFile("");
  assert.equal(await model.save(), true);
  assert.deepEqual(calls.find((call) => call.method === "agent_files.save")!.params, { target: { scope: "user", file: "my-agent.md" }, text: NEW_AGENT_TEXT, create: true });
  assert.equal(files.length, 1);
  assert.equal(model.state.list!.files.length, 1);
  // Saved: it is now an existing file, so the next save changes it.
  assert.equal(model.state.editor!.existing?.file, "my-agent.md");

  // A project's new file names the environment.
  model.startNew("project");
  model.setText(NEW_AGENT_TEXT.replace("my-agent", "project-agent"));
  assert.equal(await model.save(), true);
  const projectSave = calls.filter((call) => call.method === "agent_files.save").at(-1)!;
  assert.deepEqual(projectSave.params, { target: { scope: "project", file: "project-agent.md", environment: "env-1" }, text: NEW_AGENT_TEXT.replace("my-agent", "project-agent"), create: true });
});

test("a project's file cannot be started without a project folder", async () => {
  const { callers } = daemon([], { projectDir: null });
  const model = new AgentFilesModel(callers, null);
  await model.load();
  model.startNew("project");
  assert.equal(model.state.editor, null);
  model.startNew("user");
  assert.notEqual(model.state.editor, null);
});

test("deleting asks first: nothing is removed until it is confirmed", async () => {
  const { callers, calls, files } = daemon([entry({}), entry({ file: "other.md", name: "other" })]);
  const model = new AgentFilesModel(callers, null);
  await model.load();
  const [first] = model.state.list!.files;

  // Confirming with nothing asked does nothing.
  assert.equal(await model.confirmDelete(), false);
  assert.equal(calls.filter((call) => call.via === "write").length, 0);

  model.askDelete(first);
  assert.equal(model.state.confirming, keyOf(first));
  model.cancelDelete();
  assert.equal(model.state.confirming, null);
  assert.equal(await model.confirmDelete(), false);
  assert.equal(files.length, 2);

  model.open(first);
  model.askDelete(first);
  assert.equal(await model.confirmDelete(), true);
  const removal = calls.find((call) => call.method === "agent_files.delete")!;
  assert.equal(removal.via, "write");
  assert.deepEqual(removal.params, { scope: "user", folder: "agents", file: "reviewer.md" });
  assert.deepEqual(files.map((file) => file.file), ["other.md"]);
  assert.deepEqual(model.state.list!.files.map((file) => file.file), ["other.md"]);
  // The editor that held the deleted file closes.
  assert.equal(model.state.editor, null);
  assert.equal(model.state.confirming, null);
});

test("a failed delete is reported and the list is not changed", async () => {
  const base = daemon([entry({})]);
  const callers: Callers = { read: base.callers.read, write: { call: () => Promise.reject(new Error("could not remove it")) } };
  const model = new AgentFilesModel(callers, null);
  await model.load();
  model.askDelete(model.state.list!.files[0]);
  assert.equal(await model.confirmDelete(), false);
  assert.equal(model.state.error, "could not remove it");
  assert.equal(model.state.list!.files.length, 1);
});

test("a project's file says why it is not loaded; a broken file says what is wrong", () => {
  const untrusted = entry({ scope: "project", folder: ".claude/agents", loaded: false });
  assert.match(notLoadedReason(untrusted)!, /mcp\.trusted_projects/);
  assert.equal(notLoadedReason(entry({})), null);
  const broken = entry({ name: null, description: null, problem: "the front matter has no name", loaded: false });
  assert.equal(notLoadedReason(broken), null);
  assert.equal(summary(broken), "Cannot be used: the front matter has no name");
  assert.equal(summary(entry({ description: "Reviews\u202e code" })), "Reviews code");
});

test("the search reads the name, path, description and model", () => {
  const file = entry({ model: "inherit" });
  assert.equal(matches("", file), true);
  assert.equal(matches("review bugs", file), true);
  assert.equal(matches("inherit", file), true);
  assert.equal(matches("planner", file), false);
});
