//! The git checkouts under a session's folders, for matching a pull request's repository to a
//! session whose folder is a parent of many repositories (`D:/Git Repositories`, a worktree
//! root).
//!
//! Discovery only answers "may this session bind a pull request of that repository": a
//! checkout under the session's own folders is a repository the session can reach. It never
//! binds anything. A pull request is bound only to the session that is named for it (the one
//! that opened it, or the one the user attaches it to), so a repository found here is never
//! pinned to the other sessions of the environment.
//!
//! The walk is lazy (it runs on the first question about a folder), bounded ([`Limits`]),
//! skips hidden folders, `node_modules`, `target` and links, does not enter a checkout it
//! found, and is cached for [`CACHE_FOR`]. The checkouts' remotes are read one at a time, only
//! as far as a question needs, and remembered.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How far and how wide a walk goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Limits {
    /// Folders below the session's folder that are entered (1 is its children).
    pub depth: usize,
    /// Checkouts kept; the walk stops there.
    pub checkouts: usize,
    /// Folders listed in all; the walk stops there.
    pub folders: usize,
}

impl Limits {
    pub(crate) const DEFAULT: Limits = Limits {
        depth: 3,
        checkouts: 64,
        folders: 4000,
    };
}

/// How long a walk's answer is kept before the folder is walked again.
const CACHE_FOR: Duration = Duration::from_secs(30);
/// Folders never entered besides hidden ones.
const SKIPPED: [&str; 2] = ["node_modules", "target"];

/// What a walk found under one folder.
#[derive(Debug)]
pub(crate) struct Found {
    pub checkouts: Vec<Checkout>,
    /// A limit stopped the walk, so there may be more.
    pub truncated: bool,
    at: Instant,
}

/// One checkout (a repository or a linked worktree) and, once read, its GitHub repository.
#[derive(Debug)]
pub(crate) struct Checkout {
    pub path: PathBuf,
    repo: OnceLock<Option<String>>,
}

impl Checkout {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            repo: OnceLock::new(),
        }
    }

    /// The GitHub repository `origin` names; a linked worktree reads its repository's config.
    pub(crate) fn repo(&self) -> Option<&str> {
        self.repo
            .get_or_init(|| super::url::origin_repo(&self.path))
            .as_deref()
    }
}

/// Walks `root` within `limits`. An error when `root` cannot be listed at all.
pub(crate) fn walk(root: &Path, limits: Limits) -> Result<Found, String> {
    let mut found = Found {
        checkouts: Vec::new(),
        truncated: false,
        at: Instant::now(),
    };
    // A folder that is itself a checkout is the session's own repository, not a parent of any.
    if root.join(".git").exists() {
        return Ok(found);
    }
    let mut listed = 0usize;
    let mut level = vec![root.to_path_buf()];
    for depth in 0..limits.depth {
        let mut next = Vec::new();
        for folder in level {
            if listed >= limits.folders {
                found.truncated = true;
                return Ok(found);
            }
            listed += 1;
            let entries = match std::fs::read_dir(&folder) {
                Ok(entries) => entries,
                // The root itself must be readable; a child that is not is skipped.
                Err(error) if depth == 0 => {
                    return Err(format!("{} cannot be listed: {error}", folder.display()));
                }
                Err(_) => continue,
            };
            let mut children: Vec<PathBuf> = entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter(|entry| !skipped(&entry.file_name().to_string_lossy()))
                .map(|entry| entry.path())
                .collect();
            children.sort();
            for child in children {
                // `.git` is a folder in a repository and a file in a linked worktree.
                if child.join(".git").exists() {
                    if found.checkouts.len() >= limits.checkouts {
                        found.truncated = true;
                        return Ok(found);
                    }
                    found.checkouts.push(Checkout::new(child));
                } else {
                    next.push(child);
                }
            }
        }
        level = next;
    }
    // Folders left to enter past the depth limit mean there may be more.
    found.truncated |= !level.is_empty();
    Ok(found)
}

fn skipped(name: &str) -> bool {
    name.starts_with('.') || SKIPPED.iter().any(|s| name.eq_ignore_ascii_case(s))
}

type Cache = Mutex<HashMap<(PathBuf, Limits), Arc<Found>>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// A walk that found nothing for a repository is trusted for this long, so a repository cloned
/// moments ago is found by the next question after it.
const MISS_FOR: Duration = Duration::from_secs(3);

/// The cached walk of `root` when it is younger than `max_age`, else a fresh one. The cache is
/// kept per `limits`.
fn found_under(root: &Path, limits: Limits, max_age: Duration) -> Result<Arc<Found>, String> {
    let key = (root.to_path_buf(), limits);
    if let Some(known) = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .filter(|known| known.at.elapsed() < max_age)
    {
        return Ok(Arc::clone(known));
    }
    let fresh = Arc::new(walk(root, limits)?);
    let mut cache = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Old answers go, so the cache cannot grow without bound.
    cache.retain(|_, known| known.at.elapsed() < CACHE_FOR);
    cache.insert(key, Arc::clone(&fresh));
    Ok(fresh)
}

/// The branch a checkout is on, when it is on one.
fn branch_of(path: &Path) -> Option<String> {
    let mut command = crate::safe_git::command(path);
    command.args(["symbolic-ref", "--short", "-q", "HEAD"]);
    let output = crate::safe_git::run(&mut command).ok()?;
    let branch = crate::safe_git::text(&output);
    (!branch.is_empty()).then_some(branch)
}

/// The checkout under `root` whose `origin` is `repo`, with whether the walk was cut short (so
/// the caller can say the repository may be deeper). Among checkouts of one repository (a clone
/// and its worktrees) the one on branch `prefer` wins, else the first by path. A cached walk
/// that has no such checkout is walked again when it is more than [`MISS_FOR`] old.
pub(crate) fn checkout_of(
    root: &Path,
    repo: &str,
    prefer: Option<&str>,
    limits: Limits,
) -> (Option<PathBuf>, bool) {
    for max_age in [CACHE_FOR, MISS_FOR] {
        let Ok(found) = found_under(root, limits, max_age) else {
            return (None, false);
        };
        let hits: Vec<&Checkout> = found
            .checkouts
            .iter()
            .filter(|checkout| {
                checkout
                    .repo()
                    .is_some_and(|r| r.eq_ignore_ascii_case(repo))
            })
            .collect();
        let chosen = prefer
            .filter(|_| hits.len() > 1)
            .and_then(|want| {
                hits.iter()
                    .find(|checkout| branch_of(&checkout.path).as_deref() == Some(want))
            })
            .or(hits.first());
        if let Some(checkout) = chosen {
            return (Some(checkout.path.clone()), found.truncated);
        }
        if found.at.elapsed() < MISS_FOR {
            return (None, found.truncated);
        }
    }
    (None, false)
}

#[cfg(test)]
mod tests;
