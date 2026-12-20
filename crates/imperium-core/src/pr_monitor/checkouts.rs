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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

fn cache() -> &'static Mutex<HashMap<PathBuf, Arc<Found>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Found>>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// The cached or fresh walk of `root`.
pub(crate) fn found_under(root: &Path, limits: Limits) -> Result<Arc<Found>, String> {
    if let Some(known) = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(root)
        .filter(|known| known.at.elapsed() < CACHE_FOR)
    {
        return Ok(Arc::clone(known));
    }
    let fresh = Arc::new(walk(root, limits)?);
    let mut cache = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Old answers of other folders go, so the cache cannot grow without bound.
    cache.retain(|_, known| known.at.elapsed() < CACHE_FOR);
    cache.insert(root.to_path_buf(), Arc::clone(&fresh));
    Ok(fresh)
}

/// The first checkout under `root` whose `origin` is `repo`, with whether the walk was cut
/// short (so the caller can say the repository may be deeper).
pub(crate) fn checkout_of(root: &Path, repo: &str, limits: Limits) -> (Option<PathBuf>, bool) {
    let Ok(found) = found_under(root, limits) else {
        return (None, false);
    };
    let hit = found
        .checkouts
        .iter()
        .find(|checkout| {
            checkout
                .repo()
                .is_some_and(|r| r.eq_ignore_ascii_case(repo))
        })
        .map(|checkout| checkout.path.clone());
    (hit, found.truncated)
}

#[cfg(test)]
mod tests;
