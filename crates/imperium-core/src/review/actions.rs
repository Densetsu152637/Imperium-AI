//! The review pane's calls: listing files and accepting or rejecting hunks.

use super::*;

/// `session.review`.
pub(crate) fn review(
    state: &DaemonState,
    params: &SessionReviewParams,
) -> Result<SessionReviewResult, String> {
    let Some(context) = context(state, &params.session_id, params.since)? else {
        return Ok(SessionReviewResult {
            available: false,
            reason: Some(
                crate::checkpoints::list(state, &params.session_id)?
                    .reason
                    .unwrap_or_else(|| "this session has no checkpoints".into()),
            ),
            ..SessionReviewResult::default()
        });
    };
    let mut files = Vec::new();
    for repo in &context.repos {
        for path in changed_paths(repo) {
            files.push(review_file(repo, &path)?);
        }
    }
    let repos = state
        .checkpoints_of(&params.session_id)
        .map(|checkpoints| {
            checkpoints
                .repositories()
                .iter()
                .map(|top| top.display().to_string())
                .collect()
        })
        .unwrap_or_default();
    Ok(SessionReviewResult {
        available: true,
        reason: None,
        since: (context.since > 0).then_some(context.since),
        checkpoints: context.checkpoints,
        files,
        suggested_message: context.suggested_message,
        repos,
        gh: find_gh(state).is_some(),
    })
}

pub(super) fn find_repo<'a>(
    context: &'a Context,
    repo: &str,
) -> Result<(usize, &'a RepoReview), String> {
    let wanted = PathBuf::from(repo);
    context
        .repos
        .iter()
        .enumerate()
        .find(|(_, candidate)| candidate.top == wanted)
        .ok_or_else(|| format!("{repo} is not one of the session's repositories"))
}

/// Applies (accept: the base takes the hunk) or reverts (reject: the working text loses it) the
/// hunk named `id`, using the diff's own lines, so the ranges match whatever line endings the
/// text has. Returns the side's new text.
pub(super) fn apply_hunk(
    path: &str,
    old: &str,
    new: &str,
    id: &str,
    action: ReviewAction,
) -> Result<String, String> {
    let diff = TextDiff::configure()
        .algorithm(similar::Algorithm::RawMyers)
        .diff_lines(old, new);
    let found = hunks_of(&diff)
        .into_iter()
        .find(|hunk| hunk_id(path, hunk) == id)
        .ok_or("that hunk has changed since it was shown; review the file again")?;
    let old_lines: Vec<&str> = diff.iter_old_slices().collect();
    let new_lines: Vec<&str> = diff.iter_new_slices().collect();
    let parts: [&[&str]; 3] = match action {
        ReviewAction::Accept => [
            &old_lines[..found.old.start],
            &new_lines[found.new.clone()],
            &old_lines[found.old.end..],
        ],
        ReviewAction::Reject => [
            &new_lines[..found.new.start],
            &old_lines[found.old.clone()],
            &new_lines[found.new.end..],
        ],
    };
    Ok(parts.concat().concat())
}

/// Hashes `bytes` into the repository as they are.
pub(super) fn store(top: &Path, bytes: Vec<u8>) -> Result<String, String> {
    run_with_input(
        command(top).args(["hash-object", "-w", "--no-filters", "--stdin"]),
        bytes,
    )
    .map(|out| text(&out))
}

/// `session.review_hunk`: accepts a hunk (it joins the review base) or rejects it (it is
/// reverted in the working tree). `hunk: "file"` acts on the whole file (the only choice for a
/// binary file).
pub(crate) fn act_on_hunk(
    state: &DaemonState,
    params: &SessionReviewHunkParams,
) -> Result<SessionReviewHunkResult, String> {
    idle(state, &params.session_id)?;
    let context = context(state, &params.session_id, params.since)?
        .ok_or("this session has no checkpoints")?;
    if context.since == 0 {
        return Err("the session has changed nothing yet".into());
    }
    let (index, repo) = find_repo(&context, &params.repo)?;
    let path = params.path.as_str();
    if !safe_relative(path) {
        return Err(format!("{path}: not a path inside the repository"));
    }
    if !repo.touched.contains(path) {
        return Err(format!("{path} was not changed by this session's turns"));
    }
    let (base, working) = (repo.base.get(path), repo.working.get(path));
    if base == working {
        return Err(format!("{path} has no changes to review"));
    }
    // What the changing side's entry becomes: `None` removes the file.
    let result: Option<Entry> = if let Some(id) = params.hunk.strip_prefix("file:") {
        // The whole file, as it was when shown: accepting takes the working entry (contents
        // and mode) into the base, rejecting puts the base's back.
        if id != file_id(path, base, working) {
            return Err(format!(
                "{path} has changed since it was shown; review it again"
            ));
        }
        match params.action {
            ReviewAction::Accept => working.cloned(),
            ReviewAction::Reject => base.cloned(),
        }
    } else {
        let Some((old, new)) = texts(contents(&repo.top, base)?, contents(&repo.top, working)?)
        else {
            return Err(format!(
                "{path} is binary or large: accept or reject the whole file"
            ));
        };
        let joined = apply_hunk(path, &old, &new, &params.hunk, params.action)?;
        // A file only one side has, emptied, is removed rather than left empty.
        let one_sided = match params.action {
            ReviewAction::Accept => working.is_none(),
            ReviewAction::Reject => base.is_none(),
        };
        if one_sided && joined.is_empty() {
            None
        } else {
            Some(Entry {
                mode: result_mode(params.action, base, working),
                sha: store(&repo.top, joined.into_bytes())?,
            })
        }
    };
    match params.action {
        ReviewAction::Accept => {
            let mut files = repo.base.clone();
            match result {
                Some(entry) => files.insert(path.to_string(), entry),
                None => files.remove(path),
            };
            set_base(state, &params.session_id, &context, index, repo, &files)?;
        }
        ReviewAction::Reject => {
            // The file's lock is held while it is rewritten, as every writer's is.
            let _lock = imperium_tools::file_locks::key_for(&repo.top.join(path))
                .ok()
                .map(|key| imperium_tools::file_locks::lock_many_blocking(&[key]));
            match result {
                Some(entry) => {
                    write_file(&repo.top, path, &entry)?;
                }
                None => {
                    remove_file(&repo.top, path)?;
                }
            }
        }
    }
    // The file as it now is.
    let after = context_after(state, &params.session_id, context.since, &repo.top)?;
    let file = if changed_paths(&after).iter().any(|changed| changed == path) {
        Some(review_file(&after, path)?)
    } else {
        None
    };
    Ok(SessionReviewHunkResult { file })
}

/// One repository's review read again.
pub(super) fn context_after(
    state: &DaemonState,
    session_id: &str,
    since: u32,
    top: &Path,
) -> Result<RepoReview, String> {
    let context = context(state, session_id, Some(since))?.ok_or("no checkpoints")?;
    context
        .repos
        .into_iter()
        .find(|repo| repo.top == top)
        .ok_or_else(|| "the repository left the review".to_string())
}

/// Makes `files` the review base of the `index`th repository.
pub(super) fn set_base(
    state: &DaemonState,
    session_id: &str,
    context: &Context,
    index: usize,
    repo: &RepoReview,
    files: &Files,
) -> Result<(), String> {
    let dir = crate::checkpoints::records_dir(state.data_dir(), session_id);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let tree = write_tree(&repo.top, files, &dir.join("review-index.tmp"))?;
    let commit = commit_tree(
        &repo.top,
        &tree,
        Some(&repo.base_commit),
        &format!("Imperium review of session {session_id}"),
    )?;
    run(command(&repo.top).args(["update-ref", &base_ref(session_id, index), &commit]))?;
    let mut saved = load(state, session_id, context.since);
    saved.bases.insert(repo.top.display().to_string(), commit);
    save(state, session_id, &saved)
}

/// Refuses changes while a turn runs: the agent may be writing the same files.
pub(super) fn idle(state: &DaemonState, session_id: &str) -> Result<(), String> {
    if state
        .checkpoints_of(session_id)
        .is_some_and(|checkpoints| checkpoints.turn_running())
    {
        return Err("a turn is running; wait for it to finish or stop it first".into());
    }
    Ok(())
}

/// What the permission rules say about `tool` for the session: `None` when they say ask.
pub(crate) fn permitted(state: &DaemonState, session_id: &str, tool: &str) -> Result<bool, String> {
    let session = state
        .session(session_id)
        .ok_or_else(|| format!("no running session {session_id}"))?;
    match session
        .workspace()
        .permissions()
        .evaluate(tool, &Target::Other)
    {
        Some(RuleAction::Deny) => Err(format!("a permission rule denies {tool}")),
        Some(RuleAction::Allow) => Ok(true),
        Some(RuleAction::Ask) | None => Ok(false),
    }
}
