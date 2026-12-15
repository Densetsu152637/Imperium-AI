//! Resolving what a user typed into a marketplace source.

use super::*;

/// Where a marketplace is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Place {
    Git(String),
    Folder(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Resolved {
    pub(super) kind: MarketplaceKind,
    pub(super) place: Place,
}

/// `owner/repo`: two name segments, no scheme, not a path.
pub(super) fn is_shorthand(source: &str) -> bool {
    let part = |text: &str| {
        !text.is_empty()
            && !text.starts_with(['.', '-'])
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    source
        .split_once('/')
        .is_some_and(|(owner, repo)| part(owner) && part(repo))
}

pub(super) fn github(source: &str) -> Resolved {
    Resolved {
        kind: MarketplaceKind::Github,
        place: Place::Git(format!("https://github.com/{source}.git")),
    }
}

/// A folder as text, without the `\\?\` prefix `canonicalize` gives on Windows.
pub(super) fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\")
        .map_or(text.clone(), str::to_string)
}

/// Reads a source. With a `base`, a folder (relative ones against it) that exists wins over
/// `owner/repo`; without one (a source already configured) `owner/repo` is always GitHub, so a
/// folder that appears later cannot take over a configured marketplace.
pub(super) fn resolve(source: &str, base: Option<&Path>) -> Result<Resolved, String> {
    let source = source.trim();
    let Some(base) = base else {
        if is_shorthand(source) {
            return Ok(github(source));
        }
        return from_parse(source, Path::new(""));
    };
    match from_parse(source, base) {
        Err(_) if is_shorthand(source) => Ok(github(source)),
        other => other,
    }
}

pub(super) fn from_parse(source: &str, base: &Path) -> Result<Resolved, String> {
    match extension_install::Source::parse(source, base)? {
        extension_install::Source::Git(url) => Ok(Resolved {
            kind: MarketplaceKind::Git,
            place: Place::Git(url),
        }),
        extension_install::Source::Path(path) => {
            let path = path
                .canonicalize()
                .map_err(|error| format!("{}: {error}", path.display()))?;
            Ok(Resolved {
                kind: MarketplaceKind::Folder,
                place: Place::Folder(path),
            })
        }
    }
}
