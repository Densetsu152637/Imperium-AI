//! Listing worktrees and comparing them with their base.

use super::*;

/// One worktree git lists for a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    /// The folder, as git spells it.
    pub(crate) path: String,
    /// The commit HEAD is at.
    pub(crate) head: Option<String>,
    /// The branch checked out (short name); `None` when detached.
    pub(crate) branch: Option<String>,
    /// Whether it is the repository's main checkout (git lists it first).
    pub(crate) main: bool,
}

/// The worktrees of the repository `repo` is in (its main checkout first), without those whose
/// folder is gone (prunable) and bare repositories.
pub(crate) fn listed(repo: &Path) -> Result<Vec<Listed>, String> {
    let text = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut found = Vec::new();
    for (index, block) in text.split("\n\n").enumerate() {
        let mut path = None;
        let mut head = None;
        let mut branch = None;
        let mut skip = false;
        for line in block.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(folder) = line.strip_prefix("worktree ") {
                path = Some(folder.to_string());
            } else if let Some(sha) = line.strip_prefix("HEAD ") {
                head = Some(sha.to_string()).filter(|sha| sha.chars().any(|c| c != '0'));
            } else if let Some(name) = line.strip_prefix("branch ") {
                branch = Some(name.strip_prefix("refs/heads/").unwrap_or(name).to_string());
            } else if line == "bare" || line.starts_with("prunable") {
                skip = true;
            }
        }
        if let Some(path) = path
            && !skip
        {
            found.push(Listed {
                path,
                head,
                branch,
                main: index == 0,
            });
        }
    }
    Ok(found)
}

/// Whether the worktree at `tree` has uncommitted changes or untracked files (a folder that
/// cannot be read counts as dirty).
pub(crate) fn is_dirty(tree: &Path) -> bool {
    if !tree.is_dir() {
        return false;
    }
    crate::safe_git::run(&mut crate::safe_git::status(tree))
        .map_or(true, |status| !crate::safe_git::text(&status).is_empty())
}

/// The commit a worktree's base line is at now, per `worktrees.base`: the remote's default
/// branch, a named ref, or the repository's own `HEAD`.
pub(crate) fn base_tip(repo: &Path, base: &str) -> Option<String> {
    match start_point(repo, base) {
        Ok(Some(commit)) => Some(commit),
        _ => git(repo, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .ok()
            .filter(|sha| !sha.is_empty()),
    }
}

/// How far the commit `head` is ahead of and behind `target`, counted in `repo` (commits `head`
/// has that `target` lacks, and the other way round); `None` when git could not count them.
pub(crate) fn divergence(repo: &Path, target: &str, head: &str) -> Option<(u32, u32)> {
    let counts = git(
        repo,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{target}...{head}"),
        ],
    )
    .ok()?;
    let mut numbers = counts.split_whitespace().map(|n| n.parse::<u32>().ok());
    let behind = numbers.next().flatten()?;
    let ahead = numbers.next().flatten()?;
    Some((ahead, behind))
}

/// The best common ancestor of two commits.
pub(crate) fn merge_base(repo: &Path, one: &str, other: &str) -> Option<String> {
    git(repo, &["merge-base", one, other])
        .ok()
        .filter(|sha| !sha.is_empty())
}
