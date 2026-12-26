//! Owns a profile until the browser's whole tree has stopped, independent of Tokio shutdown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::launch::Process;

const STOP_WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(10);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waiters share a result even when the request that scheduled cleanup is cancelled.
#[derive(Clone)]
pub(crate) struct Ticket(watch::Receiver<Option<bool>>);

impl Ticket {
    #[cfg(test)]
    pub(super) fn pending() -> (watch::Sender<Option<bool>>, Self) {
        let (sender, receiver) = watch::channel(None);
        (sender, Self(receiver))
    }

    pub(crate) async fn wait(mut self) -> bool {
        self.0
            .wait_for(Option::is_some)
            .await
            .is_ok_and(|result| *result == Some(true))
    }
}

#[derive(Default)]
pub(super) struct Retirements(Mutex<HashMap<PathBuf, Ticket>>);

impl Retirements {
    pub(super) fn record(&self, path: &Path, ticket: Ticket) {
        let mut by_path = locked(&self.0);
        by_path.retain(|_, ticket| *ticket.0.borrow() != Some(true));
        by_path.insert(path.to_path_buf(), ticket);
    }

    pub(super) fn pending(&self, path: &Path) -> bool {
        locked(&self.0)
            .get(path)
            .is_some_and(|ticket| *ticket.0.borrow() != Some(true))
    }

    pub(super) async fn ready(&self, path: &Path) -> bool {
        let previous = locked(&self.0).get(path).cloned();
        match previous {
            Some(ticket) => ticket.wait().await,
            None => true,
        }
    }

    /// Drains retirement work that may already have been detached from the host list.
    pub(super) async fn settle(&self) {
        let tickets: Vec<_> = locked(&self.0).values().cloned().collect();
        futures_util::future::join_all(tickets.into_iter().map(Ticket::wait)).await;
    }

    pub(super) async fn remove(&self, path: PathBuf) {
        let (done, wait) = watch::channel(None);
        let ticket = Ticket(wait);
        self.record(&path, ticket.clone());
        background(done, move || {
            remove_profile_dir(&path);
            true
        });
        ticket.wait().await;
    }
}

/// The process and the profile it can write into, including while startup is still awaiting CDP.
pub(super) struct Lifetime {
    path: PathBuf,
    remove: bool,
    owned: Mutex<Option<Owned>>,
    ticket: Ticket,
}

struct Owned {
    process: Option<Process>,
    done: watch::Sender<Option<bool>>,
}

impl Lifetime {
    pub(super) fn new(path: PathBuf, remove: bool) -> Self {
        let (done, wait) = watch::channel(None);
        Self {
            path,
            remove,
            owned: Mutex::new(Some(Owned {
                process: None,
                done,
            })),
            ticket: Ticket(wait),
        }
    }

    pub(super) fn ticket(&self) -> Ticket {
        self.ticket.clone()
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn attach(&mut self, process: Option<Process>) {
        let owned = self.owned.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(owned) = owned {
            owned.process = process;
        }
    }

    pub(super) fn id(&self) -> Option<u32> {
        locked(&self.owned).as_ref()?.process.as_ref()?.id()
    }

    pub(super) fn exited(&self) -> Option<String> {
        locked(&self.owned).as_mut()?.process.as_mut()?.exited()
    }

    pub(super) fn retire(&self) -> Ticket {
        if let Some(Owned { mut process, done }) = locked(&self.owned).take() {
            if let Some(process) = &mut process {
                process.stop();
            }
            let path = self.path.clone();
            let remove = self.remove;
            background(done, move || {
                finish_profile(&path, remove, STOP_WAIT, || {
                    process.as_ref().is_none_or(Process::tree_exited)
                })
            });
        }
        self.ticket()
    }
}

impl Drop for Lifetime {
    fn drop(&mut self) {
        self.retire();
    }
}

fn finish_profile(path: &Path, remove: bool, limit: Duration, exited: impl Fn() -> bool) -> bool {
    if !wait_until_exit(exited, limit) {
        tracing::warn!(folder = %path.display(), "browser exit unconfirmed; keeping its profile");
        return false;
    }
    if remove {
        remove_profile_dir(path);
    }
    true
}

fn wait_until_exit(exited: impl Fn() -> bool, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if exited() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

fn background(done: watch::Sender<Option<bool>>, work: impl FnOnce() -> bool + Send + 'static) {
    // Neither aborting an async waiter nor shutting down its runtime cancels termination.
    let worker = std::thread::Builder::new()
        .name("imperium-browser-cleanup".into())
        .spawn(move || {
            let _ = done.send(Some(work()));
        });
    if let Err(error) = worker {
        tracing::warn!(%error, "could not start browser cleanup");
    }
}

/// Removes a folder once the browser has stopped or there was never a process for it.
pub(super) fn remove_profile_dir(folder: &Path) {
    for _ in 0..20 {
        if std::fs::remove_dir_all(folder).is_ok() || !folder.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    tracing::warn!(folder = %folder.display(), "could not remove a browser profile");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn the_wait_is_off_runtime_and_survives_a_cancelled_waiter() {
        let (done, wait) = watch::channel(None);
        let ticket = Ticket(wait);
        let (release, held) = std::sync::mpsc::sync_channel(1);
        background(done, move || {
            held.recv_timeout(Duration::from_secs(2)).is_ok()
        });
        let waiter = tokio::spawn(ticket.clone().wait());
        tokio::task::yield_now().await;
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert_eq!(*ticket.0.borrow(), None);
        release.try_send(()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), ticket.wait())
                .await
                .unwrap()
        );
    }

    #[test]
    fn a_finished_backend_wait_with_a_remaining_member_retains_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let outstanding_members = 1;
        assert!(!finish_profile(
            &profile,
            true,
            Duration::ZERO,
            || outstanding_members == 0
        ));
        assert!(profile.is_dir());
        assert!(finish_profile(&profile, true, Duration::ZERO, || true));
        assert!(!profile.exists());
    }

    #[tokio::test]
    async fn explicit_retirement_and_drop_share_one_completion() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let lifetime = Lifetime::new(profile.clone(), true);
        let first = lifetime.retire();
        let second = lifetime.retire();
        drop(lifetime);
        let settled = tokio::time::timeout(Duration::from_secs(2), async {
            first.wait().await && second.wait().await
        });
        assert!(settled.await.unwrap());
        assert!(!profile.exists());
    }
}
