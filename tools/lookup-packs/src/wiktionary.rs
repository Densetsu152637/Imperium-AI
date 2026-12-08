//! The `wiktionary-en` pack, built from the wiktextract extraction of the English Wiktionary
//! (one JSON object per line).
//!
//! Only English headwords are kept (`lang_code = "en"`: the English section of each page), so
//! translations and the sections of other languages never enter the pack. Per line the builder
//! keeps the part of speech, the senses with a few examples, a few synonyms, the inflected
//! forms (searched as aliases), a short etymology and one pronunciation. Everything else is
//! dropped; [`CHANGES`] lists what, in the words the pack's notice carries.
//!
//! The text is Wiktionary's, released under a share-alike licence; a lock entry for this pack
//! needs `share_alike = true` and `licence_cleared = true`, and [`crate::build`] refuses it
//! otherwise.
//!
//! The extraction is large, so it is read as a stream (plain or gzip-compressed JSON lines) and
//! never held whole in memory; only the trimmed entries are kept.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use imperium_lookup::NewEntry;
use serde_json::Value;

use crate::error::{Error, Result};

/// What this pack changes from the upstream text. Carried by the release notice.
pub const CHANGES: &str = "Adapted from the English Wiktionary (wiktextract extraction): only \
English headwords are kept; per entry the part of speech, up to 8 senses with up to 3 examples \
in all, up to 6 synonyms, inflected forms, a short etymology and one pronunciation are kept; \
translations, quotations, descendants, derived terms, related terms and the sections of other \
languages are dropped; text is trimmed to 4,000 characters per entry and re-indexed for search.";

/// The longest body kept per entry, in characters.
const BODY_CHARS: usize = 4_000;

/// The longest line of the extraction a builder reads, in bytes.
const MAX_LINE_BYTES: u64 = 8 * 1024 * 1024;

const MAX_SENSES: usize = 8;
const MAX_EXAMPLES: usize = 3;
const MAX_SYNONYMS: usize = 6;
const MAX_FORMS: usize = 24;
const ETYMOLOGY_CHARS: usize = 300;
const EXAMPLE_CHARS: usize = 200;

/// True for the upstream files this builder reads: the JSON lines, plain or gzip-compressed.
pub fn wants_file(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".jsonl") || name.ends_with(".jsonl.gz")
}

/// True for the upstream file that carries the pack's licence text: the extraction holds none,
/// so the lock pins the licence's own plain-text legal code (a `.txt` file) next to it.
pub fn licence_file(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".txt")
}

/// The licence text of the pack, from the one pinned licence file among its upstream artifacts
/// (`(name, bytes)`). No licence file, more than one, or one that is not the share-alike
/// licence stops the build: a licence is never written from memory.
pub fn licence(files: &[(String, Vec<u8>)]) -> Result<String> {
    let [(name, bytes)] = files else {
        return Err(Error::new(format!(
            "the wiktionary-en pack needs exactly one pinned licence .txt upstream, found {}",
            files.len()
        )));
    };
    let text =
        std::str::from_utf8(bytes).map_err(|_| Error::new(format!("{name} is not UTF-8 text")))?;
    crate::artifact::require_marks(text, name, &["Creative Commons", "Attribution-ShareAlike"])?;
    Ok(format!(
        "{}
",
        text.trim_end()
    ))
}

fn label(pos: &str) -> String {
    match pos {
        "adj" => "adjective",
        "adv" => "adverb",
        "prep" => "preposition",
        "conj" => "conjunction",
        "intj" => "interjection",
        "pron" => "pronoun",
        "num" => "numeral",
        "det" => "determiner",
        "name" => "proper noun",
        "abbrev" => "abbreviation",
        "prep_phrase" => "prepositional phrase",
        other => other,
    }
    .replace('_', " ")
}

/// At most `max` characters, cut at a word boundary with an ellipsis when it is longer.
fn clip(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max {
        return text;
    }
    let cut: String = text.chars().take(max).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}...", cut.trim_end_matches([',', ';', ':', ' ']))
}

fn strings<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn words<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.get("word").and_then(Value::as_str))
}

/// The page URL of a headword: spaces as `_`, everything outside the URL-safe set encoded.
fn page_url(word: &str) -> String {
    let mut out = String::from("https://en.wiktionary.org/wiki/");
    for byte in word.replace(' ', "_").bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'~' | b'\'') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn is_clean(text: &str) -> bool {
    !text.trim().is_empty() && !text.chars().any(char::is_control)
}

/// The body of one line: senses, synonyms, etymology, pronunciation.
fn body(object: &Value, pos: &str, word: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut examples = 0;
    let mut synonyms: BTreeSet<&str> = BTreeSet::new();
    let senses = object
        .get("senses")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for sense in senses {
        if lines.len() >= MAX_SENSES {
            break;
        }
        if strings(sense, "tags").any(|t| t == "no-gloss") {
            continue;
        }
        let Some(gloss) = strings(sense, "glosses").last().filter(|g| is_clean(g)) else {
            continue;
        };
        let tags: Vec<&str> = strings(sense, "tags")
            .filter(|t| !t.contains("form-of") && !t.contains("alt-of"))
            .take(3)
            .collect();
        let mut line = format!("{}. ", lines.len() + 1);
        if !tags.is_empty() {
            line.push_str(&format!("({}) ", tags.join(", ")));
        }
        line.push_str(&clip(gloss, 400));
        if !line.ends_with(['.', '!', '?']) {
            line.push('.');
        }
        if examples < MAX_EXAMPLES {
            let example = sense
                .get("examples")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|e| e.get("text").and_then(Value::as_str))
                .find(|t| is_clean(t));
            if let Some(example) = example {
                line.push_str(&format!(" Example: \"{}\"", clip(example, EXAMPLE_CHARS)));
                examples += 1;
            }
        }
        synonyms.extend(words(sense, "synonyms"));
        lines.push(line);
    }
    if lines.is_empty() {
        return None;
    }
    synonyms.extend(words(object, "synonyms"));
    synonyms.remove(word);
    let synonyms: Vec<&str> = synonyms
        .into_iter()
        .filter(|s| is_clean(s))
        .take(MAX_SYNONYMS)
        .collect();
    let mut text = format!("{word} ({pos}):\n{}", lines.join("\n"));
    if !synonyms.is_empty() {
        text.push_str(&format!("\nSynonyms: {}.", synonyms.join(", ")));
    }
    if let Some(etymology) = object
        .get("etymology_text")
        .and_then(Value::as_str)
        .filter(|e| is_clean(e))
    {
        text.push_str(&format!(
            "\nEtymology: {}",
            clip(etymology, ETYMOLOGY_CHARS)
        ));
    }
    let ipa = object
        .get("sounds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("ipa").and_then(Value::as_str))
        .find(|i| is_clean(i));
    if let Some(ipa) = ipa {
        text.push_str(&format!("\nPronunciation: {ipa}"));
    }
    Some(text.chars().take(BODY_CHARS).collect())
}

/// The inflected forms of a line, searched as aliases of the headword.
fn forms(object: &Value, word: &str) -> Vec<String> {
    let mut forms: BTreeSet<String> = BTreeSet::new();
    for form in words_of_forms(object) {
        if form != word
            && form != "-"
            && !form.starts_with("no-")
            && is_clean(form)
            && form.chars().count() <= 64
        {
            forms.insert(form.to_owned());
        }
    }
    forms.into_iter().take(MAX_FORMS).collect()
}

fn words_of_forms(object: &Value) -> impl Iterator<Item = &str> {
    object
        .get("forms")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| f.get("form").and_then(Value::as_str))
}

/// Turns the extraction, one JSON object per line, into entries. A line that is not a JSON
/// object stops the build with its line number; a blank line is skipped.
pub fn entries_from_reader(reader: impl Read) -> Result<Vec<NewEntry>> {
    let mut reader = BufReader::new(reader);
    let mut out = Vec::new();
    let mut ordinals: BTreeMap<String, i64> = BTreeMap::new();
    let mut buf = Vec::new();
    let mut number = 0usize;
    loop {
        buf.clear();
        let read = reader
            .by_ref()
            .take(MAX_LINE_BYTES + 1)
            .read_until(b'\n', &mut buf)?;
        if read == 0 {
            break;
        }
        number += 1;
        if u64::try_from(buf.len()).unwrap_or(u64::MAX) > MAX_LINE_BYTES {
            return Err(Error::new(format!(
                "line {number}: longer than {MAX_LINE_BYTES} bytes"
            )));
        }
        let line = std::str::from_utf8(&buf)
            .map_err(|_| Error::new(format!("line {number}: not UTF-8 text")))?
            .trim();
        if line.is_empty() {
            continue;
        }
        let object: Value = serde_json::from_str(line)
            .map_err(|e| Error::new(format!("line {number}: not a JSON object: {e}")))?;
        if !object.is_object() {
            return Err(Error::new(format!("line {number}: not a JSON object")));
        }
        if object.get("lang_code").and_then(Value::as_str) != Some("en") {
            continue;
        }
        let (Some(word), Some(pos)) = (
            object.get("word").and_then(Value::as_str),
            object.get("pos").and_then(Value::as_str),
        ) else {
            continue;
        };
        let word = word.trim();
        if !is_clean(word) || word.chars().count() > 100 {
            continue;
        }
        let pos = label(pos);
        let Some(text) = body(&object, &pos, word) else {
            continue;
        };
        let ordinal = ordinals.entry(word.to_owned()).or_insert(0);
        out.push(NewEntry {
            headword: word.to_owned(),
            aliases: forms(&object, word),
            kind: "word".to_owned(),
            pos,
            body: text,
            url: Some(page_url(word)),
            ordinal: *ordinal,
        });
        *ordinal += 1;
    }
    Ok(out)
}

/// Reads the extraction file at `path` (`.jsonl`, or `.jsonl.gz`) as a stream.
pub fn entries_from_file(path: &Path) -> Result<Vec<NewEntry>> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let file = std::fs::File::open(path)?;
    if name.ends_with(".jsonl.gz") {
        entries_from_reader(flate2::read::MultiGzDecoder::new(file))
    } else if name.ends_with(".jsonl") {
        entries_from_reader(file)
    } else {
        Err(Error::new(format!(
            "{} is neither .jsonl nor .jsonl.gz",
            path.display()
        )))
    }
}
