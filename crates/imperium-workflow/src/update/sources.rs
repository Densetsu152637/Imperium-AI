//! The user's own list of pack sources, and the checks a source must pass.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{UpdateError, check_name, io};

/// One update source, from the user's own `pack-sources.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// A Git URL (`https://`, `ssh://`, `git@host:path` or `file://`), with no credentials.
    pub url: String,
    /// A branch or tag; none is the repository's default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// Checks that `url` is one of the transports packs are fetched over.
pub fn check_url(url: &str) -> Result<(), UpdateError> {
    let bad = |why: &str| -> Result<(), UpdateError> {
        Err(UpdateError::Invalid(format!(
            "{url:?} cannot be a pack source: {why}"
        )))
    };
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return bad("it is empty or has spaces");
    }
    if url.starts_with('-') || url.contains("::") {
        return bad("it looks like an option or a git transport helper");
    }
    let rest = ["https://", "ssh://"]
        .iter()
        .find_map(|scheme| url.strip_prefix(scheme));
    if let Some(rest) = rest {
        let authority = rest.split('/').next().unwrap_or(rest);
        if authority.is_empty() {
            return bad("it has no host");
        }
        if authority
            .rsplit('@')
            .next()
            .is_some_and(|host| host.starts_with('-'))
        {
            return bad("the host looks like an option");
        }
        // `ssh://git@host/...` names a user, not a secret; a password or a token is the problem.
        if authority.contains(':') && authority.contains('@') {
            return bad("do not put a password or token in the address");
        }
        if url.starts_with("https://") && authority.contains('@') {
            return bad("do not put credentials in the address");
        }
        return Ok(());
    }
    if url.starts_with("file://") && url.len() > "file://".len() {
        return Ok(());
    }
    if let Some(rest) = url.strip_prefix("git@")
        && rest.contains(':')
    {
        return if rest.starts_with('-') {
            bad("the host looks like an option")
        } else {
            Ok(())
        };
    }
    bad("use https://, ssh://, git@host:path or file://")
}

/// Checks a branch or tag name.
pub fn check_revision(revision: &str) -> Result<(), UpdateError> {
    if !revision.is_empty()
        && revision.len() <= 100
        && !revision.starts_with('-')
        && !revision.contains("..")
        && revision
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        Ok(())
    } else {
        Err(UpdateError::Invalid(format!(
            "{revision:?} is not a branch or tag name"
        )))
    }
}

/// The user's pack sources. They live in `<config>/pack-sources.toml` and nowhere else: a
/// project's files and environment variables cannot add one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sources {
    #[serde(default)]
    sources: BTreeMap<String, Source>,
}

impl Sources {
    /// The sources' file name inside the configuration folder.
    pub const FILE: &'static str = "pack-sources.toml";

    /// The path of the sources file in `config_dir`.
    pub fn path(config_dir: &Path) -> PathBuf {
        config_dir.join(Self::FILE)
    }

    /// Reads the sources file in `config_dir`; a missing file is an empty list, and an entry with a bad name, address or revision is an error.
    pub fn load(config_dir: &Path) -> Result<Self, UpdateError> {
        let path = Self::path(config_dir);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Sources::default());
            }
            Err(error) => return Err(io(&path)(error)),
        };
        let sources: Sources = toml::from_str(&text)
            .map_err(|error| UpdateError::Invalid(format!("{}: {error}", path.display())))?;
        for (name, source) in &sources.sources {
            check_name(name)?;
            check_url(&source.url)?;
            if let Some(revision) = &source.revision {
                check_revision(revision)?;
            }
        }
        Ok(sources)
    }

    /// Writes the sources file in `config_dir` atomically, creating the folder if needed.
    pub fn save(&self, config_dir: &Path) -> Result<(), UpdateError> {
        std::fs::create_dir_all(config_dir).map_err(io(config_dir))?;
        let text = toml::to_string(self).map_err(|error| {
            UpdateError::Invalid(format!("could not write the sources: {error}"))
        })?;
        write_atomic(&Self::path(config_dir), &text)
    }

    /// The source named `name`, if any.
    pub fn get(&self, name: &str) -> Option<&Source> {
        self.sources.get(name)
    }

    /// Every source by name, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Source)> {
        self.sources.iter()
    }

    /// Adds a source; the name, address and revision are checked, and a name already taken is refused.
    pub fn add(&mut self, name: &str, source: Source) -> Result<(), UpdateError> {
        check_name(name)?;
        check_url(&source.url)?;
        if let Some(revision) = &source.revision {
            check_revision(revision)?;
        }
        if self.sources.contains_key(name) {
            return Err(UpdateError::Invalid(format!(
                "a pack source named {name} already exists; remove it first to change it"
            )));
        }
        self.sources.insert(name.to_string(), source);
        Ok(())
    }

    /// Removes the source named `name`; whether there was one.
    pub fn remove(&mut self, name: &str) -> bool {
        self.sources.remove(name).is_some()
    }
}

pub(super) fn write_atomic(path: &Path, text: &str) -> Result<(), UpdateError> {
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, text).map_err(io(&temp))?;
    std::fs::rename(&temp, path).map_err(io(path))
}
