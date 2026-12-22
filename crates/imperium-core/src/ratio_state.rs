//! A session's Ratio state that outlives the daemon: the session's
//! secret key and each agent's store head in the daemon's secret store (the keychain, or the
//! encrypted file on a server), never in the journal and never sent to a client; and each agent's
//! store batches in a file beside the session's journal (`<id>.agents/ratio-store.<agent>.jsonl`).
//!
//! An evaluation run, which never resumes, keeps all of it in memory instead.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_config::{SecretName, SecretStore};
use imperium_engine::ratio::{Batch, Head, Keys, StoreJournal};

fn secret(name: String) -> Result<SecretName, String> {
    SecretName::internal_owned(name.clone()).ok_or_else(|| format!("`{name}` is not a secret name"))
}

/// An id as a secret name's part or a file name's, injectively: the id itself when it is only
/// lower-case letters and digits, else `_` and its bytes in hexadecimal (an id never holds `_`
/// in the first form, so the two never meet, and neither holds the `.` that separates parts).
fn part(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return text.to_owned();
    }
    format!(
        "_{}",
        ::imperium_engine::ratio::lang::tape::hex(text.as_bytes())
    )
}

fn key_name(session: &str) -> Result<SecretName, String> {
    secret(format!("imperium.ratio.key.{}", part(session)))
}

/// The secret keys a session's Ratio state uses: its own, and the user's tape key. They are named
/// only, so nothing is read or made. A session whose id makes no secret name has no key.
pub(crate) fn key_names(session: &str) -> impl Iterator<Item = SecretName> {
    [key_name(session), secret(TAPE_KEY.to_owned())]
        .into_iter()
        .flatten()
}

fn head_name(session: &str, agent: &str) -> Result<SecretName, String> {
    secret(format!(
        "imperium.ratio.head.{}.{}",
        part(session),
        part(agent)
    ))
}

/// Why the secret store gave no Ratio key.
#[derive(Debug)]
pub struct KeyError {
    message: String,
    unavailable: bool,
}

impl KeyError {
    fn other(message: impl Into<String>) -> KeyError {
        KeyError {
            message: message.into(),
            unavailable: false,
        }
    }

    /// Whether the store itself is unusable here (no Secret Service on headless Linux, a
    /// locked keychain), as opposed to holding a malformed key.
    pub fn is_store_unavailable(&self) -> bool {
        self.unavailable
    }
}

impl From<imperium_config::SecretError> for KeyError {
    fn from(error: imperium_config::SecretError) -> KeyError {
        KeyError {
            unavailable: error.is_keychain_unavailable(),
            message: error.to_string(),
        }
    }
}

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<KeyError> for String {
    fn from(error: KeyError) -> String {
        error.message
    }
}

/// The session's keys: its secret key from the secret store, made (from the operating system's
/// generator) and stored there on first use.
///
/// # Errors
///
/// When the secret store cannot be read or written, or holds a malformed key.
pub fn session_keys(secrets: &dyn SecretStore, session: &str) -> Result<Keys, KeyError> {
    let name = key_name(session).map_err(KeyError::other)?;
    if let Some(stored) = secrets.load(&name)? {
        let bytes = decode_hex(&stored)
            .ok_or_else(|| KeyError::other("the session's Ratio key is malformed"))?;
        return Ok(Keys::derive(&bytes).with_user_tape(&user_tape_key(secrets)?));
    }
    let (key, keys) = Keys::fresh().map_err(KeyError::other)?;
    secrets.store(&name, &::imperium_engine::ratio::lang::tape::hex(&key))?;
    Ok(keys.with_user_tape(&user_tape_key(secrets)?))
}

/// The secret name of the user's tape key.
const TAPE_KEY: &str = "imperium.ratio.tape-key";

/// The user's tape key: one secret key per user (in the daemon's secret store, made from the
/// operating system's generator on first use, never sent to a client), under which every run's
/// and session's tape names a labelled value, so the same value has the same digest in every
/// tape and a tape replays in another run. A session's other purpose keys stay its own.
///
/// # Errors
///
/// When the secret store cannot be read or written, or holds a malformed key.
pub fn user_tape_key(secrets: &dyn SecretStore) -> Result<[u8; 32], KeyError> {
    // The first use creates the key: one creator at a time in this process, and the key read
    // back after it is stored, so a creator in another process that stored first wins and every
    // tape digests under the one key that stayed.
    static CREATING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let name = secret(TAPE_KEY.to_owned()).map_err(KeyError::other)?;
    let read = || -> Result<Option<[u8; 32]>, KeyError> {
        match secrets.load(&name)? {
            Some(stored) => decode_hex(&stored)
                .map(Some)
                .ok_or_else(|| KeyError::other("the Ratio tape key is malformed")),
            None => Ok(None),
        }
    };
    if let Some(key) = read()? {
        return Ok(key);
    }
    let _creating = CREATING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(key) = read()? {
        return Ok(key);
    }
    let (key, _) = Keys::fresh().map_err(KeyError::other)?;
    secrets.store(&name, &::imperium_engine::ratio::lang::tape::hex(&key))?;
    Ok(read()?.unwrap_or(key))
}

/// Removes what the secret store holds for a session's Ratio state (when it is deleted).
pub fn forget_session(secrets: &dyn SecretStore, session: &str, agents: &[&str]) {
    if let Ok(name) = key_name(session) {
        let _ = secrets.delete(&name);
    }
    for agent in agents {
        if let Ok(name) = head_name(session, agent) {
            let _ = secrets.delete(&name);
        }
    }
}

fn decode_hex(text: &str) -> Option<[u8; 32]> {
    let text = text.trim();
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// The store batches of a session's agents in files beside its journal, the heads in the
/// secret store.
#[derive(Debug)]
pub struct SessionJournal {
    session: String,
    agents_dir: PathBuf,
    secrets: Arc<dyn SecretStore>,
}

impl SessionJournal {
    /// The journal of the session whose journal file is `journal`.
    pub fn new(session: &str, journal: &Path, secrets: Arc<dyn SecretStore>) -> SessionJournal {
        SessionJournal {
            session: session.to_owned(),
            agents_dir: imperium_engine::agents_dir(journal),
            secrets,
        }
    }

    fn file(&self, agent: &str) -> PathBuf {
        self.agents_dir
            .join(format!("ratio-store.{}.jsonl", part(agent)))
    }
}

impl StoreJournal for SessionJournal {
    fn append(&self, batch: &Batch) -> Result<(), String> {
        let path = self.file(&batch.agent_id);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let line = serde_json::to_string(batch).map_err(|e| e.to_string())?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        writeln!(file, "{line}").map_err(|e| format!("{}: {e}", path.display()))?;
        // The head moves only once the batch is on disk.
        file.sync_all()
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn batches(&self, agent: &str) -> Vec<Batch> {
        std::fs::read_to_string(self.file(agent))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn head(&self, agent: &str) -> Option<Head> {
        let name = head_name(&self.session, agent).ok()?;
        let text = self.secrets.load(&name).ok()??;
        serde_json::from_str(&text).ok()
    }

    fn set_head(&self, agent: &str, head: &Head) -> Result<(), String> {
        let name = head_name(&self.session, agent)?;
        let text = serde_json::to_string(head).map_err(|e| e.to_string())?;
        self.secrets.store(&name, &text).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::MemorySecrets;

    #[test]
    fn ids_are_encoded_injectively() {
        assert_eq!(part("root"), "root");
        assert_ne!(part("a_b"), part("a-b"));
        assert_ne!(part("A"), part("a"));
        assert_ne!(part("_61"), part("a"));
        assert!(part("a-b").starts_with('_'));
    }

    /// A host with no Secret Service (headless Linux) is reported as an unavailable store, so a
    /// session start falls back to in-memory Ratio state; a malformed key is not.
    #[test]
    fn an_unavailable_store_is_told_from_a_bad_key() {
        let none = imperium_config::UnavailableSecrets;
        assert!(
            session_keys(&none, "s1")
                .unwrap_err()
                .is_store_unavailable()
        );
        assert!(user_tape_key(&none).unwrap_err().is_store_unavailable());
        let secrets = MemorySecrets::new();
        secrets
            .store(&key_name("s1").unwrap(), "not a key")
            .unwrap();
        assert!(
            !session_keys(&secrets, "s1")
                .unwrap_err()
                .is_store_unavailable()
        );
    }

    #[test]
    fn a_session_key_is_made_once_and_read_back() {
        let secrets = MemorySecrets::new();
        let first = session_keys(&secrets, "s1-abc").unwrap();
        let again = session_keys(&secrets, "s1-abc").unwrap();
        assert_eq!(first.redact(), again.redact());
        let other = session_keys(&secrets, "s2").unwrap();
        assert_ne!(first.redact(), other.redact());
        forget_session(&secrets, "s1-abc", &["root"]);
        assert_ne!(
            session_keys(&secrets, "s1-abc").unwrap().redact(),
            first.redact()
        );
    }

    /// Sessions that start together on a fresh store make the user's tape key once.
    #[test]
    fn the_users_tape_key_is_made_once_when_sessions_start_together() {
        let secrets = Arc::new(MemorySecrets::new());
        let keys: Vec<[u8; 32]> = (0..8)
            .map(|_| {
                let secrets = Arc::clone(&secrets);
                std::thread::spawn(move || user_tape_key(secrets.as_ref()).unwrap())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        assert!(keys.iter().all(|key| *key == keys[0]), "one key: {keys:?}");
        assert_eq!(user_tape_key(secrets.as_ref()).unwrap(), keys[0]);
    }

    /// RatioHost stage 4 (carried from 1c): tapes name a labelled value under the user's key,
    /// so the digest is the same in every session and run of that user, and differs for
    /// another user (another secret store).
    #[test]
    fn tapes_digest_under_the_users_key_across_sessions_and_runs() {
        let secrets = MemorySecrets::new();
        let one = session_keys(&secrets, "s1").unwrap();
        let two = session_keys(&secrets, "s2").unwrap();
        assert_eq!(one.tape(), two.tape(), "the same user's sessions");
        let user = user_tape_key(&secrets).unwrap();
        assert_eq!(user_tape_key(&secrets).unwrap(), user, "made once");
        let run = Keys::fresh().unwrap().1.with_user_tape(&user);
        assert_eq!(run.tape(), one.tape(), "a run's tape and a session's");
        assert_ne!(
            run.redact(),
            one.redact(),
            "the other purposes stay per session"
        );
        forget_session(&secrets, "s1", &["root"]);
        assert_eq!(session_keys(&secrets, "s1").unwrap().tape(), one.tape());
        let elsewhere = MemorySecrets::new();
        assert_ne!(session_keys(&elsewhere, "s1").unwrap().tape(), one.tape());
    }

    /// The batches go to a file beside the journal and the head to the secret store; a store
    /// reopened from them holds what it held, and one whose head is gone holds nothing.
    #[test]
    fn a_resumed_store_reads_its_batches_and_head() {
        let dir = tempfile::tempdir().unwrap();
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::new());
        let keys = session_keys(secrets.as_ref(), "s1").unwrap();
        let journal = Arc::new(SessionJournal::new(
            "s1",
            &dir.path().join("s1.jsonl"),
            Arc::clone(&secrets),
        ));
        let batch = Batch {
            agent_id: "root".into(),
            chain: "c".into(),
            epoch: 1,
            prev: "0".repeat(64),
            records: vec!["{}".into()],
            mac: "m".into(),
        };
        journal.append(&batch).unwrap();
        assert_eq!(journal.batches("root"), vec![batch]);
        assert!(
            dir.path()
                .join("s1.agents/ratio-store.root.jsonl")
                .is_file()
        );
        let head = Head {
            chain: "c".into(),
            epoch: 1,
            mac: "m".into(),
        };
        journal.set_head("root", &head).unwrap();
        assert_eq!(journal.head("root"), Some(head));
        // A store opened over it: the chain does not verify (a forged mac), so nothing.
        let (_, notice) = imperium_engine::ratio::AgentStore::open(&keys, journal, "root").unwrap();
        assert_eq!(notice.as_deref(), Some(imperium_engine::ratio::DISCARDED));
    }
}
