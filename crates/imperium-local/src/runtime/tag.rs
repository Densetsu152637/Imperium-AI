//! llama.cpp's release tags, in both forms it has used: the build tag `b<digits>` (such as
//! `b12900`, which still names every build's assets and install folder) and, since llama.cpp
//! moved its stable releases to semantic versions, `v<major>.<minor>.<patch>[-<pre-release>]`
//! (such as `v1.2.0`).
//!
//! A semver release publishes no binaries itself: it carries a `nightly-tag.txt` asset naming
//! the build tag its binaries are published under ([`marker_build`]). Imperium resolves a semver
//! release to that build once, when it reads the release ([`super::fetch_release`]), and
//! installs, folders and orders by the build number from then on.
//!
//! Ordering rule ([`compare`]): two build tags order by build number, two semver tags by
//! semantic-version precedence, and a semver tag against a build tag by the build number of the
//! semver release (its marker). A release whose build number is not known is not ordered
//! against a build tag at all (`None`), so it is never called newer; Imperium cannot install
//! such a release anyway, as it names no binaries to download.

use std::cmp::Ordering;

use super::Asset;

/// The asset a semver release carries instead of binaries: the build tag they live under.
pub const MARKER_ASSET: &str = "nightly-tag.txt";

/// A semantic version tag's parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Semver {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// The text after `-`, such as `rc.1`; a version with one precedes the same without.
    pub pre: Option<String>,
}

/// A release tag in either of llama.cpp's forms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseTag {
    Build(u64),
    Semver(Semver),
}

/// Reads `tag` as `b<digits>` or `v<major>.<minor>.<patch>[-<pre>]`; `None` for anything else
/// (a path, a branch name, a `+build` suffix).
pub fn parse_tag(tag: &str) -> Option<ReleaseTag> {
    if let Some(digits) = tag.strip_prefix('b') {
        return number(digits).map(ReleaseTag::Build);
    }
    let rest = tag.strip_prefix('v')?;
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let mut numbers = core.split('.').map(number);
    let (major, minor, patch) = (numbers.next()??, numbers.next()??, numbers.next()??);
    if numbers.next().is_some() || pre.is_some_and(|pre| !valid_pre(pre)) {
        return None;
    }
    Some(ReleaseTag::Semver(Semver {
        major,
        minor,
        patch,
        pre: pre.map(str::to_string),
    }))
}

/// A numeric part: digits only, at most 9 of them.
fn number(part: &str) -> Option<u64> {
    if part.is_empty() || part.len() > 9 || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// A pre-release: dot-separated, non-empty parts of letters, digits and `-`, at most 40 bytes
/// (so a tag is always a plain folder name).
fn valid_pre(pre: &str) -> bool {
    pre.len() <= 40
        && pre.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Whether `tag` is a release tag of either form.
pub fn valid_tag(tag: &str) -> bool {
    parse_tag(tag).is_some()
}

impl Semver {
    /// Semantic-version precedence: the numbers, then a pre-release before its release, then
    /// pre-release parts one by one (numbers before words, numbers by value, words by text).
    pub fn precedence(&self, other: &Semver) -> Ordering {
        let numbers =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        numbers.then_with(|| match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(a), Some(b)) => compare_pre(a, b),
        })
    }
}

fn compare_pre(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// Orders release `a` against `b`, each a tag with the build number it is known to publish
/// (`None`: unknown; a build tag always knows its own). See the module's ordering rule.
pub fn compare(a: (&str, Option<u64>), b: (&str, Option<u64>)) -> Option<Ordering> {
    let (tag_a, tag_b) = (parse_tag(a.0)?, parse_tag(b.0)?);
    let build = |tag: &ReleaseTag, known: Option<u64>| match tag {
        ReleaseTag::Build(build) => Some(*build),
        ReleaseTag::Semver(_) => known,
    };
    if let (Some(x), Some(y)) = (build(&tag_a, a.1), build(&tag_b, b.1)) {
        return Some(x.cmp(&y));
    }
    match (tag_a, tag_b) {
        (ReleaseTag::Semver(x), ReleaseTag::Semver(y)) => Some(x.precedence(&y)),
        _ => None,
    }
}

/// The build number a semver release's assets name directly (`llama-b12900-bin-...`), if any.
pub fn assets_build(assets: &[Asset]) -> Option<u64> {
    assets.iter().find_map(|asset| {
        let rest = asset.name.strip_prefix("llama-b")?;
        let digits = rest.split_once('-')?.0;
        match parse_tag(&format!("b{digits}"))? {
            ReleaseTag::Build(build) => Some(build),
            ReleaseTag::Semver(_) => None,
        }
    })
}

/// The build number a [`MARKER_ASSET`]'s text names (`b13368`, with surrounding whitespace).
pub fn marker_build(text: &str) -> Option<u64> {
    match parse_tag(text.trim())? {
        ReleaseTag::Build(build) => Some(build),
        ReleaseTag::Semver(_) => None,
    }
}
