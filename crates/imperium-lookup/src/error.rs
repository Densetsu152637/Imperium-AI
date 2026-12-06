//! Errors of the pack reader and builder.

use std::path::PathBuf;

/// Why a pack was refused or a lookup failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The pack file could not be read or hashed.
    #[error("cannot read pack {path}: {source}")]
    Io {
        /// The pack path.
        path: PathBuf,
        /// The cause.
        source: std::io::Error,
    },
    /// SQLite refused an operation.
    #[error("pack database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// The pack's SHA-256 differs from the one the daemon pinned.
    #[error("pack hash mismatch: expected {expected}, found {found}")]
    HashMismatch {
        /// The pinned hash.
        expected: String,
        /// The hash of the file.
        found: String,
    },
    /// The pack's tables, columns, FTS configuration or objects differ from the format.
    #[error("pack schema refused: {0}")]
    Schema(String),
    /// The manifest is missing, malformed or lacks a required licence field.
    #[error("pack manifest refused: {0}")]
    Manifest(String),
    /// The pack file is not safe to open (a symlink, or it changed while it was opened).
    #[error("pack file refused: {0}")]
    Unsafe(String),
    /// The query cannot be served (empty or too long).
    #[error("invalid query: {0}")]
    Query(String),
}

/// A result alias for this crate.
pub type Result<T> = std::result::Result<T, Error>;
