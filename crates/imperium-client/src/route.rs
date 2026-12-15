//! Which way a client reaches the daemon when its endpoint names both a local socket and a
//! loopback URL.
//!
//! [`Client::connect`] tries the socket first and falls back to the URL without a word, which
//! suits commands that work either way. A client whose calls the daemon takes only from "a
//! process of your own on the local socket" (selecting a session's harness, answering a
//! permission request: the MCP server) must not land on loopback TCP by accident: there those
//! calls are refused. [`Route::Socket`] keeps such a client on the socket, waiting out a pipe
//! whose instances are all busy (a daemon that is starting, with several clients reconnecting
//! at once) instead of falling back.

use std::time::{Duration, Instant};

use imperium_protocol::discovery::DaemonEndpoint;
use imperium_protocol::methods::Peer;
use tokio_tungstenite::tungstenite;

use crate::{Client, ClientError, Transport};

/// How long [`Route::Socket`] keeps trying a local socket that answers busy.
const BUSY_PATIENCE: Duration = Duration::from_secs(30);
/// The pause between two tries of a busy socket.
const BUSY_PAUSE: Duration = Duration::from_millis(100);

/// How a client reaches the daemon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Route {
    /// The local socket when the endpoint names one and it answers, otherwise the loopback URL
    /// ([`Client::connect`]).
    #[default]
    SocketFirst,
    /// Only the local socket when the endpoint names one: an unreachable socket is an error
    /// (the caller tries again), never a fallback to loopback TCP. An endpoint with no socket
    /// (`daemon.socket` off) is reached at its URL, where the daemon refuses the calls it keeps
    /// to the local socket.
    Socket,
}

impl Client {
    /// Connects along `route` and performs `system.handshake`.
    pub async fn connect_via(
        endpoint: &DaemonEndpoint,
        client: Peer,
        route: Route,
    ) -> Result<Self, ClientError> {
        match (route, &endpoint.socket) {
            (Route::Socket, Some(address)) => {
                Self::connect_socket_patiently(address, &endpoint.token, endpoint.pid, client).await
            }
            _ => Self::connect(endpoint, client).await,
        }
    }

    /// Whether this connection runs over the daemon's local socket rather than loopback TCP.
    pub fn on_local_socket(&self) -> bool {
        matches!(self.socket.get_ref(), Transport::Local(_))
    }

    /// [`Client::connect_socket`], tried again for up to [`BUSY_PATIENCE`] while the socket
    /// answers busy; any other failure is returned at once.
    async fn connect_socket_patiently(
        address: &str,
        token: &str,
        pid: u32,
        client: Peer,
    ) -> Result<Self, ClientError> {
        let started = Instant::now();
        loop {
            match Self::connect_socket(address, token, Some(pid), client.clone()).await {
                Err(error) if is_busy(&error) && started.elapsed() < BUSY_PATIENCE => {
                    tokio::time::sleep(BUSY_PAUSE).await;
                }
                other => return other,
            }
        }
    }
}

/// Whether a connect error is the local socket answering busy.
fn is_busy(error: &ClientError) -> bool {
    matches!(error, ClientError::Connect(inner)
        if matches!(inner.as_ref(), tungstenite::Error::Io(io) if imperium_ipc::is_busy(io)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_connect_error_can_be_busy() {
        let refused = ClientError::Connect(Box::new(tungstenite::Error::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused,
        ))));
        assert!(!is_busy(&refused));
        assert!(!is_busy(&ClientError::Protocol("x".into())));
    }
}
