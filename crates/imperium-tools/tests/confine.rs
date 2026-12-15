//! The CAS confinement profile (`imperium_tools::confine`), tried with a probe program under the
//! real sandbox: bubblewrap on Linux and Seatbelt on macOS (`confine/unix.rs`), an AppContainer,
//! a server job and the broker on Windows (`confine/windows.rs`).

#[cfg(unix)]
#[path = "confine/unix.rs"]
mod unix;
#[cfg(windows)]
#[path = "confine/windows.rs"]
mod windows;
