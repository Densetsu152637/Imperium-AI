// node --test scripts/ci/loc-report.test.mjs

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { analyse, isTestPath, lex, measure, needsTest, render } from './loc-report.mjs';

const lines = (...all) => `${all.join('\n')}\n`;
const sorted = (set) => [...set].sort((a, b) => a - b);

function analysed(...source) {
  const result = analyse(lines(...source));
  assert.equal(result.ok, true, result.error);
  return result.value;
}

test('braces and comment marks inside strings, chars and comments are not code', () => {
  const source = lines(
    "fn f<'a>(x: &'a str) { let _ = ('{', '\\'', '}', \"} // {\", r#\"\"}\"#, br\"{\"); }",
    '// } /* {',
    '/* outer /* nested } */ { */',
  );
  const { value } = lex(source);
  assert.equal(value.code.length, source.length);
  assert.equal(value.code.split('{').length, 2);
  assert.equal(value.code.split('}').length, 2);
});

test('an unterminated string or comment is an error, not a count', () => {
  assert.equal(analyse('let s = "abc\n').ok, false);
  assert.equal(analyse('/* abc\n').ok, false);
  assert.equal(analyse('let s = r#"abc"\n').ok, false);
});

test('only predicates that need a test build are test code', () => {
  assert.equal(needsTest('test'), true);
  assert.equal(needsTest('all(test, unix)'), true);
  assert.equal(needsTest('all(unix, all(test, windows))'), true);
  assert.equal(needsTest('any(test, feature = "x")'), false);
  assert.equal(needsTest('not(test)'), false);
  assert.equal(needsTest('all(not(test), unix)'), false);
});

test('a test module is inline tests and the code after it is not', () => {
  const file = analysed(
    '//! Module docs.',
    '',
    '/// Item docs.',
    'pub fn a() {}',
    '',
    '#[cfg(test)]',
    'mod tests {',
    '    /// Docs inside a test.',
    "    const BRACE: char = '}';",
    '}',
    'pub fn b() {}',
  );
  assert.equal(file.lines, 11);
  assert.deepEqual(sorted(file.testLines), [5, 6, 7, 8, 9]);
  assert.deepEqual(sorted(file.docLines), [0, 2, 7]);
});

test('a test-only field, generic function or import ends where it ends', () => {
  const file = analysed(
    'struct S {',
    '    #[cfg(test)]',
    '    probe: HashMap<u8, u8>,',
    '    #[cfg(test)]',
    '    last: u8',
    '}',
    '#[cfg(test)]',
    '#[allow(dead_code)]',
    'fn probe<A, B>(a: A, b: B) -> u8 {',
    '    0',
    '}',
    '#[cfg(test)]',
    'use a::{b, c};',
    'fn live() {}',
  );
  assert.deepEqual(sorted(file.testLines), [1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 12]);
});

test('test files are known by where they sit', () => {
  assert.equal(isTestPath('tests/a.rs'), true);
  assert.equal(isTestPath('benches/a.rs'), true);
  assert.equal(isTestPath('src/x/tests.rs'), true);
  assert.equal(isTestPath('src/voice_tests.rs'), true);
  assert.equal(isTestPath('src/testing.rs'), false);
  assert.equal(isTestPath('src/attests.rs'), false);
});

test('each crate is split by kind and nothing tracked is dropped', () => {
  const files = {
    'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\n',
    'crates/a/Cargo.toml': '[package]\nname = "a"\nversion = "1.0.0"\n',
    'crates/a/README.md': lines('# a', 'text'),
    'crates/a/src/lib.rs': lines(
      '//! Docs.',
      'mod live;',
      '#[cfg(test)]',
      'mod support;',
      '#[cfg(test)]',
      '#[path = "checks.rs"]',
      'mod more;',
    ),
    'crates/a/src/live.rs': lines('pub fn f() {}'),
    'crates/a/src/support.rs': lines('mod deeper;', 'fn s() {}'),
    'crates/a/src/support/deeper.rs': lines('fn d() {}'),
    'crates/a/src/checks.rs': lines('fn c() {}'),
    'crates/a/tests/it.rs': lines('#[test]', 'fn it() {}'),
    'docs/x.md': 'one line, no newline',
    'scripts/tool.rs': lines('fn main() {}'),
  };
  const result = measure(Object.keys(files), (path) => ({ ok: true, value: files[path] }));
  assert.equal(result.ok, true, result.error);
  assert.deepEqual(result.value, [
    // lib.rs: two test-only declarations (5 lines) are inline; support, deeper, checks and it are tests.
    { crate: 'a', dir: 'crates/a', src: 2, inline: 5, tests: 6, doc: 1, markdown: 2 },
    { crate: '(outside any crate)', dir: null, src: 1, inline: 0, tests: 0, doc: 0, markdown: 1 },
  ]);

  const text = render(result.value);
  assert.match(text, /\| a \| 2 \| 5 \| 6 \| 1 \| 14 \| 2 \|/);
  assert.match(text, /\| \*\*Total\*\* \| 3 \| 5 \| 6 \| 1 \| 15 \| 3 \|/);
  assert.match(text, /non-test source \(src \+ doc comments\) \| 4 \|/);
});

test('a file that cannot be read fails the report', () => {
  const result = measure(['a.rs'], () => ({ ok: false, error: 'cannot read a.rs' }));
  assert.deepEqual(result, { ok: false, error: 'cannot read a.rs' });
});
