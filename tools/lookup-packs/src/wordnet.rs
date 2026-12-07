//! The `wordnet` pack: one entry per lemma and part of speech, built from the `dict` folder of
//! the WordNet 3.1 database (`index.*`, `data.*` and the `*.exc` exception lists).
//!
//! An entry's body numbers the senses in WordNet's own order (most frequent first) and gives, per
//! sense, the definition, the other words of the synset, the first broader terms and the
//! examples. The irregular forms of the exception lists, plus the regular endings of nouns and
//! verbs, are aliases, so `ran` finds `run` and `banked` finds `bank`.

use std::collections::{BTreeMap, BTreeSet};

use imperium_lookup::NewEntry;

use crate::artifact::{Members, member_text};
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Pos {
    Noun,
    Verb,
    Adj,
    Adv,
}

impl Pos {
    /// Entries of one lemma are ordered like this.
    const ALL: [Pos; 4] = [Pos::Noun, Pos::Verb, Pos::Adj, Pos::Adv];

    fn suffix(self) -> &'static str {
        match self {
            Pos::Noun => "noun",
            Pos::Verb => "verb",
            Pos::Adj => "adj",
            Pos::Adv => "adv",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Pos::Noun => "noun",
            Pos::Verb => "verb",
            Pos::Adj => "adjective",
            Pos::Adv => "adverb",
        }
    }

    /// The part of speech a pointer names; adjective satellites live in the adjective file.
    fn from_pointer(c: char) -> Option<Pos> {
        match c {
            'n' => Some(Pos::Noun),
            'v' => Some(Pos::Verb),
            'a' | 's' => Some(Pos::Adj),
            'r' => Some(Pos::Adv),
            _ => None,
        }
    }
}

/// True for the members this builder reads.
pub fn wants(member: &str) -> bool {
    let file = member.rsplit('/').next().unwrap_or(member);
    let Some((stem, ext)) = file.split_once('.') else {
        return false;
    };
    matches!(
        (stem, ext),
        ("data" | "index", "noun" | "verb" | "adj" | "adv")
            | ("noun" | "verb" | "adj" | "adv", "exc")
    )
}

/// The licence notice in the header of a data or index file: its leading lines start with a
/// space and a line number, which are dropped.
fn header_notice(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        if !line.starts_with(' ') {
            break;
        }
        // Only a leading run of digits followed by a space (or ending the line) is a line number.
        let text = line.trim_start();
        let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
        let body = if rest.len() == text.len() {
            text
        } else if let Some(after) = rest.strip_prefix(' ') {
            after
        } else if rest.is_empty() {
            rest
        } else {
            text
        };
        lines.push(body.trim_end().to_owned());
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

/// The licence text of the pack: the copyright notice and disclaimer that WordNet ships in the
/// header of every data and index file. It is read from the archive; an archive whose headers
/// lack it stops the build.
pub fn licence(members: &Members) -> Result<String> {
    let mut notice: Option<(String, String)> = None;
    for pos in Pos::ALL {
        for kind in ["data", "index"] {
            let name = format!("{kind}.{}", pos.suffix());
            let found = header_notice(member_text(members, &name)?);
            crate::artifact::require_marks(
                &found,
                &format!("the header of {name}"),
                &[
                    "Princeton University",
                    "Copyright",
                    "Permission to use, copy, modify",
                    "AS IS",
                ],
            )?;
            match &notice {
                None => notice = Some((name, found)),
                Some((first, text)) if *text != found => {
                    return Err(Error::new(format!(
                        "the licence headers of {first} and {name} differ; the pack is not \
                         built from an archive whose notices disagree"
                    )));
                }
                Some(_) => {}
            }
        }
    }
    let (_, notice) = notice.ok_or_else(|| Error::new("the archive has no WordNet data files"))?;
    Ok(format!("{notice}\n"))
}

struct Synset {
    words: Vec<String>,
    /// `(part of speech, offset)` of each hypernym pointer.
    hypernyms: Vec<(Pos, u64)>,
    gloss: String,
}

type Table = BTreeMap<u64, Synset>;

/// A synset word without its adjective marker (`(a)`, `(p)`, `(ip)`) and with spaces.
fn clean_word(raw: &str) -> String {
    let base = match raw.find('(') {
        Some(i) if raw.ends_with(')') => &raw[..i],
        _ => raw,
    };
    base.replace('_', " ")
}

fn parse_data(text: &str, label: &str) -> Result<Table> {
    let mut table = Table::new();
    for (n, line) in text.lines().enumerate() {
        // The licence header lines start with spaces (see `licence`).
        if line.starts_with(' ') || line.trim().is_empty() {
            continue;
        }
        let bad = |what: &str| Error::new(format!("{label} line {}: bad {what}", n + 1));
        let (head, gloss) = line.split_once('|').ok_or_else(|| bad("gloss"))?;
        let mut fields = head.split_whitespace();
        let offset: u64 = fields
            .next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| bad("offset"))?;
        // lex_filenum and ss_type
        let _ = fields.nth(1);
        let word_count = fields
            .next()
            .and_then(|t| usize::from_str_radix(t, 16).ok())
            .ok_or_else(|| bad("word count"))?;
        let mut words = Vec::with_capacity(word_count);
        for _ in 0..word_count {
            let word = fields.next().ok_or_else(|| bad("word"))?;
            fields.next().ok_or_else(|| bad("lex id"))?;
            words.push(clean_word(word));
        }
        let pointer_count: usize = fields
            .next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| bad("pointer count"))?;
        let mut hypernyms = Vec::new();
        for _ in 0..pointer_count {
            let symbol = fields.next().ok_or_else(|| bad("pointer"))?;
            let target: u64 = fields
                .next()
                .and_then(|t| t.parse().ok())
                .ok_or_else(|| bad("pointer offset"))?;
            let pos = fields
                .next()
                .and_then(|t| t.chars().next())
                .and_then(Pos::from_pointer)
                .ok_or_else(|| bad("pointer part of speech"))?;
            fields.next().ok_or_else(|| bad("pointer source"))?;
            if symbol == "@" || symbol == "@i" {
                hypernyms.push((pos, target));
            }
        }
        table.insert(
            offset,
            Synset {
                words,
                hypernyms,
                gloss: gloss.trim().to_owned(),
            },
        );
    }
    Ok(table)
}

/// `(lemma, synset offsets in sense order)` of an `index.*` file.
fn parse_index(text: &str, label: &str) -> Result<Vec<(String, Vec<u64>)>> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        if line.starts_with(' ') || line.trim().is_empty() {
            continue;
        }
        let bad = |what: &str| Error::new(format!("{label} line {}: bad {what}", n + 1));
        let mut fields = line.split_whitespace();
        let lemma = fields.next().ok_or_else(|| bad("lemma"))?;
        // the part of speech
        fields.next().ok_or_else(|| bad("part of speech"))?;
        let synset_count: usize = fields
            .next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| bad("synset count"))?;
        let pointer_count: usize = fields
            .next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| bad("pointer count"))?;
        for _ in 0..pointer_count {
            fields.next().ok_or_else(|| bad("pointer symbol"))?;
        }
        // sense_cnt and tagsense_cnt
        for _ in 0..2 {
            fields.next().ok_or_else(|| bad("sense count"))?;
        }
        let mut offsets = Vec::with_capacity(synset_count);
        for _ in 0..synset_count {
            let offset: u64 = fields
                .next()
                .and_then(|t| t.parse().ok())
                .ok_or_else(|| bad("synset offset"))?;
            offsets.push(offset);
        }
        out.push((lemma.to_owned(), offsets));
    }
    Ok(out)
}

/// `(inflected form, base form)` pairs of an `*.exc` file.
fn parse_exceptions(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(inflected) = fields.next() else {
            continue;
        };
        for base in fields {
            out.push((inflected.replace('_', " "), base.to_owned()));
        }
    }
    out
}

/// The definition, and the quoted examples that follow it.
fn split_gloss(gloss: &str) -> (String, Vec<String>) {
    match gloss.find("; \"") {
        Some(i) => {
            let examples = gloss[i + 2..]
                .split("\"; \"")
                .map(|e| format!("\"{}\"", e.trim_matches('"')))
                .collect();
            (gloss[..i].trim().to_owned(), examples)
        }
        None => (gloss.trim().to_owned(), Vec::new()),
    }
}

fn sense_text(
    number: usize,
    lemma: &str,
    synset: &Synset,
    tables: &BTreeMap<Pos, Table>,
) -> String {
    let (definition, examples) = split_gloss(&synset.gloss);
    let mut text = format!("{number}. {definition}");
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    let synonyms: Vec<&str> = synset
        .words
        .iter()
        .map(String::as_str)
        .filter(|w| !w.eq_ignore_ascii_case(lemma))
        .collect();
    if !synonyms.is_empty() {
        text.push_str(&format!(" Synonyms: {}.", synonyms.join(", ")));
    }
    let mut broader: Vec<&str> = Vec::new();
    for (pos, offset) in synset.hypernyms.iter().take(2) {
        let target = tables.get(pos).and_then(|t| t.get(offset));
        if let Some(word) = target.and_then(|s| s.words.first()) {
            broader.push(word.as_str());
        }
    }
    if !broader.is_empty() {
        text.push_str(&format!(" Type of: {}.", broader.join(", ")));
    }
    if !examples.is_empty() {
        text.push_str(&format!(" Examples: {}.", examples.join("; ")));
    }
    text
}

/// Regular endings of a plain lower-case noun or verb. WordNet's exception lists hold the
/// irregular forms; the regular ones are not listed anywhere, so they are generated here.
fn regular_forms(word: &str, pos: Pos) -> Vec<String> {
    if word.len() < 2 || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return Vec::new();
    }
    let vowel = |b: u8| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u');
    let bytes = word.as_bytes();
    let last = bytes[bytes.len() - 1];
    let before = bytes[bytes.len() - 2];
    let stem = &word[..word.len() - 1];
    let consonant_y = last == b'y' && !vowel(before);
    let third =
        if matches!(last, b's' | b'x' | b'z') || word.ends_with("ch") || word.ends_with("sh") {
            format!("{word}es")
        } else if consonant_y {
            format!("{stem}ies")
        } else {
            format!("{word}s")
        };
    match pos {
        Pos::Noun => vec![third],
        Pos::Verb => {
            let past = if last == b'e' {
                format!("{word}d")
            } else if consonant_y {
                format!("{stem}ied")
            } else {
                format!("{word}ed")
            };
            let progressive = if last == b'e' && !word.ends_with("ee") {
                format!("{stem}ing")
            } else {
                format!("{word}ing")
            };
            vec![third, past, progressive]
        }
        Pos::Adj | Pos::Adv => Vec::new(),
    }
}

/// Builds every entry from the WordNet `dict` members.
pub fn entries(members: &Members) -> Result<Vec<NewEntry>> {
    let mut lemmas: BTreeMap<String, Vec<(Pos, Vec<u64>)>> = BTreeMap::new();
    let mut tables: BTreeMap<Pos, Table> = BTreeMap::new();
    let mut irregular: BTreeMap<(Pos, String), BTreeSet<String>> = BTreeMap::new();
    for pos in Pos::ALL {
        let suffix = pos.suffix();
        let data = format!("data.{suffix}");
        let index = format!("index.{suffix}");
        let exceptions = format!("{suffix}.exc");
        tables.insert(pos, parse_data(member_text(members, &data)?, &data)?);
        for (lemma, offsets) in parse_index(member_text(members, &index)?, &index)? {
            lemmas.entry(lemma).or_default().push((pos, offsets));
        }
        for (inflected, base) in parse_exceptions(member_text(members, &exceptions)?) {
            irregular.entry((pos, base)).or_default().insert(inflected);
        }
    }

    let mut out = Vec::new();
    for (lemma, groups) in &lemmas {
        let display = lemma.replace('_', " ");
        for (ordinal, (pos, offsets)) in groups.iter().enumerate() {
            let table = tables
                .get(pos)
                .ok_or_else(|| Error::new("a part of speech has no data table"))?;
            let mut senses = Vec::with_capacity(offsets.len());
            for (i, offset) in offsets.iter().enumerate() {
                let synset = table.get(offset).ok_or_else(|| {
                    Error::new(format!(
                        "{lemma}: no {} synset at offset {offset}",
                        pos.label()
                    ))
                })?;
                senses.push(sense_text(i + 1, &display, synset, &tables));
            }
            let mut aliases: BTreeSet<String> = BTreeSet::new();
            if let Some(forms) = irregular.get(&(*pos, lemma.clone())) {
                aliases.extend(forms.iter().cloned());
            }
            aliases.extend(regular_forms(&display, *pos));
            aliases.remove(&display);
            out.push(NewEntry {
                headword: display.clone(),
                aliases: aliases.into_iter().collect(),
                kind: "word".to_owned(),
                pos: pos.label().to_owned(),
                body: senses.join("\n"),
                url: None,
                ordinal: i64::try_from(ordinal).unwrap_or(i64::MAX),
            });
        }
    }
    Ok(out)
}
