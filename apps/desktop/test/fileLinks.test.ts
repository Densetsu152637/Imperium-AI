// The rules of file links without a window (src/sessions/links.ts, src/files/caller.ts, the diff
// request of src/files/openAt.ts, and the line of a terminal's `file:` link). Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { ReviewFile } from "@imperium/protocol";

import { fileCaller, fileFailure } from "../src/files/caller.ts";
import type { FileCaller } from "../src/files/content.ts";
import { onOpenRequest, openDiff, setOpenAtSession, takeDiffRequest } from "../src/files/openAt.ts";
import { MAX_LINKS, changedFileAt, createLinkResolver, firstChangedLine, hrefTarget, linkPieces, parseReference } from "../src/sessions/links.ts";
import { classifyLink } from "../src/terminal/links.ts";

test("a reference is a path with a line, and nothing that only looks like one", () => {
  assert.deepEqual(parseReference("src/lib.rs:12"), { path: "src/lib.rs", line: 12 });
  assert.deepEqual(parseReference("lib.rs:12:3"), { path: "lib.rs", line: 12, column: 3 });
  assert.deepEqual(parseReference("src/lib.rs:12-20"), { path: "src/lib.rs", line: 12 });
  assert.deepEqual(parseReference("C:\\work\\a.rs:7"), { path: "C:\\work\\a.rs", line: 7 });
  for (const text of ["src/lib.rs", "localhost:3000", "http://a.example/x:80", "12:30:45", "src/:3", "src/lib.rs:0", "src/a:b.rs:3", "src/user\u202e.rs:3", `${"a".repeat(2000)}.rs:1`]) {
    assert.equal(parseReference(text), null, text);
  }
});

test("prose is cut into text and references, and joins back to what it was", () => {
  const text = "See (src/lib.rs:12), then src/a.rs:3. Not 10:30 or [app/x.ts:1].";
  const pieces = linkPieces(text);
  assert.equal(pieces.map((piece) => (typeof piece === "string" ? piece : piece.text)).join(""), text);
  assert.deepEqual(
    pieces.flatMap((piece) => (typeof piece === "string" ? [] : [piece.text])),
    ["src/lib.rs:12", "src/a.rs:3", "app/x.ts:1"],
  );
  assert.equal(linkPieces("a/b.rs:1 ".repeat(MAX_LINKS + 50)).filter((piece) => typeof piece !== "string").length, MAX_LINKS);
});

test("a Markdown link's address is a file, a place out of the app, or nowhere", () => {
  assert.deepEqual(hrefTarget("src/a%20b.rs:4", "x"), { kind: "file", reference: { path: "src/a b.rs", line: 4 } });
  assert.deepEqual(hrefTarget("src/a.rs#L9", "x"), { kind: "file", reference: { path: "src/a.rs", line: 9 } });
  assert.deepEqual(hrefTarget("README.md", "x"), { kind: "file", reference: { path: "README.md" } });
  assert.deepEqual(hrefTarget("", "lib.rs:12"), { kind: "file", reference: { path: "lib.rs", line: 12 } });
  for (const web of ["https://a.example/b", "#top", "mailto:a@b.example"]) assert.deepEqual(hrefTarget(web, "x"), { kind: "web" });
  for (const nowhere of ["", "src/%zz.rs"]) assert.deepEqual(hrefTarget(nowhere, "click"), { kind: "none" });
});

const refusal = (code: number, message: string): Error => Object.assign(new Error(message), { code });

/** Places paths under root 0 by `where`; a path it does not hold is refused as outside. */
function caller(where: Record<string, string>, asked: string[] = []): FileCaller {
  return {
    call: async <Result,>(method: string, params?: unknown) => {
      if (method === "files.stat") {
        const { files } = params as { files: { root: number; path: string }[] };
        return { files: files.map((file) => ({ ...file, exists: !file.path.includes("gone"), folder: file.path === "src" })) } as Result;
      }
      const { path } = params as { path: string };
      asked.push(path);
      if (path === "offline") throw new Error("connection lost");
      if (!Object.hasOwn(where, path)) throw refusal(-32602, `${path} is outside`);
      return { root: 0, path: where[path] } as Result;
    },
  };
}
const now = () => Promise.resolve();

test("Imperium Core's answer decides whether a link opens; files and refusals are asked once", async () => {
  const asked: string[] = [];
  const resolver = createLinkResolver(caller({ "a.rs": "real/a.rs", "gone.rs": "gone.rs", src: "src", ".": "" }, asked), "s1", now);
  const [first, again] = await Promise.all([resolver.resolve("a.rs"), resolver.resolve("a.rs")]);
  assert.deepEqual(first, { kind: "file", root: 0, path: "real/a.rs" });
  assert.deepEqual(again, first);
  assert.deepEqual(await resolver.resolve("/etc/passwd"), { kind: "refused", reason: "/etc/passwd is outside" });
  await resolver.resolve("/etc/passwd");
  assert.deepEqual(asked, ["a.rs", "/etc/passwd"]);
  assert.equal((await resolver.resolve("src")).kind, "refused");
  assert.equal((await resolver.resolve(".")).kind, "refused");
  // These may answer otherwise the next time.
  assert.equal((await resolver.resolve("gone.rs")).kind, "missing");
  assert.equal((await resolver.resolve("offline")).kind, "unknown");
  const before = asked.length;
  await resolver.resolve("gone.rs");
  assert.equal(asked.length, before + 1);
});

test("a closed resolver asks nothing more", async () => {
  const asked: string[] = [];
  const resolver = createLinkResolver(caller({ "a.rs": "a.rs" }, asked), "s1", now);
  const answer = resolver.resolve("a.rs");
  resolver.close();
  assert.equal((await answer).kind, "unknown");
  assert.deepEqual(asked, []);
});

const changed = (path: string, start: number, count: number, lines: string[], status: ReviewFile["status"] = "modified"): ReviewFile => ({
  id: path,
  repo: "/work/demo",
  path,
  status,
  binary: false,
  hunks: [{ id: "h", header: "", old_start: start, old_lines: 1, new_start: start, new_lines: count, lines }],
});

test("the first changed line skips the context and stays inside the file", () => {
  assert.equal(firstChangedLine(changed("a", 10, 3, [" x", "+y", " z"])), 11);
  assert.equal(firstChangedLine(changed("a", 1, 1, ["+y"])), 1);
  // Lines removed from the end: the last line left.
  assert.equal(firstChangedLine(changed("a", 5, 2, [" x", " y", "-z"])), 6);
  // An emptied file.
  assert.equal(firstChangedLine(changed("a", 0, 0, ["-x"])), 1);
  assert.equal(firstChangedLine({ hunks: [] }), undefined);
});

test("a changed file is found by where it lies, not by how its path is written", async () => {
  const files = [changed("other/a.rs", 1, 1, ["+x"]), changed("src/a.rs", 1, 1, ["+x"]), changed("src/b.rs", 1, 0, ["-x"], "deleted")];
  const where = { "/work/demo/other/a.rs": "other/a.rs", "/work/demo/src/a.rs": "src/a.rs", "/link/src/a.rs": "src/a.rs", "/work/demo/src/b.rs": "src/b.rs" };
  const resolver = createLinkResolver(caller(where), "s1", now);
  assert.equal((await changedFileAt(files, "/link/src/a.rs", resolver))?.path, "src/a.rs");
  assert.equal(await changedFileAt(files, "/work/demo/src/b.rs", resolver), null);
  assert.equal(await changedFileAt(files, "/elsewhere/src/a.rs", resolver), null);
});

test("the app's connection rejects with text: its code and words are read back", () => {
  const failure = fileFailure('imperium-core returned error -32602: "/x" is not inside');
  assert.equal((failure as { code?: unknown }).code, -32602);
  assert.equal(failure.message, '"/x" is not inside');
  assert.equal(fileFailure("attached to another imperium-core").message, "attached to another imperium-core");
});

/** A window inside the app: what goes over its own connection (`direct`) and the app's (`native`), which answers with `answer`. */
function appWindow(answer: () => Promise<unknown>) {
  const native: string[] = [];
  const direct: string[] = [];
  const client = {
    call: async <Result,>(method: string) => {
      direct.push(method);
      return (method === "files.stat" ? { files: [{ exists: true }] } : { root: 0, path: "src/lib.rs" }) as Result;
    },
  };
  const bridge = {
    inside: true,
    invoke: (_command: string, args: Record<string, unknown>) => {
      native.push(String(args.method));
      return answer();
    },
  };
  return { native, direct, caller: fileCaller(client, bridge, "token") };
}

test("a window attached to another daemon places links over its own connection", async () => {
  const { native, direct, caller } = appWindow(() => Promise.reject("this window is attached to another imperium-core than the one on this computer's local socket"));
  const resolver = createLinkResolver(caller, "s1", () => Promise.resolve());
  assert.deepEqual(await resolver.resolve("src/lib.rs"), { kind: "file", root: 0, path: "src/lib.rs" });
  assert.deepEqual(native, ["files.locate", "files.stat"]);
  assert.deepEqual(direct, ["files.locate", "files.stat"]);
});

test("the local daemon's answer to a files call stands: a refusal is not asked again elsewhere", async () => {
  const taken = appWindow(() => Promise.resolve({ roots: [] }));
  assert.deepEqual(await taken.caller.call("files.roots", { session_id: "s1" }), { roots: [] });
  const refused = appWindow(() => Promise.reject("imperium-core returned error -32005: refused"));
  await assert.rejects(refused.caller.call("files.list", {}), (failure: Error & { code?: unknown }) => failure.code === -32005);
  assert.deepEqual([taken.direct, refused.direct], [[], []]);
});

test("a diff request opens the Review panel, waits to be taken once, and does not outlive the session", () => {
  const panels: string[] = [];
  const stop = onOpenRequest((panel) => panels.push(panel));
  openDiff("/work/demo/a.rs");
  assert.deepEqual(panels, ["review"]);
  assert.equal(takeDiffRequest(), "/work/demo/a.rs");
  assert.equal(takeDiffRequest(), null);
  openDiff("/work/demo/a.rs");
  setOpenAtSession(false);
  assert.equal(takeDiffRequest(), null);
  openDiff("/work/demo/a.rs");
  assert.equal(takeDiffRequest(), null);
  setOpenAtSession(true);
  stop();
});

test("a file: link in terminal output keeps the line after its path", () => {
  const roots = [{ index: 0, path: "/work/demo" }];
  const verdict = classifyLink("file:///work/demo/src/a.rs:12:3", "a", roots);
  assert.ok(verdict.kind === "file");
  assert.deepEqual([verdict.path, verdict.line, verdict.column], ["src/a.rs", 12, 3]);
  assert.equal(classifyLink("file:///etc/passwd:1", "a", roots).kind, "refused");
});
