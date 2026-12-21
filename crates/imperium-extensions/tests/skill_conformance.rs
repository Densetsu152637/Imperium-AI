//! Claude skills work in Imperium as they do in Claude Code: a corpus of real skills (the
//! Imperium Doctrine's, copied unchanged) and of synthetic skills that use the front matter and
//! bundled-file layout of public Claude skills is run through the skill loader. Each check names
//! the Claude Code behaviour it follows. `conformance_network_corpus` runs the same loader over a
//! fresh checkout of a public skills repository named by `IMPERIUM_SKILL_CORPUS_DIR`; the
//! `skill-corpus` CI job runs it, and it is ignored in a plain `cargo test`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use imperium_extensions::skills::{self, Skill, SkillSource};
use imperium_extensions::{SkillGate, Sources};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/skill-corpus")
        .join(name)
}

fn plugin_source(root: &Path, name: &str) -> SkillSource {
    SkillSource::new(root.join("skills"), format!("plugin:{name}"))
}

/// Files below `dir` other than `SKILL.md`, relative with `/`, as `load_skill` names them.
fn bundled_files(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{prefix}{name}");
            let kind = entry.file_type().unwrap();
            if kind.is_symlink() {
                continue;
            } else if kind.is_dir() {
                walk(&entry.path(), &format!("{relative}/"), found);
            } else if relative != "SKILL.md" {
                found.push(relative);
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, "", &mut found);
    found.sort();
    found
}

fn sources(plugin_dirs: Vec<PathBuf>) -> (Sources, tempfile::TempDir, tempfile::TempDir) {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let sources = Sources {
        config_dir: config.path().to_path_buf(),
        project_dir: project.path().to_path_buf(),
        plugin_dirs,
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: Vec::new(),
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: SkillGate::default(),
    };
    (sources, config, project)
}

/// The fields a "not supported and ignored" report names for each skill folder.
fn ignored_fields(problems: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut found = BTreeMap::new();
    for problem in problems {
        let Some((path, rest)) = problem.split_once("SKILL.md: front matter field(s) ") else {
            continue;
        };
        let folder = Path::new(path.trim_end_matches(['/', '\\']))
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let fields = rest.split(" are not supported").next().unwrap();
        found.insert(
            folder,
            fields.split(", ").map(str::to_string).collect::<Vec<_>>(),
        );
    }
    found
}

fn doctrine_skills() -> (PathBuf, Vec<Skill>, Vec<String>) {
    let root = corpus("doctrine");
    let (found, problems) = skills::discover_sources(&[plugin_source(&root, "doctrine")], &[], &[]);
    (root, found, problems)
}

#[test]
fn conformance_doctrine_skills_load_namespaced_with_no_reports() {
    let (root, found, problems) = doctrine_skills();
    // Claude Code lists every skill of a plugin as `<plugin>:<skill>`; Doctrine's own front matter
    // uses only `name` and `description`, so nothing is reported.
    assert_eq!(found.len(), 15, "{problems:?}");
    assert!(problems.is_empty(), "{problems:?}");
    for skill in &found {
        let folder = skill
            .dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(skill.name, folder);
        assert_eq!(skill.full_name(), format!("doctrine:{folder}"));
        assert_eq!(skill.origin, "plugin:doctrine");
        assert_eq!(skill.root.as_deref(), Some(root.as_path()));
        assert!(!skill.description.is_empty(), "{folder}");
        assert_eq!(
            skills::find(&found, &skill.full_name()).unwrap().dir,
            skill.dir
        );
        assert_eq!(skills::find(&found, &skill.name).unwrap().dir, skill.dir);
    }
}

#[test]
fn conformance_doctrine_skill_bodies_expand_the_plugin_root() {
    let (root, found, _) = doctrine_skills();
    let shown = root.display().to_string();
    let mut expanded_any = false;
    for skill in &found {
        let source = std::fs::read_to_string(skill.dir.join("SKILL.md")).unwrap();
        let body = skills::load(skill, None).unwrap();
        assert!(
            body.starts_with(&format!("# Skill: {}\n\n", skill.full_name())),
            "{body}"
        );
        assert!(!body.contains("${CLAUDE_PLUGIN_ROOT}"), "{}", skill.name);
        assert!(!body.contains("${CLAUDE_SKILL_DIR}"), "{}", skill.name);
        if source.contains("${CLAUDE_PLUGIN_ROOT}") {
            expanded_any = true;
            assert!(body.contains(&shown), "{}: {body}", skill.name);
        }
    }
    assert!(expanded_any);
}

#[test]
fn conformance_doctrine_bundled_files_are_listed_and_reachable() {
    let (_, found, _) = doctrine_skills();
    let mut with_files = Vec::new();
    for skill in &found {
        let files = bundled_files(&skill.dir);
        let body = skills::load(skill, None).unwrap();
        for file in &files {
            assert!(
                body.contains(file.as_str()),
                "{}: {file} not listed",
                skill.name
            );
            let text = skills::load(skill, Some(file)).unwrap();
            assert!(
                !text.contains("${CLAUDE_PLUGIN_ROOT}"),
                "{}/{file}",
                skill.name
            );
        }
        if !files.is_empty() {
            with_files.push(skill.name.clone());
        }
        // A path outside the skill folder is refused, as Claude Code keeps a skill to its folder.
        assert!(skills::load(skill, Some("../debugging/SKILL.md")).is_err());
    }
    assert_eq!(
        with_files,
        [
            "github-actions",
            "implementation-planning",
            "media-analysis",
            "research"
        ]
    );
}

#[test]
fn conformance_doctrine_skills_are_indexed_through_the_full_loader() {
    let (sources, _config, _project) = sources(vec![corpus("doctrine")]);
    let extensions = imperium_extensions::load(&sources);
    assert!(
        extensions.notices.iter().all(|n| !n.contains("SKILL.md")),
        "{:?}",
        extensions.notices
    );
    let index = extensions.index().expect("an index");
    for skill in &extensions.skills {
        assert!(
            index.contains(&format!("- doctrine:{}: ", skill.name)),
            "{} missing from {index}",
            skill.name
        );
    }
    assert_eq!(extensions.skills.len(), 15);
    // The index line carries the front matter description, quoted or not.
    assert!(
        index.contains("- doctrine:containers: Application containers and Compose services"),
        "{index}"
    );
}

fn feature_kit() -> (PathBuf, Vec<Skill>, Vec<String>) {
    let root = corpus("synthetic/feature-kit");
    let (found, problems) =
        skills::discover_sources(&[plugin_source(&root, "feature-kit")], &[], &[]);
    (root, found, problems)
}

/// Every front matter field that is not honoured is reported, by skill, and every one that is
/// honoured is not. `allowed-tools` (enforced by the engine while the skill is active) and the
/// invocation fields (`disable-model-invocation`, `user-invocable`, `argument-hint`) are read;
/// `model`, `context`, `agent` and `hooks` are reported.
#[test]
fn conformance_front_matter_fields_are_honoured_or_reported() {
    let (_, found, problems) = feature_kit();
    assert_eq!(found.len(), 3, "{problems:?}");
    let ignored = ignored_fields(&problems);
    assert_eq!(
        ignored["manual-only"],
        ["agent", "context", "hooks", "model"],
        "{problems:?}"
    );
    assert_eq!(ignored.len(), 1, "{problems:?}");
    assert_eq!(problems.len(), 1, "{problems:?}");
}

/// The fields Claude Code uses to decide who may invoke a skill, and which tools it leaves an
/// agent, are read as it reads them.
#[test]
fn conformance_invocation_fields_and_allowed_tools_are_read() {
    let (_, found, _) = feature_kit();
    let manual = skills::find(&found, "feature-kit:manual-only").unwrap();
    // `disable-model-invocation: true`: the user's alone, and out of the model's index.
    assert!(!manual.model_invocable);
    assert!(manual.user_invocable);
    assert_eq!(manual.argument_hint.as_deref(), Some("[environment]"));
    let inline = skills::find(&found, "feature-kit:inline-tools").unwrap();
    assert!(inline.model_invocable && inline.user_invocable);
    let tools: Vec<(&str, Option<&str>)> = inline
        .allowed_tools
        .as_ref()
        .unwrap()
        .iter()
        .map(|tool| (tool.tool.as_str(), tool.specifier.as_deref()))
        .collect();
    assert_eq!(
        tools,
        [("Read", None), ("Grep", None), ("Bash", Some("git diff:*"))]
    );
    let pdf = skills::find(&found, "feature-kit:pdf-forms").unwrap();
    assert!(
        pdf.allowed_tools
            .as_ref()
            .is_some_and(|tools| !tools.is_empty())
    );
    // Doctrine's own skills set none of these: every one is invocable by both, unlimited.
    let (_, doctrine, _) = doctrine_skills();
    assert!(doctrine.iter().all(|skill| skill.model_invocable
        && skill.user_invocable
        && skill.allowed_tools.is_none()));
}

#[test]
fn conformance_block_scalars_and_lists_in_front_matter_are_read() {
    let (_, found, _) = feature_kit();
    let pdf = skills::find(&found, "feature-kit:pdf-forms").unwrap();
    assert_eq!(
        pdf.description,
        "Fill in, read and merge PDF forms. Use when the user mentions a PDF form, a fillable field or merging PDFs."
    );
    assert_eq!(
        pdf.hint.as_deref(),
        Some("A .pdf file is attached or named.")
    );
    let inline = skills::find(&found, "inline-tools").unwrap();
    assert_eq!(
        inline.description,
        "Review a diff: read it, grep for patterns and run git."
    );
    // The body does not start with the front matter's list or block scalar lines.
    let body = skills::load(pdf, None).unwrap();
    assert!(
        body.starts_with("# Skill: feature-kit:pdf-forms\n\n# PDF forms"),
        "{body}"
    );
}

#[test]
fn conformance_placeholders_and_bundled_files_in_a_skill_with_scripts_and_references() {
    let (root, found, _) = feature_kit();
    let pdf = skills::find(&found, "pdf-forms").unwrap();
    let body = skills::load(pdf, None).unwrap();
    let dir = pdf.dir.display().to_string();
    assert!(
        body.contains(&format!("{dir}/references/forms.md")),
        "{body}"
    );
    assert!(body.contains(&format!("{dir}/scripts/fill.py")), "{body}");
    assert!(
        body.contains(&format!("lives at {}.", root.display())),
        "{body}"
    );
    // Resources at any depth the index shows are listed, and a hidden or missing one is not.
    for listed in [
        "assets/logo.png",
        "ooxml/scripts/validation/validate.py",
        "references/forms.md",
        "scripts/fill.py",
    ] {
        assert!(body.contains(listed), "{listed} not listed in {body}");
    }
    let forms = skills::load(pdf, Some("references/forms.md")).unwrap();
    assert!(forms.contains(&root.display().to_string()), "{forms}");
    assert!(!forms.contains("${CLAUDE_PLUGIN_ROOT}"));
    let script = skills::load(pdf, Some("scripts/fill.py")).unwrap();
    assert!(script.contains(&dir), "{script}");
    let validate = skills::load(pdf, Some("ooxml/scripts/validation/validate.py")).unwrap();
    assert_eq!(validate.replace("\r\n", "\n"), "print(\"valid\")\n");
    // A binary asset is not loaded as text; the error gives the path a script can use.
    let error = skills::load(pdf, Some("assets/logo.png")).unwrap_err();
    assert!(
        error.contains("not a text file") && error.contains("logo.png"),
        "{error}"
    );
    assert!(skills::load(pdf, Some("references/missing.md")).is_err());
}

#[test]
fn conformance_a_skill_name_can_be_qualified_or_bare_and_a_clash_says_who_won() {
    let (sources, _config, _project) =
        sources(vec![corpus("doctrine"), corpus("synthetic/feature-kit")]);
    let extensions = imperium_extensions::load(&sources);
    // 15 Doctrine skills and 3 synthetic ones, all namespaced by their plugin.
    assert_eq!(extensions.skills.len(), 18);
    assert!(skills::find(&extensions.skills, "feature-kit:inline-tools").is_ok());
    assert!(skills::find(&extensions.skills, "doctrine:inline-tools").is_err());

    // A second plugin with the same name as the first: its skills clash by full name, and the
    // report names the plugin folder that won.
    let twin = tempfile::tempdir().unwrap();
    let skill = twin.path().join("skills/containers");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::create_dir_all(twin.path().join(".claude-plugin")).unwrap();
    std::fs::write(
        twin.path().join(".claude-plugin/plugin.json"),
        r#"{"name": "doctrine"}"#,
    )
    .unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: containers\ndescription: Twin\n---\nbody\n",
    )
    .unwrap();
    let doctrine = plugin_source(&corpus("doctrine"), "doctrine");
    let second = plugin_source(twin.path(), "doctrine");
    let (found, problems) = skills::discover_sources(&[doctrine, second], &[], &[]);
    assert_eq!(found.len(), 15);
    let winner = corpus("doctrine").join("skills").join("containers");
    assert!(
        problems
            .iter()
            .any(|p| p.contains("doctrine:containers is shadowed by")
                && p.contains(&winner.display().to_string())
                && p.contains("plugin:doctrine")),
        "{problems:?}"
    );
    let kept = found.iter().find(|s| s.name == "containers").unwrap();
    assert_eq!(kept.dir, winner);
    assert_ne!(kept.description, "Twin");
}

/// The skills of a public skills repository checked out at `IMPERIUM_SKILL_CORPUS_DIR` (its
/// `skills/<name>/SKILL.md` layout): each loads (or is reported as dropped), its fields are read
/// or reported, and every bundled file that is not hidden loads as text or says why it does not.
/// Whether the bundled files are listed is not checked here. Licences that do not allow
/// vendoring are why this runs on a fresh checkout instead of on copies.
#[test]
#[ignore = "needs a checkout of a public skills repository; run by the skill-corpus CI job"]
fn conformance_network_corpus() {
    let dir = std::env::var("IMPERIUM_SKILL_CORPUS_DIR")
        .expect("IMPERIUM_SKILL_CORPUS_DIR names the checkout");
    let root = PathBuf::from(dir);
    let folder = root.join("skills");
    let expected = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().join("SKILL.md").is_file())
        .count();
    assert!(expected > 0, "no skills under {}", folder.display());
    let (found, problems) = skills::discover_sources(
        &[SkillSource::new(folder, "plugin:public".to_string())],
        &[],
        &[],
    );
    // Only a skill with no description, or one a same-named skill shadowed, may be dropped.
    let dropped: Vec<_> = problems
        .iter()
        .filter(|p| !p.contains("not supported and ignored") && !p.contains("not true or false"))
        .collect();
    assert_eq!(found.len() + dropped.len(), expected, "{problems:?}");
    assert!(
        dropped
            .iter()
            .all(|p| p.contains("no description") || p.contains("is shadowed by")),
        "{dropped:?}"
    );

    let mut fields: BTreeMap<String, usize> = BTreeMap::new();
    for fields_for_skill in ignored_fields(&problems).values() {
        for field in fields_for_skill {
            *fields.entry(field.clone()).or_default() += 1;
        }
    }
    eprintln!(
        "{} skills; fields reported and ignored: {fields:?}",
        found.len()
    );
    for skill in &found {
        let body = skills::load(skill, None).unwrap();
        assert!(!body.contains("${CLAUDE_SKILL_DIR}"), "{}", skill.name);
        for file in bundled_files(&skill.dir) {
            if file.split('/').any(|part| part.starts_with('.')) {
                continue;
            }
            match skills::load(skill, Some(&file)) {
                Ok(_) => {}
                Err(error) => assert!(error.contains("not a text file"), "{}: {error}", skill.name),
            }
        }
    }
}
