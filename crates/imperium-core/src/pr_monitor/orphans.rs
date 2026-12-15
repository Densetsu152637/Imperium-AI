//! Pull requests nothing follows any more while auto-merge is still on at GitHub: the turn-off
//! list, its file and its retries.

use crate::DaemonState;
use imperium_github::{AutoMerge, GitHub, split_repo};
use imperium_protocol::methods::{AUTOFIX_EVENT, AutofixEventParams};
use serde_json::Value;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Instant;

use super::poll::backoff;
use super::status::clean;
use super::{
    ERROR_CHARS, MAX_ORPHANS, ORPHAN_RETRY, ORPHANS_FILE, Orphan, Orphans, PrMonitor, Retry, key_of,
};

impl PrMonitor {
    /// Hands a pull request that is no longer followed to the turn-off list, which is saved in the
    /// data folder before anything is sent, and wakes the poller to work through it. The poller
    /// retries a failed turn-off with a growing wait, also after a restart, and tells the user
    /// once that it could not be turned off yet ([`Self::retry_orphans`]).
    pub(super) fn disown(&self, state: &DaemonState, orphan: Orphan) {
        {
            let mut orphans = self.orphans(state);
            orphans
                .list
                .retain(|retry| !retry.orphan.matches(&orphan.repo, orphan.number));
            orphans.list.push(Retry {
                orphan,
                attempts: 0,
                next_at: Instant::now(),
                told: false,
            });
            if orphans.list.len() > MAX_ORPHANS {
                let dropped = orphans.list.len() - MAX_ORPHANS;
                orphans.list.drain(..dropped);
                tracing::warn!(
                    dropped,
                    "the auto-merge turn-off list is full: the oldest entries were dropped"
                );
            }
            save_orphans(state, &orphans);
        }
        self.kick.notify_one();
    }

    /// The turn-off list, read from the data folder the first time it is needed.
    pub(super) fn orphans(&self, state: &DaemonState) -> MutexGuard<'_, Orphans> {
        let mut orphans = self.orphans.lock().unwrap_or_else(PoisonError::into_inner);
        if !orphans.loaded {
            orphans.loaded = true;
            let file = state.data_dir().join(ORPHANS_FILE);
            let saved = std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| serde_json::from_str::<Vec<Value>>(&text).ok())
                .unwrap_or_default();
            for orphan in parse_orphans(saved) {
                orphans.list.push(Retry {
                    orphan,
                    attempts: 0,
                    next_at: Instant::now(),
                    told: false,
                });
            }
        }
        orphans
    }

    /// Tries the turn-offs that are due (all of them when `force`). An entry is dropped when the
    /// turn-off worked, when GitHub says auto-merge is already off (or the pull request is not
    /// open), or when a session follows the pull request again with a confirmation of its own
    /// (the head guard owns it then). A failure keeps the entry, waits longer before the next
    /// try, and tells the user the first time in this run.
    pub(super) async fn retry_orphans(&self, state: &Arc<DaemonState>, force: bool) {
        let now = Instant::now();
        let due: Vec<Orphan> = self
            .orphans(state)
            .list
            .iter()
            .filter(|retry| force || retry.next_at <= now)
            .map(|retry| retry.orphan.clone())
            .collect();
        for orphan in due {
            let followed = self
                .lock()
                .tracked
                .get(&key_of(&orphan.repo, orphan.number))
                .is_some_and(|tracked| tracked.confirmed_head.is_some());
            let outcome = if followed {
                Ok(())
            } else {
                self.turn_off(&orphan).await
            };
            self.settle_turn_off(state, &orphan, outcome);
        }
    }

    /// Records how a turn-off went: the entry is dropped when it worked, and kept with a longer
    /// wait (and, the first time in this run, a notice to the user) when it failed. Nothing
    /// happens for an entry that was removed while the turn-off ran.
    fn settle_turn_off(&self, state: &DaemonState, orphan: &Orphan, outcome: Result<(), String>) {
        let mut orphans = self.orphans(state);
        let Some(at) = orphans
            .list
            .iter()
            .position(|retry| retry.orphan.matches(&orphan.repo, orphan.number))
        else {
            return;
        };
        match outcome {
            Ok(()) => {
                orphans.list.remove(at);
                save_orphans(state, &orphans);
                tracing::info!(repo = %orphan.repo, pr = orphan.number, "auto-merge is off: nothing follows this pull request any more");
            }
            Err(error) => {
                let error = clean(&error, ERROR_CHARS);
                let retry = &mut orphans.list[at];
                retry.attempts += 1;
                retry.next_at = Instant::now() + backoff(retry.attempts, ORPHAN_RETRY, &error);
                tracing::warn!(repo = %orphan.repo, pr = orphan.number, %error, "auto-merge stays on: this pull request is no longer followed and it could not be turned off yet; it is tried again");
                if !std::mem::replace(&mut retry.told, true) {
                    drop(orphans);
                    announce_turn_off_failed(state, orphan, &error);
                }
            }
        }
    }

    /// One turn-off of an orphaned pull request. `Ok` also when GitHub says there is nothing to
    /// turn off.
    async fn turn_off(&self, orphan: &Orphan) -> Result<(), String> {
        let github = self
            .github
            .get()
            .cloned()
            .ok_or("GitHub is not available")?;
        match github.pr_status(&orphan.repo, orphan.number).await {
            Ok(pr) if pr.state != "OPEN" || pr.auto_merge.is_none() => return Ok(()),
            Ok(_) => {}
            Err(error) if imperium_github::is_unsupported(&error) => return Ok(()),
            Err(error) => return Err(error),
        }
        github
            .set_auto_merge(&orphan.repo, orphan.number, &AutoMerge::Disable)
            .await
    }

    /// When the next turn-off is due, if any.
    pub(super) fn next_orphan(&self, state: &DaemonState) -> Option<Instant> {
        self.orphans(state)
            .list
            .iter()
            .map(|retry| retry.next_at)
            .min()
    }
}

/// The entries of the saved turn-off list that are usable. An entry whose repository is not a
/// strict `owner/name` (the parser the GitHub client uses), whose number is not positive, or that
/// lacks a head is skipped with a warning; past [`MAX_ORPHANS`] the oldest (first) are dropped.
pub(super) fn parse_orphans(saved: Vec<Value>) -> Vec<Orphan> {
    let mut list: Vec<Orphan> = saved
        .iter()
        .filter_map(|entry| {
            let orphan = match (
                entry["repo"].as_str(),
                entry["number"].as_u64(),
                entry["head"].as_str(),
            ) {
                (Some(repo), Some(number), Some(head))
                    if number > 0 && split_repo(repo).is_ok() =>
                {
                    Some(Orphan {
                        repo: repo.to_string(),
                        number,
                        head: head.to_string(),
                    })
                }
                _ => None,
            };
            if orphan.is_none() {
                tracing::warn!("skipped a malformed entry in the auto-merge turn-off list");
            }
            orphan
        })
        .collect();
    if list.len() > MAX_ORPHANS {
        let dropped = list.len() - MAX_ORPHANS;
        list.drain(..dropped);
        tracing::warn!(
            dropped,
            "the auto-merge turn-off list is over its limit: the oldest entries were dropped"
        );
    }
    list
}

/// Writes the turn-off list to the data folder (through a temporary file, so a crash leaves the
/// old list). A failure is logged: the list in memory is still worked through.
fn save_orphans(state: &DaemonState, orphans: &Orphans) {
    let file = state.data_dir().join(ORPHANS_FILE);
    let entries: Vec<Value> = orphans
        .list
        .iter()
        .map(|retry| {
            serde_json::json!({
                "repo": retry.orphan.repo,
                "number": retry.orphan.number,
                "head": retry.orphan.head,
            })
        })
        .collect();
    let write = || -> std::io::Result<()> {
        if entries.is_empty() {
            return match std::fs::remove_file(&file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        std::fs::create_dir_all(state.data_dir())?;
        let temporary = file.with_extension("json.tmp");
        std::fs::write(&temporary, Value::Array(entries.clone()).to_string())?;
        std::fs::rename(&temporary, &file)
    };
    if let Err(error) = write() {
        tracing::warn!(%error, "could not save the list of pull requests whose auto-merge is to be turned off");
    }
}

/// Turns auto-merge off on `repo#number` before the daemon pushes to its branch, and never turns
/// it back on: the user confirms again in the desktop app once they have seen the push. Nothing
/// is sent when it is already off, or when this GitHub source has no pull-request status (it
/// cannot have been asked for auto-merge). An error means the state could not be read or the
/// switch could not be turned off, and the caller must not push.
pub async fn disable_before_push(
    state: &Arc<DaemonState>,
    github: &dyn GitHub,
    repo: &str,
    number: u64,
) -> Result<(), String> {
    let status = match github.pr_status(repo, number).await {
        Ok(status) => status,
        Err(error) if imperium_github::is_unsupported(&error) => return Ok(()),
        Err(error) => {
            return Err(format!(
                "could not check whether auto-merge is on: {}",
                clean(&error, ERROR_CHARS)
            ));
        }
    };
    if status.auto_merge.is_none() {
        return Ok(());
    }
    github
        .set_auto_merge(repo, number, &AutoMerge::Disable)
        .await
        .map_err(|error| {
            format!(
                "could not turn auto-merge off before pushing: {}",
                clean(&error, ERROR_CHARS)
            )
        })?;
    state
        .pr_monitor()
        .refresh_pull_request(state, repo, number)
        .await;
    Ok(())
}

/// Tells the user that auto-merge could not be turned off yet on a pull request nothing follows.
fn announce_turn_off_failed(state: &DaemonState, orphan: &Orphan, error: &str) {
    state.announce(
        AUTOFIX_EVENT,
        AutofixEventParams {
            repo: orphan.repo.clone(),
            pull_request: orphan.number,
            status: "failed".to_string(),
            session_id: None,
            summary: format!(
                "auto-merge on {}#{} could not be turned off yet ({error}); Imperium will try again",
                orphan.repo, orphan.number
            ),
            trigger: "ci".to_string(),
            comment_ids: Vec::new(),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> (Arc<DaemonState>, tempfile::TempDir) {
        let config = "[models]
default = \"fake:m\"
[endpoints.fake]
base_url = \"http://127.0.0.1:9/v1\"
[workflow]
enabled = false
";
        let settings = imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("test".into()),
                config.parse().unwrap(),
            ),
        ])
        .settings()
        .unwrap();
        let home = tempfile::tempdir().unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        (state, home)
    }

    fn orphan(number: u64) -> Orphan {
        Orphan {
            repo: "owner/repo".into(),
            number,
            head: "abc".into(),
        }
    }

    #[test]
    fn a_turn_off_that_worked_drops_the_entry_and_saves_the_list() {
        let (state, _home) = state();
        let monitor = state.pr_monitor();
        monitor.disown(&state, orphan(1));
        monitor.disown(&state, orphan(2));
        monitor.settle_turn_off(&state, &orphan(1), Ok(()));
        let numbers: Vec<u64> = monitor
            .orphans(&state)
            .list
            .iter()
            .map(|retry| retry.orphan.number)
            .collect();
        assert_eq!(numbers, vec![2]);
        let saved: Vec<Value> = serde_json::from_str(
            &std::fs::read_to_string(state.data_dir().join(ORPHANS_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0]["number"], 2);
    }

    #[test]
    fn a_failed_turn_off_keeps_the_entry_counts_the_try_and_tells_once() {
        let (state, _home) = state();
        let monitor = state.pr_monitor();
        monitor.disown(&state, orphan(1));
        let before = Instant::now();
        monitor.settle_turn_off(&state, &orphan(1), Err("no\u{202e}pe".into()));
        {
            let orphans = monitor.orphans(&state);
            let retry = &orphans.list[0];
            assert_eq!(retry.attempts, 1);
            assert!(retry.told);
            assert!(retry.next_at >= before + ORPHAN_RETRY);
        }
        monitor.settle_turn_off(&state, &orphan(1), Err("nope".into()));
        let orphans = monitor.orphans(&state);
        assert_eq!(orphans.list.len(), 1);
        assert_eq!(orphans.list[0].attempts, 2);
        assert!(orphans.list[0].next_at >= before + ORPHAN_RETRY * 2);
    }

    #[test]
    fn an_entry_that_is_gone_is_left_alone() {
        let (state, _home) = state();
        let monitor = state.pr_monitor();
        monitor.disown(&state, orphan(1));
        monitor.settle_turn_off(&state, &orphan(9), Err("x".into()));
        monitor.settle_turn_off(&state, &orphan(9), Ok(()));
        let orphans = monitor.orphans(&state);
        assert_eq!(orphans.list.len(), 1);
        assert_eq!(orphans.list[0].attempts, 0);
    }
}
