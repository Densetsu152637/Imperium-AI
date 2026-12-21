//! Characterisation of the command-line reader: for every line of `golden/corpus.txt`, a digest
//! of what [`analyse`] reads in each dialect is compared with `golden/reader.txt`, so a
//! restructuring of the reader cannot change a decision unnoticed. Regenerate the digests on
//! purpose with `UPDATE_GOLDEN=1 cargo test -p imperium-policy --test reader_golden`.

use imperium_policy::rules::{Dialect, analyse};

const CORPUS: &str = include_str!("golden/corpus.txt");
const GOLDEN: &str = include_str!("golden/reader.txt");

/// FNV-1a over the bytes: stable across runs and platforms, unlike `DefaultHasher`.
fn digest(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The corpus line as the reader gets it: `\u{23ce}` stands for a newline, `\u{240d}` for a
/// carriage return.
fn line_of(entry: &str) -> String {
    entry.replace('\u{23ce}', "\n").replace('\u{240d}', "\r")
}

fn digests() -> Vec<String> {
    CORPUS
        .lines()
        .map(|entry| {
            let line = line_of(entry);
            let posix = digest(&format!("{:?}", analyse(&line, Dialect::Posix)));
            let cmd = digest(&format!("{:?}", analyse(&line, Dialect::Cmd)));
            format!("{posix:016x} {cmd:016x}")
        })
        .collect()
}

#[test]
fn the_reader_reads_every_corpus_line_as_it_did() {
    let now = digests();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/reader.txt");
        std::fs::write(path, now.join("\n") + "\n").expect("write the golden digests");
        return;
    }
    let before: Vec<&str> = GOLDEN.lines().collect();
    assert_eq!(
        before.len(),
        now.len(),
        "the corpus and the digests differ in length"
    );
    let changed: Vec<String> = CORPUS
        .lines()
        .zip(before.iter().zip(&now))
        .filter(|(_, (was, is))| **was != is.as_str())
        .map(|(entry, _)| entry.to_string())
        .collect();
    assert!(
        changed.is_empty(),
        "the reader reads these lines differently: {changed:#?}"
    );
}
