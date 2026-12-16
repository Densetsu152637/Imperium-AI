//! The request head: reading it, parsing it and planning where it goes.

use super::REFUSAL_WRITE;
use super::body::{Body, request_body};
use super::serve::Activity;
use std::net::Ipv6Addr;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

/// Why a request is not served: the status line and a short reason, with no page text in it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Fail(
    pub(super) u16,
    pub(super) &'static str,
    pub(super) &'static str,
);

pub(super) const BAD_REQUEST: Fail = Fail(400, "Bad Request", "the request could not be parsed");
pub(super) const BAD_TARGET: Fail = Fail(
    400,
    "Bad Request",
    "the target is not an absolute http URL or a host and port",
);
pub(super) const NO_UPGRADE: Fail = Fail(
    501,
    "Not Implemented",
    "an upgrade is only served through a tunnel",
);
pub(super) const PRIVATE: Fail = Fail(403, "Forbidden", "refused: the address is not a public one");
pub(super) const UNRESOLVED: Fail = Fail(502, "Bad Gateway", "the name did not resolve");
pub(super) const UNREACHABLE: Fail = Fail(502, "Bad Gateway", "the host could not be reached");
pub(super) const BUSY: Fail = Fail(503, "Service Unavailable", "too many open connections");
pub(super) const SLOW: Fail = Fail(
    408,
    "Request Timeout",
    "no complete request arrived in time",
);
pub(super) const TOO_LARGE: Fail = Fail(
    431,
    "Request Header Fields Too Large",
    "the request head is too large",
);
pub(super) const BAD_ANSWER: Fail = Fail(502, "Bad Gateway", "the answer could not be parsed");

pub(super) async fn refuse<W: AsyncWrite + Unpin>(client: &mut W, fail: Fail) {
    let Fail(status, reason, why) = fail;
    let body = format!("{why}\n");
    let text = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = timeout(REFUSAL_WRITE, async {
        let _ = client.write_all(text.as_bytes()).await;
        let _ = client.shutdown().await;
    })
    .await;
}

pub(super) enum HeadError {
    Closed,
    TooLarge,
}

/// Reads up to the end of a head (after the bytes already in `buffer`); returns it (blank line
/// included) and the bytes that came after it. A head longer than `limit` is an error.
pub(super) async fn read_head<R: AsyncRead + Unpin>(
    from: &mut R,
    mut buffer: Vec<u8>,
    limit: usize,
    activity: Option<&Activity>,
) -> Result<(Vec<u8>, Vec<u8>), HeadError> {
    let mut chunk = [0_u8; 2048];
    let mut searched = 0;
    loop {
        if let Some(at) = buffer[searched..]
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        {
            let end = searched + at + 4;
            let rest = buffer.split_off(end);
            return Ok((buffer, rest));
        }
        if buffer.len() > limit {
            return Err(HeadError::TooLarge);
        }
        searched = buffer.len().saturating_sub(3);
        let read = match from.read(&mut chunk).await {
            Ok(0) | Err(_) => return Err(HeadError::Closed),
            Ok(read) => read,
        };
        if let Some(activity) = activity {
            activity.touch();
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

pub(super) struct Request {
    pub(super) method: String,
    pub(super) target: String,
    pub(super) headers: Vec<(String, Vec<u8>)>,
}

pub(super) fn split_lines(mut rest: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    while let Some(at) = rest.windows(2).position(|window| window == b"\r\n") {
        lines.push(&rest[..at]);
        rest = &rest[at + 2..];
    }
    lines.push(rest);
    lines
}

pub(super) fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// Parses a request head exactly: anything the grammar does not allow is an error, so a head
/// that two parsers could read differently is refused instead.
pub(super) fn parse_head(head: &[u8]) -> Result<Request, Fail> {
    let body = head.strip_suffix(b"\r\n\r\n").ok_or(BAD_REQUEST)?;
    let lines = split_lines(body);
    let first = lines.first().ok_or(BAD_REQUEST)?;
    if !first
        .iter()
        .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
    {
        return Err(BAD_REQUEST);
    }
    let first = std::str::from_utf8(first).map_err(|_| BAD_REQUEST)?;
    let mut parts = first.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(BAD_REQUEST);
    };
    if !is_token(method) || !method.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(BAD_REQUEST);
    }
    if target.is_empty() || !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return Err(BAD_REQUEST);
    }
    let mut headers = Vec::new();
    for line in &lines[1..] {
        if line.is_empty()
            || line[0] == b' '
            || line[0] == b'\t'
            || line.iter().any(|byte| matches!(*byte, 0 | b'\r' | b'\n'))
        {
            return Err(BAD_REQUEST);
        }
        let colon = line
            .iter()
            .position(|byte| *byte == b':')
            .ok_or(BAD_REQUEST)?;
        let name = std::str::from_utf8(&line[..colon]).map_err(|_| BAD_REQUEST)?;
        if !is_token(name) {
            return Err(BAD_REQUEST);
        }
        let value = line[colon + 1..].trim_ascii();
        headers.push((name.to_string(), value.to_vec()));
    }
    Ok(Request {
        method: method.to_string(),
        target: target.to_string(),
        headers,
    })
}

pub(super) fn has_token(value: &[u8], wanted: &str) -> bool {
    String::from_utf8_lossy(value)
        .split(',')
        .any(|token| token.trim().eq_ignore_ascii_case(wanted))
}

/// A host and port as the browser named them.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Authority {
    /// Without the brackets of an IPv6 literal.
    pub(super) host: String,
    pub(super) port: u16,
}

/// `host`, `host:port` or `[v6]:port`, strictly: no userinfo, path, escapes or non-ASCII.
pub(super) fn parse_authority(text: &str, default_port: Option<u16>) -> Option<Authority> {
    if text.is_empty() || text.len() > 300 {
        return None;
    }
    let (host, port_text) = if let Some(inner) = text.strip_prefix('[') {
        let close = inner.find(']')?;
        let host = &inner[..close];
        let after = &inner[close + 1..];
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':')?)
        };
        host.parse::<Ipv6Addr>().ok()?;
        (host, port)
    } else {
        let (host, port) = match text.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        };
        if !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
        {
            return None;
        }
        (host, port)
    };
    if host.is_empty() {
        return None;
    }
    let port = match port_text {
        Some(digits) => {
            if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            digits.parse::<u16>().ok()?
        }
        None => default_port?,
    };
    Some(Authority {
        host: host.to_string(),
        port,
    })
}

pub(super) enum Kind {
    /// `CONNECT`: bytes are copied both ways after a `200`.
    Tunnel,
    /// A plain request, rewritten and sent with its path, then its body (and nothing after).
    Plain {
        authority: String,
        path: String,
        body: Body,
    },
}

pub(super) struct Plan {
    pub(super) target: Authority,
    pub(super) kind: Kind,
}

pub(super) fn plan(request: &Request) -> Result<Plan, Fail> {
    if request.method == "CONNECT" {
        let target = parse_authority(&request.target, None).ok_or(BAD_TARGET)?;
        return Ok(Plan {
            target,
            kind: Kind::Tunnel,
        });
    }
    let upgrades = request.headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("upgrade")
            || (name.eq_ignore_ascii_case("connection") && has_token(value, "upgrade"))
    });
    if upgrades {
        return Err(NO_UPGRADE);
    }
    let rest = request
        .target
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("http://"))
        .map(|_| &request.target[7..])
        .ok_or(BAD_TARGET)?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if tail.contains('#') {
        return Err(BAD_TARGET);
    }
    let path = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };
    let target = parse_authority(authority, Some(80)).ok_or(BAD_TARGET)?;
    let body = request_body(request)?;
    Ok(Plan {
        target,
        kind: Kind::Plain {
            authority: authority.to_string(),
            path,
            body,
        },
    })
}
