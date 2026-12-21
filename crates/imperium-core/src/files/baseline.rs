//! `files.baseline`: a file as it was before the session's agents changed it.
//!
//! The text is the file at the session's last checkpoint of its repository (a checkpoint holds
//! the working tree as it was before a turn), else at `HEAD`, else there is none (a new file).
//! The path is the final path of the judged open, so a link inside a root is judged where it
//! leads, and the repository is the one that holds that place.

use std::path::{Path, PathBuf};

use imperium_protocol::methods::{BaselineSource, FilesBaselineResult};

use crate::safe_git::{self, command, run};
use crate::state::DaemonState;

/// `path` below `top` as a `/`-separated relative path, comparing the way the platform's
/// volumes do.
fn below(path: &Path, top: &Path) -> Option<String> {
    let fold = cfg!(any(windows, target_os = "macos"));
    let shown = |p: &Path| {
        imperium_tools::file_locks::plain(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let (path, top) = (shown(path), shown(top));
    let (comparable_path, comparable_top) = if fold {
        (path.to_lowercase(), top.to_lowercase())
    } else {
        (path.clone(), top.clone())
    };
    let rest = comparable_path.strip_prefix(&comparable_top)?;
    let rest = rest.strip_prefix('/')?;
    // The same length in the original spelling (lower-casing may change byte lengths, so
    // count by characters).
    let skip = path.chars().count() - rest.chars().count();
    Some(path.chars().skip(skip).collect())
}

fn text_of(bytes: Vec<u8>) -> Option<String> {
    let skip = if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        3
    } else {
        0
    };
    String::from_utf8(bytes[skip..].to_vec()).ok()
}

/// The baseline of the file at `final_path` (which may not exist).
pub(super) fn baseline(
    state: &DaemonState,
    session_id: &str,
    final_path: &Path,
) -> FilesBaselineResult {
    let checkpoints = state.checkpoints_of(session_id);
    let tops: Vec<PathBuf> = checkpoints
        .as_ref()
        .map(|checkpoints| checkpoints.repositories())
        .unwrap_or_default();
    let top = tops
        .iter()
        .filter(|top| below(final_path, top).is_some())
        .max_by_key(|top| top.components().count())
        .cloned()
        .or_else(|| {
            let folder = final_path.parent()?;
            safe_git::toplevel(folder).filter(|top| below(final_path, top).is_some())
        });
    let none = FilesBaselineResult {
        source: BaselineSource::None,
        text: None,
        agent_changed_this_session: false,
    };
    let Some(top) = top else {
        return none;
    };
    let Some(rel) = below(final_path, &top).filter(|rel| crate::checkpoints::safe_relative(rel))
    else {
        return none;
    };
    let changed = checkpoints
        .as_ref()
        .is_some_and(|checkpoints| checkpoints.touched_in(&top, &rel));
    if let Some(held) = checkpoints
        .as_ref()
        .and_then(|checkpoints| checkpoints.baseline_of(&top, &rel))
    {
        return match held {
            Some(bytes) => FilesBaselineResult {
                source: BaselineSource::Checkpoint,
                text: text_of(bytes),
                agent_changed_this_session: changed,
            },
            None => FilesBaselineResult {
                agent_changed_this_session: changed,
                ..none
            },
        };
    }
    match run(command(&top).args(["show", &format!("HEAD:{rel}")])) {
        Ok(bytes) => FilesBaselineResult {
            source: BaselineSource::Head,
            text: text_of(bytes),
            agent_changed_this_session: changed,
        },
        Err(_) => FilesBaselineResult {
            agent_changed_this_session: changed,
            ..none
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_below_a_repository_is_relative_to_it() {
        let top = Path::new(if cfg!(windows) {
            r"C:\work\repo"
        } else {
            "/work/repo"
        });
        let file = top.join("src").join("a.rs");
        assert_eq!(below(&file, top).as_deref(), Some("src/a.rs"));
        assert_eq!(below(top, top), None);
        let sibling = top.with_file_name("repo2").join("a.rs");
        assert_eq!(below(&sibling, top), None);
    }
}
