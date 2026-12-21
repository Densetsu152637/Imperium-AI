//! Hooks for the daemon's tests: hold a wake at the moment it re-checks the session, shorten
//! the time a wake turn may take, and run one pass of Fix CI over the watched repositories.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use imperium_github::GitHub;
use tokio::sync::Notify;

use crate::DaemonState;

type Pauses = Mutex<HashMap<String, (Arc<Notify>, Arc<Notify>)>>;

fn pauses() -> &'static Pauses {
    static PAUSES: OnceLock<Pauses> = OnceLock::new();
    PAUSES.get_or_init(Pauses::default)
}

fn timeouts() -> &'static Mutex<HashMap<String, Duration>> {
    static TIMEOUTS: OnceLock<Mutex<HashMap<String, Duration>>> = OnceLock::new();
    TIMEOUTS.get_or_init(Mutex::default)
}

/// The next wake of `session` stops after it applied its cap and before it checks the
/// session again: it notifies the first handle and goes on when the second is notified.
pub fn pause_wake(session: &str) -> (Arc<Notify>, Arc<Notify>) {
    let pair = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    pauses()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(session.to_string(), pair.clone());
    pair
}

/// How long a wake turn of `session` may take.
pub fn set_wake_timeout(session: &str, timeout: Duration) {
    timeouts()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(session.to_string(), timeout);
}

/// One pass of Fix CI over `[[github.watch]]`, as the poll loop makes every `poll_s`: the
/// runs it starts go on in the background.
pub async fn poll_fix_ci(state: &Arc<DaemonState>, github: Arc<dyn GitHub>) {
    let mut failures = crate::autofix::poll::ListFailures::default();
    crate::autofix::poll::poll_watched(state, &github, &mut failures).await;
}

/// The prompt a review wake sends for `comments`, as `(kind, author, path, text)` with kind
/// `review`, `inline` (a comment on the diff) or anything else for a conversation comment:
/// built by the daemon's own function, so an evaluation of a model sees what the daemon
/// would send it.
pub fn review_prompt(
    number: u64,
    branch: &str,
    comments: &[(&str, &str, Option<&str>, &str)],
) -> String {
    let items: Vec<super::feedback::Item> = comments
        .iter()
        .enumerate()
        .map(|(at, (kind, author, path, body))| super::feedback::Item {
            kind: match *kind {
                "review" => super::feedback::Kind::Review,
                "inline" => super::feedback::Kind::Inline,
                _ => super::feedback::Kind::Conversation,
            },
            comment: imperium_github::ReviewComment {
                id: at as u64 + 1,
                author: (*author).to_string(),
                association: String::new(),
                body: (*body).to_string(),
                created_at: String::new(),
                url: String::new(),
                reply_to: None,
                path: path.map(str::to_string),
            },
        })
        .collect();
    super::prompt::review_prompt(number, branch, &items)
}

/// The wake timeout set for `session`, if any.
pub(super) fn timeout_for(session: &str) -> Option<Duration> {
    timeouts()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session)
        .copied()
}

/// Holds the wake of `session` here when a test asked for it.
pub(super) async fn paused(session: &str) {
    let pair = pauses()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(session);
    if let Some((reached, release)) = pair {
        reached.notify_one();
        release.notified().await;
    }
}
