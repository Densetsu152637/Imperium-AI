//! The engine operations a Ratio program makes (`Host::operate`), by family. Stage 1 answers every operation in Consul's prepared program: the main
//! conversation (`context.main`, `context.append_turn`, `context.append_assistant`), the run
//! (`eval.task`, `eval.label`, `eval.metric`, `eval.is_headless`), `tools.has`, `model.window`
//! and `meta.setting`; stage 3 adds `tools.refuse`, `session.info`, `session.plan` and
//! `context.pending`. Any other built-in is `Unsupported`, naming it. Tool calls are not
//! operations: they reach `call_tool` (`gate.rs`).

use std::collections::BTreeMap;
use std::sync::Arc;

use ::ratio::frame::{FrameCtx, Mode};
use ::ratio::host::{HostError, Operation, SinkRule, operation_rule};
use ::ratio::{Labels, Value};
use imperium_api::framing::ratio::frame_data;

use super::{ConvMessage, MAIN_CONVERSATION, RatioHost};

/// The longest a `meta.setting` value may be (Ratio chapter 06): a longer one is refused when
/// it is read.
pub const MAX_SETTING_BYTES: usize = 4096;

/// The prefix of an authored package's qualified name: `meta.setting` answers none for one.
const AUTHORED: &str = "authored:";

fn arg<'a>(op: &'a Operation, name: &str) -> Option<&'a Value> {
    op.args.iter().find(|(n, _)| &**n == name).map(|(_, v)| v)
}

fn text_arg(op: &Operation, name: &str) -> Option<String> {
    arg(op, name).and_then(Value::as_text).map(str::to_owned)
}

fn int_arg(op: &Operation, name: &str) -> Result<i64, HostError> {
    arg(op, name)
        .and_then(Value::as_int)
        .ok_or_else(|| invalid(&format!("`{name}` is missing")))
}

fn labelled(op: &Operation) -> bool {
    op.secret || op.args.iter().any(|(_, v)| !v.scan().is_empty())
}

/// A message of the main conversation, as stage 1 keeps it (append-only; the engine owns
/// conversations with handles, forks and digests from stage 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainMessage {
    pub role: &'static str,
    pub text: String,
}

/// What the run recorded through `eval.*`: the headless JSON's `ratio` block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunRecord {
    /// `eval.metric`: name, value and tags.
    pub metrics: Vec<(String, f64, BTreeMap<String, String>)>,
    /// `eval.label`: key and value (a later value for a key replaces the earlier one).
    pub labels: BTreeMap<String, String>,
    /// `eval.score`: name, value from 0 to 1 and the reason, when the program gave one.
    pub scores: Vec<(String, f64, Option<String>)>,
    /// `eval.expect`: name and whether it held.
    pub expectations: Vec<(String, bool)>,
}

/// A plan step's status by its name in Ratio's `StepStatus`.
fn step_status(status: &imperium_protocol::session::StepStatus) -> &'static str {
    use imperium_protocol::session::StepStatus;
    match status {
        StepStatus::Pending => "pending",
        StepStatus::InProgress => "in_progress",
        StepStatus::Done => "done",
        StepStatus::Blocked => "blocked",
        StepStatus::Skipped => "skipped",
    }
}

/// The most metrics, and the most scores and expectations, one turn records.
const MAX_METRICS: usize = 10_000;

impl RatioHost {
    pub(super) fn answer(&self, frame: &FrameCtx, op: &Operation) -> Result<Value, HostError> {
        if labelled(op) && operation_rule(&op.builtin) == SinkRule::Refuse {
            return Err(HostError::secrecy(format!(
                "Imperium refuses a secret to `{}`",
                op.builtin
            )));
        }
        match &*op.builtin {
            "context.main" => Ok(Value::int(MAIN_CONVERSATION)),
            "context.current" => Ok(Value::int(self.current_conversation(frame)?.0 as i64)),
            "context.new" => {
                let system = op
                    .prompt("system")
                    .map(|r| super::models::rendered_text(r))
                    .unwrap_or_default();
                Ok(Value::int(
                    self.convs.create(&self.convs.owner(&frame.path), system),
                ))
            }
            "context.fork" => {
                let id = self.conv_arg(op)?;
                Ok(Value::int(self.convs.fork(
                    &self.convs.owner(&frame.path),
                    id,
                    None,
                )?))
            }
            "context.fork_at" => {
                let id = self.conv_arg(op)?;
                let mark = int_arg(op, "mark")?;
                let upto = usize::try_from(mark).map_err(|_| invalid("a negative mark"))?;
                Ok(Value::int(self.convs.fork(
                    &self.convs.owner(&frame.path),
                    id,
                    Some(upto),
                )?))
            }
            "context.mark" => Ok(Value::int(self.convs.mark(self.conv_arg(op)?)?)),
            "context.rollback" => {
                let id = self.conv_arg(op)?;
                let owner = self.owner_of(frame, id);
                Ok(Value::int(self.convs.rollback(
                    &owner,
                    id,
                    int_arg(op, "mark")?,
                )?))
            }
            "context.labelled" => Ok(Value::bool(
                !self.convs.labels(self.conv_arg(op)?)?.is_empty(),
            )),
            "context.append_turn" => {
                let id = self.main_arg(op)?;
                let turn = arg(op, "turn").ok_or_else(|| invalid("`turn` is missing"))?;
                self.once_per_turn(op)?;
                let (text, spans) = self.preamble.message(turn_text(turn));
                self.convs.append_turn_message(text, turn.scan(), spans)?;
                self.note_labelled(id);
                debug_assert_eq!(id, MAIN_CONVERSATION);
                Ok(Value::unit())
            }
            "context.append_task" => {
                let id = self.main_arg(op)?;
                let task = arg(op, "task").ok_or_else(|| invalid("`task` is missing"))?;
                self.once_per_turn(op)?;
                let brief = task
                    .field("brief")
                    .and_then(|b| b.as_text().map(str::to_owned))
                    .unwrap_or_default();
                let (text, spans) = self
                    .preamble
                    .message(imperium_api::framing::ratio::frame_task(&brief));
                self.convs.append_turn_message(text, task.scan(), spans)?;
                self.note_labelled(id);
                Ok(Value::unit())
            }
            "context.append_assistant" => {
                let id = self.conv_arg(op)?;
                let owner = self.owner_of(frame, id);
                let value = arg(op, "text");
                let text = value
                    .and_then(Value::as_text)
                    .map(str::to_owned)
                    .unwrap_or_default();
                // A reply written by the program after a secret is labelled like any other.
                let labels = value.map_or(Labels::NONE, Value::scan);
                self.convs
                    .append_reply(&owner, id, text, Vec::new(), labels)?;
                self.note_labelled(id);
                Ok(Value::unit())
            }
            "context.notice" => {
                let id = self.conv_arg(op)?;
                let owner = self.owner_of(frame, id);
                let mut text = text_arg(op, "text").unwrap_or_default();
                let data = arg(op, "data").filter(|d| !d.is_none());
                if let Some(data) = data.and_then(Value::as_text) {
                    text.push_str("\n\n");
                    text.push_str(&frame_data("notice", data));
                }
                let labels = data.map_or(Labels::NONE, Value::scan);
                self.convs
                    .append(&owner, id, ConvMessage::new("user", text, labels))?;
                self.note_labelled(id);
                Ok(Value::unit())
            }
            "context.safe_point" => {
                let id = self.conv_arg(op)?;
                if id != MAIN_CONVERSATION {
                    return Err(HostError::unsupported(
                        "`context.safe_point` is answered for the main conversation only",
                    ));
                }
                let (steered, notices) = self.take_safe_point();
                let steered: Vec<Value> = steered.iter().map(|t| Value::text(t)).collect();
                Value::record(vec![
                    (
                        "steered",
                        Value::list(steered).map_err(|e| invalid(&format!("{e:?}")))?,
                    ),
                    (
                        "notices",
                        Value::int(i64::try_from(notices).unwrap_or(i64::MAX)),
                    ),
                    ("compacted", Value::bool(false)),
                    (
                        "paused_agents",
                        Value::list(Vec::new()).map_err(|e| invalid(&format!("{e:?}")))?,
                    ),
                ])
                .map_err(|e| invalid(&format!("{e:?}")))
            }
            "context.append_user" => Err(HostError::unsupported(
                "`context.append_user` renders a prompt, which needs Ratio's render function; it \
                 is not in this release's pin, and the conversation is unchanged",
            )),
            "context.system"
            | "context.system_default"
            | "context.messages"
            | "context.last"
            | "context.excerpt"
            | "context.snapshot"
            | "context.tokens"
            | "context.fits" => Err(HostError::unsupported(format!(
                "`{}` returns a value Imperium cannot build before Ratio's public API gives \
                     it a constructor (a prompt, a transcript or a count)",
                op.builtin
            ))),
            "context.window" => Ok(self
                .window_of(frame, op)
                .and_then(|w| i64::try_from(w).ok())
                .map_or_else(Value::none, Value::int)),
            "context.remaining" => {
                let id = self.conv_arg(op)?;
                let view = self.convs.peek(id)?;
                let used: u64 = view
                    .messages
                    .iter()
                    .map(|m| super::estimate_tokens(&m.text))
                    .sum::<u64>()
                    + super::estimate_tokens(&view.system);
                Ok(self
                    .window_of(frame, op)
                    // The reply reserve is 15 % of the window.
                    .map(|w| i64::try_from(w - w / 100 * 15).unwrap_or(i64::MAX) - used as i64)
                    .map_or_else(Value::none, Value::int))
            }
            // A task's `raw` is a `Json` value, which a host cannot build through Ratio's public
            // API at the pin: the run's task is not given (Consul then takes its defaults).
            "eval.task" => Ok(Value::none()),
            // Fixtures, scripted models and tools are the testing host's alone: no session acts on them.
            "eval.fixture" | "eval.script_model" | "eval.script_tool" => Err(HostError::Invalid {
                message: format!(
                    "`{}` is for Ratio's testing host only; a session never scripts a model or a                      tool",
                    op.builtin
                ),
            }),
            "tools.refuse" => self.refuse(frame, op),
            "session.info" => self.session_info(frame),
            "session.plan" => Ok(self.session_plan()),
            // What the next safe point would take. Ratio gives a host no way to build the
            // `PendingKind` its records hold, so nothing is reported pending: steering that
            // arrives while the model writes its last reply joins at the next turn's first
            // safe point, never lost.
            "context.pending" => Value::list(Vec::new())
                .map_err(|fault| invalid(&format!("`context.pending`: {fault:?}"))),
            "eval.is_headless" => Ok(Value::bool(self.headless)),
            "eval.label" => {
                let key = text_arg(op, "key").unwrap_or_default();
                let value = text_arg(op, "value").unwrap_or_default();
                self.record().labels.insert(key, value);
                Ok(Value::unit())
            }
            "eval.metric" => {
                let name = text_arg(op, "name").unwrap_or_default();
                let value = arg(op, "value")
                    .and_then(|v| v.as_float().or_else(|| v.as_int().map(|i| i as f64)))
                    .unwrap_or(0.0);
                let tags = arg(op, "tags")
                    .and_then(Value::entries)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            k.as_text().unwrap_or_default().to_owned(),
                            v.as_text().unwrap_or_default().to_owned(),
                        )
                    })
                    .collect();
                let mut record = self.record();
                if record.metrics.len() < MAX_METRICS {
                    record.metrics.push((name, value, tags));
                }
                Ok(Value::unit())
            }
            "eval.score" => {
                let name = text_arg(op, "name").unwrap_or_default();
                let value = arg(op, "value")
                    .and_then(|v| v.as_float().or_else(|| v.as_int().map(|i| i as f64)))
                    .filter(|v| (0.0..=1.0).contains(v))
                    .ok_or_else(|| invalid("a score is a number from 0 to 1"))?;
                let mut record = self.record();
                if record.scores.len() < MAX_METRICS {
                    record.scores.push((name, value, text_arg(op, "reason")));
                }
                Ok(Value::unit())
            }
            "eval.expect" => {
                let held = arg(op, "cond")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| invalid("`cond` is missing"))?;
                let mut record = self.record();
                if record.expectations.len() < MAX_METRICS {
                    let name = text_arg(op, "name").unwrap_or_default();
                    record.expectations.push((name, held));
                }
                Ok(Value::bool(held))
            }
            // A tool the agent has (or the turn's change set, when the session has one) that
            // the frame's scope, as Imperium recorded it, allows. A call to it may still be
            // asked or refused.
            "tools.has" => {
                let named = text_arg(op, "name").unwrap_or_default();
                let allowed = self
                    .frames
                    .scope_of(&frame.path)
                    .is_some_and(|scope| scope.tools.allows(&named));
                let had = if named == crate::turn_changes::TOOL {
                    self.has_changes()
                } else {
                    self.dispatcher.is_some() && self.tool_specs.iter().any(|t| t.name == named)
                };
                Ok(Value::bool(allowed && had))
            }
            "model.window" => {
                let named = arg(op, "model")
                    .filter(|v| !v.is_none())
                    .and_then(|v| self.model_name(v))
                    .or_else(|| {
                        frame
                            .settings
                            .model
                            .as_ref()
                            .and_then(|v| self.model_name(v))
                    })
                    .unwrap_or_else(|| "default".to_owned());
                Ok(self
                    .model(&named)
                    .ok()
                    .and_then(|e| e.card.window)
                    .and_then(|w| i64::try_from(w).ok())
                    .map_or_else(Value::none, Value::int))
            }
            "meta.setting" => self.setting(op),
            other => Err(HostError::unsupported(format!(
                "`{other}` is not answered by RatioHost yet"
            ))),
        }
    }

    /// `meta.setting(key)`: `[harness.settings."<package>"]` of the user's configuration only,
    /// for the call site's package (never an authored one), at most 4 KiB.
    fn setting(&self, op: &Operation) -> Result<Value, HostError> {
        let package = text_arg(op, "package").unwrap_or_default();
        let key = text_arg(op, "key").unwrap_or_default();
        if package.is_empty() || package.starts_with(AUTHORED) {
            return Ok(Value::none());
        }
        let Some(value) = self.settings.get(&package).and_then(|s| s.get(&key)) else {
            return Ok(Value::none());
        };
        if value.len() > MAX_SETTING_BYTES {
            return Err(HostError::Invalid {
                message: format!(
                    "`[harness.settings.\"{package}\"] {key}` is longer than \
                     {MAX_SETTING_BYTES} bytes"
                ),
            });
        }
        Ok(Value::text(value))
    }

    /// The conversation an operation names.
    fn conv_arg(&self, op: &Operation) -> Result<i64, HostError> {
        arg(op, "conv")
            .and_then(Value::as_int)
            .ok_or_else(|| invalid("`conv` is missing"))
    }

    /// The main conversation, for the operations that write only there.
    fn main_arg(&self, op: &Operation) -> Result<i64, HostError> {
        match self.conv_arg(op)? {
            MAIN_CONVERSATION => Ok(MAIN_CONVERSATION),
            _ => Err(invalid(&format!(
                "`{}` writes to the main conversation only",
                op.builtin
            ))),
        }
    }

    /// `tools.refuse`: answers a pending call without running it. The model is shown
    /// `Not run: <reason>`, the program a result whose outcome is `refused { reason }`.
    fn refuse(&self, frame: &FrameCtx, op: &Operation) -> Result<Value, HostError> {
        let id = self.conv_arg(op)?;
        let call = ::ratio::host::tool_calls_in(&op.args)?
            .pop()
            .ok_or_else(|| invalid("`call` is missing"))?;
        let reason = arg(op, "reason").cloned().unwrap_or_default();
        let labels = reason.scan();
        let reason = reason.as_text().unwrap_or_default().to_owned();
        let text = format!("Not run: {reason}");
        let owner = self.owner_of(frame, id);
        if !self
            .convs
            .pending_calls(id)?
            .iter()
            .any(|p| *p.id == *call.id && *p.name == *call.name)
        {
            return Err(invalid(&format!(
                "the call `{}` to `{}` is not pending on conversation {id}",
                call.id, call.name
            )));
        }
        self.convs
            .answer_call(&owner, id, &call.id, text.clone(), labels)?;
        self.note_labelled(id);
        Ok(::ratio::host::ToolResult::refused(
            &call,
            &reason,
            ::ratio::host::Labelled::new(text, labels),
        )
        .into_value())
    }

    /// `session.info`. Ratio gives a host no way to build an enum value, so `mode` is the
    /// mode's name as text and `effort` is none; every other field is as the type says.
    fn session_info(&self, frame: &FrameCtx) -> Result<Value, HostError> {
        let info = &self.info;
        let texts = |items: &[String]| {
            Value::list(items.iter().map(|t| Value::text(t)).collect())
                .map_err(|fault| invalid(&format!("`session.info`: {fault:?}")))
        };
        let mode = self
            .frames
            .scope_of(&frame.path)
            .map_or(self.scope.mode, |s| s.mode);
        // What holds for the frame's next call: the session's mode now, within the frame's own
        // limit. An unknown mode name falls to the strictest.
        let mode = self.mode.as_ref().map_or(mode, |now| {
            Mode::named(now().as_str()).unwrap_or(Mode::Plan).meet(mode)
        });
        Value::record(vec![
            ("id", Value::text(&info.id)),
            ("title", Value::text(&info.title)),
            ("environment", Value::text(&info.environment)),
            ("folders", texts(&info.folders)?),
            ("model", Value::text(&info.model)),
            ("effort", Value::none()),
            ("mode", Value::text(mode.name())),
            ("attended", Value::bool(self.scope.attended)),
            ("package", Value::text(&self.entry_package)),
            ("turn_index", Value::int(info.turn_index)),
            ("max_steps", Value::int(i64::from(info.max_steps))),
        ])
        .map_err(|fault| invalid(&format!("`session.info`: {fault:?}")))
    }

    /// `session.plan`: the agent's latest plan, or none. A step's `status` is its name as text
    /// (Ratio gives a host no way to build a `StepStatus`).
    fn session_plan(&self) -> Value {
        let Some(plan) = self.plan.as_ref().and_then(|p| super::lock(p).clone()) else {
            return Value::none();
        };
        let texts = |items: &[String]| {
            Value::list(items.iter().map(|t| Value::text(t)).collect()).unwrap_or_default()
        };
        let steps = plan
            .steps
            .iter()
            .filter_map(|step| {
                let mut fields = vec![
                    ("title", Value::text(&step.title)),
                    ("status", Value::text(step_status(&step.status))),
                    ("depends_on", texts(&step.depends_on)),
                    (
                        "owner",
                        step.owner.as_deref().map_or_else(Value::none, Value::text),
                    ),
                    (
                        "acceptance",
                        step.acceptance
                            .as_deref()
                            .map_or_else(Value::none, Value::text),
                    ),
                ];
                fields.sort_by(|a, b| a.0.cmp(b.0));
                Value::record(fields).ok()
            })
            .collect();
        Value::record(vec![
            ("goal", Value::text(&plan.goal)),
            ("steps", Value::list(steps).unwrap_or_default()),
            ("assumptions", texts(&plan.assumptions)),
            ("open_questions", texts(&plan.open_questions)),
        ])
        .unwrap_or_default()
    }

    /// The frame that writes to `id`: the main conversation is written by the entry, any
    /// other by the frame's owner (a block's nearest non-block ancestor).
    pub(super) fn owner_of(&self, frame: &FrameCtx, id: i64) -> String {
        if id == MAIN_CONVERSATION {
            String::new()
        } else {
            self.convs.owner(&frame.path)
        }
    }

    /// `append_turn` and `append_task` run once a turn.
    fn once_per_turn(&self, op: &Operation) -> Result<(), HostError> {
        let mut done = super::lock(&self.turn_appended);
        if *done {
            return Err(invalid(&format!("`{}` twice in one turn", op.builtin)));
        }
        *done = true;
        Ok(())
    }

    /// The window of the conversation's model (the frame's), when known.
    fn window_of(&self, frame: &FrameCtx, _op: &Operation) -> Option<u64> {
        self.frame_model(frame).and_then(|e| e.card.window)
    }
}

fn invalid(message: &str) -> HostError {
    HostError::Invalid {
        message: message.to_owned(),
    }
}

/// A turn as the user message the main conversation gets: the user's message as it is, then
/// each payload and attachment's text framed as data under its name.
fn turn_text(turn: &Value) -> String {
    let mut out = turn
        .field("message")
        .and_then(|m| m.as_text().map(str::to_owned))
        .unwrap_or_default();
    let mut frame = |label: String, text: Option<Value>| {
        if let Some(text) = text.as_ref().and_then(Value::as_text) {
            out.push_str("\n\n");
            out.push_str(&frame_data(&label, text));
        }
    };
    for payload in turn
        .field("payloads")
        .and_then(|p| p.elements())
        .unwrap_or_default()
    {
        let source = payload
            .field("source")
            .and_then(|s| s.as_text().map(str::to_owned))
            .unwrap_or_default();
        frame(source, payload.field("text"));
    }
    for attachment in turn
        .field("attachments")
        .and_then(|a| a.elements())
        .unwrap_or_default()
    {
        let name = attachment
            .field("name")
            .and_then(|s| s.as_text().map(str::to_owned))
            .unwrap_or_default();
        frame(name, attachment.field("text"));
    }
    out
}

/// A model's name from a `ModelRef` value: its text, or the `id` of a `Named` reference.
pub(super) fn model_name_of(json: &serde_json::Value) -> Option<String> {
    match json {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(map) => map
            .get("id")
            .and_then(|v| v.as_str().map(str::to_owned))
            .or_else(|| map.values().find_map(model_name_of)),
        _ => None,
    }
}

/// Shared with the host's other methods.
pub(super) type Settings = Arc<BTreeMap<String, BTreeMap<String, String>>>;
