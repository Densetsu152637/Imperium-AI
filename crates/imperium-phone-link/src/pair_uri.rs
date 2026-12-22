//! The pairing URI a computer shows as a QR code, with the phone's trust anchor for it.
//!
//! Version 1 is `imperium-pair:1?u=<address>&<trust>&c=<code>&e=<unix expiry>`, where `<trust>`
//! is exactly one of:
//!
//! - `k=<pin>`: the SHA-256 of the listener's SubjectPublicKeyInfo, checked by [`PinnedTls`].
//!   Written as 64 lowercase hexadecimal characters; read in either case, with separators.
//! - `t=system`: a certificate the phone's platform trusts, checked by [`SystemTls`]. Accepted
//!   only for a `*.ts.net` address.
//!
//! The parser fails closed. It decides what the phone trusts, so a URI with no trust, with both,
//! with a repeated or unknown parameter, or of another version is refused, never read as
//! something weaker. Errors name the parameter and never repeat its value, since one of them is
//! the one-time code.
//!
//! [`crate::PairingUri`] is the older `imperium-pair:v1` form, which always pins and has no
//! expiry. Neither parser reads the other's text.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::error::LinkError;
use crate::tls::{PinnedTls, SpkiPin, SystemTls, is_tailnet_host};

const SCHEME: &str = "imperium-pair:";
const VERSION: &str = "1";
const ADDRESS_SCHEME: &str = "wss://";
/// The path the phone listener serves its WebSocket on.
const ADDRESS_PATH: &str = "rpc";
const DEFAULT_PORT: u16 = 443;

const MAX_URI_BYTES: usize = 1024;
const MAX_ADDRESS_BYTES: usize = 300;
/// A pin is 64 characters, or 95 with a separator between bytes.
const MAX_PIN_BYTES: usize = 128;
const MAX_TRUST_BYTES: usize = 16;
const MAX_CODE_BYTES: usize = 64;
const MAX_EXPIRY_BYTES: usize = 20;

/// Why a pairing URI was refused. No variant carries text from the URI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PairUriError {
    #[error("this is not an Imperium pairing link")]
    NotAPairUri,
    #[error("this pairing link is of a version this app does not know: update the app")]
    UnknownVersion,
    #[error("the pairing link's {0} is too long")]
    TooLong(&'static str),
    #[error("the pairing link has no {0}")]
    Missing(&'static str),
    #[error("the pairing link's {0} is not valid")]
    Invalid(&'static str),
    #[error("the pairing link gives {0} more than once")]
    Repeated(&'static str),
    #[error("the pairing link has a part this app does not know")]
    UnknownParameter,
    #[error("the pairing link does not say how to recognise the computer")]
    NoTrust,
    #[error("the pairing link gives two ways to recognise the computer")]
    TwoTrusts,
    #[error("system trust is only used for *.ts.net addresses")]
    SystemTrustHost,
    #[error("the pairing link has expired: show a new one, and check both clocks")]
    Expired,
}

/// Where a phone reaches the computer: a `wss://` address reduced to its host and port, so that
/// every reader of its text sees the same host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairAddress {
    host: String,
    port: u16,
}

impl PairAddress {
    /// Reads `wss://<host>[:<port>][/rpc]`. User information, a query, a fragment, an escape, or
    /// another path is refused.
    pub fn parse(text: &str) -> Result<Self, PairUriError> {
        if text.len() > MAX_ADDRESS_BYTES {
            return Err(PairUriError::TooLong("address"));
        }
        Self::split(text).ok_or(PairUriError::Invalid("address"))
    }

    fn split(text: &str) -> Option<Self> {
        let scheme = text.get(..ADDRESS_SCHEME.len())?;
        if !scheme.eq_ignore_ascii_case(ADDRESS_SCHEME) {
            return None;
        }
        let rest = &text[ADDRESS_SCHEME.len()..];
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        if !path.is_empty() && path != ADDRESS_PATH {
            return None;
        }
        let (host, port) = match authority.strip_prefix('[') {
            Some(bracketed) => {
                let (host, after) = bracketed.split_once(']')?;
                let port = match after {
                    "" => None,
                    _ => Some(after.strip_prefix(':')?),
                };
                (host.parse::<Ipv6Addr>().ok()?.to_string(), port)
            }
            None => {
                let (host, port) = match authority.split_once(':') {
                    Some((host, port)) => (host, Some(port)),
                    None => (authority, None),
                };
                (valid_name(host)?, port)
            }
        };
        let port = match port {
            Some(port) => u16::try_from(digits(port)?)
                .ok()
                .filter(|port| *port != 0)?,
            None => DEFAULT_PORT,
        };
        Some(PairAddress { host, port })
    }

    /// The host in lowercase; an IPv6 address has no brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Whether the host is a `*.ts.net` name, the only kind system trust is used for.
    pub fn is_tailnet(&self) -> bool {
        is_tailnet_host(&self.host)
    }

    /// `wss://<host>[:<port>]/rpc`, the port left out when it is 443.
    pub fn url(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let port = if self.port == DEFAULT_PORT {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        format!("{ADDRESS_SCHEME}{host}{port}/{ADDRESS_PATH}")
    }
}

/// `host` in lowercase when it is a DNS name or an IPv4 address in four parts. A name whose last
/// label is a number is refused, because some resolvers read one as an IPv4 address.
fn valid_name(host: &str) -> Option<String> {
    let label = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    if host.len() > 253 || !host.split('.').all(label) {
        return None;
    }
    let last = host.rsplit('.').next()?;
    let numeric = last.bytes().all(|byte| byte.is_ascii_digit());
    if numeric && host.parse::<Ipv4Addr>().is_err() {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// A number written with decimal digits only (`str::parse` also takes a leading `+`).
fn digits(text: &str) -> Option<u64> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

/// How the phone recognises the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairTrust {
    /// By the listener's public key.
    Pinned(SpkiPin),
    /// By a certificate the platform trusts, for a `*.ts.net` address.
    System,
}

/// The transport a pairing URI asks for.
pub enum PairTransport {
    Pinned(PinnedTls),
    System(SystemTls),
}

/// A checked version 1 pairing URI. Its `Debug` hides the code, which is a one-time secret.
#[derive(Clone, PartialEq, Eq)]
pub struct PairUri {
    address: PairAddress,
    trust: PairTrust,
    code: String,
    expires_at: u64,
}

impl fmt::Debug for PairUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairUri")
            .field("address", &self.address)
            .field("trust", &self.trust)
            .field("code", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Stores a parameter's value, refusing a second one and one over `limit` bytes.
fn take<'a>(
    slot: &mut Option<&'a str>,
    value: &'a str,
    name: &'static str,
    limit: usize,
) -> Result<(), PairUriError> {
    if value.len() > limit {
        return Err(PairUriError::TooLong(name));
    }
    match slot.replace(value) {
        Some(_) => Err(PairUriError::Repeated(name)),
        None => Ok(()),
    }
}

impl PairUri {
    /// A URI for `address`, with the one-time `code` and the Unix time it expires at. System
    /// trust is refused for a host that is not under `ts.net`.
    pub fn new(
        address: PairAddress,
        trust: PairTrust,
        code: &str,
        expires_at: u64,
    ) -> Result<Self, PairUriError> {
        if trust == PairTrust::System && !address.is_tailnet() {
            return Err(PairUriError::SystemTrustHost);
        }
        if code.len() > MAX_CODE_BYTES {
            return Err(PairUriError::TooLong("code"));
        }
        if code.is_empty() || !code.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(PairUriError::Invalid("code"));
        }
        Ok(PairUri {
            address,
            trust,
            code: code.to_string(),
            expires_at,
        })
    }

    /// Reads a version 1 URI at Unix time `now`. Whitespace around it (from a scan or a paste)
    /// is ignored.
    pub fn parse(text: &str, now: u64) -> Result<Self, PairUriError> {
        let text = text.trim();
        if text.len() > MAX_URI_BYTES {
            return Err(PairUriError::TooLong("text"));
        }
        let (version, query) = text
            .strip_prefix(SCHEME)
            .and_then(|rest| rest.split_once('?'))
            .ok_or(PairUriError::NotAPairUri)?;
        if version != VERSION {
            return Err(PairUriError::UnknownVersion);
        }
        let (mut address, mut pin, mut marker, mut code, mut expiry) =
            (None, None, None, None, None);
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or(PairUriError::UnknownParameter)?;
            match key {
                "u" => take(&mut address, value, "address", MAX_ADDRESS_BYTES)?,
                "k" => take(&mut pin, value, "key", MAX_PIN_BYTES)?,
                "t" => take(&mut marker, value, "trust marker", MAX_TRUST_BYTES)?,
                "c" => take(&mut code, value, "code", MAX_CODE_BYTES)?,
                "e" => take(&mut expiry, value, "expiry", MAX_EXPIRY_BYTES)?,
                _ => return Err(PairUriError::UnknownParameter),
            }
        }
        let address = PairAddress::parse(address.ok_or(PairUriError::Missing("address"))?)?;
        let trust = match (pin, marker) {
            (Some(_), Some(_)) => return Err(PairUriError::TwoTrusts),
            (None, None) => return Err(PairUriError::NoTrust),
            (Some(pin), None) => {
                PairTrust::Pinned(SpkiPin::parse(pin).map_err(|_| PairUriError::Invalid("key"))?)
            }
            (None, Some("system")) => PairTrust::System,
            (None, Some(_)) => return Err(PairUriError::Invalid("trust marker")),
        };
        let code = code.ok_or(PairUriError::Missing("code"))?;
        let expires_at = expiry
            .ok_or(PairUriError::Missing("expiry"))
            .and_then(|expiry| digits(expiry).ok_or(PairUriError::Invalid("expiry")))?;
        let uri = PairUri::new(address, trust, code, expires_at)?;
        if now >= expires_at {
            return Err(PairUriError::Expired);
        }
        Ok(uri)
    }

    /// The URI's text. It holds the one-time code: show it to the user, do not log it.
    pub fn to_uri(&self) -> String {
        let trust = match &self.trust {
            PairTrust::Pinned(pin) => format!("k={}", pin.to_hex()),
            PairTrust::System => "t=system".to_string(),
        };
        format!(
            "{SCHEME}{VERSION}?u={}&{trust}&c={}&e={}",
            self.address.url(),
            self.code,
            self.expires_at
        )
    }

    pub fn address(&self) -> &PairAddress {
        &self.address
    }

    pub fn trust(&self) -> PairTrust {
        self.trust
    }

    /// The one-time code, exchanged for a device token when pairing.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The transport that recognises the computer the way this URI says.
    pub fn transport(&self) -> Result<PairTransport, LinkError> {
        let url = self.address.url();
        match self.trust {
            PairTrust::Pinned(pin) => PinnedTls::new(&url, pin).map(PairTransport::Pinned),
            PairTrust::System => SystemTls::new(&url).map(PairTransport::System),
        }
    }
}
