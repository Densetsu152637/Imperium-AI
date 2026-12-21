//! The pairing URI: what a computer shows (as text or a QR code) for a phone to pair with it.
//!
//! Version 1 is `imperium-pair:v1?host=<host>&port=<port>&code=<code>&spki=<pin>`: the address
//! of the phone listener, the one-time pairing code, and the SHA-256 of the listener's
//! SubjectPublicKeyInfo as 64 hexadecimal characters (written lowercase; read in either case).
//! The host must be one the listener answers to: an IP address (IPv6 unbracketed), `localhost`,
//! the daemon's own host name, or a `*.ts.net` name; the listener refuses any other `Host` with
//! 421, which the client reports as [`crate::LinkError::Refused`]. Parameters may come in any order; a reader ignores parameters it does
//! not know (a later version 1 may add some) and refuses a known one given twice. None of the
//! values needs percent-encoding, and a value that would is refused.

use std::fmt;
use std::net::Ipv6Addr;

use crate::error::LinkError;
use crate::tls::{PinnedTls, SpkiPin};

/// What every version 1 pairing URI starts with.
pub const PAIRING_URI_PREFIX: &str = "imperium-pair:v1?";

/// A parsed version 1 pairing URI. Its `Debug` hides the code, which is a one-time secret.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingUri {
    pub host: String,
    pub port: u16,
    pub code: String,
    pub spki: SpkiPin,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PairingUriError {
    #[error("not an imperium-pair:v1 URI")]
    NotVersion1,
    #[error("the pairing URI has no {0}")]
    Missing(&'static str),
    #[error("the pairing URI's {0} is not valid")]
    Invalid(&'static str),
    #[error("the pairing URI gives {0} more than once")]
    Repeated(&'static str),
}

impl fmt::Debug for PairingUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingUri")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("code", &"<redacted>")
            .field("spki", &self.spki)
            .finish()
    }
}

fn valid_host(host: &str) -> bool {
    if host.contains(':') {
        return host.parse::<Ipv6Addr>().is_ok();
    }
    !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

fn valid_code(code: &str) -> bool {
    !code.is_empty() && code.len() <= 64 && code.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn valid_spki(spki: &str) -> bool {
    spki.len() == 64 && spki.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl PairingUri {
    /// Reads a version 1 pairing URI. Surrounding whitespace (a trailing newline from a file or
    /// a scan) is ignored.
    pub fn parse(text: &str) -> Result<Self, PairingUriError> {
        let query = text
            .trim()
            .strip_prefix(PAIRING_URI_PREFIX)
            .ok_or(PairingUriError::NotVersion1)?;
        let mut host = None;
        let mut port = None;
        let mut code = None;
        let mut spki = None;
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let (slot, name) = match key {
                "host" => (&mut host, "host"),
                "port" => (&mut port, "port"),
                "code" => (&mut code, "code"),
                "spki" => (&mut spki, "spki"),
                _ => continue,
            };
            if slot.replace(value).is_some() {
                return Err(PairingUriError::Repeated(name));
            }
        }
        let host = host.ok_or(PairingUriError::Missing("host"))?;
        if !valid_host(host) {
            return Err(PairingUriError::Invalid("host"));
        }
        let port = port
            .ok_or(PairingUriError::Missing("port"))?
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or(PairingUriError::Invalid("port"))?;
        let code = code.ok_or(PairingUriError::Missing("code"))?;
        if !valid_code(code) {
            return Err(PairingUriError::Invalid("code"));
        }
        let spki = spki.ok_or(PairingUriError::Missing("spki"))?;
        if !valid_spki(spki) {
            return Err(PairingUriError::Invalid("spki"));
        }
        let spki = SpkiPin::parse(spki).map_err(|_| PairingUriError::Invalid("spki"))?;
        Ok(PairingUri {
            host: host.to_string(),
            port,
            code: code.to_string(),
            spki,
        })
    }

    /// The URI's text, with the parameters in the order `host`, `port`, `code`, `spki`. It holds
    /// the one-time code: show it to the user, do not log it.
    pub fn to_uri(&self) -> String {
        format!(
            "{PAIRING_URI_PREFIX}host={}&port={}&code={}&spki={}",
            self.host,
            self.port,
            self.code,
            self.spki.to_hex()
        )
    }

    /// The phone listener's WebSocket address, `wss://<host>:<port>/rpc`.
    pub fn wss_url(&self) -> String {
        if self.host.contains(':') {
            format!("wss://[{}]:{}/rpc", self.host, self.port)
        } else {
            format!("wss://{}:{}/rpc", self.host, self.port)
        }
    }

    /// The pinned transport for this computer: [`PinnedTls::pair`] with [`PairingUri::code`],
    /// then [`crate::Connection::open`] with the token it returns.
    pub fn transport(&self) -> Result<PinnedTls, LinkError> {
        PinnedTls::new(&self.wss_url(), self.spki)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spki() -> String {
        "0123456789abcdef".repeat(4)
    }

    #[test]
    fn a_uri_round_trips() {
        let uri = PairingUri {
            host: "192.168.1.5".into(),
            port: 9443,
            code: "Kq7Zr2Wx".into(),
            spki: SpkiPin::parse(&spki()).unwrap(),
        };
        let text = uri.to_uri();
        assert_eq!(
            text,
            format!(
                "imperium-pair:v1?host=192.168.1.5&port=9443&code=Kq7Zr2Wx&spki={}",
                spki()
            )
        );
        assert_eq!(PairingUri::parse(&format!("{text}\n")).unwrap(), uri);
        assert_eq!(uri.wss_url(), "wss://192.168.1.5:9443/rpc");
        assert!(!format!("{uri:?}").contains("Kq7Zr2Wx"));
    }

    #[test]
    fn order_and_unknown_parameters_do_not_matter_and_ipv6_is_bracketed_in_the_url() {
        let text = format!(
            "imperium-pair:v1?spki={}&later=1&code=7&port=1&host=::1",
            spki().to_uppercase()
        );
        let uri = PairingUri::parse(&text).unwrap();
        assert_eq!(uri.host, "::1");
        assert_eq!(uri.spki.to_hex(), spki());
        assert_eq!(uri.wss_url(), "wss://[::1]:1/rpc");
        assert!(uri.transport().is_ok());
    }

    #[test]
    fn malformed_uris_are_refused() {
        let good = |host: &str, port: &str, code: &str, spki: &str| {
            format!("imperium-pair:v1?host={host}&port={port}&code={code}&spki={spki}")
        };
        let s = spki();
        let cases = [
            (
                "imperium-pair:v2?host=a".to_string(),
                PairingUriError::NotVersion1,
            ),
            (
                "https://example.com".to_string(),
                PairingUriError::NotVersion1,
            ),
            (
                format!("imperium-pair:v1?port=1&code=1&spki={s}"),
                PairingUriError::Missing("host"),
            ),
            (
                format!("imperium-pair:v1?host=a&code=1&spki={s}"),
                PairingUriError::Missing("port"),
            ),
            (
                "imperium-pair:v1?host=a&port=1&code=1".to_string(),
                PairingUriError::Missing("spki"),
            ),
            (good("a b", "1", "1", &s), PairingUriError::Invalid("host")),
            (
                good("1:2:x", "1", "1", &s),
                PairingUriError::Invalid("host"),
            ),
            (good("a", "0", "1", &s), PairingUriError::Invalid("port")),
            (
                good("a", "65536", "1", &s),
                PairingUriError::Invalid("port"),
            ),
            (good("a", "1", "", &s), PairingUriError::Invalid("code")),
            (
                good("a", "1", "12%2034", &s),
                PairingUriError::Invalid("code"),
            ),
            (
                good("a", "1", "1", &s[..62]),
                PairingUriError::Invalid("spki"),
            ),
            (
                good("a", "1", "1", &format!("{}:{}", &s[..32], &s[32..])),
                PairingUriError::Invalid("spki"),
            ),
            (
                format!("{}&code=2", good("a", "1", "1", &s)),
                PairingUriError::Repeated("code"),
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(PairingUri::parse(&text), Err(expected), "{text}");
        }
    }
}
