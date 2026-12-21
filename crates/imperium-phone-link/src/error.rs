use imperium_protocol::ProtocolVersion;
use imperium_protocol::jsonrpc::ErrorObject;

/// Why a link to a computer could not be made or kept. No variant carries the device token.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    #[error("the computer's address is not usable: {0}")]
    InvalidUrl(String),
    /// The server's key is not the paired one. Never trusted on change: the user re-pairs.
    #[error("this computer's certificate changed: re-pair")]
    PinMismatch,
    /// The server presented the pinned certificate but could not sign with its key.
    #[error("the server could not prove it holds the pinned key")]
    HandshakeSignature,
    #[error("TLS failed: {0}")]
    Tls(String),
    #[error("the connection failed: {0}")]
    Io(String),
    #[error("the connection timed out")]
    Timeout,
    #[error("the computer refused this device")]
    Unauthorized,
    /// The computer refused the pairing code (wrong, expired, used, or withdrawn after too many
    /// wrong tries), with the computer's reason. Make a new code; trying the same one again fails.
    #[error("the computer refused the pairing code: {0}")]
    PairingRefused(String),
    /// The computer answered the upgrade request or a pairing with an HTTP 4xx that asking
    /// again will not change (for example 421), other than the refusals of this device or code.
    #[error("the computer refused the request (HTTP {0})")]
    Refused(u16),
    #[error("the credential store failed: {0}")]
    Credential(String),
    #[error("this device is not paired with that computer")]
    NotPaired,
    #[error("the computer's protocol is not compatible with this app's {client}")]
    IncompatibleProtocol {
        client: ProtocolVersion,
        daemon: Option<ProtocolVersion>,
    },
    #[error("the computer returned error {}: {}", .0.code, .0.message)]
    Rpc(ErrorObject),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("the connection was closed")]
    Closed,
    #[error("the WebSocket failed: {0}")]
    WebSocket(String),
}

impl LinkError {
    /// Whether trying again could succeed. Security and compatibility refusals never are.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            LinkError::Io(_) | LinkError::Timeout | LinkError::Closed | LinkError::WebSocket(_)
        )
    }
}
