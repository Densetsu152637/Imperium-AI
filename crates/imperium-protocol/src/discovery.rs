//! How local clients find a running daemon.
//!
//! The daemon writes a [`DaemonEndpoint`] as JSON to its endpoint file (see
//! `imperium_config::Paths::daemon_endpoint_file`) when it starts and removes it on shutdown.
//! The file is readable only by the user who started the daemon.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ProtocolVersion;

/// Where a running daemon listens and the bearer token it accepts.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonEndpoint {
    /// WebSocket URL, for example `ws://127.0.0.1:52011/rpc`.
    pub url: String,
    /// Per-launch bearer token for the `Authorization` header. A recorded TLS remote (`wss://`)
    /// has none here: its token is a secret in the client's secret store, never in this file.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    pub pid: u32,
    pub protocol: ProtocolVersion,
    /// Where the same protocol is also served over a local socket, when `daemon.socket` is on:
    /// a Unix socket's path, or a Windows named pipe's name. The token is the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
}

impl std::fmt::Debug for DaemonEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonEndpoint")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .field("pid", &self.pid)
            .field("protocol", &self.protocol)
            .field("socket", &self.socket)
            .finish()
    }
}

/// A recorded remote: the endpoint of a `wss://` listener (or an SSH forward) and, for a TLS
/// remote, the pin of its certificate's key. Its own type, so the endpoint a daemon writes stays
/// as it was: the file holds the endpoint's fields and `pin` side by side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRecord {
    #[serde(flatten)]
    pub endpoint: DaemonEndpoint,
    /// `sha256/<base64>` of the SubjectPublicKeyInfo (what `imperium server info` prints). Without
    /// one the platform's certificate roots decide. A file format, not a wire change; never a
    /// secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

/// Why a daemon endpoint could not be read.
#[derive(Debug)]
pub enum EndpointError {
    /// No endpoint file: the daemon is not running.
    NotRunning(PathBuf),
    /// The file exists but could not be read or parsed.
    Unreadable { path: PathBuf, reason: String },
}

impl std::fmt::Display for EndpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EndpointError::NotRunning(path) => write!(
                f,
                "imperium-core is not running (no endpoint file at {})",
                path.display()
            ),
            EndpointError::Unreadable { path, reason } => write!(
                f,
                "could not read the endpoint file {}: {reason}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for EndpointError {}

/// Reads the endpoint file a running daemon writes on startup.
pub fn read_endpoint(path: &Path) -> Result<DaemonEndpoint, EndpointError> {
    read_json(path)
}

/// Reads a recorded remote (`imperium remote add`), which is an endpoint file plus its pin.
pub fn read_remote(path: &Path) -> Result<RemoteRecord, EndpointError> {
    read_json(path)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, EndpointError> {
    let unreadable = |reason: String| EndpointError::Unreadable {
        path: path.to_path_buf(),
        reason,
    };
    let bytes = std::fs::read(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => EndpointError::NotRunning(path.to_path_buf()),
        _ => unreadable(error.to_string()),
    })?;
    serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_the_token() {
        let endpoint = DaemonEndpoint {
            url: "ws://127.0.0.1:1/rpc".into(),
            token: "s3cret-token".into(),
            pid: 1,
            protocol: crate::PROTOCOL_VERSION,
            socket: None,
        };
        assert!(!format!("{endpoint:?}").contains("s3cret-token"));
    }

    fn tls_remote(pin: Option<&str>) -> RemoteRecord {
        RemoteRecord {
            endpoint: DaemonEndpoint {
                url: "wss://box.example:7443/rpc".into(),
                token: String::new(),
                pid: 0,
                protocol: crate::PROTOCOL_VERSION,
                socket: None,
            },
            pin: pin.map(str::to_string),
        }
    }

    #[test]
    fn a_recorded_tls_remote_carries_a_pin_and_no_token() {
        let record = tls_remote(Some("sha256/AAAA"));
        let text = serde_json::to_string(&record).unwrap();
        assert!(!text.contains("token"), "{text}");
        assert_eq!(serde_json::from_str::<RemoteRecord>(&text).unwrap(), record);
        // The same file is still an endpoint file: the pin is not part of it.
        assert_eq!(
            serde_json::from_str::<DaemonEndpoint>(&text).unwrap(),
            record.endpoint
        );
    }

    #[test]
    fn a_daemon_file_without_a_pin_still_reads_as_a_remote() {
        let text = serde_json::to_string(&tls_remote(None).endpoint).unwrap();
        assert!(!text.contains("pin"), "{text}");
        assert_eq!(
            serde_json::from_str::<RemoteRecord>(&text).unwrap(),
            tls_remote(None)
        );
    }
}
