//! A hook around each root turn, so the daemon can record a checkpoint of a session's files
//! before a turn that changes them (git-based, in `imperium-core`). The engine knows nothing
//! about git: it only says when a root turn starts and ends.

/// One file a turn changed, as a checkpoint sees it: the git blob id of its content before the
/// turn and now (`None`: the file did not exist then, or does not now).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// The file's absolute path.
    pub path: std::path::PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
    /// A new file too large to hash for this comparison: it has no `after`.
    pub large: bool,
}

/// The files a running turn has changed so far.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangeScan {
    pub changes: Vec<FileChange>,
    /// The scan stopped once it had found more changes than it was asked for: the list is not
    /// complete, and deletions were not looked for.
    pub truncated: bool,
    /// Folders of the session that no checkpoint watches (outside git): nothing about them is
    /// in `changes`.
    pub unwatched: usize,
}

/// Why a checkpoint, rewind or branch a harness asked for was not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointError {
    /// The session cannot do it at all (no git repository, no journal).
    Unsupported(String),
    /// There is no such checkpoint or turn.
    NotFound(String),
    /// It was tried and failed.
    Failed(String),
}

impl CheckpointError {
    /// What went wrong, for a person or a model.
    pub fn message(&self) -> &str {
        match self {
            CheckpointError::Unsupported(message)
            | CheckpointError::NotFound(message)
            | CheckpointError::Failed(message) => message,
        }
    }
}

/// A session branched from this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchedSession {
    pub id: String,
    pub title: Option<String>,
}

/// Called around each root turn. `before_turn` and `after_turn` may block (they can read every
/// file in the session's folders), so the session runs them on the blocking pool. The turn does
/// not wait for `before_turn`: its model call starts beside it, and only a tool call waits for
/// it. `after_turn` follows once it is done.
pub trait TurnCheckpoints: std::fmt::Debug + Send + Sync {
    /// Just before a root turn begins, on the session's own task: notes where the conversation
    /// stands, which the turn is about to add to. Quick; `before_turn` then follows beside the
    /// turn.
    fn begin_turn(&self) {}
    /// Records the files before a root turn on `prompt` (the user's message as the agent will
    /// see it), beside the turn: no tool of the turn runs until this returns.
    fn before_turn(&self, prompt: &str);
    /// After the turn ended, however it ended.
    fn after_turn(&self);
    /// The files the running turn has changed so far, against the files recorded by
    /// `before_turn`: one entry per changed file, in path order. May block (it hashes the
    /// folders' files), so callers run it on the blocking pool. It only reads: it writes
    /// nothing to the repositories and leaves the turn's record as it was. It stops at
    /// `deadline`, and once it has found more than `limit` changes. A checkpoint that cannot
    /// say answers why, so that "nothing changed" is never confused with "unknown".
    fn changes(&self, _limit: usize, _deadline: std::time::Instant) -> Result<ChangeScan, String> {
        Err("this session records no checkpoint of its files".to_string())
    }
    /// Whether the session's folders are a throwaway copy, made for one run and discarded after
    /// it. Only then may a headless session's harness checkpoint, rewind or branch.
    fn throwaway(&self) -> bool {
        false
    }
    /// Records the files as they are now, during a turn, and returns the checkpoint's number.
    /// May block, as the two below may.
    fn checkpoint_now(&self, _label: Option<&str>) -> Result<u32, CheckpointError> {
        Err(CheckpointError::Unsupported(
            "this session records no checkpoint of its files".to_string(),
        ))
    }
    /// Puts the files back to checkpoint `number`, during a turn, first keeping them as they are
    /// as a checkpoint of its own. The caller asked the user.
    fn rewind_now(&self, _number: u32) -> Result<(), CheckpointError> {
        Err(CheckpointError::Unsupported(
            "this session records no checkpoint of its files".to_string(),
        ))
    }
    /// Branches the session into a new one at the end of root turn `at_turn` (from 0; `None`: the
    /// last that ended). This session is unchanged.
    fn branch(
        &self,
        _at_turn: Option<usize>,
        _title: Option<&str>,
    ) -> Result<BranchedSession, CheckpointError> {
        Err(CheckpointError::Unsupported(
            "this session cannot be branched".to_string(),
        ))
    }
}
