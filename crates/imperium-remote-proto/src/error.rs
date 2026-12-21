use thiserror::Error;

/// Why bytes from the wire were refused. No variant carries the refused bytes, so an error can
/// be logged without leaking frame contents or key material.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DecodeError {
    /// The input ended before a field did.
    #[error("message truncated")]
    Truncated,
    /// Bytes remained after the last field.
    #[error("trailing bytes after message")]
    TrailingBytes,
    /// A message or field is longer than its limit.
    #[error("{what} too long: {len} bytes, limit {max}")]
    TooLong {
        /// What was too long.
        what: &'static str,
        /// The length found.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// The leading tag or kind byte names no known message.
    #[error("unknown {what} {value}")]
    Unknown {
        /// What the byte selects.
        what: &'static str,
        /// The byte found.
        value: u16,
    },
    /// A field holds a value the protocol does not allow.
    #[error("invalid {0}")]
    Invalid(&'static str),
}
