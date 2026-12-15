//! The sessions an agent starts on its own initiative: the daily and concurrent limits, and the
//! slot a start holds.

use chrono::Local;
use imperium_api::time::unix_ms;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{InitiativeBook, Inner, Started, local_day, lock};

impl InitiativeBook {
    /// Takes one of the day's and the moment's session slots, or says which limit is reached.
    /// Nothing is written until a session uses the slot ([`Ticket::commit`]), so a crash between
    /// leaves no record.
    pub(crate) fn begin_start(
        &self,
        agent_id: &str,
        max_per_day: u32,
        max_concurrent: u32,
    ) -> Result<Ticket, String> {
        let today = Local::now().date_naive();
        let book = lock(&self.inner.book);
        let mut live = lock(&self.inner.live);
        if live.forgotten.contains(agent_id) {
            return Err("this agent was deleted".to_string());
        }
        let counter = Arc::clone(live.running.entry(agent_id.to_string()).or_default());
        if counter.load(Ordering::SeqCst) >= usize::try_from(max_concurrent).unwrap_or(usize::MAX) {
            return Err(format!(
                "{max_concurrent} session(s) you started are still running (initiative.max_concurrent); wait for a report"
            ));
        }
        let recorded = book.agents.get(agent_id).map_or(0, |agent| {
            agent
                .started
                .iter()
                .filter(|started| local_day(started.at) == Some(today))
                .count()
        });
        let pending = live.pending.get(agent_id).copied().unwrap_or(0);
        let started_today = recorded.saturating_add(usize::try_from(pending).unwrap_or(0));
        if started_today >= usize::try_from(max_per_day).unwrap_or(usize::MAX) {
            return Err(format!(
                "{max_per_day} session(s) were started on your initiative today (initiative.max_sessions_per_day); suggest the rest with suggest_work"
            ));
        }
        *live.pending.entry(agent_id.to_string()).or_default() += 1;
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Ticket {
            inner: Arc::clone(&self.inner),
            agent_id: agent_id.to_string(),
            counter,
            committed: false,
        })
    }

    /// Sessions started today, recorded and about to be.
    pub fn started_today(&self, agent_id: &str) -> u32 {
        let today = Local::now().date_naive();
        let recorded = self.read(agent_id, |agent| {
            agent
                .started
                .iter()
                .filter(|started| local_day(started.at) == Some(today))
                .count()
        });
        let pending = lock(&self.inner.live)
            .pending
            .get(agent_id)
            .copied()
            .unwrap_or(0);
        u32::try_from(recorded)
            .unwrap_or(u32::MAX)
            .saturating_add(pending)
    }

    /// Sessions the agent started that are still running (or about to).
    pub fn running(&self, agent_id: &str) -> u32 {
        let live = lock(&self.inner.live);
        live.running.get(agent_id).map_or(0, |counter| {
            u32::try_from(counter.load(Ordering::SeqCst)).unwrap_or(u32::MAX)
        })
    }
}

/// Frees a running-session slot when dropped.
#[derive(Debug)]
pub(crate) struct RunningGuard(Arc<AtomicUsize>);

/// Permission to start one session on the agent's own initiative; dropped without
/// [`Ticket::commit`], it gives the slot back.
#[derive(Debug)]
pub(crate) struct Ticket {
    inner: Arc<Inner>,
    agent_id: String,
    counter: Arc<AtomicUsize>,
    committed: bool,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Ticket {
    /// Records the session that used the permission.
    pub(crate) fn commit(mut self, session_id: &str) -> RunningGuard {
        {
            let mut book = lock(&self.inner.book);
            let mut live = lock(&self.inner.live);
            if !live.forgotten.contains(&self.agent_id) {
                book.agents
                    .entry(self.agent_id.clone())
                    .or_default()
                    .started
                    .push(Started {
                        at: unix_ms(),
                        session_id: session_id.to_string(),
                    });
            }
            let pending = live.pending.entry(self.agent_id.clone()).or_default();
            *pending = pending.saturating_sub(1);
            live.sessions.insert(session_id.to_string());
        }
        InitiativeBook::save(&self.inner);
        self.committed = true;
        RunningGuard(Arc::clone(&self.counter))
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut live = lock(&self.inner.live);
        let pending = live.pending.entry(self.agent_id.clone()).or_default();
        *pending = pending.saturating_sub(1);
        drop(live);
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}
