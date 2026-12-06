//! Conversations a Ratio program owns through handles: the session's main conversation, ones a
//! frame makes (`context.new`, `fork`, `fork_at`) and each frame's own (`context: fresh` and
//! `fork`). The engine owns them, so the invariants hold whoever writes:
//!
//! - **One writer.** Only the frame that made a conversation appends to it, rolls it back or
//!   runs a model on it; the main conversation belongs to the entry that is running the turn.
//! - **A chained digest.** Each message has a digest of its role, text and labels, chained to
//!   the one before it: `d(k) = H(d(k-1), H(message k))`. The head after every message is kept,
//!   so the head is O(1) to read and a rollback truncates instead of recomputing.
//! - **Labels.** A conversation is labelled while it holds a labelled message, and every reply
//!   produced after one is labelled too ([`Conversations::append_reply`]), so removing messages
//!   never unlabels what depends on a secret.
//! - **Marks.** A mark is a length; a rollback never goes past the start of the turn on the
//!   main conversation (earlier turns are the journal's record).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, PoisonError};

use ::ratio::host::{ConvId, Digest, HostError};
use ::ratio::{Labels, Value};

/// The handle `context.main()` answers: the agent's main conversation.
pub const MAIN_CONVERSATION: i64 = 1;

/// One message of a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvMessage {
    pub role: &'static str,
    pub text: String,
    pub labels: Labels,
}

impl ConvMessage {
    pub fn new(role: &'static str, text: impl Into<String>, labels: Labels) -> ConvMessage {
        ConvMessage {
            role,
            text: text.into(),
            labels,
        }
    }
}

/// The digest of one message, with its labels.
fn message_digest(m: &ConvMessage) -> Digest {
    ::ratio::tape::value_digest(&Value::text(&format!(
        "{}\n{:08x}\n{}",
        m.role,
        m.labels.bits(),
        m.text
    )))
}

fn link(prev: &Digest, message: &Digest) -> Digest {
    ::ratio::tape::value_digest(&Value::text(&format!("{}{}", prev.hex(), message.hex())))
}

/// The chained digest of `messages`, computed in full (the head [`Conversations`] keeps must
/// equal this after any sequence of appends and rollbacks).
pub fn chain(messages: &[ConvMessage]) -> Digest {
    messages
        .iter()
        .fold(Digest([0; 32]), |prev, m| link(&prev, &message_digest(m)))
}

struct Conversation {
    /// The frame that made it; `None` for the main conversation.
    owner: Option<String>,
    system: String,
    messages: Vec<ConvMessage>,
    /// `heads[k]` is the digest after message `k`.
    heads: Vec<Digest>,
    /// `labels[k]` is the union of the labels of messages `0..=k`.
    labels: Vec<Labels>,
    /// The length a rollback may not go below (the main conversation's start of turn).
    floor: usize,
}

impl Conversation {
    fn new(owner: Option<String>, system: String) -> Conversation {
        Conversation {
            owner,
            system,
            messages: Vec::new(),
            heads: Vec::new(),
            labels: Vec::new(),
            floor: 0,
        }
    }

    fn push(&mut self, message: ConvMessage) {
        let prev = self.heads.last().copied().unwrap_or(Digest([0; 32]));
        let seen = self.labels.last().copied().unwrap_or(Labels::NONE);
        self.heads.push(link(&prev, &message_digest(&message)));
        self.labels.push(seen | message.labels);
        self.messages.push(message);
    }

    fn truncate(&mut self, len: usize) {
        self.messages.truncate(len);
        self.heads.truncate(len);
        self.labels.truncate(len);
    }

    fn labels(&self) -> Labels {
        self.labels.last().copied().unwrap_or(Labels::NONE)
    }

    fn copy_for(&self, owner: &str, upto: usize) -> Conversation {
        let mut copy = Conversation::new(Some(owner.to_owned()), self.system.clone());
        for m in &self.messages[..upto] {
            copy.push(m.clone());
        }
        copy
    }
}

#[derive(Default)]
struct Table {
    next: i64,
    convs: BTreeMap<i64, Conversation>,
    /// The conversation a frame's `context.current()` is, by frame path.
    current: HashMap<String, i64>,
}

/// What a request on a conversation sends: its system prompt and messages, and the labels it
/// holds.
#[derive(Clone, Debug)]
pub struct ConvView {
    pub system: String,
    pub messages: Vec<ConvMessage>,
    pub labels: Labels,
}

/// The session's conversations.
pub struct Conversations {
    inner: Mutex<Table>,
}

fn not_found(id: i64) -> HostError {
    HostError::NotFound {
        message: format!("no conversation {id}"),
    }
}

fn invalid(message: impl Into<String>) -> HostError {
    HostError::Invalid {
        message: message.into(),
    }
}

impl Conversations {
    /// The session's, with an empty main conversation holding `system`.
    pub fn new(system: String) -> Conversations {
        let mut table = Table {
            next: MAIN_CONVERSATION + 1,
            ..Table::default()
        };
        table
            .convs
            .insert(MAIN_CONVERSATION, Conversation::new(None, system));
        Conversations {
            inner: Mutex::new(table),
        }
    }

    fn table(&self) -> std::sync::MutexGuard<'_, Table> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The handle of the main conversation.
    pub fn main(&self) -> ConvId {
        ConvId(MAIN_CONVERSATION as u64)
    }

    /// Whether `frame` may write to `conv`: the frame that made it, or anyone for the main
    /// conversation (Ratio lets only the entry's own frame reach its handle).
    fn writable<'a>(
        table: &'a mut Table,
        frame: &str,
        id: i64,
    ) -> Result<&'a mut Conversation, HostError> {
        let conv = table.convs.get_mut(&id).ok_or_else(|| not_found(id))?;
        match &conv.owner {
            Some(owner) if owner != frame => Err(HostError::Invalid {
                message: format!("conversation {id} belongs to another frame"),
            }),
            _ => Ok(conv),
        }
    }

    /// The start of a new turn: the main conversation's rollback floor is where it stands.
    pub fn new_turn(&self) {
        let mut table = self.table();
        if let Some(main) = table.convs.get_mut(&MAIN_CONVERSATION) {
            main.floor = main.messages.len();
        }
    }

    /// Seeds the main conversation with what earlier turns left (before the first turn).
    pub fn seed_main(&self, messages: impl IntoIterator<Item = ConvMessage>) {
        let mut table = self.table();
        if let Some(main) = table.convs.get_mut(&MAIN_CONVERSATION) {
            for m in messages {
                main.push(m);
            }
            main.floor = main.messages.len();
        }
    }

    /// Sets the main conversation's system prompt (the entry's `system` or `system_append`).
    pub fn set_main_system(&self, system: String) {
        if let Some(main) = self.table().convs.get_mut(&MAIN_CONVERSATION) {
            main.system = system;
        }
    }

    /// The main conversation's system prompt.
    pub fn main_system(&self) -> String {
        self.table()
            .convs
            .get(&MAIN_CONVERSATION)
            .map(|c| c.system.clone())
            .unwrap_or_default()
    }

    /// The conversation `context.current()` is for `frame`: its own, made on first use
    /// (`fresh`, with `system`).
    pub fn current_fresh(&self, frame: &str, system: &str) -> ConvId {
        let mut table = self.table();
        if let Some(id) = table.current.get(frame) {
            return ConvId(*id as u64);
        }
        let id = table.next;
        table.next += 1;
        table.convs.insert(
            id,
            Conversation::new(Some(frame.to_owned()), system.to_owned()),
        );
        table.current.insert(frame.to_owned(), id);
        ConvId(id as u64)
    }

    /// A frame's conversation made as a copy of `from` when the frame opened (`context: fork`).
    pub fn open_fork(&self, frame: &str, from: i64) {
        let mut table = self.table();
        let Some(source) = table.convs.get(&from) else {
            return;
        };
        let copy = source.copy_for(frame, source.messages.len());
        let id = table.next;
        table.next += 1;
        table.convs.insert(id, copy);
        table.current.insert(frame.to_owned(), id);
    }

    /// The conversation `frame` was given when it opened, if it has one.
    pub fn current_of(&self, frame: &str) -> Option<ConvId> {
        self.table().current.get(frame).map(|id| ConvId(*id as u64))
    }

    /// A frame closed: every conversation it made is discarded.
    pub fn close(&self, frame: &str) {
        let mut table = self.table();
        table.convs.retain(|_, c| c.owner.as_deref() != Some(frame));
        table.current.remove(frame);
    }

    /// `context.new`.
    pub fn create(&self, frame: &str, system: String) -> i64 {
        let mut table = self.table();
        let id = table.next;
        table.next += 1;
        table
            .convs
            .insert(id, Conversation::new(Some(frame.to_owned()), system));
        id
    }

    /// `context.fork` (`upto: None`) and `context.fork_at`: a copy owned by `frame`.
    ///
    /// # Errors
    ///
    /// An unknown conversation, or a mark past its end.
    pub fn fork(&self, frame: &str, id: i64, upto: Option<usize>) -> Result<i64, HostError> {
        let mut table = self.table();
        let source = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        let upto = match upto {
            None => source.messages.len(),
            Some(mark) if mark <= source.messages.len() => mark,
            Some(_) => return Err(invalid("a mark past the end of the conversation")),
        };
        let copy = source.copy_for(frame, upto);
        let new = table.next;
        table.next += 1;
        table.convs.insert(new, copy);
        Ok(new)
    }

    /// `context.mark`: the position at the end.
    pub fn mark(&self, id: i64) -> Result<i64, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(i64::try_from(conv.messages.len()).unwrap_or(i64::MAX))
    }

    /// `context.rollback`: removes the messages after `mark`, returning how many.
    ///
    /// # Errors
    ///
    /// Another frame's conversation, a mark past the end, or (on the main conversation) one
    /// from before this turn.
    pub fn rollback(&self, frame: &str, id: i64, mark: i64) -> Result<i64, HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        let mark = usize::try_from(mark).map_err(|_| invalid("a negative mark"))?;
        if mark > conv.messages.len() {
            return Err(invalid("a mark past the end of the conversation"));
        }
        if mark < conv.floor {
            return Err(invalid(
                "a mark from before this turn: earlier turns are the journal's record",
            ));
        }
        let removed = conv.messages.len() - mark;
        conv.truncate(mark);
        Ok(i64::try_from(removed).unwrap_or(i64::MAX))
    }

    /// Appends a message written by the program or the engine.
    ///
    /// # Errors
    ///
    /// Another frame's conversation.
    pub fn append(&self, frame: &str, id: i64, message: ConvMessage) -> Result<(), HostError> {
        let mut table = self.table();
        Self::writable(&mut table, frame, id)?.push(message);
        Ok(())
    }

    /// Appends a model's reply. Whatever it says, it is labelled as the conversation is, plus
    /// the request's own labels: a model that read a secret produced it.
    ///
    /// # Errors
    ///
    /// Another frame's conversation.
    pub fn append_reply(
        &self,
        frame: &str,
        id: i64,
        text: String,
        request: Labels,
    ) -> Result<Labels, HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        let labels = conv.labels() | request;
        conv.push(ConvMessage::new("assistant", text, labels));
        Ok(labels)
    }

    /// What a request on the conversation sends.
    ///
    /// # Errors
    ///
    /// An unknown conversation, or another frame's.
    pub fn view(&self, frame: &str, id: i64) -> Result<ConvView, HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        Ok(ConvView {
            system: conv.system.clone(),
            messages: conv.messages.clone(),
            labels: conv.labels(),
        })
    }

    /// A read-only view for counting and digests (any frame).
    pub fn peek(&self, id: i64) -> Result<ConvView, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(ConvView {
            system: conv.system.clone(),
            messages: conv.messages.clone(),
            labels: conv.labels(),
        })
    }

    /// The head of the chained digest, in O(1).
    pub fn digest(&self, id: i64) -> Result<Digest, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(conv.heads.last().copied().unwrap_or(Digest([0; 32])))
    }

    /// The labels of a conversation.
    pub fn labels(&self, id: i64) -> Result<Labels, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(conv.labels())
    }

    /// The first labelled message of a conversation (for its `conversation_labelled` record).
    pub fn first_labelled(&self, id: i64) -> Option<(usize, Labels)> {
        let table = self.table();
        let conv = table.convs.get(&id)?;
        conv.messages
            .iter()
            .position(|m| !m.labels.is_empty())
            .map(|i| (i, conv.messages[i].labels))
    }

    /// The main conversation's messages.
    pub fn main_messages(&self) -> Vec<ConvMessage> {
        self.table()
            .convs
            .get(&MAIN_CONVERSATION)
            .map(|c| c.messages.clone())
            .unwrap_or_default()
    }
}
