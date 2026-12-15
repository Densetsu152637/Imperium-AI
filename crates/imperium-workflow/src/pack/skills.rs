//! Finding a pack's skills and qualifying their names.

use super::types::{PackSkill, Tree};
use crate::text;
use std::collections::BTreeSet;
use std::path::Path;

/// Whether `set` holds `key`, case ignored: on a filesystem that ignores case, another case
/// reads the same file.
pub(super) fn holds(set: &BTreeSet<String>, key: &str) -> bool {
    set.contains(key)
        || set
            .iter()
            .any(|item| item.to_lowercase() == key.to_lowercase())
}

/// The folder of a `/`-separated path, `""` at the pack root.
pub(super) fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The `name` in `.claude-plugin/plugin.json`.
pub(super) fn plugin_name(tree: &dyn Tree) -> Option<String> {
    let text = tree.read(".claude-plugin/plugin.json")?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// The skills in `skills/`: every folder with a `SKILL.md`, by front matter name.
pub(super) fn read_skills(tree: &dyn Tree) -> Vec<PackSkill> {
    let mut skills: Vec<PackSkill> = Vec::new();
    for folder in tree.children("skills") {
        let dir = format!("skills/{folder}");
        let Some(text) = tree.read(&format!("{dir}/SKILL.md")) else {
            continue;
        };
        let (fields, _) = imperium_api::markdown::front_matter(&text);
        let name = fields
            .get("name")
            .filter(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| folder.clone());
        if skills.iter().any(|skill| skill.name == name) {
            continue;
        }
        let mut files = Vec::new();
        for child in tree.children(&dir) {
            if child == "SKILL.md" {
                continue;
            }
            let path = format!("{dir}/{child}");
            if tree.is_file(&path) {
                files.push(child);
            } else {
                files.extend(
                    tree.children(&path)
                        .into_iter()
                        .filter(|grandchild| tree.is_file(&format!("{path}/{grandchild}")))
                        .map(|grandchild| format!("{child}/{grandchild}")),
                );
            }
        }
        skills.push(PackSkill {
            name,
            dir,
            text,
            files,
        });
    }
    skills
}

/// What a parenthesised qualifier after a skill name picks: sections by heading (exactly, or
/// a heading the words start with: `Parallel CI with parallel workers` is `Parallel CI`), or a
/// supporting file by name (`dispatch`, `paper documentation`). Pieces are separated by `;` or
/// `,`; with none that match, the whole skill. Each pick is `(file, anchor)`.
pub(super) fn qualify(
    skill: &PackSkill,
    qualifier: Option<&str>,
) -> Vec<(Option<String>, Option<String>)> {
    let whole = vec![(None, None)];
    let Some(qualifier) = qualifier else {
        return whole;
    };
    let sections = text::sections(&skill.text);
    let mut picks: Vec<(Option<String>, Option<String>)> = Vec::new();
    for piece in qualifier.split([';', ',']).map(str::trim) {
        if piece.is_empty() {
            continue;
        }
        let wanted = text::anchor(piece);
        let section = sections
            .iter()
            .filter(|section| section.level >= 2)
            .find(|section| section.anchor == wanted)
            .or_else(|| {
                sections
                    .iter()
                    .filter(|section| {
                        section.level >= 2 && wanted.starts_with(&format!("{}-", section.anchor))
                    })
                    .max_by_key(|section| section.anchor.len())
            });
        let pick = if let Some(section) = section {
            (None, Some(section.anchor.clone()))
        } else {
            let first = piece
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_lowercase();
            let Some(file) = skill.files.iter().find(|file| {
                Path::new(file.as_str())
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| {
                        let stem = stem.to_lowercase();
                        stem == wanted || stem == first
                    })
            }) else {
                continue;
            };
            (Some(file.clone()), None)
        };
        if !picks.contains(&pick) {
            picks.push(pick);
        }
    }
    if picks.is_empty() { whole } else { picks }
}
