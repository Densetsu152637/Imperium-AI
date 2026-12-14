//! A time limit on every call to a secret store that can block: the macOS login keychain waits
//! for a user to unlock or approve it, and a daemon under launchd with no logged-in GUI session
//! has nobody to do either, so a bare call never returns and every Ratio session start hangs.
//!
//! [`BoundedSecrets`] runs each call on its own thread and gives up after a time limit,
//! reporting the store as unavailable with the error kind [`SecretError::is_keychain_unavailable`]
//! recognises. The daemon then keeps Ratio's state in memory exactly as it does on headless
//! Linux. The wrapper is platform-independent; [`crate::AutoSecrets`] applies it to the macOS
//! keychain only.
//!
//! After a call times out the wrapper reports the store unavailable at once, without another
//! thread, for [`KEYCHAIN_RETRY_AFTER`]; the first call after that is a fresh probe, so a keychain
//! the user unlocks later is picked up without a restart. The cooldown also bounds the threads
//! left stuck in a keychain that never answers to one per cooldown.

use std::fmt;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::secrets::{Sealed, SecretError, SecretName, SecretStore, Unguarded};

/// How long one keychain call may take before the store is reported unavailable.
pub const KEYCHAIN_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a timed-out store stays reported unavailable before the next call probes it again.
pub const KEYCHAIN_RETRY_AFTER: Duration = Duration::from_secs(30);

/// A store whose every call is bounded by a time limit.
pub struct BoundedSecrets {
    inner: Arc<dyn SecretStore>,
    timeout: Duration,
    retry_after: Duration,
    /// When set and in the future, the store timed out recently and is reported unavailable.
    unavailable_until: Mutex<Option<Instant>>,
}

impl fmt::Debug for BoundedSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundedSecrets")
            .field("inner", &self.inner)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl BoundedSecrets {
    /// Bounds `inner` with [`KEYCHAIN_CALL_TIMEOUT`] and [`KEYCHAIN_RETRY_AFTER`].
    pub fn new(inner: Arc<dyn SecretStore>) -> Self {
        BoundedSecrets::with_limits(inner, KEYCHAIN_CALL_TIMEOUT, KEYCHAIN_RETRY_AFTER)
    }

    pub(crate) fn with_limits(
        inner: Arc<dyn SecretStore>,
        timeout: Duration,
        retry_after: Duration,
    ) -> Self {
        BoundedSecrets {
            inner,
            timeout,
            retry_after,
            unavailable_until: Mutex::new(None),
        }
    }

    fn unavailable(reason: &str) -> SecretError {
        SecretError::Keychain(keyring::Error::NoStorageAccess(Box::new(
            std::io::Error::new(std::io::ErrorKind::TimedOut, reason.to_string()),
        )))
    }

    fn cooling_down(&self) -> bool {
        let mut until = self
            .unavailable_until
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match *until {
            Some(deadline) if Instant::now() < deadline => true,
            Some(_) => {
                *until = None;
                false
            }
            None => false,
        }
    }

    fn start_cooldown(&self) {
        *self
            .unavailable_until
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(Instant::now() + self.retry_after);
    }

    fn run<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
    ) -> Result<T, SecretError> {
        if self.cooling_down() {
            return Err(Self::unavailable(
                "the OS keychain did not answer recently; not asking again yet",
            ));
        }
        let (send, receive) = mpsc::channel();
        let inner = Arc::clone(&self.inner);
        let spawned = std::thread::Builder::new()
            .name("keychain-call".into())
            .spawn(move || {
                // The receiver is gone when the caller gave up; the late answer is dropped.
                let _ = send.send(call(inner.as_ref()));
            });
        if spawned.is_err() {
            return Err(Self::unavailable(
                "could not start a thread for the keychain call",
            ));
        }
        match receive.recv_timeout(self.timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.start_cooldown();
                tracing::warn!(
                    timeout = ?self.timeout,
                    "the OS keychain did not answer in time; treating it as unavailable"
                );
                Err(Self::unavailable("the OS keychain did not answer in time"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(Self::unavailable("the OS keychain call failed"))
            }
        }
    }
}

impl Sealed for BoundedSecrets {}

impl SecretStore for BoundedSecrets {
    fn load_raw(&self, name: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
        let name = name.clone();
        self.run(move |store| store.load_raw(&name, &Unguarded::new()))
    }

    fn store_raw(&self, name: &SecretName, value: &str, _: &Unguarded) -> Result<(), SecretError> {
        let (name, value) = (name.clone(), value.to_string());
        self.run(move |store| store.store_raw(&name, &value, &Unguarded::new()))
    }

    fn delete_raw(&self, name: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
        let name = name.clone();
        self.run(move |store| store.delete_raw(&name, &Unguarded::new()))
    }

    fn read_only(&self) -> bool {
        self.inner.read_only()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Blocks every call until released, counting the calls that reached it.
    #[derive(Debug)]
    struct BlockingSecrets {
        calls: AtomicUsize,
        gate: Mutex<mpsc::Receiver<()>>,
    }

    impl Sealed for BlockingSecrets {}

    impl BlockingSecrets {
        fn wait(&self) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = self.gate.lock().unwrap().recv();
        }
    }

    impl SecretStore for BlockingSecrets {
        fn load_raw(&self, _: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
            self.wait();
            Ok(None)
        }
        fn store_raw(&self, _: &SecretName, _: &str, _: &Unguarded) -> Result<(), SecretError> {
            self.wait();
            Ok(())
        }
        fn delete_raw(&self, _: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
            self.wait();
            Ok(false)
        }
    }

    fn blocking() -> (Arc<BlockingSecrets>, mpsc::Sender<()>) {
        let (release, gate) = mpsc::channel();
        let store = Arc::new(BlockingSecrets {
            calls: AtomicUsize::new(0),
            gate: Mutex::new(gate),
        });
        (store, release)
    }

    fn name() -> SecretName {
        SecretName::internal("some.secret")
    }

    #[test]
    fn a_blocked_call_times_out_as_unavailable_for_every_operation() {
        let (store, release) = blocking();
        // No cooldown, so each operation reaches the blocked backend and has to time out itself.
        let bounded =
            BoundedSecrets::with_limits(store.clone(), Duration::from_millis(50), Duration::ZERO);
        let started = Instant::now();
        let load = bounded.load(&name()).unwrap_err();
        let put = bounded.store(&name(), "v").unwrap_err();
        let delete = bounded.delete(&name()).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        for error in [load, put, delete] {
            assert!(error.is_keychain_unavailable(), "{error}");
        }
        assert_eq!(store.calls.load(Ordering::SeqCst), 3);
        drop(release);
    }

    #[test]
    fn a_timed_out_store_fails_fast_then_is_probed_again() {
        let (store, release) = blocking();
        let bounded = BoundedSecrets::with_limits(
            store.clone(),
            Duration::from_millis(50),
            Duration::from_millis(300),
        );
        assert!(bounded.load(&name()).unwrap_err().is_keychain_unavailable());
        // Within the cooldown: unavailable at once, and the backend is not asked.
        let started = Instant::now();
        assert!(bounded.load(&name()).unwrap_err().is_keychain_unavailable());
        assert!(started.elapsed() < Duration::from_millis(40));
        assert_eq!(store.calls.load(Ordering::SeqCst), 1);
        // After it: a new probe reaches the backend.
        std::thread::sleep(Duration::from_millis(350));
        let _ = bounded.load(&name());
        assert_eq!(store.calls.load(Ordering::SeqCst), 2);
        drop(release);
    }

    #[test]
    fn a_store_that_answers_passes_through() {
        let bounded = BoundedSecrets::new(Arc::new(MemorySecrets::default()));
        bounded.store(&name(), "value").unwrap();
        assert_eq!(bounded.load(&name()).unwrap().as_deref(), Some("value"));
        assert!(bounded.delete(&name()).unwrap());
        assert_eq!(bounded.load(&name()).unwrap(), None);
    }
}
