//! The `python-docs` pack, built from the plain-text build of the Python documentation
//! (`python-<version>-docs-text.zip`): the `library/` and `builtins/` pages.
//!
//! In that text format an API entry is a signature at the left margin (or indented three spaces
//! inside a class), a blank line, and a body indented three spaces further. Consecutive
//! signature lines (overloads) share one body. A module page opens with a title line
//! (`"os.path" -- Common pathname manipulations`), which becomes the module's own entry.
//!
//! The text is hard-wrapped at about 72 columns; a paragraph is joined back into one line, and
//! lines that are indented further (code and tables) keep their line breaks.

use std::collections::BTreeMap;

use imperium_lookup::NewEntry;

use crate::artifact::Members;
use crate::error::{Error, Result};

/// The longest documentation text kept per entry, in characters.
const DOC_CHARS: usize = 3_000;

/// The text after the title of a module page that is kept as its summary.
const INTRO_CHARS: usize = 1_500;

/// The part of a member path from its `library` or `builtins` folder on.
fn page_path(member: &str) -> Option<&str> {
    let mut start = 0;
    for part in member.split('/') {
        if matches!(part, "library" | "builtins") {
            return Some(&member[start..]);
        }
        start += part.len() + 1;
    }
    None
}

/// True for the archive's own copyright and licence pages, which are outside the API folders.
fn licence_member(member: &str) -> bool {
    let file = member.rsplit('/').next().unwrap_or(member);
    matches!(file, "copyright.txt" | "license.txt") && page_path(member).is_none()
}

/// True for the members this builder reads.
pub fn wants(member: &str) -> bool {
    (member.ends_with(".txt") && page_path(member).is_some()) || licence_member(member)
}

fn licence_page<'a>(members: &'a Members, file: &str) -> Result<&'a str> {
    let (path, bytes) = members
        .iter()
        .find(|(path, _)| licence_member(path) && path.rsplit('/').next() == Some(file))
        .ok_or_else(|| Error::new(format!("the archive has no {file}")))?;
    std::str::from_utf8(bytes).map_err(|_| Error::new(format!("{path} is not UTF-8 text")))
}

/// Whether `text` holds a four-digit year (19xx or 20xx).
fn has_year(text: &str) -> bool {
    text.as_bytes()
        .windows(4)
        .any(|w| (w.starts_with(b"19") || w.starts_with(b"20")) && w.iter().all(u8::is_ascii_digit))
}

/// The licence text of the pack: the documentation's copyright page (the PSF copyright, with its
/// years) and its licence page (the PSF licence), both from the archive. An archive without
/// them stops the build.
pub fn licence(members: &Members) -> Result<String> {
    let copyright = licence_page(members, "copyright.txt")?;
    crate::artifact::require_marks(copyright, "copyright.txt", &["Python Software Foundation"])?;
    if !has_year(copyright) {
        return Err(Error::new(
            "copyright.txt does not hold a copyright year; the pack is not built without it",
        ));
    }
    let licence = licence_page(members, "license.txt")?;
    crate::artifact::require_marks(
        licence,
        "license.txt",
        &["PYTHON SOFTWARE FOUNDATION LICENSE VERSION 2"],
    )?;
    Ok(format!(
        "{}\n\n{}\n",
        copyright.trim_end(),
        licence.trim_end()
    ))
}

/// `https://docs.python.org/3.14/` for version `3.14.10`.
fn docs_base(version: &str) -> Result<String> {
    let mut parts = version.split('.');
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor))
            if !major.is_empty()
                && !minor.is_empty()
                && major.bytes().all(|b| b.is_ascii_digit())
                && minor.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Ok(format!("https://docs.python.org/{major}.{minor}/"))
        }
        _ => Err(Error::new(format!(
            "pack version {version:?} does not start with <major>.<minor>"
        ))),
    }
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// One signature line.
struct Sig {
    /// The dotted name as written.
    name: String,
    /// `class`, `exception`, `function` (has a parameter list) or `data`.
    kind: &'static str,
    /// The line, trimmed.
    text: String,
}

fn parse_sig(line: &str) -> Option<Sig> {
    let mut rest = line.trim();
    let mut kind = "";
    while let Some((word, tail)) = rest.split_once(' ') {
        match word {
            "class" | "exception" => {
                if kind.is_empty() {
                    kind = if word == "class" {
                        "class"
                    } else {
                        "exception"
                    };
                }
            }
            "async" | "classmethod" | "staticmethod" | "abstractmethod" | "property" => {}
            _ => break,
        }
        rest = tail.trim_start();
    }
    rest = rest.strip_prefix('@').unwrap_or(rest);
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .unwrap_or(rest.len());
    let (name, tail) = rest.split_at(end);
    let first_ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_');
    if !first_ok || name.ends_with('.') || name.contains("..") {
        return None;
    }
    let has_params = tail.starts_with('(');
    if !(tail.is_empty() || (has_params && tail.contains(')'))) {
        return None;
    }
    let kind = if !kind.is_empty() {
        kind
    } else if has_params {
        "function"
    } else {
        "data"
    };
    Some(Sig {
        name: name.to_owned(),
        kind,
        text: line.trim().to_owned(),
    })
}

/// Consecutive signature lines and the start of their body.
struct Group {
    indent: usize,
    sigs: Vec<Sig>,
    body_start: usize,
}

/// A signature group at line `at`: it follows a blank line (or opens the page), is followed by a
/// blank line and then by a body indented further. Only the margin and a class's three-space
/// indent hold signatures. A bare name needs a dot (a module attribute) or an enclosing class.
fn detect_group(lines: &[&str], at: usize, in_class: bool) -> Option<Group> {
    let first = *lines.get(at)?;
    if is_blank(first) || (at > 0 && !is_blank(lines[at - 1])) {
        return None;
    }
    let indent = indent_of(first);
    if indent != 0 && indent != 3 {
        return None;
    }
    let mut sigs = Vec::new();
    let mut end = at;
    while let Some(line) = lines.get(end) {
        if is_blank(line) || indent_of(line) != indent {
            break;
        }
        match parse_sig(line) {
            Some(sig) => sigs.push(sig),
            None => break,
        }
        end += 1;
    }
    if sigs.is_empty() || !lines.get(end).is_some_and(|l| is_blank(l)) {
        return None;
    }
    let mut body_start = end;
    while lines.get(body_start).is_some_and(|l| is_blank(l)) {
        body_start += 1;
    }
    if indent_of(lines.get(body_start)?) <= indent {
        return None;
    }
    let plausible = sigs.iter().all(|sig| {
        sig.text.contains('(')
            || sig.name.contains('.')
            || matches!(sig.kind, "class" | "exception")
            || (indent > 0 && in_class)
    });
    plausible.then_some(Group {
        indent,
        sigs,
        body_start,
    })
}

/// Where the body of `group` ends: at the next line that is not indented further, or where a
/// nested signature group starts.
fn body_end(lines: &[&str], group: &Group) -> usize {
    let mut n = group.body_start;
    while let Some(line) = lines.get(n) {
        let nested = indent_of(line) > group.indent && detect_group(lines, n, true).is_some();
        if (!is_blank(line) && indent_of(line) <= group.indent) || nested {
            break;
        }
        n += 1;
    }
    n
}

/// Joins the wrapped lines of each paragraph; a paragraph with further-indented lines keeps its
/// breaks. Stops at `cap` characters.
fn collect_text(lines: &[&str], cap: usize) -> String {
    let base = lines
        .iter()
        .filter(|l| !is_blank(l))
        .map(|l| indent_of(l))
        .min()
        .unwrap_or(0);
    let mut out = String::new();
    let mut paragraph: Vec<&str> = Vec::new();
    for line in lines.iter().copied().chain(std::iter::once("")) {
        if !is_blank(line) {
            paragraph.push(line);
            continue;
        }
        if paragraph.is_empty() {
            continue;
        }
        let flat = paragraph.iter().all(|l| indent_of(l) == base);
        let text = if flat {
            paragraph
                .iter()
                .map(|l| l.trim())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            paragraph
                .iter()
                .map(|&l| l.get(base..).unwrap_or(l).trim_end())
                .collect::<Vec<_>>()
                .join("\n")
        };
        paragraph.clear();
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&text);
        if out.chars().count() >= cap {
            break;
        }
    }
    out.chars().take(cap).collect()
}

/// An entry before ordinals are assigned.
struct Item {
    headword: String,
    pos: &'static str,
    body: String,
    anchor: bool,
}

/// `"os.path" -- Common pathname manipulations` over a row of stars.
fn module_title(lines: &[&str]) -> Option<(String, String)> {
    let title = lines.first()?.strip_prefix('"')?;
    let (name, description) = title.split_once("\" \u{2014} ")?;
    let underline = lines.get(1)?;
    (!name.is_empty() && underline.starts_with("***"))
        .then(|| (name.to_owned(), description.to_owned()))
}

fn qualify(name: &str, indent: usize, class: Option<&str>) -> Option<String> {
    if indent == 0 || name.contains('.') {
        return Some(name.to_owned());
    }
    class.map(|c| format!("{c}.{name}"))
}

fn parse_page(text: &str) -> Vec<Item> {
    let lines: Vec<&str> = text.lines().collect();
    let mut items = Vec::new();
    if let Some((name, description)) = module_title(&lines) {
        let intro_end = (2..lines.len())
            .find(|&n| detect_group(&lines, n, false).is_some())
            .unwrap_or(lines.len());
        let intro: Vec<&str> = lines[2..intro_end]
            .iter()
            .copied()
            .filter(|l| {
                let t = l.trim();
                t.is_empty()
                    || !(t.starts_with("**Source code") || t.chars().all(|c| c == '=' || c == '*'))
            })
            .collect();
        let mut body = format!("{name}: {description}");
        let summary = collect_text(&intro, INTRO_CHARS);
        if !summary.is_empty() {
            body.push('\n');
            body.push_str(&summary);
        }
        items.push(Item {
            headword: name,
            pos: "module",
            body,
            anchor: false,
        });
    }

    let mut class: Option<String> = None;
    let mut i = 0;
    while i < lines.len() {
        let Some(group) = detect_group(&lines, i, class.is_some()) else {
            if !is_blank(lines[i]) && indent_of(lines[i]) == 0 {
                class = None;
            }
            i += 1;
            continue;
        };
        if group.indent == 0 {
            class = None;
        }
        let end = body_end(&lines, &group);
        let doc = collect_text(&lines[group.body_start..end], DOC_CHARS);
        let mut named: Vec<(String, Vec<&Sig>)> = Vec::new();
        for sig in &group.sigs {
            let Some(name) = qualify(&sig.name, group.indent, class.as_deref()) else {
                continue;
            };
            match named.iter_mut().find(|(n, _)| *n == name) {
                Some((_, sigs)) => sigs.push(sig),
                None => named.push((name, vec![sig])),
            }
        }
        for (name, sigs) in &named {
            let pos = match (group.indent, sigs[0].kind) {
                (0, kind) => kind,
                (_, "data") => "attribute",
                (_, "function") => "method",
                (_, kind) => kind,
            };
            let mut body = sigs
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if !doc.is_empty() {
                body.push('\n');
                body.push_str(&doc);
            }
            items.push(Item {
                headword: name.clone(),
                pos,
                body,
                anchor: true,
            });
        }
        if group.indent == 0
            && let Some((name, _)) = named
                .iter()
                .find(|(_, sigs)| matches!(sigs[0].kind, "class" | "exception"))
        {
            class = Some(name.clone());
        }
        i = end;
    }
    items
}

/// Builds every entry from the `library/` and `builtins/` pages. `version` is the pack version
/// (`3.14.10`), which names the documentation the entry URLs point at.
pub fn entries(members: &Members, version: &str) -> Result<Vec<NewEntry>> {
    let base = docs_base(version)?;
    let mut ordinals: BTreeMap<String, i64> = BTreeMap::new();
    let mut out = Vec::new();
    for (member, bytes) in members {
        let Some(page) = page_path(member) else {
            continue;
        };
        let Some(page) = page.strip_suffix(".txt") else {
            continue;
        };
        let text = std::str::from_utf8(bytes)
            .map_err(|_| Error::new(format!("{member} is not UTF-8 text")))?;
        for item in parse_page(text) {
            let next = ordinals.entry(item.headword.clone()).or_insert(0);
            let ordinal = *next;
            *next += 1;
            let url = if item.anchor {
                format!("{base}{page}.html#{}", item.headword)
            } else {
                format!("{base}{page}.html")
            };
            out.push(NewEntry {
                headword: item.headword,
                aliases: Vec::new(),
                kind: "api".to_owned(),
                pos: item.pos.to_owned(),
                body: item.body,
                url: Some(url),
                ordinal,
            });
        }
    }
    Ok(out)
}
