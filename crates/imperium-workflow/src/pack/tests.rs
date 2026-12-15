#![cfg_attr(not(unix), allow(unused_imports))]
use super::SKILL;
use super::types::{Candidate, Pack};
use crate::text;
use crate::text::terms;
use std::path::Path;
use std::path::PathBuf;

pub(crate) fn sample_pack() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("workflows")).unwrap();
    std::fs::create_dir_all(root.join("guides")).unwrap();
    std::fs::write(
        root.join("AGENTS.md"),
        "# Agent instructions\n\n## Workflows\n\n\
         - Root: [Responsibilities and reporting](workflows/AGENTS.root.md).\n\
         - Bounded delegated execution: [Leaf](workflows/AGENTS.leaf.md).\n\
         - Incorrect behavior or incidents: [Debugging](workflows/AGENTS.debugging.md).\n\
         - Acceptance evidence: [Validation](guides/validation.md#shared-validation-rules).\n\
         - Local edits/Git mutations: [Git usage](guides/git-usage.md); pushes/PRs/merges: [Publication](guides/git-publication.md).\n\
         - Missing: [Gone](guides/missing.md). External: [Site](https://example.com).\n",
    )
    .unwrap();
    for file in ["AGENTS.root.md", "AGENTS.leaf.md", "AGENTS.debugging.md"] {
        std::fs::write(
            root.join("workflows").join(file),
            format!("# {file}\n\nbody\n"),
        )
        .unwrap();
    }
    std::fs::write(
        root.join("guides/validation.md"),
        "# Validation\n\nintro\n\n## Shared validation rules\n\nRun the checks.\n\n## Other\n\nmore\n",
    )
    .unwrap();
    std::fs::write(root.join("guides/git-usage.md"), "# Git usage\n").unwrap();
    std::fs::write(root.join("guides/git-publication.md"), "# Publication\n").unwrap();
    dir
}

/// The synthetic Doctrine-shaped pack under `tests/fixtures/policy/doctrine` (trimmed copies of
/// Imperium Doctrine files, MIT).
pub(crate) fn doctrine_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/policy/doctrine")
}

#[test]
fn convention_packs_index_links_and_roles() {
    let dir = sample_pack();
    let pack = Pack::load(dir.path()).unwrap();
    assert_eq!(pack.entry, "AGENTS.md");
    assert_eq!(pack.roles["root"], ["workflows/AGENTS.root.md"]);
    assert_eq!(pack.roles["leaf"], ["workflows/AGENTS.leaf.md"]);
    let labels: Vec<_> = pack.candidates.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Root Responsibilities and reporting",
            "Bounded delegated execution Leaf",
            "Incorrect behavior or incidents Debugging",
            "Acceptance evidence Validation",
            "Local edits/Git mutations Git usage",
            "pushes/PRs/merges Publication",
        ]
    );
    assert_eq!(
        pack.candidates[3].reference,
        "guides/validation.md#shared-validation-rules"
    );
    assert!(pack.warnings.is_empty() && pack.skills.is_empty());
}

#[test]
fn manifests_name_the_pack_and_add_roles() {
    let dir = sample_pack();
    std::fs::write(
        dir.path().join("imperium-workflow.toml"),
        "iwc = \"1.0\"\nname = \"acw\"\n[roles]\ntester = [\"guides/validation.md\"]\n",
    )
    .unwrap();
    let pack = Pack::load(dir.path()).unwrap();
    assert_eq!(pack.name, "acw");
    assert_eq!(pack.roles["tester"], ["guides/validation.md"]);
    assert!(Pack::load(&dir.path().join("workflows")).is_err());
}

fn candidate<'a>(pack: &'a Pack, reference: &str) -> Vec<&'a Candidate> {
    pack.candidates
        .iter()
        .filter(|c| c.reference == reference)
        .collect()
}

#[test]
fn table_rows_become_candidates_with_normalised_links_and_skills() {
    let pack = Pack::load(&doctrine_fixture()).unwrap();
    assert_eq!(pack.skills_prefix.as_deref(), Some("doctrine"));
    assert_eq!(pack.roles["root"], ["workflows/AGENTS.root.md"]);
    assert_eq!(pack.roles["leaf"], ["workflows/AGENTS.leaf.md"]);
    // A leaf-index link relative to workflows/ is normalised to the pack root.
    let validation = candidate(&pack, "guides/validation.md#shared-validation-rules");
    assert!(
        validation.iter().any(|c| c.label
            == "Running checks or reporting results: shared validation rules"
            && !c.root_only),
        "{validation:?}"
    );
    // A skill in a Load cell is a skill reference; the label is the trigger and the name.
    let debugging = candidate(&pack, "skill:doctrine:debugging");
    assert_eq!(debugging.len(), 1, "{:?}", pack.candidates);
    assert_eq!(
        debugging[0].label,
        "Incorrect behavior or incidents: doctrine:debugging"
    );
    assert!(debugging[0].terms.contains("debugging") && !debugging[0].root_only);
    // Parenthesised sections become anchors: several, and by the heading the words start with.
    assert!(!candidate(&pack, "skill:doctrine:ci-and-hardware#ci-first-checks").is_empty());
    assert!(!candidate(&pack, "skill:doctrine:ci-and-hardware#parallel-ci").is_empty());
    assert!(!candidate(&pack, "skill:doctrine:research/dispatch.md").is_empty());
    let root_only = |reference: &str| {
        let found = candidate(&pack, reference);
        assert!(!found.is_empty(), "{reference}: {:?}", pack.candidates);
        found.iter().all(|c| c.root_only)
    };
    // The leaf's Load cell that says Never offers nothing: only the root's row names it.
    assert!(root_only("skill:doctrine:git-publication"));
    // Owner-index rows are the root's; a section both indexes list is everyone's.
    assert!(root_only("workflows/root-dispatch.md#agent-pool"));
    assert!(root_only("skill:doctrine:recovery#context-recovery"));
    assert!(!root_only("skill:doctrine:recovery#stalls-and-recovery"));
    // A row note marks the skill's ceiling section root only.
    assert!(
        pack.root_sections
            .contains("skill:doctrine:security-assessment#specialized-capability-ceiling")
    );
    assert!(pack.warnings.is_empty(), "{:?}", pack.warnings);
}

#[test]
fn a_doctrine_shaped_pack_with_only_role_candidates_is_warned_about() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("workflows")).unwrap();
    std::fs::create_dir_all(root.join("skills/debugging")).unwrap();
    std::fs::write(
        root.join("AGENTS.md"),
        "# Index\n\n- Leaf: [leaf entrance](workflows/AGENTS.leaf.md)\n",
    )
    .unwrap();
    std::fs::write(
        root.join("workflows/AGENTS.leaf.md"),
        "# Leaf\n\n| When | What |\n| --- | --- |\n| Bugs | skill `x:debugging` |\n",
    )
    .unwrap();
    std::fs::write(
        root.join("skills/debugging/SKILL.md"),
        "---\nname: debugging\ndescription: Debug.\n---\n# Debugging\n",
    )
    .unwrap();
    let pack = Pack::load(root).unwrap();
    assert_eq!(pack.warnings.len(), 1, "{:?}", pack.candidates);
    assert!(pack.warnings[0].contains("yields only role files"));
}

#[test]
fn stubs_point_at_their_skill_or_its_section() {
    let pack = Pack::load(&doctrine_fixture()).unwrap();
    let text = pack.read_target("guides/validation.md").unwrap();
    assert_eq!(
        pack.stub_target(&text, "shared-hardware-tests").as_deref(),
        Some("skill:doctrine:ci-and-hardware#shared-hardware-tests")
    );
    assert_eq!(pack.stub_target(&text, "shared-validation-rules"), None);
    assert_eq!(pack.stub_target(&text, ""), None);
    let whole = pack.read_target("workflows/AGENTS.debugging.md").unwrap();
    assert_eq!(
        pack.stub_target(&whole, "").as_deref(),
        Some("skill:doctrine:debugging")
    );
}
