//! The loopback preview ports a session's browser may reach.

use super::locked;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Whether what a grant was given for still runs (its dev server's process, say).
pub(super) type Alive = Arc<dyn Fn() -> bool + Send + Sync>;

/// One grant of a port: its id (for its drop to remove it) and, if it has one, the check that
/// what serves the port still runs.
pub(super) struct Held {
    id: u64,
    alive: Option<Alive>,
}

/// The ids of grants, unique in the process.
pub(super) static NEXT_GRANT: AtomicU64 = AtomicU64::new(1);

/// The loopback ports one session is serving its preview on, which that session's browser may
/// reach. A grant lasts as long as its [`PortGrant`], and (for [`PreviewPorts::grant_while`])
/// only while what serves the port still runs.
#[derive(Clone, Default)]
pub struct PreviewPorts {
    ports: Arc<Mutex<HashMap<u16, Vec<Held>>>>,
}

impl std::fmt::Debug for PreviewPorts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ports: Vec<u16> = locked(&self.ports).keys().copied().collect();
        f.debug_struct("PreviewPorts")
            .field("ports", &ports)
            .finish()
    }
}

impl PreviewPorts {
    /// Lets the browser reach loopback `port` until the returned grant is dropped.
    pub fn grant(&self, port: u16) -> PortGrant {
        self.hold(port, None)
    }

    /// Lets the browser reach loopback `port` until the returned grant is dropped, and only
    /// while `alive` says what serves it still runs: a port whose server has exited is closed
    /// at once, before anything else could start listening on it. `alive` is asked at each
    /// request, so it must be quick and must not block.
    pub fn grant_while(
        &self,
        port: u16,
        alive: impl Fn() -> bool + Send + Sync + 'static,
    ) -> PortGrant {
        self.hold(port, Some(Arc::new(alive)))
    }

    fn hold(&self, port: u16, alive: Option<Alive>) -> PortGrant {
        let id = NEXT_GRANT.fetch_add(1, Ordering::Relaxed);
        if port != 0 {
            locked(&self.ports)
                .entry(port)
                .or_default()
                .push(Held { id, alive });
        }
        PortGrant {
            ports: self.clone(),
            port,
            id,
        }
    }

    /// Whether a live grant holds `port`.
    pub(crate) fn contains(&self, port: u16) -> bool {
        // The checks run outside the lock: they may take locks of their own.
        let checks: Vec<Option<Alive>> = match locked(&self.ports).get(&port) {
            Some(held) => held.iter().map(|held| held.alive.clone()).collect(),
            None => return false,
        };
        checks.iter().any(|alive| match alive {
            Some(alive) => alive(),
            None => true,
        })
    }
}

/// One port the browser may reach; dropping it takes the permission away.
pub struct PortGrant {
    ports: PreviewPorts,
    port: u16,
    id: u64,
}

impl std::fmt::Debug for PortGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortGrant")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Drop for PortGrant {
    fn drop(&mut self) {
        if self.port == 0 {
            return;
        }
        let mut ports = locked(&self.ports.ports);
        if let Some(held) = ports.get_mut(&self.port) {
            held.retain(|held| held.id != self.id);
            if held.is_empty() {
                ports.remove(&self.port);
            }
        }
    }
}

/// Every session's own [`PreviewPorts`]: a session's browser reaches only the ports its own
/// previews hold, never another session's. Clones share the table.
#[derive(Debug, Clone, Default)]
pub struct SessionPorts {
    sessions: Arc<Mutex<HashMap<String, PreviewPorts>>>,
}

impl SessionPorts {
    /// The ports of `session_id`, the same set for every call with that id.
    pub fn for_session(&self, session_id: &str) -> PreviewPorts {
        let mut sessions = locked(&self.sessions);
        // A set that only this table still holds (no preview tools, grant or proxy has it) is
        // empty and unused: it is let go of, and made again if the session asks.
        sessions.retain(|id, ports| id == session_id || Arc::strong_count(&ports.ports) > 1);
        sessions.entry(session_id.to_string()).or_default().clone()
    }
}
