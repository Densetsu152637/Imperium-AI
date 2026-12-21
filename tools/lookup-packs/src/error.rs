//! The error of the builders: one message that says what was refused and why.

use std::fmt;

/// A refused input, a failed build or a malformed lock file.
#[derive(Debug)]
pub struct Error(String);

impl Error {
    /// An error with the given message.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self(format!("i/o error: {error}"))
    }
}

impl From<imperium_lookup::Error> for Error {
    fn from(error: imperium_lookup::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self(format!("malformed JSON: {error}"))
    }
}

impl From<toml::de::Error> for Error {
    fn from(error: toml::de::Error) -> Self {
        Self(format!("malformed lock file: {error}"))
    }
}

/// A result alias for this crate.
pub type Result<T> = std::result::Result<T, Error>;
