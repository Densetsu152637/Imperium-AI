//! The daemon's wake state, kept in the data folder: the entries of [`super::entry`] plus what
//! only lives for one run of the daemon (the permission cache, the pull requests being worked
//! on, the notices already sent).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::entry::{Cursor, Entry, Key, key_of, now_secs};
use super::feedback::Arrival;
use crate::DaemonState;
use crate::budgets::SOURCE_AUTOFIX;

const LEDGER_FILE: &str = "pr-review.json";
/// How long an answer of the collaborator-permission endpoint is kept.
const PERMISSION_TTL: Duration = Duration::from_secs(300);
/// How many reply ids the ledger keeps per pull request.
const REPLIES_KEPT: usize = 200;
/// How many wakes in a row may end without the session starting its turn before the user is
/// told.
pub(super) const RACED_LIMIT: u32 = 5;
/// How many comment ids the hook's told-list keeps per pull request.
const TOLD_KEPT: usize = 1000;

/// What Fix CI may do with a failing commit of a watched pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CiTake {
    /// It is the commit's first time: Fix CI runs, and the attempt counts.
    Taken,
    /// Handled already.
    Seen,
    /// A new failing commit, but the attempts are used up.
    Spent,
}

/// The ledger's state behind its lock.
#[derive(Debug, Default)]
pub(super) struct Inner {
    loaded: bool,
    entries: Vec<Entry>,
    /// `(repo, login)` in lower case, to when the answer came and whether it allows writing.
    permissions: HashMap<(String, String), (Instant, bool)>,
    /// Pull requests an examination or a wake is working on.
    running: HashSet<Key>,
    next_check: HashMap<Key, Instant>,
    /// Pull requests whose "stopped" notice was sent in this run.
    stopped: HashSet<Key>,
    /// Pull requests told that the daily budget is spent, with the day.
    budget_stopped: HashSet<(Key, String)>,
    /// How many wakes in a row ended without the session starting its turn.
    raced: HashMap<Key, u32>,
    /// The comments the `github.pr.review` hook was told of in this run, by kind and id. A
    /// wake that is handed back puts the cursor back and reads the comments again; this keeps
    /// the hook from hearing of them twice.
    told: HashMap<Key, HashSet<(&'static str, u64)>>,
}

/// The daemon's wake state, kept in the data folder.
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    inner: Mutex<Inner>,
}

/// Marks a pull request as being worked on; it is free again when this is dropped.
pub(crate) struct Running {
    state: Arc<DaemonState>,
    key: Key,
}

impl Drop for Running {
    fn drop(&mut self) {
        let ledger = self.state.pr_monitor().ledger();
        ledger.lock().running.remove(&self.key);
    }
}

impl Ledger {
    /// The state, still usable if a holder panicked.
    pub(super) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the file the first time it is needed.
    pub(crate) fn ensure(&self, state: &DaemonState) {
        let mut inner = self.lock();
        if inner.loaded {
            return;
        }
        inner.loaded = true;
        let saved = std::fs::read_to_string(state.data_dir().join(LEDGER_FILE))
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<Entry>>(&text).ok())
            .unwrap_or_default();
        inner.entries = saved;
    }

    /// Writes the entries that still hold something to the data folder.
    pub(super) fn save(state: &DaemonState, inner: &mut Inner) {
        // A ledger that was never read must not overwrite the file with what little it holds.
        if !inner.loaded {
            return;
        }
        inner.entries.retain(Entry::keeps);
        let file = state.data_dir().join(LEDGER_FILE);
        let write = || -> std::io::Result<()> {
            if inner.entries.is_empty() {
                return match std::fs::remove_file(&file) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                };
            }
            std::fs::create_dir_all(state.data_dir())?;
            let temporary = file.with_extension("json.tmp");
            let text = serde_json::to_string(&inner.entries).map_err(std::io::Error::other)?;
            std::fs::write(&temporary, text)?;
            std::fs::rename(&temporary, &file)
        };
        if let Err(error) = write() {
            tracing::warn!(%error, "could not save the review-comment state");
        }
    }

    /// Turns the switch on for a pull request. The cursors start from what is there now, so
    /// only later comments wake anything; turning it off and on again starts over.
    pub(crate) fn enroll(
        &self,
        state: &DaemonState,
        repo: &str,
        number: u64,
        owner: &str,
        project: &str,
    ) {
        self.ensure(state);
        let mut inner = self.lock();
        let at = inner.entries.iter().position(|e| e.is(repo, number));
        let entry = match at {
            Some(at) => {
                let entry = &mut inner.entries[at];
                if !entry.active {
                    entry.baselined = false;
                    entry.cursor = Cursor::default();
                    entry.attempts = 0;
                }
                entry
            }
            None => {
                inner
                    .entries
                    .push(Entry::new(repo, number, PathBuf::from(project)));
                inner.entries.last_mut().expect("just pushed")
            }
        };
        entry.active = true;
        entry.owner = Some(owner.to_string());
        entry.project = PathBuf::from(project);
        inner.stopped.remove(&key_of(repo, number));
        Self::save(state, &mut inner);
    }

    /// Like [`Self::enroll`] for a binding that came back after a restart: nothing changes when
    /// the pull request is already known.
    pub(crate) fn enroll_if_missing(
        &self,
        state: &DaemonState,
        repo: &str,
        number: u64,
        owner: &str,
        project: &str,
    ) {
        self.ensure(state);
        let known = self.lock().entries.iter().any(|e| e.is(repo, number));
        if known {
            // The session that came back is the owner now.
            let mut inner = self.lock();
            if let Some(entry) = inner.entries.iter_mut().find(|e| e.is(repo, number)) {
                entry.owner = Some(owner.to_string());
                entry.project = PathBuf::from(project);
                entry.active = true;
            }
            Self::save(state, &mut inner);
        } else {
            self.enroll(state, repo, number, owner, project);
        }
    }

    /// Turns the switch off; the entry stays while it has something the card still shows.
    pub(crate) fn deactivate(&self, state: &DaemonState, repo: &str, number: u64) {
        self.ensure(state);
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.iter_mut().find(|e| e.is(repo, number)) {
            entry.active = false;
        }
        Self::save(state, &mut inner);
    }

    /// The user saw that untrusted text was handled.
    pub(crate) fn ack(&self, state: &DaemonState, repo: &str, number: u64) {
        self.ensure(state);
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.iter_mut().find(|e| e.is(repo, number)) {
            entry.untrusted_handled = false;
            entry.ignored = 0;
        }
        Self::save(state, &mut inner);
    }

    /// What the card shows besides the switch: whether untrusted text was handled and how many
    /// comments from people without write access were passed over.
    pub(crate) fn flags(&self, repo: &str, number: u64) -> (bool, u32) {
        self.lock()
            .entries
            .iter()
            .find(|e| e.is(repo, number))
            .map_or((false, 0), |e| (e.untrusted_handled, e.ignored))
    }

    /// Whether the pull request's auto-fix switch is on in a bound session, whose wake then
    /// handles its failing commits instead of Fix CI.
    pub(crate) fn is_bound(&self, repo: &str, number: u64) -> bool {
        self.lock()
            .entries
            .iter()
            .any(|e| e.is(repo, number) && e.active)
    }

    /// Fix CI's claim on a failing commit of a watched pull request: each commit is handled
    /// once, and every attempt counts toward `max` until a push the user accepts.
    pub(crate) fn take_ci(
        &self,
        state: &DaemonState,
        repo: &str,
        number: u64,
        sha: &str,
        project: &Path,
        max: u32,
    ) -> CiTake {
        let mut inner = self.lock();
        let at = match inner.entries.iter().position(|e| e.is(repo, number)) {
            Some(at) => at,
            None => {
                inner
                    .entries
                    .push(Entry::new(repo, number, project.to_path_buf()));
                inner.entries.len() - 1
            }
        };
        let entry = &mut inner.entries[at];
        if entry.ci_sha.as_deref() == Some(sha) {
            return CiTake::Seen;
        }
        entry.ci_sha = Some(sha.to_string());
        let taken = if entry.attempts >= max {
            CiTake::Spent
        } else {
            entry.attempts += 1;
            CiTake::Taken
        };
        Self::save(state, &mut inner);
        taken
    }

    /// A push the user accepted: the attempt count starts again. The failing commit it
    /// answered stays recorded, so a status read before the push landed does not wake again.
    pub(crate) fn accepted_push(&self, state: &DaemonState, repo: &str, number: u64) {
        self.ensure(state);
        self.update(state, repo, number, |e| e.attempts = 0);
    }

    /// True the first time today the daily budget stops a pull request.
    pub(crate) fn first_budget_stop(&self, repo: &str, number: u64) -> bool {
        let today = chrono::Local::now().date_naive().to_string();
        let mut inner = self.lock();
        inner.budget_stopped.retain(|(_, day)| *day == today);
        inner.budget_stopped.insert((key_of(repo, number), today))
    }

    /// Whether another reply may be posted on the pull request within the hourly cap.
    pub(super) fn reply_room(&self, repo: &str, number: u64, per_hour: u32) -> bool {
        let now = now_secs();
        let mut inner = self.lock();
        let Some(entry) = inner.entries.iter_mut().find(|e| e.is(repo, number)) else {
            return per_hour > 0;
        };
        entry
            .reply_times
            .retain(|at| now.saturating_sub(*at) < 3600);
        entry.reply_times.len() < per_hour as usize
    }

    /// Records a reply the daemon posted: its id never wakes anything, and it counts toward the
    /// hourly cap.
    pub(super) fn record_reply(&self, state: &DaemonState, repo: &str, number: u64, id: u64) {
        let mut inner = self.lock();
        let at = match inner.entries.iter().position(|e| e.is(repo, number)) {
            Some(at) => at,
            None => {
                inner.entries.push(Entry::new(repo, number, PathBuf::new()));
                inner.entries.len() - 1
            }
        };
        let entry = &mut inner.entries[at];
        entry.replies.push(id);
        let extra = entry.replies.len().saturating_sub(REPLIES_KEPT);
        entry.replies = entry.replies.split_off(extra);
        entry.reply_times.push(now_secs());
        Self::save(state, &mut inner);
    }

    /// A copy of the entry of `repo#number`.
    pub(super) fn entry(&self, repo: &str, number: u64) -> Option<Entry> {
        self.lock()
            .entries
            .iter()
            .find(|e| e.is(repo, number))
            .cloned()
    }

    /// Changes the entry of `repo#number`, if there is one, and saves.
    pub(super) fn update(
        &self,
        state: &DaemonState,
        repo: &str,
        number: u64,
        change: impl FnOnce(&mut Entry),
    ) {
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.iter_mut().find(|e| e.is(repo, number)) {
            change(entry);
        }
        Self::save(state, &mut inner);
    }

    /// The pull request is over: nothing more is woken for it.
    pub(super) fn finish(&self, state: &DaemonState, repo: &str, number: u64) {
        self.update(state, repo, number, |e| e.active = false);
    }

    /// The active pull requests that are due and not being worked on, marked as running.
    pub(super) fn claim(
        &self,
        state: &Arc<DaemonState>,
        force: bool,
        every: Duration,
    ) -> Vec<(Entry, Running)> {
        let now = Instant::now();
        let mut inner = self.lock();
        let mut due = Vec::new();
        for entry in inner.entries.clone().into_iter().filter(|e| e.active) {
            let key = key_of(&entry.repo, entry.number);
            let waiting = inner.next_check.get(&key).is_some_and(|at| *at > now);
            if inner.running.contains(&key) || (waiting && !force) {
                continue;
            }
            inner.running.insert(key.clone());
            inner.next_check.insert(key.clone(), now + every);
            due.push((
                entry,
                Running {
                    state: Arc::clone(state),
                    key,
                },
            ));
        }
        due
    }

    /// The cached answer of the permission endpoint, while it is fresh.
    pub(super) fn cached_permission(&self, key: &(String, String)) -> Option<bool> {
        self.lock()
            .permissions
            .get(key)
            .filter(|(at, _)| at.elapsed() < PERMISSION_TTL)
            .map(|(_, allowed)| *allowed)
    }

    /// Keeps an answer of the permission endpoint for [`PERMISSION_TTL`].
    pub(super) fn remember_permission(&self, key: (String, String), allowed: bool) {
        let mut inner = self.lock();
        // Expired answers go, so the cache does not grow with every login ever seen.
        inner
            .permissions
            .retain(|_, (at, _)| at.elapsed() < PERMISSION_TTL);
        inner.permissions.insert(key, (Instant::now(), allowed));
    }

    /// Hands work back after a wake that did not take it: the cursor, the failing commit, the
    /// attempt and the counts return to what `before` held, and the pull request is looked at
    /// again at the next pass.
    pub(super) fn give_back(&self, state: &DaemonState, before: &Entry) {
        let mut inner = self.lock();
        if let Some(entry) = inner
            .entries
            .iter_mut()
            .find(|e| e.is(&before.repo, before.number))
        {
            entry.cursor = before.cursor.clone();
            entry.ci_sha = before.ci_sha.clone();
            entry.conflict_sha = before.conflict_sha.clone();
            entry.attempts = before.attempts;
            entry.ignored = before.ignored;
            entry.untrusted_handled = before.untrusted_handled;
        }
        inner
            .next_check
            .remove(&key_of(&before.repo, before.number));
        Self::save(state, &mut inner);
    }

    /// Counts a wake that could not start its turn; returns the count in a row.
    pub(super) fn note_raced(&self, repo: &str, number: u64) -> u32 {
        let mut inner = self.lock();
        let count = inner.raced.entry(key_of(repo, number)).or_insert(0);
        *count += 1;
        *count
    }

    /// The arrivals the hook was not told of yet, recorded as told now. At most
    /// [`TOLD_KEPT`] ids are kept per pull request (the oldest are forgotten first).
    pub(super) fn untold(&self, repo: &str, number: u64, arrived: &[Arrival]) -> Vec<Arrival> {
        let mut inner = self.lock();
        let told = inner.told.entry(key_of(repo, number)).or_default();
        let fresh: Vec<Arrival> = arrived
            .iter()
            .filter(|a| told.insert((a.kind.hook_name(), a.id)))
            .cloned()
            .collect();
        if told.len() > TOLD_KEPT {
            // Ids only grow, so the smallest are the oldest.
            let mut ids: Vec<(&'static str, u64)> = told.iter().copied().collect();
            ids.sort_by_key(|(_, id)| *id);
            for gone in ids.into_iter().take(told.len() - TOLD_KEPT) {
                told.remove(&gone);
            }
        }
        fresh
    }

    /// A wake started its turn (or ended otherwise): the count in a row starts again.
    pub(super) fn clear_raced(&self, repo: &str, number: u64) {
        self.lock().raced.remove(&key_of(repo, number));
    }

    /// True the first time it is asked for a pull request in this run.
    pub(super) fn first_stop(&self, repo: &str, number: u64) -> bool {
        self.lock().stopped.insert(key_of(repo, number))
    }
}

/// Why wakes stop for today, when the auto-fix budget is spent: what the model calls of wake
/// turns and of the sessions auto-fix started cost today (the budgets' `autofix` source), at or
/// over `github.autofix.budget_usd_per_day`. A wake already running finishes.
pub(crate) fn budget_spent(state: &DaemonState) -> Option<String> {
    let limit = state.settings().github.autofix.budget_usd_per_day;
    if limit.is_nan() || limit <= 0.0 {
        return None;
    }
    let spent = state
        .budgets()
        .spent_today(chrono::Local::now().date_naive(), SOURCE_AUTOFIX);
    (spent >= limit).then(|| {
        format!(
            "today's auto-fix budget (github.autofix.budget_usd_per_day, ${limit:.2}) is spent (${spent:.2}); nothing is woken until tomorrow"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::super::feedback::Kind;
    use super::*;

    /// The "could not be woken" notice goes out on every fifth wake in a row that did not start
    /// its turn, and a wake that did start resets the count.
    #[test]
    fn the_raced_notice_fires_at_the_limit_and_a_start_resets_it() {
        let ledger = Ledger::default();
        let notices: Vec<u32> = (0..RACED_LIMIT * 2)
            .map(|_| ledger.note_raced("o/r", 7))
            .filter(|times| times.is_multiple_of(RACED_LIMIT))
            .collect();
        assert_eq!(notices, [RACED_LIMIT, RACED_LIMIT * 2]);
        // Another pull request counts on its own.
        assert_eq!(ledger.note_raced("o/other", 7), 1);
        ledger.clear_raced("O/R", 7);
        assert_eq!(ledger.note_raced("o/r", 7), 1);
    }

    #[test]
    fn the_failing_commit_is_taken_once_and_attempts_stop_it() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let ledger = Ledger::default();
        ledger.ensure(&state);
        let project = Path::new("p");
        assert_eq!(
            ledger.take_ci(&state, "o/r", 1, "a", project, 2),
            CiTake::Taken
        );
        assert_eq!(
            ledger.take_ci(&state, "o/r", 1, "a", project, 2),
            CiTake::Seen
        );
        assert_eq!(
            ledger.take_ci(&state, "o/r", 1, "b", project, 2),
            CiTake::Taken
        );
        assert_eq!(
            ledger.take_ci(&state, "o/r", 1, "c", project, 2),
            CiTake::Spent
        );
        assert_eq!(
            ledger.take_ci(&state, "o/r", 1, "c", project, 2),
            CiTake::Seen
        );
        // An accepted push starts the count again.
        ledger.accepted_push(&state, "o/r", 1);
        assert_eq!(
            ledger.take_ci(&state, "o/r", 1, "d", project, 2),
            CiTake::Taken
        );
        // A bound pull request is not Fix CI's.
        assert!(!ledger.is_bound("o/r", 1));
    }

    fn test_state() -> (tempfile::TempDir, Arc<DaemonState>) {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        (home, state)
    }

    #[test]
    fn enrolling_binds_the_pull_request_and_the_switch_survives_a_reload() {
        let (_home, state) = test_state();
        let ledger = Ledger::default();
        assert!(!ledger.is_bound("o/r", 3));
        ledger.enroll(&state, "o/r", 3, "session-1", "proj");
        assert!(
            ledger.is_bound("O/R", 3),
            "repository names compare without case"
        );
        let entry = ledger.entry("o/r", 3).unwrap();
        assert!(entry.active && !entry.baselined && entry.attempts == 0);
        assert_eq!(entry.owner.as_deref(), Some("session-1"));
        // A second ledger reading the same data folder sees the switch.
        let reloaded = Ledger::default();
        reloaded.ensure(&state);
        assert!(reloaded.is_bound("o/r", 3));
        // Switching off keeps nothing once nothing else is held, and removes the file.
        ledger.deactivate(&state, "o/r", 3);
        assert!(!ledger.is_bound("o/r", 3));
        assert!(!state.data_dir().join(LEDGER_FILE).exists());
    }

    #[test]
    fn turning_the_switch_off_and_on_starts_the_cursors_over() {
        let (_home, state) = test_state();
        let ledger = Ledger::default();
        ledger.enroll(&state, "o/r", 3, "a", "proj");
        ledger.update(&state, "o/r", 3, |e| {
            e.baselined = true;
            e.attempts = 4;
            e.untrusted_handled = true;
            e.ignored = 2;
            e.cursor.reviews = 9;
        });
        assert_eq!(ledger.flags("o/r", 3), (true, 2));
        ledger.deactivate(&state, "o/r", 3);
        // The card's notices keep the entry until the user acknowledges them.
        assert_eq!(ledger.flags("o/r", 3), (true, 2));
        ledger.enroll(&state, "o/r", 3, "b", "proj2");
        let entry = ledger.entry("o/r", 3).unwrap();
        assert!(!entry.baselined && entry.attempts == 0 && entry.cursor == Cursor::default());
        assert_eq!(entry.owner.as_deref(), Some("b"));
        ledger.ack(&state, "o/r", 3);
        assert_eq!(ledger.flags("o/r", 3), (false, 0));
    }

    #[test]
    fn a_handed_back_wake_restores_what_it_took() {
        let (_home, state) = test_state();
        let ledger = Ledger::default();
        ledger.enroll(&state, "o/r", 3, "a", "proj");
        let before = ledger.entry("o/r", 3).unwrap();
        ledger.update(&state, "o/r", 3, |e| {
            e.cursor.issue_comments = 5;
            e.ci_sha = Some("abc".into());
            e.attempts = 1;
            e.ignored = 3;
            e.untrusted_handled = true;
        });
        ledger.give_back(&state, &before);
        let after = ledger.entry("o/r", 3).unwrap();
        assert_eq!(after.cursor, before.cursor);
        assert_eq!((after.ci_sha, after.attempts, after.ignored), (None, 0, 0));
        assert!(!after.untrusted_handled);
    }

    #[test]
    fn a_comment_is_told_to_the_hook_once() {
        let ledger = Ledger::default();
        let arrival = |id| Arrival {
            id,
            kind: Kind::Inline,
            author: "x".into(),
            write_access: true,
        };
        let first = ledger.untold("o/r", 1, &[arrival(1), arrival(2)]);
        assert_eq!(first.len(), 2);
        let second = ledger.untold("O/R", 1, &[arrival(2), arrival(3)]);
        assert_eq!(second.iter().map(|a| a.id).collect::<Vec<_>>(), [3]);
    }

    #[test]
    fn replies_count_toward_the_hourly_cap_and_are_remembered() {
        let (_home, state) = test_state();
        let ledger = Ledger::default();
        assert!(
            ledger.reply_room("o/r", 1, 1),
            "an unknown pull request has room"
        );
        assert!(!ledger.reply_room("o/r", 1, 0));
        ledger.record_reply(&state, "o/r", 1, 11);
        ledger.record_reply(&state, "o/r", 1, 12);
        assert!(ledger.reply_room("o/r", 1, 3));
        assert!(!ledger.reply_room("o/r", 1, 2));
        assert_eq!(ledger.entry("o/r", 1).unwrap().replies, [11, 12]);
    }

    #[test]
    fn a_claimed_pull_request_is_free_again_when_its_marker_drops() {
        let (_home, state) = test_state();
        let ledger = state.pr_monitor().ledger();
        ledger.enroll(&state, "o/r", 1, "a", "proj");
        ledger.enroll(&state, "o/r", 2, "a", "proj");
        ledger.deactivate(&state, "o/r", 2);
        let every = Duration::from_secs(60);
        let due = ledger.claim(&state, false, every);
        assert_eq!(due.len(), 1, "only active pull requests are claimed");
        assert!(
            ledger.claim(&state, true, every).is_empty(),
            "running ones are skipped"
        );
        drop(due);
        assert!(
            ledger.claim(&state, false, every).is_empty(),
            "the next check is not due yet"
        );
        assert_eq!(
            ledger.claim(&state, true, every).len(),
            1,
            "a forced pass is"
        );
    }

    #[test]
    fn a_permission_answer_is_cached() {
        let ledger = Ledger::default();
        let key = ("o/r".to_string(), "alice".to_string());
        assert_eq!(ledger.cached_permission(&key), None);
        ledger.remember_permission(key.clone(), false);
        assert_eq!(ledger.cached_permission(&key), Some(false));
    }

    #[test]
    fn the_stop_notice_is_first_once_until_enrolled_again() {
        let (_home, state) = test_state();
        let ledger = Ledger::default();
        assert!(ledger.first_stop("o/r", 1));
        assert!(!ledger.first_stop("O/R", 1));
        ledger.enroll(&state, "o/r", 1, "a", "p");
        assert!(ledger.first_stop("o/r", 1));
        assert!(ledger.first_budget_stop("o/r", 1));
        assert!(!ledger.first_budget_stop("o/r", 1));
    }
}
