//! Running a package's `@turn` entry for one turn on a [`RatioHost`] (docs/plans/ratio-host.md,
//! D2): the turn as Ratio's `Turn` value, the entry started once at the session's path, the
//! evaluation with the host, and the `Reply` (or the raised error) and notices it ended with.

use std::sync::Arc;

use ::ratio::frame::Session;
use ::ratio::host::Host;
use ::ratio::{CancelToken, Limits, Outcome, Value};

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
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutcome {
    /// The reply, or the raised error's kind and message.
    pub reply: Result<Reply, (String, String)>,
    /// `Finished::notices` and the host's own, for the session.
    pub notices: Vec<String>,
    pub steps: u64,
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
    let dyn_host: Arc<dyn Host> = Arc::clone(host) as Arc<dyn Host>;
    let evaluation = ::ratio::evaluate_with(
        Arc::clone(&program.prepared),
        entry,
        vec![turn_value(input)?],
        limits,
        cancel,
        &session,
        dyn_host,
    )
    .map_err(|e| format!("{}: the turn could not start: {e}", program.name))?;
    let finished = evaluation.await;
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
            })
        }
        Outcome::Raised(e) => Err((e.kind(&program.prepared), e.message().unwrap_or_default())),
    };
    Ok(TurnOutcome {
        reply,
        notices,
        steps: finished.steps,
    })
}
