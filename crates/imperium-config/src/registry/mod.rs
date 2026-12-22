//! The settings a user can change from an app: one table listing each key with its label,
//! description, and kind, plus reading their effective values and writing them to the user's
//! `config.toml`.
//!
//! Structured lists and maps (`endpoints`, `models.catalog`, `routing.rules`, `mcp.servers`,
//! `projects`, `schedules`, `hooks`, `github.watch`, `media.speech`, `media.transcription`)
//! are not listed; they are edited in the file. `permissions` (grants and rules) has its own
//! methods, `permissions.get` and `permissions.set`; so has `budgets` (`budgets.get`,
//! `budgets.set`). Add a new scalar or list setting by adding a
//! row to [`SETTINGS`].

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value as Json;
use toml_edit::{DocumentMut, Item, TableLike};

use crate::layers::{Config, ConfigError, Layer, Source, load};
use crate::{Paths, SecretName};

mod legacy;
mod state;
mod sync;
mod table;
mod types;
mod write;

pub use legacy::*;
pub use state::*;
pub use sync::*;
pub use table::*;
pub use types::*;
pub use write::*;

#[cfg(test)]
mod tests;
