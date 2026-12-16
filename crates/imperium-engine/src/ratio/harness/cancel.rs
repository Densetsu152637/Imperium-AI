//! What cancels a harness turn: a dropped one, and a subagent's registered token.

use super::*;

/// Cancels its token when dropped before it is disarmed: a turn whose future is dropped (its
/// task aborted, its session gone) is cancelled; one that completed is not.
pub(super) struct CancelOnDrop(pub(super) Option<CancelToken>);

impl CancelOnDrop {
    pub(super) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(token) = &self.0 {
            token.cancel();
        }
    }
}

/// A running harness subagent's run, by its id: its cancellation and the authority it runs
/// within.
pub(crate) type RunEntries = Mutex<std::collections::HashMap<String, RunEntry>>;

/// One harness subagent run in [`RunEntries`].
pub(crate) struct RunEntry {
    seq: u64,
    pub(crate) token: CancelToken,
    /// The authority its run may not exceed (its parent's, met with whoever resumed it).
    pub(crate) parent: Arc<Scope>,
}

/// Removes a running harness subagent's cancellation from the session's map when dropped, so a
/// run that ends any way (its task aborted included) leaves no entry a later cancellation would
/// reach. Only its own entry: one registered since under the same id stays.
pub(crate) struct CancelEntry<'a> {
    map: &'a RunEntries,
    id: String,
    seq: u64,
}

impl<'a> CancelEntry<'a> {
    /// Registers `token` as `id`'s cancellation until the entry is dropped.
    pub(crate) fn register(
        map: &'a RunEntries,
        id: &str,
        token: CancelToken,
        parent: Arc<Scope>,
    ) -> CancelEntry<'a> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        map.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned(), RunEntry { seq, token, parent });
        CancelEntry {
            map,
            id: id.to_owned(),
            seq,
        }
    }
}

impl Drop for CancelEntry<'_> {
    fn drop(&mut self) {
        let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
        if map.get(&self.id).is_some_and(|entry| entry.seq == self.seq) {
            map.remove(&self.id);
        }
    }
}
