//! Linux: registers a unit's inotify descriptor with Tokio's reactor, so the supervisor wakes
//! when `memory.events` or `pids.events` change.
//!
//! `AsyncFd::register` is `unsafe` because Tokio cannot check that the descriptor stays open and
//! the same while registered. This module, and only this one on Linux, allows `unsafe` for that
//! one call.
#![allow(unsafe_code)]

use std::os::fd::OwnedFd;

use tokio::io::unix::AsyncFd;

/// Registers `fd` (non-blocking), or `None` when there is no reactor to register it with: the
/// caller is not inside a Tokio runtime (an adopted terminal's supervisor runs on its own thread)
/// and `AsyncFd::register` would panic. The supervisor then relies on its poll alone.
pub(crate) fn register(fd: OwnedFd) -> Option<AsyncFd<OwnedFd>> {
    tokio::runtime::Handle::try_current().ok()?;
    // SAFETY: the `AsyncFd` takes ownership of `fd`, an open descriptor nothing else holds, and
    // an `OwnedFd` returns the same descriptor from every `as_raw_fd` until it is dropped.
    unsafe { AsyncFd::register(fd) }.ok()
}

#[cfg(test)]
mod tests {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};

    use super::register;

    fn descriptor() -> OwnedFd {
        let (end, _other) = UnixStream::pair().expect("a socket pair");
        end.set_nonblocking(true).expect("non-blocking");
        end.into()
    }

    #[test]
    fn registering_outside_a_runtime_degrades_instead_of_panicking() {
        assert!(register(descriptor()).is_none());
    }

    #[tokio::test]
    async fn registering_inside_a_runtime_succeeds() {
        assert!(register(descriptor()).is_some());
    }
}
