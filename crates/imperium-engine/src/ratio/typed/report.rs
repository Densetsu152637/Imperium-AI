//! `eval.run_tests`: a test run's output read into a report (Ratio chapter 06).
//!
//! Reading never fails: output of no known runner gives no cases and the exit code's verdict. The
//! output is the tests' own, so a report says what they printed, and a passing report still needs
//! the exit code to agree.

use serde_json::{Value as Json, json};

/// The most cases a report lists; its counts cover every one.
const MAX_CASES: usize = 2_000;

/// The most characters of a failure's message.
const MAX_MESSAGE_CHARS: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Pass,
    Fail,
    Skip,
}

impl Status {
    /// Its name in Ratio's `TestStatus`.
    pub(super) const fn name(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Skip => "skip",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Case {
    pub(super) name: String,
    pub(super) status: Status,
    pub(super) message: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    pub(super) passed: usize,
    pub(super) failed: usize,
    pub(super) skipped: usize,
    pub(super) cases: Vec<Case>,
}

impl Report {
    fn of(cases: Vec<Case>) -> Report {
        let count = |status| cases.iter().filter(|case| case.status == status).count();
        Report {
            passed: count(Status::Pass),
            failed: count(Status::Fail),
            skipped: count(Status::Skip),
            cases,
        }
    }

    /// The report with the runner's own totals where it gave some: a quiet run lists no case.
    fn with_totals(mut self, totals: Option<(usize, usize, usize)>) -> Report {
        if let Some((passed, failed, skipped)) = totals {
            self.passed = self.passed.max(passed);
            self.failed = self.failed.max(failed);
            self.skipped = self.skipped.max(skipped);
        }
        self
    }

    /// The record's fields but its `cases`, whose status is an enum value.
    pub(super) fn counts(&self, exit_code: i64, raw: &str) -> Json {
        json!({
            "passed": self.passed,
            "failed": self.failed,
            "skipped": self.skipped,
            "ok": exit_code == 0 && self.failed == 0,
            "exit_code": exit_code,
            "raw": raw,
        })
    }
}

fn case(name: &str, status: Status) -> Case {
    Case {
        name: name.trim().to_owned(),
        status,
        message: None,
    }
}

/// `output` read as `format` (a `TestFormat` by name; `auto` looks for the runner's marks).
pub(super) fn read(format: &str, output: &str) -> Report {
    let plain = without_colours(output);
    let format = if format == "auto" {
        detect(&plain)
    } else {
        format
    };
    let mut report = match format {
        "cargo" => cargo(&plain),
        "pytest" => pytest(&plain),
        "jest" | "vitest" => jest(&plain),
        "go" => go(&plain),
        "tap" => tap(&plain),
        "junit" => junit(&plain),
        _ => Report::default(),
    };
    report.cases.truncate(MAX_CASES);
    report
}

fn detect(output: &str) -> &'static str {
    let line = |found: fn(&str) -> bool| output.lines().any(|line| found(line.trim_start()));
    if output.contains("<testsuite") {
        "junit"
    } else if line(|l| l.starts_with("test result: ")) {
        "cargo"
    } else if line(|l| l.starts_with("--- PASS: ") || l.starts_with("--- FAIL: ")) {
        "go"
    } else if line(|l| l.starts_with("TAP version ") || l.starts_with("1..")) {
        "tap"
    } else if line(|l| l.starts_with("Tests: ") || l.starts_with("Tests  ")) {
        "jest"
    } else if output.lines().any(|l| pytest_totals(l).is_some()) {
        "pytest"
    } else {
        ""
    }
}

/// `text` without terminal colour sequences (`ESC [ ... m`).
fn without_colours(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.next() == Some('[') {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

/// The numbers before the words `passed`, `failed` and `skipped` (or another word for one of
/// them) in a line such as `1 failed, 2 passed in 0.1s`; `None` when it has none.
fn counts_in(line: &str) -> Option<(usize, usize, usize)> {
    let words: Vec<&str> = line
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '|'))
        .filter(|word| !word.is_empty())
        .collect();
    let (mut counts, mut found) = ((0, 0, 0), false);
    for pair in words.windows(2) {
        let Ok(number) = pair[0].parse::<usize>() else {
            continue;
        };
        match pair[1] {
            "passed" | "xpassed" => counts.0 += number,
            "failed" | "error" | "errors" => counts.1 += number,
            "skipped" | "ignored" | "todo" | "xfailed" => counts.2 += number,
            _ => continue,
        }
        found = true;
    }
    found.then_some(counts)
}

fn cargo(output: &str) -> Report {
    let mut cases = Vec::new();
    let mut totals: Option<(usize, usize, usize)> = None;
    for line in output.lines() {
        if let Some(line) = line.strip_prefix("test result: ") {
            if let Some((passed, failed, skipped)) = counts_in(line) {
                let sum = totals.get_or_insert((0, 0, 0));
                *sum = (sum.0 + passed, sum.1 + failed, sum.2 + skipped);
            }
        } else if let Some((name, end)) = line
            .strip_prefix("test ")
            .and_then(|line| line.rsplit_once(" ... "))
        {
            let status = match end.split([' ', ',']).next() {
                Some("ok") => Status::Pass,
                Some("FAILED") => Status::Fail,
                Some("ignored") => Status::Skip,
                _ => continue,
            };
            cases.push(case(name, status));
        }
    }
    Report::of(cases).with_totals(totals)
}

/// The totals of pytest's last line (`==== 1 failed, 2 passed in 0.12s ====`, `2 passed in 1s`).
fn pytest_totals(line: &str) -> Option<(usize, usize, usize)> {
    let line = line.trim_matches(|c: char| c == '=' || c.is_whitespace());
    let (counts, time) = line.rsplit_once(" in ")?;
    if !time.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    counts_in(counts)
}

fn pytest(output: &str) -> Report {
    let mut cases: Vec<Case> = Vec::new();
    let mut messages = Vec::new();
    let status = |word: &str| match word {
        "PASSED" | "XPASS" => Some(Status::Pass),
        "FAILED" | "ERROR" => Some(Status::Fail),
        "SKIPPED" | "XFAIL" => Some(Status::Skip),
        _ => None,
    };
    for line in output.lines() {
        // Verbose: `tests/a.py::test_x PASSED [ 50%]`. The summary: `FAILED tests/a.py::t - why`.
        let mut words = line.split(' ');
        let (first, second) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        if first.contains("::")
            && let Some(status) = line.split(' ').skip(1).find_map(status)
        {
            cases.push(case(first, status));
        } else if second.contains("::")
            && let Some(status) = status(first)
        {
            let message = line.split_once(" - ").map(|(_, message)| message);
            messages.push((second.to_owned(), status, message.map(clipped)));
        }
    }
    for (name, status, message) in messages {
        match cases.iter_mut().find(|case| case.name == name) {
            Some(case) => case.message = message,
            None => cases.push(Case {
                name,
                status,
                message,
            }),
        }
    }
    let totals = output.lines().rev().find_map(pytest_totals);
    Report::of(cases).with_totals(totals)
}

/// Jest's and Vitest's list marks, and their `Tests:` line.
fn jest(output: &str) -> Report {
    let mut cases = Vec::new();
    let mut totals = None;
    for line in output.lines() {
        let line = line.trim();
        if let Some(line) = line
            .strip_prefix("Tests:")
            .or_else(|| line.strip_prefix("Tests  "))
        {
            totals = counts_in(line).or(totals);
            continue;
        }
        let mut chars = line.chars();
        let status = match chars.next() {
            Some('✓' | '√') => Status::Pass,
            Some('✕' | '×' | '✗') => Status::Fail,
            Some('○' | '↓') => Status::Skip,
            _ => continue,
        };
        cases.push(case(untimed(chars.as_str().trim()), status));
    }
    Report::of(cases).with_totals(totals)
}

/// `name (5 ms)` or `name 5ms` without its time.
fn untimed(name: &str) -> &str {
    let time = |text: &str| {
        text.trim_end_matches("ms")
            .trim_end_matches('s')
            .trim()
            .parse::<f64>()
            .is_ok()
    };
    if let Some((bare, end)) = name.rsplit_once(" (")
        && let Some(end) = end.strip_suffix(')')
        && end.ends_with('s')
        && time(end)
    {
        return bare;
    }
    match name.rsplit_once(' ') {
        Some((bare, end)) if end.ends_with("ms") && time(end) => bare,
        _ => name,
    }
}

/// `--- PASS: TestX (0.00s)`; a package that lists none says `ok` or `FAIL`, which the exit code
/// says too.
fn go(output: &str) -> Report {
    let cases = output
        .lines()
        .filter_map(|line| {
            let (status, name) = line.trim_start().strip_prefix("--- ")?.split_once(": ")?;
            let status = match status {
                "PASS" => Status::Pass,
                "FAIL" => Status::Fail,
                "SKIP" => Status::Skip,
                _ => return None,
            };
            Some(case(untimed(name), status))
        })
        .collect();
    Report::of(cases)
}

fn tap(output: &str) -> Report {
    let cases = output
        .lines()
        .filter_map(|line| {
            let (rest, passed) = match line.strip_prefix("not ok") {
                Some(rest) => (rest, false),
                None => (line.strip_prefix("ok")?, true),
            };
            if !(rest.is_empty() || rest.starts_with(' ')) {
                return None;
            }
            let rest = rest
                .trim_start()
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .trim_start();
            let (name, directive) = rest.split_once(" # ").unwrap_or((rest, ""));
            let directive = directive.to_ascii_uppercase();
            let skipped = directive.starts_with("SKIP") || directive.starts_with("TODO");
            let status = match (skipped, passed) {
                (true, _) => Status::Skip,
                (false, true) => Status::Pass,
                (false, false) => Status::Fail,
            };
            Some(case(name.strip_prefix("- ").unwrap_or(name), status))
        })
        .collect();
    Report::of(cases)
}

/// JUnit's `<testcase>` elements, read by their tags alone: this is a report's text, and nothing
/// of it (an entity, a reference to a file) is followed.
fn junit(output: &str) -> Report {
    let mut cases = Vec::new();
    let mut rest = output;
    while let Some(at) = rest.find("<testcase") {
        rest = &rest[at + "<testcase".len()..];
        let Some(end) = tag_end(rest) else {
            break;
        };
        let (tag, after) = (&rest[..end], &rest[end + 1..]);
        let body = if tag.ends_with('/') {
            ""
        } else {
            let close = after.find("</testcase>").unwrap_or(after.len());
            &after[..close]
        };
        rest = &after[body.len()..];
        let name = attribute(tag, "name").unwrap_or_default();
        let name = match attribute(tag, "classname").filter(|class| !class.is_empty()) {
            Some(class) => format!("{class}.{name}"),
            None => name,
        };
        let failure = ["<failure", "<error"]
            .iter()
            .find_map(|tag| body.split_once(tag))
            .map(|(_, failure)| failure);
        let status = match failure {
            Some(_) => Status::Fail,
            None if body.contains("<skipped") => Status::Skip,
            None => Status::Pass,
        };
        let message = failure.and_then(|failure| {
            let end = tag_end(failure)?;
            attribute(&failure[..end], "message")
        });
        cases.push(Case {
            name,
            status,
            message: message.as_deref().map(clipped),
        });
    }
    Report::of(cases)
}

/// Where a tag ends: its first `>` outside a quoted attribute.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    text.char_indices().find_map(|(at, c)| {
        match (quote, c) {
            (None, '>') => return Some(at),
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), c) if open == c => quote = None,
            _ => {}
        }
        None
    })
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let mut from = 0;
    while let Some(at) = tag[from..].find(name) {
        let start = from + at;
        from = start + name.len();
        if !tag[..start].ends_with(char::is_whitespace) {
            continue;
        }
        let Some(value) = tag[from..].trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, _) = value[1..].split_once(quote)?;
        return Some(
            value
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&#10;", "\n")
                .replace("&amp;", "&"),
        );
    }
    None
}

fn clipped(message: &str) -> String {
    message.trim().chars().take(MAX_MESSAGE_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(report: &Report) -> (usize, usize, usize) {
        (report.passed, report.failed, report.skipped)
    }

    fn named(report: &Report, name: &str) -> Status {
        report
            .cases
            .iter()
            .find(|case| case.name == name)
            .unwrap_or_else(|| panic!("no case {name}: {report:?}"))
            .status
    }

    #[test]
    fn cargo_runs_add_up_over_their_binaries() {
        let output = "running 3 tests\ntest a::one ... ok\ntest a::two ... FAILED\n\
                      test a::three ... ignored, slow\n\n\
                      test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured\n\
                      running 1 test\ntest b ... ok\n\
                      test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured\n";
        let report = read("auto", output);
        assert_eq!(counts(&report), (2, 1, 1));
        assert_eq!(named(&report, "a::two"), Status::Fail);
        // Quiet: no case is listed, and the totals are the runner's.
        let quiet = read("cargo", "test result: ok. 7 passed; 0 failed; 2 ignored\n");
        assert_eq!((counts(&quiet), quiet.cases.len()), ((7, 0, 2), 0));
    }

    #[test]
    fn pytest_cases_carry_their_failures() {
        let output = "tests/a.py::test_x PASSED [ 50%]\ntests/a.py::test_y FAILED [100%]\n\
                      FAILED tests/a.py::test_y - assert 1 == 2\n\
                      ===== 1 failed, 1 passed in 0.12s =====\n";
        let report = read("auto", output);
        assert_eq!(counts(&report), (1, 1, 0));
        let failed = report.cases.iter().find(|c| c.status == Status::Fail);
        assert_eq!(
            failed.and_then(|c| c.message.as_deref()),
            Some("assert 1 == 2")
        );
        assert_eq!(counts(&read("auto", "3 passed in 0.02s")), (3, 0, 0));
    }

    #[test]
    fn javascript_runners_share_a_reader() {
        let jest = "  \u{1b}[32m✓\u{1b}[39m adds (2 ms)\n  ✕ divides (1 ms)\n  ○ skipped later\n\
                    Tests:       1 failed, 1 skipped, 1 passed, 3 total\n";
        let report = read("auto", jest);
        assert_eq!(counts(&report), (1, 1, 1));
        assert_eq!(named(&report, "adds"), Status::Pass);
        let vitest = " ✓ src/a.test.ts > adds 3ms\n × src/a.test.ts > divides 1ms\n\
                      \x20     Tests  1 failed | 1 passed (2)\n";
        let report = read("vitest", vitest);
        assert_eq!(counts(&report), (1, 1, 0));
        assert_eq!(named(&report, "src/a.test.ts > divides"), Status::Fail);
    }

    #[test]
    fn go_and_tap_lines_are_cases() {
        let go = "=== RUN   TestA\n--- PASS: TestA (0.00s)\n    --- FAIL: TestB/x (0.01s)\nFAIL\n";
        let report = read("auto", go);
        assert_eq!(counts(&report), (1, 1, 0));
        assert_eq!(named(&report, "TestB/x"), Status::Fail);
        let tap = "TAP version 13\n1..3\nok 1 - adds\nnot ok 2 - divides\nok 3 - later # SKIP no\n\
                   okay, done\n";
        assert_eq!(counts(&read("auto", tap)), (1, 1, 1));
    }

    #[test]
    fn junit_is_read_by_its_tags() {
        let xml = r#"<?xml version="1.0"?><testsuites><testsuite name="s" tests="3">
            <testcase classname="A" name="x &gt; y" time="0.1"/>
            <testcase classname="A" name="fails"><failure message="1 &lt; 2 > 0">trace</failure></testcase>
            <testcase name="later"><skipped/></testcase></testsuite></testsuites>"#;
        let report = read("auto", xml);
        assert_eq!(counts(&report), (1, 1, 1));
        assert_eq!(named(&report, "A.x > y"), Status::Pass);
        assert_eq!(report.cases[1].message.as_deref(), Some("1 < 2 > 0"));
    }

    #[test]
    fn unknown_output_has_the_exit_codes_verdict() {
        let report = read("auto", "all good, 3 passed around");
        assert_eq!(report, Report::default());
        assert_eq!(report.counts(0, "x")["ok"], true);
        assert_eq!(report.counts(2, "x")["ok"], false);
        // A failure the runner lists outweighs an exit code that hides it.
        let hidden = read("cargo", "test a ... FAILED\n");
        assert_eq!(hidden.counts(0, "x")["ok"], false);
    }
}
