//! The upstream's answer head and the head forwarded to it.

use super::body::{Body, Chunk, parse_length};
use super::head::{BAD_ANSWER, Fail, Request, is_token, split_lines};

/// An upstream's answer head as the browser gets it.
#[derive(Debug)]
pub(super) struct Answer {
    /// The head, rewritten: the hop-by-hop connection headers removed, and (on a final
    /// answer) `Connection: close` added.
    pub(super) head: Vec<u8>,
    /// An interim (`1xx`) answer; the final one follows.
    pub(super) interim: bool,
    pub(super) body: Body,
}

/// Answer headers the proxy removes: this hop's, which only the proxy decides.
pub(super) const ANSWER_REMOVED: [&str; 4] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
];

/// The status code of an answer's status line (`HTTP/1.1 200 OK`), strictly. A `101` is refused:
/// the proxy never asks for a protocol switch (it refuses `Upgrade`), so one is not an answer
/// to anything it sent.
fn answer_status(first: &[u8]) -> Result<u16, Fail> {
    let status_text = first
        .strip_prefix(b"HTTP/1.1 ")
        .or_else(|| first.strip_prefix(b"HTTP/1.0 "))
        .ok_or(BAD_ANSWER)?;
    let (code, reason) = status_text.split_at_checked(3).ok_or(BAD_ANSWER)?;
    if !code.iter().all(u8::is_ascii_digit)
        || reason.first().is_some_and(|byte| *byte != b' ')
        || reason.iter().any(|byte| matches!(*byte, 0 | b'\r' | b'\n'))
    {
        return Err(BAD_ANSWER);
    }
    let status = std::str::from_utf8(code)
        .ok()
        .and_then(|code| code.parse::<u16>().ok())
        .filter(|status| *status >= 100)
        .ok_or(BAD_ANSWER)?;
    // The proxy never asks for a protocol switch (it refuses `Upgrade`), so one is not an
    // answer to anything it sent.
    if status == 101 {
        return Err(BAD_ANSWER);
    }
    Ok(status)
}

/// How an answer's body is framed: none for an interim answer, a `HEAD`, `204` and `304`, else
/// by the last transfer coding, else by the stated length, else until the connection closes.
fn answer_body(
    interim: bool,
    head_request: bool,
    status: u16,
    last_coding: Option<String>,
    lengths: &[u64],
) -> Body {
    if interim || head_request || status == 204 || status == 304 {
        Body::Done
    } else if let Some(coding) = last_coding {
        if coding == "chunked" {
            Body::Chunked(Chunk::START)
        } else {
            Body::UntilClose
        }
    } else {
        match lengths.first() {
            Some(0) => Body::Done,
            Some(length) => Body::Length(*length),
            None => Body::UntilClose,
        }
    }
}

/// Parses an answer head strictly and rewrites it for the browser. `head_request` is whether
/// the request was a `HEAD`, whose answer has no body whatever its headers say.
pub(super) fn parse_answer(head: &[u8], head_request: bool) -> Result<Answer, Fail> {
    let text = head.strip_suffix(b"\r\n\r\n").ok_or(BAD_ANSWER)?;
    let lines = split_lines(text);
    let first = lines.first().ok_or(BAD_ANSWER)?;
    let status = answer_status(first)?;
    let interim = status < 200;
    let mut out = Vec::with_capacity(head.len() + 24);
    out.extend_from_slice(first);
    out.extend_from_slice(b"\r\n");
    let mut lengths: Vec<u64> = Vec::new();
    let mut last_coding: Option<String> = None;
    for line in &lines[1..] {
        if line.is_empty()
            || line[0] == b' '
            || line[0] == b'\t'
            || line.iter().any(|byte| matches!(*byte, 0 | b'\r' | b'\n'))
        {
            return Err(BAD_ANSWER);
        }
        let colon = line
            .iter()
            .position(|byte| *byte == b':')
            .ok_or(BAD_ANSWER)?;
        let name = std::str::from_utf8(&line[..colon]).map_err(|_| BAD_ANSWER)?;
        if !is_token(name) {
            return Err(BAD_ANSWER);
        }
        let value = line[colon + 1..].trim_ascii();
        if name.eq_ignore_ascii_case("content-length") {
            lengths.push(parse_length(value).ok_or(BAD_ANSWER)?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            let codings = String::from_utf8_lossy(value);
            if let Some(last) = codings
                .split(',')
                .map(str::trim)
                .rfind(|coding| !coding.is_empty())
            {
                last_coding = Some(last.to_ascii_lowercase());
            }
        }
        if ANSWER_REMOVED
            .iter()
            .any(|removed| name.eq_ignore_ascii_case(removed))
        {
            continue;
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    if !interim {
        out.extend_from_slice(b"Connection: close\r\n");
    }
    out.extend_from_slice(b"\r\n");
    if last_coding.is_some() && !lengths.is_empty() {
        // Two framings at once: which one the browser would follow is not for the page's
        // server to set.
        return Err(BAD_ANSWER);
    }
    if lengths.windows(2).any(|pair| pair[0] != pair[1]) {
        return Err(BAD_ANSWER);
    }
    let body = answer_body(interim, head_request, status, last_coding, &lengths);
    Ok(Answer {
        head: out,
        interim,
        body,
    })
}

/// Headers the proxy replaces or removes: its own hop, never the browser's end-to-end ones.
pub(super) const REPLACED: [&str; 6] = [
    "host",
    "connection",
    "proxy-connection",
    "proxy-authorization",
    "proxy-authenticate",
    "keep-alive",
];

/// The request as the upstream gets it: origin-form, one `Host`, `Connection: close`, and the
/// browser's other headers untouched. Nothing is added that identifies or authenticates.
pub(super) fn forward_head(request: &Request, authority: &str, path: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(request.method.as_bytes());
    out.push(b' ');
    out.extend_from_slice(path.as_bytes());
    out.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    out.extend_from_slice(authority.as_bytes());
    out.extend_from_slice(b"\r\n");
    for (name, value) in &request.headers {
        if REPLACED
            .iter()
            .any(|replaced| name.eq_ignore_ascii_case(replaced))
        {
            continue;
        }
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out
}
