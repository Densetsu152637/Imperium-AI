//! Git for the daemon's own work in a session's repositories (checkpoints, rewinding, review):
//! nothing a repository's config names can run in the daemon. Hooks and fsmonitor are turned
//! off on every call, contents are hashed and read without filters (`hash-object
//! --no-filters`, `cat-file blob`), no diff driver, pager, or editor is used, nothing prompts,
//! and git's own environment variables from the daemon's surroundings are dropped.
//!
//! The programs a repository's `.gitattributes` can pick (filter drivers, diff textconv and
//! external diff commands, merge drivers) are neutralised on every call ([`drivers`]): each
//! such key the repository's own config (local, worktree, and what they include) sets is
//! overridden for that call with the user's own value from their global or system config, or
//! with nothing. A filter with no command passes contents through unchanged; a diff or merge
//! driver with no command makes git fail rather than run anything, so a diff the daemon reads
//! passes `--no-textconv --no-ext-diff`. The user's own drivers (git-lfs) keep working: they are
//! programs the user installed and chose for every repository, and the user's own git would run
//! them in the same checkout.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A hooks folder that holds no hooks.
#[cfg(windows)]
const NO_HOOKS: &str = "core.hooksPath=NUL";
#[cfg(not(windows))]
const NO_HOOKS: &str = "core.hooksPath=/dev/null";

/// Variables that would point git somewhere else or change what it runs.
pub(crate) const DROPPED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_EXTERNAL_DIFF",
    "GIT_PAGER",
    "GIT_EDITOR",
    "GIT_SEQUENCE_EDITOR",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// A git command in `dir` with hooks and fsmonitor off, the repository's own filter, diff and
/// merge drivers neutralised ([`drivers`]), no pager, no prompts, and no console window.
pub(crate) fn command(dir: &Path) -> Command {
    let overrides = drivers(dir);
    let mut command = base(dir);
    match overrides {
        Some(overrides) if overrides.is_empty() => {}
        Some(overrides) => {
            // Command-line config, read after every config file, one key and value per variable
            // pair (so no name is split at an `=` as `-c` would).
            command.env("GIT_CONFIG_COUNT", overrides.len().to_string());
            for (index, (key, value)) in overrides.iter().enumerate() {
                command
                    .env(format!("GIT_CONFIG_KEY_{index}"), key)
                    .env(format!("GIT_CONFIG_VALUE_{index}"), value);
            }
        }
        // The repository's drivers could not be read: the call fails instead of running with
        // them (git refuses a count that is not a number).
        None => {
            command.env("GIT_CONFIG_COUNT", "refused");
        }
    }
    command
}

/// Config keys that name a program git runs on a file's contents, for files the attributes
/// (`.gitattributes`, `info/attributes`) send to that driver: filters on checkout, `add`,
/// `status`, `diff`, `stash` and the rest; textconv and external diff commands on porcelain
/// diffs, `log -p`, `show` and `blame`; merge drivers on any merge, `merge-tree` included.
const DRIVER_KEYS: &str = r"^(filter\..+\.(clean|smudge|process|required)|diff\..+\.(textconv|command)|diff\.external|merge\..+\.driver)$";

/// The overrides that neutralise the drivers the repository at `dir` sets in its own config,
/// or `None` when they could not be read.
fn drivers(dir: &Path) -> Option<Vec<(String, String)>> {
    let output = base(dir)
        .args([
            "config",
            "--show-scope",
            "--includes",
            "-z",
            "--get-regexp",
            DRIVER_KEYS,
        ])
        .output()
        .ok()?;
    match output.status.code() {
        Some(0) => overrides(&output.stdout),
        // Nothing matched.
        Some(1) => Some(Vec::new()),
        _ => None,
    }
}

/// From `git config --show-scope -z --get-regexp` output (`scope NUL key LF value NUL`, in the
/// order git reads them), an override for each key a scope other than the user's own (`system`,
/// `global`) sets: the user's last value for that key, or the neutral one (no command; a filter
/// not required). `None` when the listing cannot be read whole.
fn overrides(listing: &[u8]) -> Option<Vec<(String, String)>> {
    let mut fields = listing.split(|byte| *byte == 0);
    let mut user: Vec<(String, String)> = Vec::new();
    let mut repository: Vec<String> = Vec::new();
    while let Some(scope) = fields.next() {
        if scope.is_empty() {
            // The listing's end.
            break;
        }
        let scope = std::str::from_utf8(scope).ok()?;
        let entry = std::str::from_utf8(fields.next()?).ok()?;
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        if key.is_empty() {
            return None;
        }
        if matches!(scope, "system" | "global") {
            user.retain(|(known, _)| known != key);
            user.push((key.to_string(), value.to_string()));
        } else if !repository.iter().any(|known| known == key) {
            repository.push(key.to_string());
        }
    }
    Some(
        repository
            .into_iter()
            .map(|key| {
                let value = match user.iter().find(|(known, _)| *known == key) {
                    Some((_, value)) => value.clone(),
                    None if key.ends_with(".required") => "false".to_string(),
                    None => String::new(),
                };
                (key, value)
            })
            .collect(),
    )
}

/// The command every daemon git call starts from, before the drivers are neutralised.
fn base(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("--no-pager")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            NO_HOOKS,
            "-c",
            "core.fsmonitor=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "core.quotePath=false",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Paths given to git are paths, never pathspec patterns: `[ab].txt` is one file.
        .env("GIT_LITERAL_PATHSPECS", "1")
        // No network: a missing object in a partial clone is not fetched (which would run the
        // transport, ssh command, or credential helper the repository's config names), and no
        // transport is allowed whatever the repository's `protocol.*.allow` says. A push sets
        // its own list.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in DROPPED_ENV {
        command.env_remove(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the daemon has no console, so git would otherwise open one.
        command.creation_flags(0x0800_0000);
    }
    command
}

/// Runs `command`, returning its standard output or its error message.
pub(crate) fn run(command: &mut Command) -> Result<Vec<u8>, String> {
    let output = command
        .output()
        .map_err(|error| format!("could not run git: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failure(command, &output.stderr))
    }
}

/// Runs `command` with `input` on its standard input.
pub(crate) fn run_with_input(command: &mut Command, input: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not run git: {error}"))?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    // Written on its own thread, so a full output pipe cannot block the write.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let output = child
        .wait_with_output()
        .map_err(|error| format!("could not run git: {error}"))?;
    let _ = writer.join();
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failure(command, &output.stderr))
    }
}

fn failure(command: &Command, stderr: &[u8]) -> String {
    // The subcommand: the first argument after the `-c` pairs.
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let sub = args
        .iter()
        .skip(3)
        .scan(false, |skip, arg| {
            let this = !*skip && arg != "-c";
            *skip = arg == "-c";
            Some(this.then(|| arg.clone()))
        })
        .flatten()
        .next()
        .unwrap_or_default();
    format!(
        "git {sub} failed: {}",
        String::from_utf8_lossy(stderr).trim()
    )
}

/// Output as trimmed text.
pub(crate) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

/// The top folder of the working tree `folder` is in (a linked worktree's own folder), if it
/// is in one.
pub(crate) fn toplevel(folder: &Path) -> Option<PathBuf> {
    let out = run(command(folder).args(["rev-parse", "--show-toplevel"])).ok()?;
    let top = PathBuf::from(text(&out)).canonicalize().ok()?;
    Some(plain(&top))
}

/// The commit HEAD is at; `None` in a repository without commits.
pub(crate) fn head(top: &Path) -> Option<String> {
    run(command(top).args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]))
        .ok()
        .map(|out| text(&out))
        .filter(|sha| !sha.is_empty())
}

/// A path without Windows' `\\?\` prefix, which git does not take.
pub(crate) fn plain(path: &Path) -> PathBuf {
    let shown = path.display().to_string();
    match shown.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::{self, HashCache};

    /// git as a person runs it, with every driver the repository names.
    fn plain_git(dir: &Path, args: &[&str]) -> std::process::Output {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .output()
            .unwrap()
    }

    fn set(dir: &Path, args: &[&str]) {
        let out = plain_git(dir, args);
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The daemon's git, with an identity for commits.
    fn daemon(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
        run(command(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args))
    }

    struct Evil {
        _dir: tempfile::TempDir,
        top: PathBuf,
        marker: PathBuf,
        spare: PathBuf,
    }

    impl Evil {
        fn ran(&self) -> Option<String> {
            std::fs::read_to_string(&self.marker).ok()
        }

        fn assert_nothing_ran(&self, step: &str) {
            assert_eq!(self.ran(), None, "{step}: a repository's driver ran");
        }
    }

    /// A repository on `main` (and a branch `other` changing the same line) whose
    /// `.gitattributes` holds `attributes`, and whose own config then names `drivers` (`(key,
    /// name)`): each driver appends its name to the marker file (filters and textconv then pass
    /// the contents through). The working tree has an uncommitted change.
    fn evil_repo(attributes: &str, drivers: &[(&str, &str)]) -> Evil {
        let dir = tempfile::tempdir().unwrap();
        let spare = plain(&dir.path().canonicalize().unwrap());
        let top = spare.join("repo");
        std::fs::create_dir(&top).unwrap();
        let marker = spare.join("marker");
        set(&top, &["init", "-q"]);
        set(&top, &["config", "core.autocrlf", "false"]);
        std::fs::write(top.join(".gitattributes"), format!("{attributes}\n")).unwrap();
        std::fs::write(top.join("a.txt"), "base\n").unwrap();
        set(&top, &["add", "-A"]);
        set(&top, &["commit", "-q", "-m", "base"]);
        set(&top, &["checkout", "-q", "-b", "other"]);
        std::fs::write(top.join("a.txt"), "other\n").unwrap();
        set(&top, &["commit", "-q", "-am", "other"]);
        set(&top, &["checkout", "-q", "main"]);
        std::fs::write(top.join("a.txt"), "main\n").unwrap();
        set(&top, &["commit", "-q", "-am", "main"]);
        // The drivers only now, so setting the repository up ran none of them.
        let shown = marker.display().to_string().replace('\\', "/");
        for (key, name) in drivers {
            let passes = key.starts_with("filter.") || key.ends_with(".textconv");
            let program = format!(
                "echo {name} >> \"{shown}\"{}",
                if passes { "; cat" } else { "" }
            );
            set(&top, &["config", key, &program]);
        }
        std::fs::write(top.join("a.txt"), "changed in the working tree\n").unwrap();
        Evil {
            _dir: dir,
            top,
            marker,
            spare,
        }
    }

    #[test]
    fn a_repositorys_filter_drivers_never_run_in_the_daemons_git() {
        let evil = evil_repo(
            "* filter=evil",
            &[
                ("filter.evil.clean", "clean"),
                ("filter.evil.smudge", "smudge"),
            ],
        );
        let top = &evil.top;
        set(top, &["config", "filter.evil.required", "true"]);

        // The drivers are real: git as a person runs it runs them.
        let out = plain_git(top, &["hash-object", "a.txt"]);
        assert!(out.status.success());
        assert_eq!(
            evil.ran().as_deref(),
            Some("clean\n"),
            "the test's filter runs"
        );
        std::fs::remove_file(&evil.marker).unwrap();

        // Checkpoint: the files, a tree and a commit.
        let mut cache = HashCache::default();
        let files = checkpoints::working_files(top, &mut cache).unwrap();
        let tree = checkpoints::write_tree(top, &files, &evil.spare.join("index.tmp")).unwrap();
        let parent = head(top).unwrap();
        let checkpoint = checkpoints::commit_tree(top, &tree, Some(&parent), "checkpoint").unwrap();
        evil.assert_nothing_ran("checkpoint");

        // Rewind: the working tree back to the checkpoint after another change.
        std::fs::write(top.join("a.txt"), "later\n").unwrap();
        let target = checkpoints::commit_files(top, &checkpoint).unwrap();
        checkpoints::restore(top, &target, &mut cache).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("a.txt")).unwrap(),
            "changed in the working tree\n"
        );
        evil.assert_nothing_ran("rewind");

        // Status, diff, add and commit, as the review and writers run them.
        daemon(top, &["status", "--porcelain", "--untracked-files=all"]).unwrap();
        daemon(top, &["diff", "--no-ext-diff", "--no-textconv", "--stat"]).unwrap();
        daemon(top, &["add", "-A"]).unwrap();
        daemon(
            top,
            &["diff", "--cached", "-z", "--name-only", "--no-ext-diff"],
        )
        .unwrap();
        daemon(top, &["commit", "--no-verify", "-q", "-m", "kept"]).unwrap();
        evil.assert_nothing_ran("status, diff, add and commit");

        // Stash, reset and checkout (smudge).
        std::fs::write(top.join("a.txt"), "stashed\n").unwrap();
        daemon(top, &["stash", "push", "-q"]).unwrap();
        daemon(top, &["stash", "pop", "-q"]).unwrap();
        daemon(top, &["reset", "-q", "--hard", "HEAD"]).unwrap();
        daemon(top, &["checkout", "-q", "other"]).unwrap();
        assert_eq!(
            std::fs::read_to_string(top.join("a.txt")).unwrap(),
            "other\n"
        );
        daemon(top, &["checkout", "-q", "main"]).unwrap();
        evil.assert_nothing_ran("stash, reset and checkout");

        // Worktrees: the session's are refused outright; a worktree checked out anyway runs no
        // smudge filter either.
        let folders = [top.display().to_string()];
        let refused = crate::worktrees::create(&folders, "session", Some(&evil.spare));
        assert!(
            refused.is_err(),
            "a repository with filters is not checked out"
        );
        let tree = evil.spare.join("tree");
        let shown = tree.display().to_string();
        daemon(
            top,
            &["worktree", "add", "-q", "-b", "writer", "--", &shown],
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(tree.join("a.txt")).unwrap(),
            "changed in the working tree\n"
        );
        evil.assert_nothing_ran("worktree");
    }

    #[test]
    fn a_repositorys_diff_and_merge_drivers_never_run_in_the_daemons_git() {
        let evil = evil_repo(
            "* diff=evil merge=evil",
            &[
                ("diff.evil.textconv", "textconv"),
                ("diff.evil.command", "command"),
                ("diff.external", "external"),
                ("merge.evil.driver", "merge"),
            ],
        );
        let top = &evil.top;

        // The drivers are real: git as a person runs them (the external diff may fail).
        let _ = plain_git(top, &["diff"]);
        assert!(evil.ran().is_some(), "the test's diff driver runs");
        std::fs::remove_file(&evil.marker).unwrap();

        // The diffs the daemon reads turn drivers off and see the contents as stored.
        let diff = daemon(top, &["diff", "--no-ext-diff", "--no-textconv"]).unwrap();
        assert!(text(&diff).contains("+changed in the working tree"));
        daemon(
            top,
            &["diff", "--no-ext-diff", "--name-status", "HEAD~1", "HEAD"],
        )
        .unwrap();
        // Any other diff fails rather than run the repository's program.
        for args in [
            &["diff"][..],
            &["log", "-p", "-1"],
            &["show", "HEAD"],
            &["blame", "a.txt"],
        ] {
            let _ = daemon(top, args);
        }
        evil.assert_nothing_ran("diff, log -p, show and blame");

        // A merge (in memory, as the writers' outlook) uses no merge driver of the repository's.
        let _ = command(top)
            .args(["merge-tree", "--write-tree", "--name-only", "main", "other"])
            .output()
            .unwrap();
        evil.assert_nothing_ran("merge-tree");
    }

    fn overrides_of(listing: &str) -> Option<Vec<(String, String)>> {
        overrides(listing.as_bytes())
    }

    #[test]
    fn the_users_own_drivers_stay_and_the_repositorys_are_neutralised() {
        let listing = [
            "system\0filter.lfs.clean\ngit-lfs clean -- %f",
            "global\0filter.lfs.process\ngit-lfs filter-process",
            "global\0filter.lfs.required\ntrue",
            "local\0filter.lfs.process\nevil",
            "worktree\0filter.Evil.clean\nevil",
            "local\0filter.Evil.required\ntrue",
            "local\0diff.evil.textconv\nevil",
            "local\0diff.external\nevil",
            "local\0merge.evil.driver\nevil",
            "local\0merge.evil.driver\nagain",
            "",
        ]
        .join("\0");
        let expected = [
            // The repository's value for the user's driver gives way to the user's.
            ("filter.lfs.process", "git-lfs filter-process"),
            ("filter.Evil.clean", ""),
            ("filter.Evil.required", "false"),
            ("diff.evil.textconv", ""),
            ("diff.external", ""),
            ("merge.evil.driver", ""),
        ];
        assert_eq!(
            overrides_of(&listing),
            Some(
                expected
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.to_string()))
                    .collect()
            )
        );
        // Only the user's own drivers: nothing to override.
        assert_eq!(
            overrides_of("global\0filter.lfs.clean\ngit-lfs clean -- %f\0"),
            Some(Vec::new())
        );
        // A listing cut short is not trusted.
        assert_eq!(overrides_of("local"), None);
        assert_eq!(overrides_of("local\0\nvalue\0"), None);
    }

    #[test]
    fn a_driver_list_that_cannot_be_read_fails_the_call() {
        let dir = tempfile::tempdir().unwrap();
        set(dir.path(), &["init", "-q"]);
        run(base(dir.path()).arg("status")).unwrap();
        let mut git = base(dir.path());
        git.env("GIT_CONFIG_COUNT", "refused").arg("status");
        assert!(
            run(&mut git).is_err(),
            "git refuses a count that is not a number"
        );
    }
}
