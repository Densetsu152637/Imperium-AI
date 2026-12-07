//! The `mdn` pack, built from the MDN content repository at a pinned commit (the GitHub
//! archive of that commit).
//!
//! Only the English pages of the web platform reference are read (`files/en-us/web/` under
//! `javascript`, `css`, `html`, `api` and `http`; `guide` and `tutorials` folders are skipped).
//! A page's front matter gives its title, slug and page type; its Markdown is reduced to plain
//! text: content macros become the text they name or are dropped, links keep their text,
//! callouts become `Note:` lines, and the sections that are only lists of pages or tables
//! (examples, specifications, browser compatibility, see also) are dropped. [`CHANGES`] says so
//! in the words the pack's notice carries.
//!
//! The prose is MDN's, released under a share-alike licence (the code examples are public
//! domain); a lock entry for this pack needs `share_alike = true` and `licence_cleared = true`,
//! and [`crate::build`] refuses it otherwise.

use std::collections::BTreeMap;

use imperium_lookup::NewEntry;

use crate::artifact::Members;
use crate::error::{Error, Result};

/// What this pack changes from the upstream text. Carried by the release notice.
pub const CHANGES: &str = "Adapted from the MDN Web Docs content repository: only the English \
pages of the JavaScript, CSS, HTML, Web API and HTTP reference are kept; page Markdown is \
reduced to plain text (content macros replaced by the name they refer to or removed, links \
reduced to their text); the live examples, examples, specifications, browser compatibility, \
see-also and polyfill sections are dropped; text is trimmed to 4,000 characters per page and \
re-indexed for search.";

/// The longest body kept per page, in characters.
const BODY_CHARS: usize = 4_000;

/// The sections of the web platform reference that are read.
const AREAS: [&str; 5] = ["javascript", "css", "html", "api", "http"];

/// Section titles (lower case) that are dropped: lists of pages, tables and examples.
const DROPPED: [&str; 12] = [
    "examples",
    "example",
    "specifications",
    "browser compatibility",
    "see also",
    "polyfill",
    "try it",
    "interactive example",
    "technical summary",
    "tutorials",
    "accessibility concerns",
    "accessibility",
];

/// Macros that name something; they are replaced by their second argument, else the first.
const NAMING: [&str; 17] = [
    "jsxref",
    "domxref",
    "cssxref",
    "htmlattrxref",
    "httpheader",
    "httpmethod",
    "httpstatus",
    "svgelement",
    "svgattr",
    "glossary",
    "event",
    "domevent",
    "jsxrefs",
    "apiref",
    "cssref",
    "interwiki",
    "mathmlelement",
];

/// The member path split into its folders when it names an index page this builder reads.
fn page_folders(member: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = member.split('/').collect();
    if parts.last() != Some(&"index.md") {
        return None;
    }
    let files = parts.iter().position(|p| *p == "files")?;
    if parts.get(files + 1) != Some(&"en-us") || parts.get(files + 2) != Some(&"web") {
        return None;
    }
    let area = parts.get(files + 3)?;
    if !AREAS.contains(area) {
        return None;
    }
    let below = &parts[files + 3..parts.len() - 1];
    if below.iter().any(|p| matches!(*p, "guide" | "tutorials")) {
        return None;
    }
    Some(below.to_vec())
}

/// True for the repository's own `LICENSE.md` at the top of the archive (`<root>/LICENSE.md`).
fn licence_member(member: &str) -> bool {
    let parts: Vec<&str> = member.split('/').collect();
    parts.len() == 2 && parts[1] == "LICENSE.md"
}

/// True for the members this builder reads: the reference pages and the licence file.
pub fn wants(member: &str) -> bool {
    page_folders(member).is_some() || licence_member(member)
}

/// The licence text of the pack: the content repository's `LICENSE.md`, which holds the text of
/// the share-alike licence of the prose and the terms of the code examples. An archive without
/// it stops the build.
pub fn licence(members: &Members) -> Result<String> {
    let (path, bytes) = members
        .iter()
        .find(|(path, _)| licence_member(path))
        .ok_or_else(|| Error::new("the archive has no LICENSE.md at its top"))?;
    let text =
        std::str::from_utf8(bytes).map_err(|_| Error::new(format!("{path} is not UTF-8 text")))?;
    crate::artifact::require_marks(
        text,
        "LICENSE.md",
        &["Creative Commons", "Attribution-ShareAlike"],
    )?;
    Ok(format!(
        "{}
",
        text.trim_end()
    ))
}

/// Front matter fields of a page and the Markdown after it.
struct Page<'a> {
    title: String,
    slug: String,
    page_type: String,
    markdown: &'a str,
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|v| v.strip_suffix(quote))
        {
            return inner.to_owned();
        }
    }
    value.to_owned()
}

fn parse_page<'a>(member: &str, text: &'a str) -> Result<Page<'a>> {
    let bad = |why: &str| Error::new(format!("{member}: {why}"));
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
        .ok_or_else(|| bad("no front matter"))?;
    let mut offset = 0;
    let mut end = None;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            end = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let (front_end, markdown_start) = end.ok_or_else(|| bad("front matter is not closed"))?;
    let (mut title, mut slug, mut page_type) = (None, None, String::new());
    for line in rest[..front_end].lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "title" => title = Some(unquote(value)),
            "slug" => slug = Some(unquote(value)),
            "page-type" => page_type = unquote(value),
            _ => {}
        }
    }
    let title = title
        .filter(|t| !t.is_empty())
        .ok_or_else(|| bad("no title"))?;
    let slug = slug
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("no slug"))?;
    Ok(Page {
        title,
        slug,
        page_type,
        markdown: &rest[markdown_start..],
    })
}

/// The arguments of a macro call: quoted strings and bare words, separated by commas.
fn macro_args(args: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in args.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ',' => out.push(std::mem::take(&mut current).trim().to_owned()),
            None => current.push(c),
        }
    }
    out.push(current.trim().to_owned());
    out
}

fn expand_macro(call: &str) -> String {
    let call = call.trim();
    let (name, args) = match call.split_once('(') {
        Some((name, rest)) => (name.trim(), rest.trim_end().trim_end_matches(')')),
        None => (call, ""),
    };
    let name = name.to_ascii_lowercase();
    let args = macro_args(args);
    if name == "htmlelement" {
        return args
            .first()
            .filter(|a| !a.is_empty())
            .map_or_else(String::new, |a| format!("<{a}>"));
    }
    if NAMING.contains(&name.as_str()) {
        let pick = args.get(1).filter(|a| !a.is_empty()).or(args.first());
        return pick.cloned().unwrap_or_default();
    }
    String::new()
}

/// Replaces `{{macro(...)}}` calls; an unterminated call is left as written.
fn expand_macros(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                out.push_str(&expand_macro(&after[..end]));
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// `[text](target)` becomes `text`; an image `![alt](target)` becomes `alt`.
fn strip_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let image = rest[..open].ends_with('!');
        let head = if image {
            &rest[..open - 1]
        } else {
            &rest[..open]
        };
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let target = &after[close + 2..];
            target
                .find(')')
                .map(|end| (&after[..close], &target[end + 1..]))
        });
        match link {
            Some((text, tail)) if !text.contains('[') => {
                out.push_str(head);
                out.push_str(text);
                rest = tail;
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// The page text: sections kept, Markdown reduced.
fn plain_text(markdown: &str) -> String {
    let markdown = strip_comments(&expand_macros(markdown));
    let mut lines: Vec<String> = Vec::new();
    let mut fenced = false;
    let mut dropping = false;
    for raw in markdown.lines() {
        let line = raw.trim_end();
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            if !dropping {
                lines.push(String::new());
            }
            continue;
        }
        if fenced {
            if !dropping {
                lines.push(format!("    {line}"));
            }
            continue;
        }
        if let Some(title) = line.strip_prefix("## ") {
            let title = strip_links(title).trim().to_owned();
            dropping = DROPPED.contains(&title.to_ascii_lowercase().as_str());
            if !dropping {
                lines.push(String::new());
                lines.push(format!("{title}:"));
            }
            continue;
        }
        if dropping {
            continue;
        }
        let line = line.trim_start_matches('>').trim_start();
        let line = match line {
            l if l.starts_with("[!NOTE]") => "Note:",
            l if l.starts_with("[!WARNING]") => "Warning:",
            l if l.starts_with("[!CALLOUT]") => "",
            l => l,
        };
        let line = line.trim_start_matches('#').trim_start();
        let line = strip_links(line).replace(['`', '*'], "");
        lines.push(line.trim_end().to_owned());
    }
    let mut out = String::new();
    let mut blank = true;
    for line in lines {
        if line.trim().is_empty() {
            if !blank {
                out.push('\n');
            }
            blank = true;
        } else {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&line);
            blank = false;
        }
    }
    out.trim().to_owned()
}

/// The headword of a page and its alternate spellings.
fn headword(title: &str) -> (String, Vec<String>) {
    let mut aliases = Vec::new();
    let title = title.trim();
    // An element page is titled `<div>: The Content Division element`.
    let name = if title.starts_with('<') {
        title.split_once(": ").map_or(title, |(name, _)| name)
    } else {
        title
    };
    let bare = name.strip_suffix("()").unwrap_or(name).trim().to_owned();
    if let Some(inner) = bare.strip_prefix('<').and_then(|b| b.strip_suffix('>')) {
        aliases.push(inner.to_owned());
    }
    if bare.contains(".prototype.") {
        aliases.push(bare.replace(".prototype.", "."));
    }
    if name != bare {
        aliases.push(name.to_owned());
    }
    (bare, aliases)
}

fn page_url(slug: &str) -> String {
    let mut out = String::from("https://developer.mozilla.org/en-US/docs/");
    for byte in slug.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'/' | b'_' | b'-' | b'.' | b'~' | b'*' | b'(' | b')')
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Builds every entry from the wanted members, in member path order.
pub fn entries(members: &Members) -> Result<Vec<NewEntry>> {
    let mut out = Vec::new();
    let mut ordinals: BTreeMap<String, i64> = BTreeMap::new();
    for (member, bytes) in members {
        if page_folders(member).is_none() {
            continue;
        }
        let text = std::str::from_utf8(bytes)
            .map_err(|_| Error::new(format!("{member}: not UTF-8 text")))?;
        let page = parse_page(member, text)?;
        if page.page_type.ends_with("landing-page") {
            continue;
        }
        let body = plain_text(page.markdown);
        if body.is_empty() {
            continue;
        }
        let (word, aliases) = headword(&page.title);
        if word.is_empty() || word.chars().any(char::is_control) {
            return Err(Error::new(format!("{member}: the title is not a name")));
        }
        let ordinal = ordinals.entry(word.clone()).or_insert(0);
        out.push(NewEntry {
            headword: word,
            aliases,
            kind: "api".to_owned(),
            pos: page.page_type,
            body: body.chars().take(BODY_CHARS).collect(),
            url: Some(page_url(&page.slug)),
            ordinal: *ordinal,
        });
        *ordinal += 1;
    }
    Ok(out)
}
