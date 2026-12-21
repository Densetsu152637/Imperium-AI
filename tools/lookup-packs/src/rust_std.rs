//! The `rust-std` pack, built from the rustdoc JSON of `alloc`, `core` and `std`.
//!
//! The JSON comes from the `rust-docs-json` component of a pinned toolchain release, which is
//! published for nightly toolchains only. Its format changes between releases, so a file whose
//! `format_version` is not [`FORMAT_VERSION`] is refused rather than guessed at.
//!
//! Entries are stable, public, documented API: modules, types, traits, functions, macros, the
//! methods of inherent `impl` blocks (`Vec::push`, `str::split`), enum variants and trait
//! methods. A method's headword is `Type::method`; its alias is the full `std::` path. Items
//! of `core` and `alloc` are listed under `std`, where users find them.

use std::collections::{BTreeMap, BTreeSet};

use imperium_lookup::NewEntry;
use serde::Deserialize;
use serde_json::Value;

use crate::artifact::{Members, member_text};
use crate::error::{Error, Result};
use crate::rust_types::{declaration_params, fn_signature, has_receiver, ty};

/// The rustdoc JSON format this reader understands.
pub const FORMAT_VERSION: u32 = 61;

/// The crates whose documentation the pack holds.
const CRATES: [&str; 3] = ["alloc", "core", "std"];

/// The longest documentation text kept per entry, in characters.
const DOC_CHARS: usize = 1_500;

/// The documentation site the entry URLs point at.
const DOC_SITE: &str = "https://doc.rust-lang.org/std/";

/// The licence texts of the Rust distribution, in the order they are written.
const LICENCE_FILES: [&str; 2] = ["LICENSE-APACHE", "LICENSE-MIT"];

/// The distribution's third-party notices, included in the licence text when the archive has
/// them (the layout of the tarball does not promise it, so its absence is not an error).
const NOTICES_FILE: &str = "COPYRIGHT";

/// True for the members this builder reads.
pub fn wants(member: &str) -> bool {
    let file = member.rsplit('/').next().unwrap_or(member);
    LICENCE_FILES.contains(&file)
        || file == NOTICES_FILE
        || CRATES.iter().any(|name| {
            let json = format!("{name}.json");
            member == json || member.ends_with(&format!("/{json}"))
        })
}

/// The licence text of the pack: the Apache-2.0 and MIT texts that ship in the distribution
/// archive. An archive without them stops the build.
pub fn licence(members: &Members) -> Result<String> {
    let mut parts = Vec::new();
    for file in LICENCE_FILES {
        let text = member_text(members, file)?;
        let marks: &[&str] = if file == "LICENSE-MIT" {
            &["Permission is hereby granted"]
        } else {
            &["Apache License", "Version 2.0"]
        };
        crate::artifact::require_marks(text, file, marks)?;
        parts.push(format!("== {file} ==\n\n{}\n", text.trim_end()));
    }
    let notices = members
        .iter()
        .find(|(path, _)| path.rsplit('/').next() == Some(NOTICES_FILE));
    if let Some((path, bytes)) = notices {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| Error::new(format!("{path} is not UTF-8 text")))?;
        parts.push(format!("== {NOTICES_FILE} ==\n\n{}\n", text.trim_end()));
    }
    Ok(parts.join("\n"))
}

#[derive(Deserialize)]
struct CrateDoc {
    format_version: u32,
    #[serde(default)]
    index: BTreeMap<u64, Item>,
    #[serde(default)]
    paths: BTreeMap<u64, Summary>,
}

#[derive(Deserialize)]
struct Summary {
    #[serde(default)]
    crate_id: u32,
    #[serde(default)]
    path: Vec<String>,
    #[serde(default)]
    kind: String,
}

#[derive(Deserialize)]
struct Item {
    #[serde(default)]
    crate_id: u32,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    visibility: Value,
    #[serde(default)]
    docs: Option<String>,
    #[serde(default)]
    attrs: Value,
    #[serde(default)]
    deprecation: Value,
    #[serde(default)]
    stability: Value,
    /// Stability of the item's use in constant contexts: a `const fn` whose const-ness is
    /// unstable is not callable in a `const` on stable.
    #[serde(default)]
    const_stability: Value,
    #[serde(default)]
    inner: Value,
}

impl Item {
    /// The kind of the item: the one key of `inner` (or the whole string of a unit kind).
    fn kind(&self) -> Option<&str> {
        match &self.inner {
            Value::Object(map) => map.keys().next().map(String::as_str),
            Value::String(text) => Some(text.as_str()),
            _ => None,
        }
    }

    /// The payload of the item's kind.
    fn body(&self) -> Option<&Value> {
        self.inner.as_object().and_then(|m| m.values().next())
    }

    fn public(&self) -> bool {
        self.visibility.as_str() == Some("public")
    }

    fn stable(&self) -> bool {
        self.stability.get("level").and_then(Value::as_str) != Some("unstable")
    }

    /// Whether a `const` in the signature may be shown: false when the item's const-ness is
    /// unstable (`const_stability` with level `unstable`).
    fn const_listed(&self) -> bool {
        self.const_stability.get("level").and_then(Value::as_str) != Some("unstable")
    }

    fn hidden(&self) -> bool {
        self.attrs.to_string().contains("doc(hidden)")
    }

    /// Public, stable and not hidden: part of the API a reader may use.
    fn listed(&self) -> bool {
        self.public() && self.stable() && !self.hidden()
    }

    fn text(&self) -> String {
        let docs = summary(self.docs.as_deref().unwrap_or_default());
        if self.deprecation.is_null() {
            docs
        } else if docs.is_empty() {
            "Deprecated.".to_owned()
        } else {
            format!("Deprecated. {docs}")
        }
    }
}

/// The first paragraphs of a documentation text, up to its first heading or code block, with
/// the wrapping joined.
fn summary(docs: &str) -> String {
    let mut out = String::new();
    for paragraph in docs.split("\n\n") {
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            continue;
        }
        if paragraph.starts_with('#') || paragraph.starts_with("```") {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&paragraph.split_whitespace().collect::<Vec<_>>().join(" "));
        if out.chars().count() >= DOC_CHARS {
            break;
        }
    }
    out.chars().take(DOC_CHARS).collect()
}

/// An entry before sorting and ordinals.
struct Raw {
    headword: String,
    aliases: Vec<String>,
    pos: &'static str,
    body: String,
    url: String,
    /// Orders entries with the same headword: crate name, then item id.
    order: (String, u64),
}

/// The `std::` spelling of a path: `core` and `alloc` items are documented under `std`.
fn std_path(path: &[String]) -> String {
    let mut parts: Vec<&str> = path.iter().map(String::as_str).collect();
    if let Some(first) = parts.first_mut()
        && matches!(*first, "core" | "alloc")
    {
        *first = "std";
    }
    parts.join("::")
}

/// True for paths nobody writes: a private-looking module (`core_arch`, `_x`) on the way.
fn odd_path(path: &[String]) -> bool {
    let modules = path.len().saturating_sub(1);
    path.iter()
        .take(modules)
        .any(|part| part == "core_arch" || part.starts_with('_'))
}

fn item_pos(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "module" => "module",
        "struct" => "struct",
        "enum" => "enum",
        "union" => "union",
        "trait" => "trait",
        "trait_alias" => "trait alias",
        "function" => "function",
        "type_alias" => "type alias",
        "constant" => "constant",
        "static" => "static",
        "macro" => "macro",
        "primitive" => "primitive type",
        _ => return None,
    })
}

/// The documentation page of an item, from its kind and `std::` path.
fn page(kind: &str, path: &str) -> String {
    let relative = path.strip_prefix("std::").unwrap_or(path);
    let (folder, name) = match relative.rsplit_once("::") {
        Some((folder, name)) => (format!("{}/", folder.replace("::", "/")), name),
        None => (String::new(), relative),
    };
    match kind {
        "module" if path == "std" => format!("{DOC_SITE}index.html"),
        "module" => format!("{DOC_SITE}{}/index.html", relative.replace("::", "/")),
        "struct" | "enum" | "union" | "trait" | "constant" | "static" => {
            format!("{DOC_SITE}{folder}{kind}.{name}.html")
        }
        "type_alias" => format!("{DOC_SITE}{folder}type.{name}.html"),
        "function" => format!("{DOC_SITE}{folder}fn.{name}.html"),
        "macro" => format!("{DOC_SITE}{folder}macro.{name}.html"),
        "primitive" => format!("{DOC_SITE}primitive.{name}.html"),
        _ => DOC_SITE.to_owned(),
    }
}

fn macro_signature(source: &str) -> String {
    let head: String = source.chars().take(300).collect();
    head.trim().to_owned()
}

/// The declaration line of an item.
fn declaration(kind: &str, name: &str, body: &Value, const_listed: bool) -> String {
    let generics = declaration_params(body.get("generics"));
    match kind {
        "struct" | "enum" | "union" | "trait" => format!("{kind} {name}{generics}"),
        "trait_alias" => format!("trait {name}{generics} = ..."),
        "type_alias" => format!(
            "type {name}{generics} = {}",
            body.get("type")
                .map_or_else(|| "_".to_owned(), |t| ty(t, 1))
        ),
        "constant" | "static" => format!(
            "{kind} {name}: {}",
            body.get("type")
                .map_or_else(|| "_".to_owned(), |t| ty(t, 1))
        ),
        "function" => fn_signature(name, body, true, const_listed),
        "macro" => body.as_str().map(macro_signature).unwrap_or_default(),
        "module" => format!("mod {name}"),
        _ => format!("primitive type {name}"),
    }
}

fn join_body(signature: &str, docs: &str) -> String {
    if docs.is_empty() {
        signature.to_owned()
    } else {
        format!("{signature}\n{docs}")
    }
}

fn ids(value: Option<&Value>) -> impl Iterator<Item = u64> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
}

/// The type an `impl` is for: its name, its `std::` path and its documentation page.
fn impl_target(doc: &CrateDoc, for_type: &Value) -> Option<(String, String, String)> {
    if let Some(path) = for_type.get("resolved_path") {
        let id = path.get("id").and_then(Value::as_u64)?;
        let summary = doc.paths.get(&id)?;
        let name = summary.path.last()?.clone();
        let full = std_path(&summary.path);
        let url = page(&summary.kind, &full);
        return Some((name, full, url));
    }
    let name = if let Some(name) = for_type.get("primitive").and_then(Value::as_str) {
        name
    } else if for_type.get("slice").is_some() {
        "slice"
    } else if for_type.get("array").is_some() {
        "array"
    } else if for_type.get("tuple").is_some() {
        "tuple"
    } else if for_type.get("raw_pointer").is_some() {
        "pointer"
    } else {
        return None;
    };
    Some((
        name.to_owned(),
        format!("std::primitive::{name}"),
        page("primitive", name),
    ))
}

/// The entries of one crate's JSON.
fn crate_entries(doc: &CrateDoc, crate_name: &str, out: &mut Vec<Raw>) {
    // Members of impl blocks and traits are listed through their owner.
    let mut members: BTreeSet<u64> = BTreeSet::new();
    for item in doc.index.values() {
        if matches!(item.kind(), Some("impl" | "trait"))
            && let Some(body) = item.body()
        {
            members.extend(ids(body.get("items")));
        }
    }

    for (id, item) in &doc.index {
        if item.crate_id != 0 || members.contains(id) || !item.listed() {
            continue;
        }
        let (Some(kind), Some(body)) = (item.kind(), item.body()) else {
            continue;
        };
        let Some(pos) = item_pos(kind) else {
            continue;
        };
        let Some(name) = item.name.as_deref() else {
            continue;
        };
        let (headword, real, url) = if kind == "primitive" {
            (
                name.to_owned(),
                format!("std::primitive::{name}"),
                page("primitive", name),
            )
        } else {
            let Some(summary) = doc.paths.get(id) else {
                continue;
            };
            if summary.crate_id != 0 || summary.path.is_empty() || odd_path(&summary.path) {
                continue;
            }
            let full = std_path(&summary.path);
            let url = page(kind, &full);
            (full, summary.path.join("::"), url)
        };
        let mut aliases = BTreeSet::new();
        if real != headword {
            aliases.insert(real);
        }
        out.push(Raw {
            body: join_body(
                &declaration(kind, name, body, item.const_listed()),
                &item.text(),
            ),
            headword: headword.clone(),
            aliases: aliases.into_iter().collect(),
            pos,
            url: url.clone(),
            order: (crate_name.to_owned(), *id),
        });

        // Variants and trait methods are `Owner::name`.
        let owner = name;
        let listed_ids: Vec<u64> = match kind {
            "enum" => ids(body.get("variants")).collect(),
            "trait" => ids(body.get("items")).collect(),
            _ => Vec::new(),
        };
        for member_id in listed_ids {
            let Some(member) = doc.index.get(&member_id) else {
                continue;
            };
            if member.crate_id != 0 || !member.stable() || member.hidden() {
                continue;
            }
            let (Some(member_name), Some(member_kind)) = (member.name.as_deref(), member.kind())
            else {
                continue;
            };
            let (member_pos, signature, anchor) = match (kind, member_kind) {
                ("enum", "variant") => (
                    "variant",
                    format!("{owner}::{member_name}"),
                    format!("variant.{member_name}"),
                ),
                ("trait", "function") => {
                    let Some(function) = member.body() else {
                        continue;
                    };
                    (
                        if has_receiver(function) {
                            "method"
                        } else {
                            "associated function"
                        },
                        fn_signature(member_name, function, false, member.const_listed()),
                        format!("method.{member_name}"),
                    )
                }
                _ => continue,
            };
            out.push(Raw {
                headword: format!("{owner}::{member_name}"),
                aliases: vec![format!("{headword}::{member_name}")],
                pos: member_pos,
                body: join_body(&signature, &member.text()),
                url: format!("{url}#{anchor}"),
                order: (crate_name.to_owned(), member_id),
            });
        }
    }

    // Methods and associated constants of inherent impl blocks.
    for item in doc.index.values() {
        if item.crate_id != 0 || item.kind() != Some("impl") {
            continue;
        }
        let Some(body) = item.body() else {
            continue;
        };
        let inherent = body.get("trait").is_none_or(Value::is_null);
        let synthetic = body.get("is_synthetic").and_then(Value::as_bool) == Some(true);
        let blanket = body.get("blanket_impl").is_some_and(|b| !b.is_null());
        if !inherent || synthetic || blanket {
            continue;
        }
        let Some((owner, owner_path, owner_url)) =
            body.get("for").and_then(|t| impl_target(doc, t))
        else {
            continue;
        };
        for member_id in ids(body.get("items")) {
            let Some(member) = doc.index.get(&member_id) else {
                continue;
            };
            if member.crate_id != 0 || !member.listed() {
                continue;
            }
            let (Some(member_name), Some(member_kind), Some(member_body)) =
                (member.name.as_deref(), member.kind(), member.body())
            else {
                continue;
            };
            let (member_pos, signature, anchor) = match member_kind {
                "function" => (
                    if has_receiver(member_body) {
                        "method"
                    } else {
                        "associated function"
                    },
                    fn_signature(member_name, member_body, true, member.const_listed()),
                    format!("method.{member_name}"),
                ),
                "assoc_const" => (
                    "associated constant",
                    format!(
                        "pub const {member_name}: {}",
                        member_body
                            .get("type")
                            .map_or_else(|| "_".to_owned(), |t| ty(t, 1))
                    ),
                    format!("associatedconstant.{member_name}"),
                ),
                _ => continue,
            };
            out.push(Raw {
                headword: format!("{owner}::{member_name}"),
                aliases: vec![format!("{owner_path}::{member_name}")],
                pos: member_pos,
                body: join_body(&signature, &member.text()),
                url: format!("{owner_url}#{anchor}"),
                order: (crate_name.to_owned(), member_id),
            });
        }
    }
}

/// Builds every entry from the rustdoc JSON members.
pub fn entries(members: &Members) -> Result<Vec<NewEntry>> {
    let mut raw: Vec<Raw> = Vec::new();
    let mut found = 0;
    for crate_name in CRATES {
        let file = format!("{crate_name}.json");
        let Some((member, bytes)) = members
            .iter()
            .find(|(path, _)| path.rsplit('/').next() == Some(file.as_str()))
        else {
            continue;
        };
        let doc: CrateDoc = serde_json::from_slice(bytes)
            .map_err(|e| Error::new(format!("{member}: malformed rustdoc JSON: {e}")))?;
        if doc.format_version != FORMAT_VERSION {
            return Err(Error::new(format!(
                "{member} is rustdoc JSON format {}, but the builder reads format {FORMAT_VERSION}",
                doc.format_version
            )));
        }
        crate_entries(&doc, crate_name, &mut raw);
        found += 1;
    }
    if found != CRATES.len() {
        return Err(Error::new(
            "the archive does not hold alloc.json, core.json and std.json",
        ));
    }

    raw.sort_by(|a, b| (&a.headword, &a.order, &a.pos).cmp(&(&b.headword, &b.order, &b.pos)));
    let mut ordinals: BTreeMap<String, i64> = BTreeMap::new();
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let next = ordinals.entry(entry.headword.clone()).or_insert(0);
        let ordinal = *next;
        *next += 1;
        let mut aliases = entry.aliases;
        aliases.sort();
        aliases.dedup();
        out.push(NewEntry {
            headword: entry.headword,
            aliases,
            kind: "api".to_owned(),
            pos: entry.pos.to_owned(),
            body: entry.body,
            url: Some(entry.url),
            ordinal,
        });
    }
    Ok(out)
}
