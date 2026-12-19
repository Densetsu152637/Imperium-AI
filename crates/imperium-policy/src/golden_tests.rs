//! Characterisation of the git rules' scan: for every line of `tests/golden/corpus.txt`, the
//! [`GitUse`](crate::git_rules::GitUse) the scan finds is compared with `tests/golden/git_scan.txt`,
//! so a restructuring of the scan cannot change a decision unnoticed. Regenerate on purpose with
//! `UPDATE_GOLDEN=1 cargo test -p imperium-policy golden_tests`.

use crate::git_rules::scan;

const CORPUS: &str = include_str!("../tests/golden/corpus.txt");
const GOLDEN: &str = include_str!("../tests/golden/git_scan.txt");

/// The corpus line as the scan gets it: `\u{23ce}` stands for a newline, `\u{240d}` for a
/// carriage return.
fn line_of(entry: &str) -> String {
    entry.replace('\u{23ce}', "\n").replace('\u{240d}', "\r")
}

/// `push`, `may_push` and `bypasses_hooks` as three 0/1 digits.
fn flags(entry: &str) -> String {
    let found = scan(&line_of(entry));
    format!(
        "{}{}{}",
        u8::from(found.push),
        u8::from(found.may_push),
        u8::from(found.bypasses_hooks)
    )
}

#[test]
fn the_scan_finds_in_every_corpus_line_what_it_did() {
    let now: Vec<String> = CORPUS.lines().map(flags).collect();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/git_scan.txt");
        std::fs::write(path, now.join("\n") + "\n").expect("write the golden flags");
        return;
    }
    let before: Vec<&str> = GOLDEN.lines().collect();
    assert_eq!(
        before.len(),
        now.len(),
        "the corpus and the flags differ in length"
    );
    let changed: Vec<String> = CORPUS
        .lines()
        .zip(before.iter().zip(&now))
        .filter(|(_, (was, is))| **was != is.as_str())
        .map(|(entry, _)| entry.to_string())
        .collect();
    assert!(
        changed.is_empty(),
        "the scan finds these lines differently: {changed:#?}"
    );
}
