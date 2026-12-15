//! Reading a pack: the manifest, the entry index, trigger tables and the candidates they name.

use super::skills::{parent, plugin_name, qualify, read_skills};
use super::table::{Row, noted_root_sections, table_rows};
use super::types::{Candidate, Folder, Manifest, Pack, PackError, Tree};
use super::{MANIFEST, role_of};
use crate::text;
use crate::text::links;
use crate::text::terms;
use std::collections::BTreeSet;
use std::path::Path;

impl Pack {
    /// Reads the pack in `root`.
    pub fn load(root: &Path) -> Result<Self, PackError> {
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "workflow".into());
        Self::read(root, name, &Folder(root))
    }

    /// The pack marked as configured by the user.
    pub fn trusted(mut self) -> Self {
        self.trusted = true;
        self
    }

    /// Reads a pack from `tree`, named `default_name` unless its manifest names it.
    pub(crate) fn read(
        root: &Path,
        default_name: String,
        tree: &dyn Tree,
    ) -> Result<Self, PackError> {
        let manifest: Manifest = match tree.read(MANIFEST) {
            Some(text) => toml::from_str(&text).map_err(|error| {
                PackError::Manifest(root.join(MANIFEST).display().to_string(), error.to_string())
            })?,
            None => Manifest::default(),
        };
        let entry = manifest.entry.unwrap_or_else(|| "AGENTS.md".into());
        let index = tree
            .read(&entry)
            .ok_or_else(|| PackError::NoEntry(root.display().to_string(), entry.clone()))?;
        let mut pack = Pack {
            name: manifest.name.unwrap_or(default_name),
            root: root.to_path_buf(),
            entry: entry.clone(),
            roles: manifest.roles,
            candidates: Vec::new(),
            trusted: false,
            skills_prefix: manifest
                .skills_prefix
                .map(|prefix| prefix.trim().to_string())
                .filter(|prefix| !prefix.is_empty())
                .or_else(|| plugin_name(tree)),
            skills: read_skills(tree),
            warnings: Vec::new(),
            shared: BTreeSet::new(),
            root_refs: BTreeSet::new(),
            root_sections: BTreeSet::new(),
        };
        // Index entries are list items; links in prose paragraphs are references, not triggers.
        let items = index.lines().filter(|line| {
            let line = line.trim_start();
            line.starts_with("- ") || line.starts_with("* ")
        });
        let base = parent(&entry);
        let mut rows = Vec::new();
        for line in items {
            for link in links(line) {
                if link.target.starts_with('#') {
                    continue;
                }
                let Some(target) = text::resolve_link(base, &entry, &link.target) else {
                    continue;
                };
                let path = target.split('#').next().unwrap_or_default();
                if !tree.is_file(path) {
                    continue;
                }
                if let Some(role) = role_of(path) {
                    let files = pack.roles.entry(role).or_default();
                    if !files.contains(&path.to_string()) {
                        files.push(path.to_string());
                    }
                }
                let lead = link
                    .lead
                    .trim()
                    .trim_start_matches(['-', '*', ';', ',', '.'])
                    .trim();
                let label = format!("{} {}", lead.trim_end_matches(':'), link.text)
                    .trim()
                    .to_string();
                let root_only = label.to_lowercase().starts_with("root only");
                pack.push(target, label, root_only);
            }
        }
        // Trigger tables: the entry index's serve every role, a role file's serve its role
        // (the root's only the root, every other role's all roles).
        let mut tables = 0;
        let mut indexes: Vec<(String, String, bool)> = vec![(entry.clone(), index.clone(), false)];
        let mut seen = BTreeSet::from([entry.clone()]);
        for (role, files) in &pack.roles {
            for file in files {
                if seen.insert(file.clone())
                    && let Some(text) = tree.read(file)
                {
                    indexes.push((file.clone(), text, role == "root"));
                }
            }
        }
        for (file, text, root_only) in indexes {
            for row in table_rows(&text) {
                tables += 1;
                rows.push((file.clone(), row, root_only));
            }
        }
        for (file, row, root_only) in rows {
            pack.add_row(&file, &row, root_only, tree);
        }
        pack.finish(tree, tables > 0);
        Ok(pack)
    }

    /// Adds a list-item candidate unless one has its reference already.
    fn push(&mut self, reference: String, label: String, root_only: bool) {
        let reference = self.normalise(&reference);
        if self.candidates.iter().any(|c| c.reference == reference) {
            return;
        }
        self.candidates.push(Candidate {
            terms: terms(&label),
            reference,
            label,
            root_only,
        });
    }

    /// The candidates of one trigger-table row in `file`.
    fn add_row(&mut self, file: &str, row: &Row, root_only: bool, tree: &dyn Tree) {
        if row.load.trim_start().to_lowercase().starts_with("never") {
            return;
        }
        let base = parent(file);
        let mut references = Vec::new();
        let mut names = Vec::new();
        let mut words = vec![row.trigger.clone()];
        for link in links(&row.load) {
            let Some(target) = text::resolve_link(base, file, &link.target) else {
                continue;
            };
            if !tree.is_file(target.split('#').next().unwrap_or_default()) {
                continue;
            }
            names.push(link.text.clone());
            words.push(link.text);
            references.push(self.normalise(&target));
        }
        for mention in text::skill_mentions(&row.load) {
            let Some(skill) = self.skill_named(&mention.name) else {
                continue;
            };
            let skill = skill.clone();
            names.push(mention.name.clone());
            words.push(skill.name.clone());
            for (file, anchor) in qualify(&skill, mention.qualifier.as_deref()) {
                references.push(self.skill_reference(
                    &skill.name,
                    file.as_deref(),
                    anchor.as_deref(),
                ));
            }
        }
        if references.is_empty() {
            return;
        }
        let label = format!(
            "{}: {}",
            row.trigger.trim_end_matches(':'),
            names.join(", ")
        );
        let wanted = terms(&words.join(" "));
        for cell in std::iter::once(&row.load).chain(&row.notes) {
            for noted in noted_root_sections(cell) {
                for reference in &references {
                    let base = reference.split('#').next().unwrap_or_default();
                    let Some(text) = self.target_text(base, tree) else {
                        continue;
                    };
                    for section in text::sections(&text) {
                        let heading = terms(&section.heading);
                        if section.level >= 2 && text::overlap(&noted, &heading) == noted.len() {
                            self.root_sections
                                .insert(format!("{base}#{}", section.anchor));
                        }
                    }
                }
            }
        }
        for reference in references {
            if self
                .candidates
                .iter()
                .any(|c| c.reference == reference && c.label == label)
            {
                continue;
            }
            self.candidates.push(Candidate {
                reference,
                label: label.clone(),
                terms: wanted.clone(),
                root_only,
            });
        }
    }

    /// Settles which candidates only the root is offered, and warns about a pack that looks
    /// like the Doctrine layout but yields no triggered items.
    fn finish(&mut self, tree: &dyn Tree, tables: bool) {
        let role_files: BTreeSet<String> = self.roles.values().flatten().cloned().collect();
        let is_role =
            |reference: &str| role_files.contains(reference.split('#').next().unwrap_or_default());
        // A candidate pointing into a role file is that role's; it is offered to no one else.
        for candidate in &self.candidates {
            if is_role(&candidate.reference) {
                continue;
            }
            if candidate.root_only {
                self.root_refs.insert(candidate.reference.clone());
            } else {
                self.shared.insert(candidate.reference.clone());
            }
        }
        let decided: Vec<bool> = self
            .candidates
            .iter()
            .map(|candidate| {
                let base = candidate.reference.split('#').next().unwrap_or_default();
                let text = self.target_text(base, tree);
                self.root_only(&candidate.reference, text.as_deref())
                    .is_some()
            })
            .collect();
        for (candidate, root_only) in self.candidates.iter_mut().zip(decided) {
            candidate.root_only = root_only;
        }
        let stubs = self.candidates.iter().any(|candidate| {
            !candidate.reference.starts_with("skill:")
                && tree
                    .read(candidate.reference.split('#').next().unwrap_or_default())
                    .is_some_and(|text| text.contains("Moved to skill `"))
        });
        let shaped = !self.skills.is_empty() || tables || stubs;
        let triggered = self
            .candidates
            .iter()
            .any(|candidate| !is_role(&candidate.reference));
        if shaped && !triggered {
            self.warnings.push(format!(
                "workflow pack {} looks like the Imperium Doctrine layout (a skills folder, \
                 trigger tables or moved-to-skill stubs) but its index yields only role files, so \
                 no instructions are matched to tasks; check its entry index and role files \
                 against the IWC 1.1 layout",
                self.name
            ));
        }
    }
}
