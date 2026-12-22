//! What an agent notes about the call it is running, taken back when that call ends however it
//! ends. A call's future is dropped where it waits when a deadline, a withdrawal or a stop cuts it
//! short, so a line after the wait would not run and the note would hold for the calls after it.

use super::*;

/// A flag that is up while this is held.
pub(super) struct Raised(Arc<std::sync::atomic::AtomicBool>);

impl Raised {
    pub(super) fn new(flag: &Arc<std::sync::atomic::AtomicBool>) -> Self {
        flag.store(true, Ordering::SeqCst);
        Raised(Arc::clone(flag))
    }
}

impl Drop for Raised {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// While this is held the running call is one a hook rewrote.
pub(super) struct Rewritten {
    from: Arc<Mutex<Option<String>>>,
    /// The agent's program, for a call no program made: a rewritten `run_script` that is cut
    /// short leaves its program behind, which would put the note back when it is ended.
    program: Option<Arc<Mutex<Option<script::Program>>>>,
}

impl Agent {
    /// Notes that the call that runs now is one a hook rewrote from `original`.
    pub(super) fn mark_rewritten(&self, original: String) -> Rewritten {
        *lock(&self.rewritten_from) = Some(original);
        Rewritten {
            from: Arc::clone(&self.rewritten_from),
            program: (!self.in_program()).then(|| Arc::clone(&self.program)),
        }
    }
}

impl Drop for Rewritten {
    fn drop(&mut self) {
        *lock(&self.from) = None;
        if let Some(program) = &self.program
            && let Some(left) = lock(program).as_mut()
        {
            left.forget_rewrite();
        }
    }
}
