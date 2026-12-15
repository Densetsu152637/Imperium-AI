//! A Doctrine-shaped pack's `agents/` is an agent source: its agents are namespaced by the
//! pack's `skills_prefix` (`doctrine:critic`), the bare name works while no other agent has it,
//! and the skills an agent file lists are loaded at its start.

use std::path::Path;
use std::time::Duration;

use imperium_extensions::{AgentFolder, Extensions, SkillGate, Sources};

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn agent_file(name: &str, extra: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: Doctrine leaf {name}.\n{extra}---\n{body}\n")
}

fn load(config: &Path, project: &Path) -> Extensions {
    imperium_extensions::load(&Sources {
        config_dir: config.to_path_buf(),
        project_dir: project.to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: Vec::new(),
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: SkillGate::default(),
    })
}

/// A pack with the Doctrine agent names, `critic` and `implementer` (which lists a skill).
fn pack(root: &Path) -> AgentFolder {
    for name in ["critic", "tester"] {
        write(
            &root.join(format!("agents/{name}.md")),
            &agent_file(name, "", &format!("pack {name} body")),
        );
    }
    write(
        &root.join("agents/implementer.md"),
        &agent_file(
            "implementer",
            "skills:\n  - doctrine:coding\n  - doctrine:missing\n",
            "pack implementer body",
        ),
    );
    AgentFolder::pack(root.join("agents"), "imperium-doctrine", Some("doctrine"))
}

fn loader(name: &str) -> Result<String, String> {
    match name {
        "doctrine:coding" => Ok("CODING SKILL TEXT".to_string()),
        other => Err(format!("no skill named {other:?}")),
    }
}

#[test]
fn a_pack_agent_is_reached_by_its_full_and_its_bare_name() {
    let dirs = tempfile::tempdir().unwrap();
    let mut ext = load(&dirs.path().join("config"), &dirs.path().join("project"));
    ext.add_pack_agents(&[pack(&dirs.path().join("pack"))], &loader);
    let full = ext.agent("doctrine:critic").expect("full name");
    assert_eq!(full.full_name(), "doctrine:critic");
    assert_eq!(full.origin, "pack:imperium-doctrine");
    let bare = ext.agent("critic").expect("bare name while unique");
    assert_eq!(bare.full_name(), "doctrine:critic");
    assert!(ext.agent("nothing").is_none());
    let index = ext.agents_index().unwrap();
    assert!(index.contains("- doctrine:critic:"), "{index}");
}

#[test]
fn a_user_agent_wins_the_bare_name_and_leaves_the_pack_agent_reachable() {
    let dirs = tempfile::tempdir().unwrap();
    let config = dirs.path().join("config");
    write(
        &config.join("agents/critic.md"),
        &agent_file("critic", "", "the user's own critic"),
    );
    let mut ext = load(&config, &dirs.path().join("project"));
    ext.add_pack_agents(&[pack(&dirs.path().join("pack"))], &loader);
    assert_eq!(ext.agent("critic").unwrap().prompt, "the user's own critic");
    assert_eq!(ext.agent("critic").unwrap().origin, "user");
    assert_eq!(
        ext.agent("doctrine:critic").unwrap().prompt,
        "pack critic body"
    );
    // The user's agent does not hide the pack's other agents' bare names.
    assert_eq!(ext.agent("tester").unwrap().full_name(), "doctrine:tester");
}

#[test]
fn listed_skills_are_preloaded_and_one_that_cannot_load_is_reported() {
    let dirs = tempfile::tempdir().unwrap();
    let mut ext = load(&dirs.path().join("config"), &dirs.path().join("project"));
    ext.add_pack_agents(&[pack(&dirs.path().join("pack"))], &loader);
    let agent = ext.agent("doctrine:implementer").unwrap();
    assert_eq!(agent.skills, ["doctrine:coding", "doctrine:missing"]);
    assert!(agent.prompt.starts_with("pack implementer body"));
    assert!(agent.prompt.contains("## Preloaded skill: doctrine:coding"));
    assert!(agent.prompt.contains("CODING SKILL TEXT"));
    assert!(!agent.prompt.contains("doctrine:missing"));
    assert!(
        ext.notices
            .iter()
            .any(|note| note.contains("doctrine:missing") && note.contains("left out")),
        "{:?}",
        ext.notices
    );
    // `skills` is honoured, so it is not reported as an ignored key.
    assert!(!ext.notices.iter().any(|note| note.contains("unsupported")));
}
