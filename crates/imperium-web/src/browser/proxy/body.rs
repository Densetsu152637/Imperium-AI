//! The framing of a request body: a stated length or a chunked stream.

use super::head::{BAD_REQUEST, Fail, Request};
use super::{MAX_CHUNK_EXTENSION, MAX_HEAD};

/// Where a message body ends, found as its bytes go by, so that nothing past its end is
/// passed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Body {
    /// No body, or its end has been reached.
    Done,
    /// This many bytes still belong to it.
    Length(u64),
    /// A chunked body, at this point of the chunk grammar.
    Chunked(Chunk),
    /// Everything up to the end of the connection (an answer's only).
    UntilClose,
}

/// A point in the chunked body grammar (RFC 9112, section 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Chunk {
    /// The size's hex digits, `digits` of them read so far.
    Size {
        size: u64,
        digits: u8,
    },
    /// After the size, an extension (or white space) up to the line's end.
    Extension {
        size: u64,
        length: usize,
    },
    /// The line feed that ends the size line.
    SizeLf {
        size: u64,
    },
    /// This many data bytes still to come.
    Data(u64),
    /// The CR LF after a chunk's data.
    DataCr,
    DataLf,
    /// At the start of a trailer line, or of the blank line that ends the body; `length` is
    /// the trailer read so far.
    TrailerStart {
        length: usize,
    },
    TrailerLine {
        length: usize,
    },
    TrailerLf {
        length: usize,
    },
    /// The line feed of the final blank line.
    EndLf,
}

impl Chunk {
    pub(super) const START: Chunk = Chunk::Size { size: 0, digits: 0 };

    /// The point after `byte`, `None` once the body has ended, or an error for a byte the
    /// grammar does not allow there.
    pub(super) fn after(self, byte: u8) -> Result<Option<Chunk>, BadBody> {
        let next = match self {
            Chunk::Size { size, digits } => match char::from(byte).to_digit(16) {
                Some(value) if digits < 16 => Chunk::Size {
                    size: (size << 4) | u64::from(value),
                    digits: digits + 1,
                },
                Some(_) => return Err(BadBody),
                None if digits == 0 => return Err(BadBody),
                None if matches!(byte, b';' | b' ' | b'\t') => Chunk::Extension { size, length: 0 },
                None if byte == b'\r' => Chunk::SizeLf { size },
                None => return Err(BadBody),
            },
            Chunk::Extension { size, length } => match byte {
                b'\r' => Chunk::SizeLf { size },
                b'\n' | 0 => return Err(BadBody),
                _ if length >= MAX_CHUNK_EXTENSION => return Err(BadBody),
                _ => Chunk::Extension {
                    size,
                    length: length + 1,
                },
            },
            Chunk::SizeLf { size } => match byte {
                b'\n' if size == 0 => Chunk::TrailerStart { length: 0 },
                b'\n' => Chunk::Data(size),
                _ => return Err(BadBody),
            },
            Chunk::Data(left) if left > 1 => Chunk::Data(left - 1),
            Chunk::Data(_) => Chunk::DataCr,
            Chunk::DataCr if byte == b'\r' => Chunk::DataLf,
            Chunk::DataLf if byte == b'\n' => Chunk::START,
            Chunk::DataCr | Chunk::DataLf => return Err(BadBody),
            Chunk::TrailerStart { length } => match byte {
                b'\r' => Chunk::EndLf,
                b'\n' | 0 => return Err(BadBody),
                _ => Chunk::TrailerLine { length: length + 1 },
            },
            Chunk::TrailerLine { length } => match byte {
                b'\r' => Chunk::TrailerLf { length: length + 1 },
                b'\n' | 0 => return Err(BadBody),
                _ if length >= MAX_HEAD => return Err(BadBody),
                _ => Chunk::TrailerLine { length: length + 1 },
            },
            Chunk::TrailerLf { length } if byte == b'\n' => {
                Chunk::TrailerStart { length: length + 1 }
            }
            Chunk::TrailerLf { .. } => return Err(BadBody),
            Chunk::EndLf if byte == b'\n' => return Ok(None),
            Chunk::EndLf => return Err(BadBody),
        };
        Ok(Some(next))
    }
}

/// A body whose bytes break its framing.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BadBody;

impl Body {
    pub(super) fn done(&self) -> bool {
        *self == Body::Done
    }

    /// How many of `bytes` (the next ones of the message) belong to the body; the rest are
    /// past its end.
    pub(super) fn take(&mut self, bytes: &[u8]) -> Result<usize, BadBody> {
        match self {
            Body::Done => Ok(0),
            Body::UntilClose => Ok(bytes.len()),
            Body::Length(left) => {
                let used = usize::try_from(*left).map_or(bytes.len(), |left| left.min(bytes.len()));
                *left -= used as u64;
                if *left == 0 {
                    *self = Body::Done;
                }
                Ok(used)
            }
            Body::Chunked(point) => {
                let mut used = 0;
                while used < bytes.len() {
                    // Data is skipped in one step; the grammar around it byte by byte.
                    if let Chunk::Data(left) = *point {
                        let step = usize::try_from(left)
                            .map_or(bytes.len() - used, |left| left.min(bytes.len() - used));
                        used += step;
                        let left = left - step as u64;
                        *point = if left == 0 {
                            Chunk::DataCr
                        } else {
                            Chunk::Data(left)
                        };
                        continue;
                    }
                    let byte = bytes[used];
                    used += 1;
                    match point.after(byte)? {
                        Some(next) => *point = next,
                        None => {
                            *self = Body::Done;
                            return Ok(used);
                        }
                    }
                }
                Ok(used)
            }
        }
    }
}

pub(super) fn parse_length(value: &[u8]) -> Option<u64> {
    if value.is_empty() || value.len() > 19 || !value.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(value).ok()?.parse().ok()
}

/// A request's body as its head states it: exactly one `Content-Length`, or exactly one
/// `Transfer-Encoding: chunked` and no length, or none. Anything else could be read two ways
/// (a smuggled second request), so it is refused.
pub(super) fn request_body(request: &Request) -> Result<Body, Fail> {
    let mut length = None;
    let mut chunked = false;
    for (name, value) in &request.headers {
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.eq_ignore_ascii_case(b"chunked") {
                return Err(BAD_REQUEST);
            }
            chunked = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(BAD_REQUEST);
            }
            length = Some(parse_length(value).ok_or(BAD_REQUEST)?);
        }
    }
    match (chunked, length) {
        (true, Some(_)) => Err(BAD_REQUEST),
        (true, None) => Ok(Body::Chunked(Chunk::START)),
        (false, None | Some(0)) => Ok(Body::Done),
        (false, Some(length)) => Ok(Body::Length(length)),
    }
}
