#!/usr/bin/env node
// Lines of Rust and Markdown per crate, split by kind, over the files git tracks.
//
//   node scripts/ci/loc-report.mjs [repository root]
//
// Prints a Markdown report and, under GitHub Actions, appends it to the job summary. Every count is
// of physical lines (blank and comment lines included), so the columns add up to `wc -l`. Expected
// failures are returned as `{ ok: false, error }`; a file that cannot be read or parsed fails the
// report rather than being miscounted.

import { execFileSync } from 'node:child_process';
import { appendFileSync, readFileSync } from 'node:fs';
import { basename, join, posix } from 'node:path';
import { pathToFileURL } from 'node:url';

export const KINDS = ['src', 'inline', 'tests', 'doc', 'markdown'];
const OUTSIDE = '(outside any crate)';

const ok = (value) => ({ ok: true, value });
const fail = (error) => ({ ok: false, error });

const IDENT = /[\p{L}\p{N}_]/u;

/**
 * Lex Rust far enough to count it: `code` is the text with comments and the contents of strings and
 * characters blanked (same length, same newlines), `docLines` the 0-based lines that hold a doc
 * comment and nothing before it.
 */
export function lex(text) {
  const code = text.split('');
  const docLines = new Set();
  let line = 0;
  let lineStart = 0;
  let i = 0;

  const blank = (from, to) => {
    for (let k = from; k < to; k += 1) if (code[k] !== '\n') code[k] = ' ';
  };
  const startsLine = (at) => text.slice(lineStart, at).trim() === '';
  // Move to `to`, keeping the line number current; `doc` marks every line passed.
  const advance = (to, doc = false) => {
    if (doc) docLines.add(line);
    for (; i < to; i += 1) {
      if (text[i] !== '\n') continue;
      line += 1;
      lineStart = i + 1;
      if (doc && i + 1 < to) docLines.add(line);
    }
  };

  while (i < text.length) {
    const c = text[i];
    const next = text[i + 1];
    if (c === '/' && next === '/') {
      const newline = text.indexOf('\n', i);
      const end = newline === -1 ? text.length : newline;
      const doc = (text[i + 2] === '/' && text[i + 3] !== '/') || text[i + 2] === '!';
      const marks = doc && startsLine(i);
      blank(i, end);
      advance(end, marks);
    } else if (c === '/' && next === '*') {
      const doc = (text[i + 2] === '*' && text[i + 3] !== '*' && text[i + 3] !== '/') || text[i + 2] === '!';
      const marks = doc && startsLine(i);
      let depth = 1;
      let k = i + 2;
      while (k < text.length && depth > 0) {
        if (text[k] === '/' && text[k + 1] === '*') [depth, k] = [depth + 1, k + 2];
        else if (text[k] === '*' && text[k + 1] === '/') [depth, k] = [depth - 1, k + 2];
        else k += 1;
      }
      if (depth > 0) return fail(`unterminated block comment at line ${line + 1}`);
      blank(i, k);
      advance(k, marks);
    } else if (c === 'r' && /^r#*"/.test(text.slice(i, i + 260)) && rawPrefix(text, i)) {
      const hashes = /^r(#*)"/.exec(text.slice(i, i + 260))[1];
      const open = i + hashes.length + 2;
      const close = text.indexOf(`"${hashes}`, open);
      if (close === -1) return fail(`unterminated raw string at line ${line + 1}`);
      blank(open, close);
      advance(close + hashes.length + 1);
    } else if (c === '"') {
      let k = i + 1;
      while (k < text.length && text[k] !== '"') k += text[k] === '\\' ? 2 : 1;
      if (k >= text.length) return fail(`unterminated string at line ${line + 1}`);
      blank(i + 1, k);
      advance(k + 1);
    } else if (c === "'") {
      // A character literal, or else a lifetime or label, which is left as it is.
      let close = -1;
      if (next === '\\') close = text.indexOf("'", i + 3);
      else if (next !== undefined) {
        const after = i + 1 + String.fromCodePoint(text.codePointAt(i + 1)).length;
        if (text[after] === "'") close = after;
      }
      if (close === -1) advance(i + 1);
      else {
        blank(i + 1, close);
        advance(close + 1);
      }
    } else {
      advance(i + 1);
    }
  }
  return ok({ code: code.join(''), docLines });
}

// `r"` opens a raw string only at the start of a token (`r`, `br`, `cr`), not at the end of a name.
function rawPrefix(text, at) {
  const before = text[at - 1] ?? '';
  if (before === 'b' || before === 'c') return !IDENT.test(text[at - 2] ?? '');
  return !IDENT.test(before);
}

/** Whether a `cfg` predicate is only true in a test build: `test`, or an `all(..)` that needs it. */
export function needsTest(predicate) {
  const p = predicate.replace(/\s+/g, '');
  if (p === 'test') return true;
  if (!p.startsWith('all(') || !p.endsWith(')')) return false;
  const args = [];
  let depth = 0;
  let from = 4;
  for (let k = 4; k < p.length - 1; k += 1) {
    if (p[k] === '(') depth += 1;
    else if (p[k] === ')') depth -= 1;
    else if (p[k] === ',' && depth === 0) {
      args.push(p.slice(from, k));
      from = k + 1;
    }
  }
  args.push(p.slice(from, -1));
  return args.some(needsTest);
}

// The index of the bracket closing the one at `open`, or -1.
function closing(code, open) {
  let depth = 0;
  for (let k = open; k < code.length; k += 1) {
    if ('([{'.includes(code[k])) depth += 1;
    else if (')]}'.includes(code[k])) {
      depth -= 1;
      if (depth === 0) return k;
    }
  }
  return -1;
}

const ITEM = /^(?:pub(?:\s*\([^)]*\))?\s+)?(?:(?:async|unsafe|default|const)\s+)*(?:fn|mod|impl|struct|enum|trait|union|static|const|type|use|extern|macro_rules)\b/;

// The last index of the item, field, statement or arm that starts at `from`, or -1.
function itemEnd(code, from) {
  let k = from;
  // Further attributes of the same item.
  for (;;) {
    while (/\s/.test(code[k] ?? '')) k += 1;
    if (code[k] !== '#') break;
    const end = closing(code, code.indexOf('[', k));
    if (end === -1) return -1;
    k = end + 1;
  }
  // A comma ends a field, variant or arm; in an item's signature it separates generics.
  const commaEnds = !ITEM.test(code.slice(k, k + 80));
  let depth = 0;
  let last = k;
  for (; k < code.length; k += 1) {
    const c = code[k];
    if ('([{'.includes(c)) depth += 1;
    else if (')]}'.includes(c)) {
      depth -= 1;
      // The enclosing block closed: this was its last field or arm.
      if (depth < 0) return last;
      if (depth === 0 && c === '}') return code[k + 1] === ',' || code[k + 1] === ';' ? k + 1 : k;
    } else if (depth === 0 && (c === ';' || (c === ',' && commaEnds))) return k;
    if (!/\s/.test(c)) last = k;
  }
  return -1;
}

const lineCount = (text) => {
  if (text === '') return 0;
  const parts = text.split('\n').length;
  return text.endsWith('\n') ? parts - 1 : parts;
};

/**
 * One Rust file: the 0-based lines that only a test build compiles (`testLines`), its doc comment
 * lines, whether the whole file is test-only, and the `mod name;` files it declares.
 */
export function analyse(text) {
  const lexed = lex(text);
  if (!lexed.ok) return lexed;
  const { code, docLines } = lexed.value;
  const lineAt = [];
  for (let k = 0, line = 0; k < code.length; k += 1) {
    lineAt.push(line);
    if (code[k] === '\n') line += 1;
  }

  const testLines = new Set();
  const testRanges = [];
  let wholeFile = false;
  for (const match of code.matchAll(/#(!?)\[\s*cfg\s*\(/g)) {
    const open = match.index + match[0].length - 1;
    const close = closing(code, open);
    const end = close === -1 ? -1 : code.indexOf(']', close);
    if (end === -1) return fail(`unterminated attribute at line ${lineAt[match.index] + 1}`);
    // Feature names are strings, blanked in `code`; only the bare word `test` matters here.
    if (!needsTest(code.slice(open + 1, close))) continue;
    if (match[1] === '!') {
      // `#![cfg(test)]` at the top of a file gates all of it.
      if (code.slice(0, match.index).replace(/#!\[[^\]]*\]/g, '').trim() === '') wholeFile = true;
      continue;
    }
    const last = itemEnd(code, end + 1);
    if (last === -1) return fail(`no end to the test item at line ${lineAt[match.index] + 1}`);
    testRanges.push([match.index, last]);
    for (let line = lineAt[match.index]; line <= lineAt[last]; line += 1) testLines.add(line);
  }

  const modules = [];
  for (const match of code.matchAll(/\bmod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;/g)) {
    // The attributes of this declaration run back to the previous item's end.
    const from = Math.max(code.lastIndexOf(';', match.index), code.lastIndexOf('}', match.index), code.lastIndexOf('{', match.index)) + 1;
    const path = /#\[\s*path\s*=\s*"([^"]+)"\s*\]/.exec(text.slice(from, match.index));
    const test = testRanges.some(([a, b]) => match.index >= a && match.index <= b);
    modules.push({ name: match[1], path: path?.[1] ?? null, test });
  }

  return ok({ lines: lineCount(text), testLines, docLines, wholeFile, modules });
}

/** Whether a path inside a crate (or the repository) is test code by where it sits. */
export function isTestPath(path) {
  const parts = path.split('/');
  const file = parts.at(-1);
  return parts.slice(0, -1).some((p) => p === 'tests' || p === 'benches') || file === 'tests.rs' || file.endsWith('_tests.rs');
}

// The tracked files a `mod` declaration in `file` can name.
function moduleFiles(file, module, tracked) {
  const dir = posix.dirname(file);
  const stem = posix.basename(file, '.rs');
  const own = ['mod', 'lib', 'main'].includes(stem) ? dir : posix.join(dir, stem);
  const candidates = module.path
    ? [posix.join(dir, module.path)]
    : [posix.join(own, `${module.name}.rs`), posix.join(own, module.name, 'mod.rs'), posix.join(dir, `${module.name}.rs`)];
  const found = candidates.find((c) => tracked.has(c));
  return found ? [found] : [];
}

/**
 * The report's figures from `files` (repository-relative paths with `/`) and `read(path)`, which
 * returns a Result of the file's text. Value: rows of `{ crate, dir, ...KINDS }`, largest first.
 */
export function measure(files, read) {
  const crates = [];
  for (const path of files.filter((f) => posix.basename(f) === 'Cargo.toml')) {
    const manifest = read(path);
    if (!manifest.ok) return manifest;
    const pkg = /^\[package\]\s*$([\s\S]*?)(?=^\[|(?![\s\S]))/m.exec(manifest.value);
    if (!pkg) continue;
    const name = /^name\s*=\s*"([^"]+)"/m.exec(pkg[1]);
    if (!name) return fail(`${path}: [package] has no name`);
    const dir = posix.dirname(path);
    crates.push({ crate: name[1], dir: dir === '.' ? '' : dir });
  }
  // Deepest first, so a nested crate (a fuzz target) takes its own files.
  crates.sort((a, b) => b.dir.length - a.dir.length);

  const tracked = new Set(files);
  const rust = new Map();
  for (const path of files.filter((f) => f.endsWith('.rs'))) {
    const text = read(path);
    if (!text.ok) return text;
    const parsed = analyse(text.value);
    if (!parsed.ok) return fail(`${path}: ${parsed.error}`);
    rust.set(path, parsed.value);
  }

  const owner = (path) => crates.find((c) => c.dir === '' || path.startsWith(`${c.dir}/`));
  const inCrate = (path) => {
    const dir = owner(path)?.dir;
    return dir ? path.slice(dir.length + 1) : path;
  };

  // Test files: by path, by `#![cfg(test)]`, or declared by a test-only `mod` (and all they declare).
  const testFiles = new Set([...rust.keys()].filter((p) => isTestPath(inCrate(p)) || rust.get(p).wholeFile));
  const queue = [...testFiles];
  const add = (path) => {
    if (testFiles.has(path)) return;
    testFiles.add(path);
    queue.push(path);
  };
  for (const [path, info] of rust) {
    for (const module of info.modules.filter((m) => m.test)) moduleFiles(path, module, tracked).forEach(add);
  }
  while (queue.length > 0) {
    const path = queue.pop();
    for (const module of rust.get(path)?.modules ?? []) moduleFiles(path, module, tracked).forEach(add);
  }

  const rows = new Map();
  const row = (path) => {
    const found = owner(path) ?? { crate: OUTSIDE, dir: null };
    const key = found.dir ?? OUTSIDE;
    if (!rows.has(key)) rows.set(key, { crate: found.crate, dir: found.dir, ...Object.fromEntries(KINDS.map((k) => [k, 0])) });
    return rows.get(key);
  };

  for (const [path, info] of rust) {
    const target = row(path);
    if (testFiles.has(path)) {
      target.tests += info.lines;
      continue;
    }
    const doc = [...info.docLines].filter((line) => !info.testLines.has(line)).length;
    target.inline += info.testLines.size;
    target.doc += doc;
    target.src += info.lines - info.testLines.size - doc;
  }
  for (const path of files.filter((f) => f.endsWith('.md'))) {
    const text = read(path);
    if (!text.ok) return text;
    row(path).markdown += lineCount(text.value);
  }

  const rustTotal = (r) => r.src + r.inline + r.tests + r.doc;
  return ok([...rows.values()].sort((a, b) => rustTotal(b) - rustTotal(a) || a.crate.localeCompare(b.crate)));
}

const n = (value) => value.toLocaleString('en-US');

/** The Markdown report for `rows`. */
export function render(rows) {
  const total = Object.fromEntries(KINDS.map((k) => [k, rows.reduce((sum, r) => sum + r[k], 0)]));
  const cells = (r) => [r.src, r.inline, r.tests, r.doc, r.src + r.inline + r.tests + r.doc, r.markdown].map(n).join(' | ');
  const nonTest = total.src + total.doc;
  const all = nonTest + total.inline + total.tests;
  return [
    '## Lines of code',
    '',
    'Physical lines of the tracked files, blank and comment lines included.',
    '',
    '| Crate | src | inline tests | tests | doc comments | all Rust | Markdown |',
    '| --- | ---: | ---: | ---: | ---: | ---: | ---: |',
    ...rows.map((r) => `| ${r.crate} | ${cells(r)} |`),
    `| **Total** | ${cells(total)} |`,
    '',
    '### What each figure includes',
    '',
    '| Figure | Lines | Includes | Leaves out |',
    '| --- | ---: | --- | --- |',
    `| src | ${n(total.src)} | non-test Rust: code, blank lines, ordinary comments | doc comments, inline tests, test files |`,
    `| non-test source (src + doc comments) | ${n(nonTest)} | every line of a non-test file outside its test-only items | inline tests, test files |`,
    `| src + inline tests + doc comments | ${n(nonTest + total.inline)} | every line of a non-test file | test files |`,
    `| all Rust | ${n(all)} | every tracked \`.rs\` line | nothing |`,
    '',
    '- **inline tests**: items behind `#[cfg(test)]` (or `all(test, ..)`) inside non-test files. Code also',
    '  built for a feature (`any(test, feature = ..)`) counts as src.',
    '- **tests**: files under `tests/` or `benches/`, `tests.rs`, `*_tests.rs`, and modules declared only for tests.',
    '- **doc comments**: `///`, `//!` and `/** */` lines outside tests. **Markdown** is not part of any Rust figure.',
    '',
    '### 210k and 296k',
    '',
    '- **296k** was non-test source (src + doc comments) on `experimental` at `39b4aaa7` (2026-12-20). The same',
    '  commit held about 538k lines of Rust in all, so about 45% of its Rust was test code.',
    '- **210k** was quoted without a recorded commit or method, and no figure of that commit reproduces it.',
    '  It is not the same measure as 296k. `main` at `502357da` holds about 198k lines of Rust in all (tests',
    '  included), so a count of an older tree is the likeliest source; that is an inference.',
    '',
  ].join('\n');
}

/** Measure the repository at `root` and return the report as a Result. */
export function report(root) {
  let files;
  try {
    files = execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 })
      .split('\0')
      .filter(Boolean);
  } catch (error) {
    return fail(`git ls-files failed: ${error.message}`);
  }
  const rows = measure(files, (path) => {
    try {
      return ok(readFileSync(join(root, path), 'utf8'));
    } catch (error) {
      return fail(`cannot read ${path}: ${error.message}`);
    }
  });
  if (!rows.ok) return rows;
  if (rows.value.length === 0) return fail('no Rust or Markdown file is tracked');
  return ok(render(rows.value));
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const result = report(process.argv[2] ?? '.');
  if (!result.ok) {
    console.error(`::error::${basename(process.argv[1])}: ${result.error}`);
    process.exit(1);
  }
  console.log(result.value);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${result.value}\n`);
}
