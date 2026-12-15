//! Committing the changed files, behind the repository-config checks.

use super::*;

/// A commit message for the changes: the session's title (written by its model) as the
/// subject, else one made from the files, and the files in the body.
pub(crate) fn suggested_message(title: &str, paths: &[String]) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = paths
        .iter()
        .map(|path| path.rsplit('/').next().unwrap_or(path))
        .collect();
    let subject = match title.trim() {
        "" if names.len() <= 3 => format!("Update {}", names.join(", ")),
        "" => format!(
            "Update {} and {} more files",
            names[..2].join(", "),
            names.len() - 2
        ),
        title => title.to_string(),
    };
    let mut message = subject;
    message.push_str("\n\n");
    for path in paths {
        message.push_str(&format!("- {path}\n"));
    }
    message
}

/// Keys in a repository's own config that make `git add`, `git commit`, or a checkout run a
/// program (lower case, as git compares them). Hooks and fsmonitor are not among them: every
/// daemon git call turns those off itself.
///
/// A conditional include (`includeIf.<condition>.path`, any condition) is refused too: git
/// started in another folder or on another branch (the checkout `worktree add` runs in the new
/// worktree) reads config that a listing here does not see, so what it names cannot be checked
/// or neutralised in advance. Telling the harmless ones apart would mean resolving the included
/// file's path as git does (relative to the including file, `~`, `%(prefix)`), and a mistake
/// there runs a program; repositories rarely set these in their own config.
pub(crate) const COMMIT_REFUSED: &str = r"^(filter\..+\.(clean|smudge|process)|gpg\..*program|gpg\.ssh\.defaultkeycommand|includeif\..+)$";

/// Keys that also make `git push` or `gh` run a program, reach a transport, or answer for
/// credentials: the commit keys plus these.
pub(crate) const PUSH_REFUSED: &str = r"^(filter\..+\.(clean|smudge|process)|gpg\..*program|gpg\.ssh\.defaultkeycommand|core\.(hookspath|sshcommand|gitproxy|askpass|fsmonitor|alternaterefscommand)|credential\..*|remote\..+\.(receivepack|uploadpack|vcs|proxy|proxyauthmethod)|url\..+\.(insteadof|pushinsteadof)|protocol\..*|http\..*|includeif\..+)$";

/// Keys that make the auto-fix push run a program, answer for credentials or route the transport
/// through a place the repository chose (`http.*`, `remote.<name>.proxy`). The daemon's git
/// calls override `core.hooksPath` and `core.fsmonitor` themselves, and the remote is the one the
/// user's checkout names (its `insteadOf` rewrites included), so those are not refused here.
pub(crate) const AUTOFIX_PUSH_REFUSED: &str = r"^(filter\..+\.(clean|smudge|process)|merge\..+\.driver|gpg\..*program|gpg\.ssh\.defaultkeycommand|core\.(sshcommand|gitproxy|askpass|alternaterefscommand)|credential\..*|remote\..+\.(receivepack|uploadpack|vcs|proxy|proxyauthmethod)|protocol\..*|http\..*|includeif\..+)$";

/// Which list a step checks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// A checkout (`worktree add`): the commit list, without the signing check.
    Checkout,
    Commit,
    Push,
    /// The auto-fix push ([`AUTOFIX_PUSH_REFUSED`]).
    AutofixPush,
}

/// Refuses a repository whose own config (`.git/config` with its includes, and the worktree's
/// config) has any key the step's list names ([`COMMIT_REFUSED`], [`PUSH_REFUSED`]), or, for a
/// commit, turns on signing that the user's global config does not or has a populated
/// submodule whose own config sets drivers ([`crate::safe_git::check_submodules`]): those would
/// run programs (or reach places) a repository chose, and Imperium runs nothing a repository's config names.
/// The user's global config applies as usual. `what` says what to do instead.
pub(crate) fn check_repository_config(top: &Path, step: Step, what: &str) -> Result<(), String> {
    let pattern = match step {
        Step::Commit | Step::Checkout => COMMIT_REFUSED,
        Step::Push => PUSH_REFUSED,
        Step::AutofixPush => AUTOFIX_PUSH_REFUSED,
    };
    let mut found = Vec::new();
    for scope in ["--local", "--worktree"] {
        if let Ok(out) = run(command(top).args([
            "config",
            scope,
            "--includes",
            "--name-only",
            "--get-regexp",
            pattern,
        ])) {
            found.extend(String::from_utf8_lossy(&out).lines().map(str::to_string));
        }
    }
    // Signing the repository turned on, which the user did not turn on for themselves.
    let signs = |scope: &str| {
        run(command(top).args([
            "config",
            scope,
            "--includes",
            "--type=bool",
            "--get",
            "commit.gpgsign",
        ]))
        .is_ok_and(|out| text(&out) == "true")
    };
    if step == Step::Commit
        && (signs("--local") || signs("--worktree"))
        && !signs("--global")
        && !signs("--system")
    {
        found.push("commit.gpgsign".into());
    }
    found.dedup();
    // `add` and `commit` look into a populated submodule with git run inside it, which reads
    // the submodule's own config and so its drivers.
    if found.is_empty()
        && step == Step::Commit
        && let Err(submodule) = crate::safe_git::check_submodules(top)
    {
        return Err(format!(
            "{submodule}, which could make git run programs the repository chose; Imperium \
             does not run them, so {what} from a terminal"
        ));
    }
    if found.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "this repository's own config sets {}, which could make git run programs or reach \
             places the repository chose; Imperium does not run them, so {what} from a terminal",
            found.join(", ")
        ))
    }
}

/// `session.review_commit`: commits the files the session changed since the review's
/// checkpoint, in one repository, as they now are (rejected hunks are already reverted).
pub(crate) fn commit(
    state: &DaemonState,
    params: &SessionReviewCommitParams,
) -> Result<SessionReviewCommitResult, String> {
    let allowed = permitted(state, &params.session_id, COMMIT_TOOL)?;
    idle(state, &params.session_id)?;
    let context = context(state, &params.session_id, params.since)?
        .ok_or("this session has no checkpoints")?;
    let (index, repo) = find_repo(&context, &params.repo)?;
    // Everything the session changed since the checkpoint, as it now is: accepted hunks kept,
    // rejected ones already reverted, unreviewed ones included.
    let paths = session_paths(repo, &repo.checkpoint);
    if paths.is_empty() {
        return Err("the session changed nothing to commit in this repository".into());
    }
    if !allowed && !params.confirmed {
        return Ok(SessionReviewCommitResult {
            needs_confirmation: true,
            files: paths,
            ..SessionReviewCommitResult::default()
        });
    }
    if params.message.trim().is_empty() {
        return Err("a commit message is needed".into());
    }
    check_repository_config(&repo.top, Step::Commit, "commit")?;
    // A file git never knew that is gone again has nothing to commit (and git would refuse the
    // path).
    let known = run(command(&repo.top).args(["ls-files", "-z"]))?;
    let known: BTreeSet<&[u8]> = known.split(|byte| *byte == 0).collect();
    let paths: Vec<String> = paths
        .into_iter()
        .filter(|path| repo.working.contains_key(path) || known.contains(path.as_bytes()))
        .collect();
    if paths.is_empty() {
        return Err("the session changed nothing to commit in this repository".into());
    }
    // `add` stages the session's files; if anything after it fails, the index goes back to
    // exactly what it was, so changes the user had staged in those files are not lost.
    let snapshot = IndexSnapshot::take(&repo.top);
    let committed = (|| -> Result<(), String> {
        let mut add = command(&repo.top);
        add.args(["add", "-A", "--"]).args(&paths);
        run(&mut add)?;
        let mut staged = command(&repo.top);
        staged
            .args([
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--",
            ])
            .args(&paths);
        if run(&mut staged).is_ok() {
            return Err("nothing to commit: these changes are already committed".into());
        }
        let mut commit = command(&repo.top);
        commit
            .args([
                "commit",
                "--no-verify",
                "--quiet",
                "-m",
                &params.message,
                "--",
            ])
            .args(&paths);
        run(&mut commit).map(|_| ())
    })();
    if let Err(error) = committed {
        // The index goes back; if it cannot, the error says so rather than hiding it.
        return Err(match snapshot.restore() {
            Ok(()) => error,
            Err(note) => format!("{error} (and the index could not be put back: {note})"),
        });
    }
    let head = safe_git::head(&repo.top).unwrap_or_default();
    // What was committed is reviewed: the base becomes the working tree.
    let mut files = repo.base.clone();
    for path in &paths {
        match repo.working.get(path) {
            Some(entry) => files.insert(path.clone(), entry.clone()),
            None => files.remove(path),
        };
    }
    set_base(state, &params.session_id, &context, index, repo, &files)?;
    Ok(SessionReviewCommitResult {
        committed: true,
        needs_confirmation: false,
        commit: Some(head),
        files: paths,
    })
}

/// A copy of a repository's index file, to put back when a step that stages files fails.
pub(super) struct IndexSnapshot {
    pub(super) path: Option<PathBuf>,
    /// The index file's bytes; `None` when there was no index file.
    pub(super) bytes: Option<Vec<u8>>,
}

impl IndexSnapshot {
    pub(super) fn take(top: &Path) -> Self {
        let mut locate = command(top);
        locate.args(["rev-parse", "--git-path", "index"]);
        let path = run(&mut locate)
            .ok()
            .and_then(|out| String::from_utf8(out).ok())
            .map(|path| top.join(path.trim()));
        let bytes = path.as_ref().and_then(|path| std::fs::read(path).ok());
        Self { path, bytes }
    }

    /// Puts the index back: the saved bytes are written to a file beside it and renamed over it,
    /// so a failure part-way leaves the index as it is rather than half written; an index that
    /// did not exist is removed.
    pub(super) fn restore(self) -> Result<(), String> {
        let Some(path) = self.path else {
            return Ok(());
        };
        match self.bytes {
            Some(bytes) => {
                let temporary = path.with_file_name("index.imperium-restore");
                std::fs::write(&temporary, bytes)
                    .and_then(|()| std::fs::rename(&temporary, &path))
                    .map_err(|error| {
                        let _ = std::fs::remove_file(&temporary);
                        format!("{}: {error}", path.display())
                    })
            }
            None => match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(format!("{}: {error}", path.display()))
                }
                _ => Ok(()),
            },
        }
    }
}
