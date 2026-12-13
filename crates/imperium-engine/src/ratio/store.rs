//! A harness agent's persistent store and its journal.
//!
//! Every agent that runs a harness has one Ratio [`SessionStore`] for the life of its session,
//! given to every turn. After every turn, completed or not, the records it took
//! ([`SessionStore::take_journal`], the sealed `evict` records included) are journalled as one
//! **batch**: `{ agent_id, chain, epoch, prev, records, mac }`, where `epoch` counts the chain's
//! batches from 1, `prev` is the previous batch's `mac` (zeros for the first) and `mac` is
//! HMAC-SHA-256 under the session's chain key over the agent, the chain, the epoch, `prev` and the
//! SHA-256 of the records. The newest `{ chain, epoch, mac }`, the **head**, is kept apart from the
//! journal (the daemon's secret store), after the batch is written.
//!
//! On resume a chain is accepted only when it verifies from epoch 1 and its last batch is the
//! head, or exactly one past it and chained from it (a crash between the journal write and the
//! head update). Anything else (a missing, reordered, replaced or truncated batch, a missing head
//! while batches remain, a record whose own seal fails) restores **nothing**: the store starts
//! empty, on a new chain, with a notice. So a journal rolled back on its own loses entries; it
//! never brings back an older value, or a value without its labels.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use ::ratio::SessionStore;
use ::ratio::tape::redaction_digest;
use serde::{Deserialize, Serialize};

/// The notice of a store that was discarded on resume.
pub const DISCARDED: &str = "harness state was discarded: the journal does not match its record";

/// The session's secret key and the purpose keys derived from it (HMAC-SHA-256 of the purpose's
/// label under the session key), never journalled or sent to a client.
#[derive(Clone)]
pub struct Keys {
    store: [u8; 32],
    chain: [u8; 32],
    tape: [u8; 32],
    redact: [u8; 32],
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Keys(..)")
    }
}

fn derive(session: &[u8; 32], purpose: &str) -> [u8; 32] {
    redaction_digest(session, format!("imperium-ratio-key\0{purpose}").as_bytes()).0
}

impl Keys {
    /// The purpose keys of the session key `session`.
    pub fn derive(session: &[u8; 32]) -> Keys {
        Keys {
            store: derive(session, "store"),
            chain: derive(session, "chain"),
            tape: derive(session, "tape"),
            redact: derive(session, "redact"),
        }
    }

    /// A new session key from the operating system's generator, and its purpose keys.
    ///
    /// # Errors
    ///
    /// When the generator fails (no key is made from anything weaker).
    pub fn fresh() -> Result<([u8; 32], Keys), String> {
        let mut session = [0u8; 32];
        getrandom::fill(&mut session).map_err(|e| format!("no session key: {e}"))?;
        Ok((session, Keys::derive(&session)))
    }

    /// These keys with tapes' redaction digests under the user's tape key `user` instead of
    /// the session's, so a digest in one run's tape is the same in every run of that user and
    /// a tape replays across runs.
    #[must_use]
    pub fn with_user_tape(mut self, user: &[u8; 32]) -> Keys {
        self.tape = derive(user, "tape");
        self
    }

    /// The key of tapes' redaction digests.
    pub fn tape(&self) -> [u8; 32] {
        self.tape
    }

    /// The key of `[secret: <digest>]` in events.
    pub fn redact(&self) -> [u8; 32] {
        self.redact
    }
}

/// One turn's records of an agent's store, chained to the batch before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub agent_id: String,
    /// The chain the batch belongs to: a new one starts when a store is discarded.
    pub chain: String,
    pub epoch: u64,
    pub prev: String,
    pub records: Vec<String>,
    pub mac: String,
}

/// The newest batch of an agent's chain, kept apart from the journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub chain: String,
    pub epoch: u64,
    pub mac: String,
}

/// Where an agent's batches are journalled and its head kept.
pub trait StoreJournal: Send + Sync + fmt::Debug {
    /// Appends a batch to the journal, durably, before the head moves.
    ///
    /// # Errors
    ///
    /// When the journal cannot be written.
    fn append(&self, batch: &Batch) -> Result<(), String>;
    /// Every batch of `agent` in journal order (a line that is not a batch is left out, so the
    /// chain no longer verifies).
    fn batches(&self, agent: &str) -> Vec<Batch>;
    fn head(&self, agent: &str) -> Option<Head>;
    /// # Errors
    ///
    /// When the head cannot be stored.
    fn set_head(&self, agent: &str, head: &Head) -> Result<(), String>;
}

/// A journal in memory (an evaluation run's, which is never resumed, and tests').
#[derive(Debug, Default)]
pub struct MemoryJournal {
    lines: Mutex<Vec<Batch>>,
    heads: Mutex<std::collections::BTreeMap<String, Head>>,
}

impl MemoryJournal {
    /// The batches, in journal order, to edit in a test.
    pub fn lines(&self) -> std::sync::MutexGuard<'_, Vec<Batch>> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Removes an agent's head (the secret store cleared).
    pub fn forget_head(&self, agent: &str) {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(agent);
    }
}

impl StoreJournal for MemoryJournal {
    fn append(&self, batch: &Batch) -> Result<(), String> {
        self.lines().push(batch.clone());
        Ok(())
    }

    fn batches(&self, agent: &str) -> Vec<Batch> {
        self.lines()
            .iter()
            .filter(|b| b.agent_id == agent)
            .cloned()
            .collect()
    }

    fn head(&self, agent: &str) -> Option<Head> {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(agent)
            .cloned()
    }

    fn set_head(&self, agent: &str, head: &Head) -> Result<(), String> {
        self.heads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(agent.to_owned(), head.clone());
        Ok(())
    }
}

const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn hex(bytes: &[u8]) -> String {
    ::ratio::tape::hex(bytes)
}

/// The batch's MAC: over the agent, the chain, the epoch, `prev` and the records' SHA-256, each
/// length-prefixed after a domain tag.
fn mac(
    keys: &Keys,
    agent: &str,
    chain: &str,
    epoch: u64,
    prev: &str,
    records: &[String],
) -> String {
    let mut joined = Vec::new();
    for r in records {
        joined.extend_from_slice(&(r.len() as u64).to_le_bytes());
        joined.extend_from_slice(r.as_bytes());
    }
    let digest = hex(&::ratio::checker::sha256(&joined));
    let mut data = b"imperium-ratio-store-1\0".to_vec();
    for field in [agent, chain, &epoch.to_string(), prev, &digest] {
        data.extend_from_slice(&(field.len() as u64).to_le_bytes());
        data.extend_from_slice(field.as_bytes());
    }
    redaction_digest(&keys.chain, &data).hex()
}

/// A new chain's id, from the operating system's generator; never a fixed one.
fn new_chain() -> Result<String, String> {
    let mut id = [0u8; 16];
    getrandom::fill(&mut id).map_err(|e| format!("no chain id: {e}"))?;
    Ok(hex(&id))
}

/// Whether two MACs are equal, in time that depends on their length only.
fn same_mac(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether `batches` form a chain that verifies from epoch 1, all of `chain`.
fn verifies(keys: &Keys, agent: &str, chain: &str, batches: &[Batch]) -> bool {
    let mut prev = ZERO.to_owned();
    for (i, b) in batches.iter().enumerate() {
        let epoch = i as u64 + 1;
        if b.agent_id != agent
            || b.chain != chain
            || b.epoch != epoch
            || b.prev != prev
            || !same_mac(&b.mac, &mac(keys, agent, chain, epoch, &prev, &b.records))
        {
            return false;
        }
        prev.clone_from(&b.mac);
    }
    true
}

/// An agent's store, with the chain its batches extend.
pub struct AgentStore {
    agent: String,
    store: Arc<SessionStore>,
    keys: Keys,
    journal: Arc<dyn StoreJournal>,
    chain: String,
    epoch: u64,
    last: String,
}

impl fmt::Debug for AgentStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentStore")
            .field("agent", &self.agent)
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}

impl AgentStore {
    /// The agent's store, restored from `journal` when its chain and head agree (see the module
    /// documentation), else empty on a new chain with the notice [`DISCARDED`].
    ///
    /// # Errors
    ///
    /// When the store cannot be made (an all-zero key).
    pub fn open(
        keys: &Keys,
        journal: Arc<dyn StoreJournal>,
        agent: &str,
    ) -> Result<(AgentStore, Option<String>), String> {
        let make = || SessionStore::new(keys.store).map_err(|e| format!("{e:?}"));
        let fresh = |notice: Option<String>| -> Result<(AgentStore, Option<String>), String> {
            Ok((
                AgentStore {
                    agent: agent.to_owned(),
                    store: Arc::new(make()?),
                    keys: keys.clone(),
                    journal: Arc::clone(&journal),
                    chain: new_chain()?,
                    epoch: 0,
                    last: ZERO.to_owned(),
                },
                notice,
            ))
        };
        let batches = journal.batches(agent);
        let head = journal.head(agent);
        let Some(head) = head else {
            // A missing head while the journal holds batches is not a fresh start.
            return fresh((!batches.is_empty()).then(|| DISCARDED.to_owned()));
        };
        let chain: Vec<Batch> = batches
            .into_iter()
            .filter(|b| b.chain == head.chain)
            .collect();
        let Some(last) = chain.last() else {
            return fresh(Some(DISCARDED.to_owned()));
        };
        let at_head = last.epoch == head.epoch && same_mac(&last.mac, &head.mac);
        let one_past = last.epoch == head.epoch + 1 && same_mac(&last.prev, &head.mac);
        if !verifies(keys, agent, &head.chain, &chain) || !(at_head || one_past) {
            return fresh(Some(DISCARDED.to_owned()));
        }
        let store = make()?;
        for record in chain.iter().flat_map(|b| b.records.iter()) {
            if store.restore(record).is_err() {
                return fresh(Some(DISCARDED.to_owned()));
            }
        }
        let (epoch, last_mac) = (last.epoch, last.mac.clone());
        if one_past {
            journal.set_head(
                agent,
                &Head {
                    chain: head.chain.clone(),
                    epoch,
                    mac: last_mac.clone(),
                },
            )?;
        }
        Ok((
            AgentStore {
                agent: agent.to_owned(),
                store: Arc::new(store),
                keys: keys.clone(),
                journal,
                chain: head.chain,
                epoch,
                last: last_mac,
            },
            None,
        ))
    }

    /// The store, for an evaluation (`Evaluation::with_store`).
    pub fn store(&self) -> Arc<SessionStore> {
        Arc::clone(&self.store)
    }

    /// Journals what the turn wrote, as one batch, then moves the head. Nothing to journal is
    /// no batch.
    ///
    /// # Errors
    ///
    /// When the journal or the head cannot be written (the records stay taken: the next resume
    /// then finds the journal behind its record and restores nothing).
    pub fn commit(&mut self) -> Result<Option<Batch>, String> {
        let records = self.store.take_journal();
        if records.is_empty() {
            return Ok(None);
        }
        let epoch = self.epoch + 1;
        let mac = mac(
            &self.keys,
            &self.agent,
            &self.chain,
            epoch,
            &self.last,
            &records,
        );
        let batch = Batch {
            agent_id: self.agent.clone(),
            chain: self.chain.clone(),
            epoch,
            prev: self.last.clone(),
            records,
            mac: mac.clone(),
        };
        self.journal.append(&batch)?;
        self.journal.set_head(
            &self.agent,
            &Head {
                chain: self.chain.clone(),
                epoch,
                mac: mac.clone(),
            },
        )?;
        self.epoch = epoch;
        self.last = mac;
        Ok(Some(batch))
    }
}
