//! `imperium runtime ncm use|status`: the `ncm-server` that serves NCM (Princeps) models. There
//! are no release builds yet, so the user builds it and approves it here, at a terminal; nothing
//! is searched for on `PATH` or downloaded ([`imperium_local::ncm_runtime`]).

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::bail;
use imperium_config::Paths;
use imperium_local::caller::Verdict;
use imperium_local::ncm_runtime;
use imperium_protocol::methods::EnvironmentInfo;

use crate::vllm::confirm;

/// Why an approval cannot happen here: only a person at a terminal approves an `ncm-server`
/// (an agent's command, a script or a pipe cannot), so there is no `--yes`.
fn refuse_unless_interactive(interactive: bool) -> anyhow::Result<()> {
    if !interactive {
        bail!(
            "approving an ncm-server needs you at a terminal: run `imperium runtime ncm use \
             <path>` yourself in an interactive shell (it cannot be approved from a script, a \
             pipe or an agent)"
        );
    }
    Ok(())
}

/// Folders agents write to, where an approved binary must not be: the session workspaces, the
/// folders worktrees go in and the temporary folders. The worktree folders come from the one
/// resolver (`WorktreeSettings::worktree_roots`: the fixed part of `worktrees.*`, with the
/// deprecated `sessions.worktree_dir` read as it is everywhere else) plus each environment's own
/// worktree folder, which wins over `[worktrees]` for that environment's sessions.
fn agent_folders(
    paths: &Paths,
    settings: &imperium_config::Settings,
    environments: &[EnvironmentInfo],
) -> Vec<PathBuf> {
    let mut folders = vec![settings.workspaces.root(paths)];
    folders.extend(
        settings
            .worktrees
            .worktree_roots(&settings.sessions, paths.data_dir()),
    );
    folders.extend(
        environments
            .iter()
            .filter_map(|env| env.worktree_dir.as_deref())
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from),
    );
    folders.extend(ncm_runtime::temp_folders());
    folders
}

/// The saved environments, for their worktree folder overrides. One that cannot be read is
/// not a reason to refuse an approval (it was not read here before): it is warned about, and
/// only the global worktree folders are refused.
fn environment_overrides(paths: &Paths) -> Vec<EnvironmentInfo> {
    crate::permissions::stored_environments(paths).unwrap_or_else(|error| {
        eprintln!(
            "warning: {error:#}; environments' own worktree folders are not checked for this \
             approval"
        );
        Vec::new()
    })
}

/// `imperium runtime ncm use <path>`: shows the binary's path, size and SHA-256 without running
/// it; once the user approves at a terminal, copies it into the data folder, asks the copy for
/// its version (and, when that does not say, the user whether it has CUDA), and sets
/// `runtime.ncm.custom_path`.
pub fn use_server(path: PathBuf) -> anyhow::Result<()> {
    let caller = crate::local::refuse_for_agents("approving an ncm-server")?;
    refuse_unless_interactive(std::io::stdin().is_terminal())?;
    let paths = Paths::from_env()?;
    let settings = imperium_config::load(&paths, None, std::env::vars())?.settings()?;
    let environments = environment_overrides(&paths);
    let approval = approve_server(
        &path,
        paths.data_dir(),
        &agent_folders(&paths, &settings, &environments),
        caller,
        || confirm("Approve this ncm-server?", false),
    )?;
    imperium_config::set_user_setting(
        &paths,
        "runtime.ncm.custom_path",
        &serde_json::Value::from(approval.source.display().to_string()),
        std::env::vars(),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    let (build, gpu) = if approval.cuda {
        ("with CUDA", "use")
    } else {
        ("CPU only", "leave")
    };
    println!(
        "Approved (SHA-256 {}, {build}). NCM models load with it from their next load; restart \
         the daemon for runtime.ncm.device = auto to {gpu} the GPU.",
        approval.sha256
    );
    Ok(())
}

/// Inspects the supplied path and asks for the hash approval before installing or probing it.
fn approve_server(
    path: &Path,
    data_dir: &Path,
    forbidden: &[PathBuf],
    caller: Verdict,
    confirm_hash: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<ncm_runtime::Approval> {
    let candidate = ncm_runtime::inspect(path, forbidden).map_err(anyhow::Error::msg)?;
    println!("ncm-server to approve (not run yet):");
    println!("  path:    {}", candidate.path.display());
    println!("  size:    {} bytes", candidate.size);
    println!("  SHA-256: {}", candidate.sha256);
    println!(
        "Imperium copies it to {} and runs only that copy, checked against this hash at every \
         launch.",
        ncm_runtime::copy_dir(data_dir, &candidate.sha256).display()
    );
    if !confirm_hash()? {
        bail!("not approved; nothing changed");
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    ncm_runtime::approve(
        data_dir,
        &candidate,
        now,
        caller,
        ncm_runtime::probe,
        |version| {
            let question = format!(
                "Its version ({}) does not say whether it was built with `--features cuda`. Was \
                 it?",
                version.unwrap_or("no answer to --version")
            );
            // Asked before anything is recorded: an answer that cannot be read leaves no
            // approval behind.
            confirm(&question, false).map_err(|error| error.to_string())
        },
    )
    .map_err(anyhow::Error::msg)
}

/// `imperium runtime ncm status`: the approved build, and whether its copy is intact.
pub fn status() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    match ncm_runtime::approved(paths.data_dir()).map_err(anyhow::Error::msg)? {
        None => println!("{}.", ncm_runtime::HOW_TO_INSTALL),
        Some(approval) => {
            println!("Approved ncm-server: {}", approval.source.display());
            println!("  SHA-256: {}", approval.sha256);
            if let Some(version) = &approval.version {
                println!("  version: {version}");
            }
            println!(
                "  CUDA:    {}",
                if approval.cuda {
                    "yes"
                } else {
                    "no (CPU only)"
                }
            );
            match ncm_runtime::verify(paths.data_dir()) {
                Ok(verified) => println!("  runs from: {}", verified.program.display()),
                Err(problem) => println!("  {problem}"),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn approving_needs_a_terminal() {
        let error = refuse_unless_interactive(false).unwrap_err().to_string();
        assert!(error.contains("terminal"), "{error}");
        assert!(refuse_unless_interactive(true).is_ok());
    }

    #[test]
    fn there_is_no_way_to_approve_without_being_asked() {
        // `--yes` is not a flag of `runtime ncm use`: a run without a terminal cannot pass one.
        let with_yes = [
            "imperium",
            "runtime",
            "ncm",
            "use",
            "/x/ncm-server",
            "--yes",
        ];
        assert!(crate::cli::Cli::try_parse_from(with_yes).is_err());
        let plain = ["imperium", "runtime", "ncm", "use", "/x/ncm-server"];
        assert!(crate::cli::Cli::try_parse_from(plain).is_ok());
    }

    #[test]
    fn relative_paths_are_refused_before_the_hash_prompt() {
        let data = tempfile::tempdir().unwrap();
        let error = approve_server(
            Path::new("ncm-server"),
            data.path(),
            &[],
            Verdict::User,
            || panic!("a relative path reached the hash prompt"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("is not an absolute path"));
        assert!(!data.path().join("runtimes").exists());
    }

    #[test]
    fn declining_the_hash_leaves_no_copy_or_approval() {
        let data = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let program = source.path().join(ncm_runtime::exe_name());
        std::fs::write(&program, b"test build").unwrap();
        let error = approve_server(&program, data.path(), &[], Verdict::User, || Ok(false))
            .unwrap_err();
        assert_eq!(error.to_string(), "not approved; nothing changed");
        assert!(!data.path().join("runtimes").exists());
        assert!(ncm_runtime::approved(data.path()).unwrap().is_none());
    }

    #[test]
    fn the_temporary_folders_are_agent_folders() {
        assert!(ncm_runtime::temp_folders().contains(&std::env::temp_dir()));
    }

    fn environment(worktree_dir: Option<&str>) -> EnvironmentInfo {
        EnvironmentInfo {
            id: "e".into(),
            name: "E".into(),
            icon: None,
            color: None,
            folders: vec!["/a".into()],
            runtime: imperium_protocol::methods::EnvironmentRuntime::Local,
            persistent_agent: false,
            agent_session_id: None,
            agents: Vec::new(),
            pet: None,
            pinned: false,
            permissions: Default::default(),
            project_worktrees: false,
            worktree_dir: worktree_dir.map(str::to_string),
            plugins: Default::default(),
            builtin: false,
            temporary: false,
        }
    }

    fn settings(toml: &str) -> imperium_config::Settings {
        imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("u".into()),
                toml.parse().unwrap(),
            ),
        ])
        .settings()
        .unwrap()
    }

    /// An unreadable environments file does not stop an approval: the overrides are skipped.
    #[test]
    fn an_unreadable_environments_file_leaves_no_overrides() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        assert!(environment_overrides(&paths).is_empty(), "no file");
        std::fs::create_dir_all(paths.data_dir()).unwrap();
        std::fs::write(paths.data_dir().join("environments.json"), "not json").unwrap();
        assert!(environment_overrides(&paths).is_empty(), "unreadable file");
        std::fs::write(
            paths.data_dir().join("environments.json"),
            serde_json::json!({"environments": [environment(Some("/own"))]}).to_string(),
        )
        .unwrap();
        assert_eq!(environment_overrides(&paths).len(), 1);
    }

    /// The worktree folders come from the same resolver as the worktrees themselves: a
    /// template's fixed part, a plain folder, the deprecated `sessions.worktree_dir`, and each
    /// environment's own folder.
    #[test]
    fn the_worktree_folders_are_agent_folders() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let root = if cfg!(windows) { "C:/srv" } else { "/srv" };
        let cases = [
            (
                format!(
                    "[worktrees]\nlocation = 'custom'\ncustom_path = '{root}/trees/wt-{{repo}}/{{branch}}'"
                ),
                PathBuf::from(format!("{root}/trees")),
            ),
            (
                format!("[worktrees]\nlocation = 'custom'\ncustom_path = '{root}/plain'"),
                PathBuf::from(format!("{root}/plain")),
            ),
            (
                format!("[sessions]\nworktree_dir = '{root}/legacy/'"),
                PathBuf::from(format!("{root}/legacy")),
            ),
            (
                "[worktrees]\nlocation = 'data'".to_string(),
                paths.data_dir().join("worktrees"),
            ),
        ];
        let own = format!("{root}/own");
        let environments = [environment(Some(&own)), environment(None)];
        for (toml, expected) in cases {
            let folders = agent_folders(&paths, &settings(&toml), &environments);
            assert!(folders.contains(&expected), "{toml}: {folders:?}");
            assert!(
                folders.contains(&PathBuf::from(&own)),
                "{toml}: {folders:?}"
            );
        }
    }
}
