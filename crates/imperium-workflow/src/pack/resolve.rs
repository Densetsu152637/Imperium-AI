//! Answering questions about a read pack: root-only references, normal forms and skill names.

use super::SKILL;
use super::skills::holds;
use super::types::{Folder, Pack, PackSkill, Tree};
use crate::text;

impl Pack {
    /// Why `reference` is for the root agent only, if it is. `text` is the text of the file or
    /// skill file it points into, when it can be read.
    ///
    /// The reference is first put in the form the index keeps ([`Self::normalise`]), and every
    /// comparison ignores case, so another spelling of the same file or section (the skill's
    /// `SKILL.md` named after it, the skill's folder path in the pack, another case) is judged as
    /// the index's own. A reference is for the root only when it is marked so; when the index
    /// offers exactly it to the root only; or when the index offers the file or skill it is part
    /// of to the root only, and does not offer exactly it to every role.
    pub(crate) fn root_only(&self, reference: &str, text: Option<&str>) -> Option<&'static str> {
        let reference = self.normalise(reference);
        let (base, anchor) = reference
            .split_once('#')
            .unwrap_or((reference.as_str(), ""));
        if !anchor.is_empty() {
            let marked = holds(&self.root_sections, &reference)
                || text.is_some_and(|text| {
                    text::sections(text).iter().any(|section| {
                        section.anchor.eq_ignore_ascii_case(anchor) && text::root_section(section)
                    })
                });
            if marked {
                return Some("the section is marked for the root agent only");
            }
        }
        if holds(&self.shared, &reference) {
            return None;
        }
        // The reference itself, then its file (no anchor), then the skill it is in.
        let skill = base
            .strip_prefix("skill:")
            .map(|rest| format!("skill:{}", rest.split('/').next().unwrap_or_default()));
        let parts = std::iter::once(reference.as_str())
            .chain((base != reference).then_some(base))
            .chain(skill.as_deref().filter(|skill| *skill != base));
        for (at, part) in parts.enumerate() {
            if holds(&self.root_refs, part) && (at == 0 || !holds(&self.shared, part)) {
                return Some("only the root agent's index lists it");
            }
        }
        let has = |files: &Vec<String>| files.iter().any(|file| file.eq_ignore_ascii_case(base));
        let other_roles = self
            .roles
            .iter()
            .filter(|(role, _)| role.as_str() != "root")
            .any(|(_, files)| has(files));
        if self.roles.get("root").is_some_and(has) && !other_roles {
            return Some("it is the root agent's role file");
        }
        if text.is_some_and(text::root_file) {
            return Some("the file is for the root agent only");
        }
        None
    }

    /// Whether a section of the text `base` (a reference without anchor) points at is for the
    /// root agent only: marked so, noted so by an index row, or listed by the root's index alone
    /// (and not offered to every role). Such sections are left out of what another role is
    /// served.
    pub(crate) fn root_section_of(&self, base: &str, section: &text::Section) -> bool {
        let reference = format!("{}#{}", self.normalise(base), section.anchor);
        text::root_section(section)
            || holds(&self.root_sections, &reference)
            || (holds(&self.root_refs, &reference) && !holds(&self.shared, &reference))
    }

    /// A reference (without the pack's name) in the form the index keeps: a skill's `SKILL.md`
    /// named after the skill (`skill:<name>/SKILL.md`) is the skill (`skill:<name>`), and a path
    /// into a skill's folder is that skill's reference (`skills/<dir>/SKILL.md#a` is
    /// `skill:<name>#a`, `skills/<dir>/<file>` is `skill:<name>/<file>`). Backslashes are
    /// slashes, and empty or `.` path parts are dropped.
    pub(crate) fn normalise(&self, reference: &str) -> String {
        let (base, anchor) = reference.split_once('#').unwrap_or((reference, ""));
        let tidy = |path: &str| {
            path.split(['/', '\\'])
                .filter(|part| !part.is_empty() && *part != ".")
                .collect::<Vec<_>>()
                .join("/")
        };
        let base = match base.strip_prefix("skill:") {
            Some(rest) => {
                let rest = tidy(rest);
                match rest.split_once('/') {
                    Some((name, file)) if file.eq_ignore_ascii_case("SKILL.md") => {
                        format!("skill:{name}")
                    }
                    _ => format!("skill:{rest}"),
                }
            }
            None => {
                let path = tidy(base);
                let in_skill = self.skills.iter().find_map(|skill| {
                    let dir = path.get(..skill.dir.len())?;
                    let file = path.get(skill.dir.len()..)?.strip_prefix('/')?;
                    dir.eq_ignore_ascii_case(&skill.dir)
                        .then_some((skill, file))
                });
                match in_skill {
                    Some((skill, file)) => self.skill_reference(
                        &skill.name,
                        (!file.eq_ignore_ascii_case("SKILL.md")).then_some(file),
                        None,
                    ),
                    None => path,
                }
            }
        };
        if anchor.is_empty() {
            base
        } else {
            format!("{base}#{anchor}")
        }
    }

    /// The text a reference (no anchor) points at, from the pack's files: a file, a skill's
    /// `SKILL.md`, or a skill's supporting file.
    pub(crate) fn target_text(&self, base: &str, tree: &dyn Tree) -> Option<String> {
        match base.strip_prefix("skill:") {
            Some(rest) => {
                let (name, file) = match rest.split_once('/') {
                    Some((name, file)) => (name, Some(file)),
                    None => (rest, None),
                };
                let skill = self.skill_named(name)?;
                match file {
                    None => Some(skill.text.clone()),
                    Some(file) => tree.read(&format!("{}/{file}", skill.dir)),
                }
            }
            None => tree.read(base),
        }
    }

    /// The text a reference (no anchor) points at, read from the pack's folder.
    pub(crate) fn read_target(&self, base: &str) -> Option<String> {
        self.target_text(base, &Folder(&self.root))
    }

    /// The pack's skill a full name (`<prefix>:<name>`, or a bare name when the pack has no
    /// prefix) names, case ignored (so a name in another case is still judged as the skill's).
    pub(crate) fn skill_named(&self, name: &str) -> Option<&PackSkill> {
        let bare = match (&self.skills_prefix, name.split_once(':')) {
            (Some(prefix), Some((given, bare))) if given.eq_ignore_ascii_case(prefix) => bare,
            (None, None) => name,
            _ => return None,
        };
        self.skills
            .iter()
            .find(|skill| skill.name == bare)
            .or_else(|| {
                self.skills
                    .iter()
                    .find(|skill| skill.name.eq_ignore_ascii_case(bare))
            })
    }

    /// A skill's full name: `<prefix>:<name>`, or the bare name.
    pub fn skill_full_name(&self, bare: &str) -> String {
        match &self.skills_prefix {
            Some(prefix) => format!("{prefix}:{bare}"),
            None => bare.to_string(),
        }
    }

    /// `skill:<full name>[/<file>][#anchor]`.
    pub(super) fn skill_reference(
        &self,
        bare: &str,
        file: Option<&str>,
        anchor: Option<&str>,
    ) -> String {
        let mut reference = format!("{SKILL}:{}", self.skill_full_name(bare));
        if let Some(file) = file {
            reference.push('/');
            reference.push_str(file);
        }
        if let Some(anchor) = anchor {
            reference.push('#');
            reference.push_str(anchor);
        }
        reference
    }

    /// Whether a section of `path` is a stub, and the skill reference it stands for: a whole
    /// file whose only content is `Moved to skill ...` is served as the skill, a section as the
    /// skill's section with the same heading (or the whole skill when it has none).
    pub(crate) fn stub_target(&self, text: &str, anchor: &str) -> Option<String> {
        let stub = if anchor.is_empty() {
            text.to_string()
        } else {
            text::sections(text)
                .into_iter()
                .find(|section| section.anchor == anchor)?
                .text
        };
        let (name, file) = text::moved_to(&stub)?;
        let skill = self.skill_named(&name)?;
        if file.is_some() || anchor.is_empty() {
            let file = file.filter(|file| skill.files.contains(file));
            return Some(self.skill_reference(&skill.name, file.as_deref(), None));
        }
        let has = text::sections(&skill.text)
            .iter()
            .any(|section| section.anchor == anchor);
        Some(self.skill_reference(&skill.name, None, has.then_some(anchor)))
    }
}
