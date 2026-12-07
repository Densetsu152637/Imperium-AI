//! Running a package's `@turn` entry for one turn on a [`RatioHost`]: the turn as Ratio's `Turn` value, the entry started once at the session's path, the
//! evaluation with the host, and the `Reply` (or the raised error) and notices it ended with.

use std::sync::Arc;

use ::ratio::frame::Session;
use ::ratio::host::Host;
use ::ratio::tape::{RecordOptions, ReplayOptions, Tape, TapeHost};
use ::ratio::{CancelToken, Labels, Limits, Outcome, SessionStore, Value};

use super::{Program, RatioHost};

/// What the user sent this turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnInput {
    pub message: String,
    /// The turn's index in the session (0 for the first).
    pub index: i64,
    /// Whether the session was resumed before this turn.
    pub resumed: bool,
}

/// The entry's `Reply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    /// `done`, `step_limit`, `question` or `stopped`.
    pub status: String,
    /// The returned value's labels and the main conversation's at the end of the turn: the
    /// reply is stored with them, so a later turn never sends what depends on a secret to a
    /// hosted model.
    pub labels: Labels,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutcome {
    /// The reply, or the raised error's kind and message.
    pub reply: Result<Reply, (String, String)>,
    /// `Finished::notices` and the host's own, for the session.
    pub notices: Vec<String>,
    pub steps: u64,
    /// The turn's tape, when it was recorded.
    pub tape: Option<String>,
}

/// Whether a turn records its effects, or replays them from a tape, and the session's tape key (redaction digests of labelled data are keyed with it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapeMode {
    Record {
        key: [u8; 32],
    },
    /// Every effect answered from `tape`, verified against it: no model is called.
    Replay {
        tape: String,
        key: [u8; 32],
    },
}

/// What a turn runs with beyond its host and program.
#[derive(Debug, Clone, Default)]
pub struct TurnExtras {
    /// The agent's persistent store (`Evaluation::with_store`).
    pub store: Option<Arc<SessionStore>>,
    pub tape: Option<TapeMode>,
}

fn turn_value(input: &TurnInput) -> Result<Value, String> {
    let empty = || Value::list(Vec::new()).map_err(|e| format!("{e:?}"));
    Value::record(vec![
        ("message", Value::text(&input.message)),
        ("payloads", empty()?),
        ("attachments", empty()?),
        ("index", Value::int(input.index)),
        ("resumed", Value::bool(input.resumed)),
    ])
    .map_err(|e| format!("{e:?}"))
}

/// Runs `program`'s `@turn` entry once on `host`, in a session of the host's own scope
/// ([`super::HostConfig::scope`], whose `context` must be `main` for an entry that uses the main
/// conversation).
///
/// # Errors
///
/// When the package has no `@turn` entry or the evaluation cannot start (the turn did not run);
/// an error the program raised is a [`TurnOutcome`] with `reply: Err`.
pub async fn run_turn(
    host: &Arc<RatioHost>,
    program: &Program,
    input: &TurnInput,
    limits: Limits,
    cancel: CancelToken,
) -> Result<TurnOutcome, String> {
    run_turn_with(host, program, input, limits, cancel, TurnExtras::default()).await
}

/// [`run_turn`] with the agent's store and a tape to record or replay.
///
/// # Errors
///
/// As [`run_turn`], and a tape Ratio refuses (malformed, over a bound, another version, a blob
/// that does not match its digest).
pub async fn run_turn_with(
    host: &Arc<RatioHost>,
    program: &Program,
    input: &TurnInput,
    limits: Limits,
    cancel: CancelToken,
    extras: TurnExtras,
) -> Result<TurnOutcome, String> {
    let (entry, origin) = program
        .turn_entry()
        .ok_or_else(|| format!("{} has no `@turn` entry", program.name))?;
    host.load(&program.prepared);
    host.new_turn();
    host.start_entry(origin);
    let session = Session {
        scope: host.session_scope(),
        root: Arc::from(host.root()),
    };
    let inner: Arc<dyn Host> = Arc::clone(host) as Arc<dyn Host>;
    let tape = match &extras.tape {
        None => None,
        Some(TapeMode::Record { key }) => {
            let options = RecordOptions::new(*key)
                .map_err(|e| format!("the tape cannot be recorded: {}", e.0))?
                .headless(true);
            Some(Arc::new(TapeHost::record(Arc::clone(&inner), options)))
        }
        Some(TapeMode::Replay { tape, key }) => {
            let options = ReplayOptions {
                redaction_key: Some(*key),
                ..ReplayOptions::default()
            };
            let replay = TapeHost::replay(Arc::clone(&inner), tape, options)
                .map_err(|e| format!("the tape was refused: {}", e.0))?;
            Some(Arc::new(replay))
        }
    };
    let evaluated: Arc<dyn Host> = match &tape {
        Some(tape) => Arc::clone(tape) as Arc<dyn Host>,
        None => inner,
    };
    let mut evaluation = ::ratio::evaluate_with(
        Arc::clone(&program.prepared),
        entry,
        vec![turn_value(input)?],
        limits,
        cancel,
        &session,
        evaluated,
    )
    .map_err(|e| format!("{}: the turn could not start: {e}", program.name))?;
    if let Some(store) = &extras.store {
        evaluation = evaluation.with_store(Arc::clone(store));
    }
    if let Some(tape) = &tape {
        evaluation = evaluation.with_tape(Arc::clone(tape) as Arc<dyn Tape>);
    }
    let finished = evaluation.await;
    let recorded = match (&extras.tape, &tape) {
        (Some(TapeMode::Record { .. }), Some(tape)) => Some(tape.tape()),
        _ => None,
    };
    let mut notices = finished.notices.clone();
    notices.extend(host.take_notices());
    let reply = match &finished.outcome {
        Outcome::Returned(v) => {
            let json = ::ratio::interp::to_json_text(&program.prepared, v);
            let parsed: serde_json::Value = serde_json::from_str(&json)
                .map_err(|e| format!("{}: the reply is not JSON: {e}", program.name))?;
            Ok(Reply {
                text: parsed["text"].as_str().unwrap_or_default().to_owned(),
                status: parsed["status"].as_str().unwrap_or("done").to_owned(),
                labels: v.scan() | host.main_labels(),
            })
        }
        Outcome::Raised(e) => Err((e.kind(&program.prepared), e.message().unwrap_or_default())),
    };
    Ok(TurnOutcome {
        reply,
        notices,
        steps: finished.steps,
        tape: recorded,
    })
}
