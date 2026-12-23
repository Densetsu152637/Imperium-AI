//! The credential store: what is kept per server, bound to the server's URL.

use super::url::canonical;
use super::{MAX_LIFETIME_SECS, OAuthError};
use imperium_api::time::unix_secs;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Where sign-in state is kept: the OS keychain in the daemon, memory in tests. Keys are secret
/// names (see [`credential_keys`]).
pub trait CredentialStore: Send + Sync + fmt::Debug {
    /// Reads a value; `None` when absent.
    fn load(&self, key: &str) -> Result<Option<String>, String>;
    /// Stores or replaces a value.
    fn store(&self, key: &str, value: &str) -> Result<(), String>;
    /// Removes a value; whether one existed.
    fn delete(&self, key: &str) -> Result<bool, String>;
}

pub(super) fn key(server: &str, part: &str) -> String {
    format!("mcp.{server}.oauth.{part}")
}

/// The three keys a server's sign-in occupies: its registration and endpoints, its access token,
/// and its refresh token. They are separate because a keychain entry may be small.
pub fn credential_keys(server: &str) -> [String; 3] {
    [
        key(server, "meta"),
        key(server, "access"),
        key(server, "refresh"),
    ]
}

/// Every part a server's sign-in state is kept under: [`credential_keys`]'s three and the client
/// registration, which outlives a sign-out. A test holds it to every key this module builds.
const PARTS: [&str; 4] = ["meta", "access", "refresh", "client"];

/// Every key anything of `server`'s sign-in may be stored under, for looking up what must be
/// kept out of an export. `meta` and `client` hold JSON records, the others a bare token.
pub fn all_credential_keys(server: &str) -> [String; 4] {
    PARTS.map(|part| key(server, part))
}

pub(super) fn store_error(message: String) -> OAuthError {
    OAuthError(format!("the keychain refused the sign-in state: {message}"))
}

/// The registration, endpoints and expiry of a sign-in (everything but the two tokens).
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Meta {
    /// The server URL the tokens were issued for (the `resource` indicator).
    pub(super) resource: String,
    pub(super) issuer: String,
    pub(super) token_endpoint: String,
    #[serde(default)]
    pub(super) revocation_endpoint: Option<String>,
    pub(super) client_id: String,
    #[serde(default)]
    pub(super) client_secret: Option<String>,
    /// When the access token expires, in Unix seconds.
    pub(super) expires_at: u64,
    #[serde(default)]
    pub(super) scope: Option<String>,
}

#[derive(Clone)]
pub(super) struct Stored {
    pub(super) meta: Meta,
    pub(super) access: Option<String>,
    pub(super) refresh: Option<String>,
}

/// The client registration kept for reuse: the next sign-in to the same authorization server
/// reuses it (and the port it was registered with) instead of registering again.
#[derive(Serialize, Deserialize)]
pub(super) struct ClientRecord {
    pub(super) issuer: String,
    pub(super) client_id: String,
    #[serde(default)]
    pub(super) client_secret: Option<String>,
    pub(super) port: u16,
}

pub(super) fn load_client(store: &dyn CredentialStore, server: &str) -> Option<ClientRecord> {
    let text = store.load(&key(server, "client")).ok().flatten()?;
    serde_json::from_str(&text).ok()
}

pub(super) fn load(
    store: &dyn CredentialStore,
    server: &str,
) -> Result<Option<Stored>, OAuthError> {
    let Some(meta) = store.load(&key(server, "meta")).map_err(store_error)? else {
        return Ok(None);
    };
    let meta: Meta = serde_json::from_str(&meta).map_err(|error| {
        OAuthError(format!(
            "the stored sign-in for {server} is unreadable: {error}"
        ))
    })?;
    let access = store.load(&key(server, "access")).map_err(store_error)?;
    let refresh = store.load(&key(server, "refresh")).map_err(store_error)?;
    Ok(Some(Stored {
        meta,
        access,
        refresh,
    }))
}

pub(super) fn save(
    store: &dyn CredentialStore,
    server: &str,
    stored: &Stored,
) -> Result<(), OAuthError> {
    let meta = serde_json::to_string(&stored.meta)
        .map_err(|error| OAuthError(format!("could not encode the sign-in: {error}")))?;
    match &stored.access {
        Some(access) => store
            .store(&key(server, "access"), access)
            .map_err(store_error)?,
        None => {
            store.delete(&key(server, "access")).map_err(store_error)?;
        }
    }
    match &stored.refresh {
        Some(refresh) => store
            .store(&key(server, "refresh"), refresh)
            .map_err(store_error)?,
        None => {
            store.delete(&key(server, "refresh")).map_err(store_error)?;
        }
    }
    store
        .store(&key(server, "meta"), &meta)
        .map_err(store_error)
}

/// Removes everything stored for `server`. Returns whether anything was there.
pub fn forget(store: &dyn CredentialStore, server: &str) -> Result<bool, OAuthError> {
    let mut found = false;
    for name in credential_keys(server) {
        found |= store.delete(&name).map_err(store_error)?;
    }
    Ok(found)
}

/// Removes everything stored for `server`, including the client registration kept for reuse.
pub fn forget_all(store: &dyn CredentialStore, server: &str) -> Result<bool, OAuthError> {
    let found = forget(store, server)?;
    let registration = store.delete(&key(server, "client")).map_err(store_error)?;
    Ok(found || registration)
}

/// Whether `server` has a sign-in stored for exactly `url` (tokens for another URL do not count).
pub fn is_signed_in(store: &dyn CredentialStore, server: &str, url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    match load(store, server) {
        Ok(Some(stored)) => {
            stored.meta.resource == canonical(&parsed)
                && (stored.access.is_some() || stored.refresh.is_some())
        }
        _ => false,
    }
}

/// When a token that lives `expires_in` seconds expires (clamped, never overflowing).
pub(super) fn expiry(expires_in: u64) -> u64 {
    unix_secs().saturating_add(expires_in.min(MAX_LIFETIME_SECS))
}

#[cfg(test)]
mod tests {
    use super::PARTS;

    /// The parts of every call to `key(<server>, <part>)` in `source` that [`PARTS`] does not
    /// list; a part that is not a string literal is returned as written, so it is one of them.
    fn unlisted(source: &str) -> Vec<String> {
        source
            .match_indices("key(")
            .filter(|(at, _)| {
                // Not `credential_key(`, and not the function itself.
                let before = &source[..*at];
                !before.ends_with(|c: char| c.is_alphanumeric() || c == '_')
                    && !before.ends_with("fn ")
            })
            .filter_map(|(at, call)| {
                let arguments = source[at + call.len()..].split(')').next()?;
                let (_, part) = arguments.trim().trim_end_matches(',').split_once(',')?;
                let part = part.trim();
                let listed = PARTS.iter().any(|known| part == format!("\"{known}\""));
                (!listed).then(|| part.to_string())
            })
            .collect()
    }

    #[test]
    fn every_part_a_sign_in_is_stored_under_is_listed() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/oauth");
        let mut calls = 0;
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            // Without this module, whose fixtures below are not calls.
            let source = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
            calls += source.matches("key(server, \"").count();
            // `PARTS.map` is where the list itself becomes keys.
            let source = source.replace("PARTS.map(|part| key(server, part))", "");
            assert_eq!(
                unlisted(&source),
                Vec::<String>::new(),
                "{}",
                path.display()
            );
        }
        assert!(calls >= PARTS.len(), "the sources were read");
    }

    #[test]
    fn a_new_part_is_noticed() {
        assert_eq!(unlisted("store.load(&key(server, \"id\"))"), ["\"id\""]);
        assert_eq!(
            unlisted("key(\n    &self.server,\n    \"device\",\n)"),
            ["\"device\""]
        );
        assert_eq!(unlisted("key(server, part)"), ["part"]);
        assert!(unlisted("key(server, \"client\") credential_key(a, b)").is_empty());
    }
}

// ---- URLs ----
