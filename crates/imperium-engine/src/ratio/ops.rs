//! The engine operations a Ratio program makes (`Host::operate`), by family. Stage 1 answers every operation in Consul's prepared program: the main
//! conversation (`context.main`, `context.append_turn`, `context.append_assistant`), the run
//! (`eval.task`, `eval.label`, `eval.metric`, `eval.is_headless`), `tools.has`, `model.window`
//! and `meta.setting`. Any other built-in is `Unsupported`, naming it. Tool calls are not
//! operations: they reach `call_tool`, which answers `Unsupported` until stage 3.

use std::collections::BTreeMap;
use std::sync::Arc;

use ::ratio::Value;
use ::ratio::frame::FrameCtx;
use ::ratio::host::{HostError, Operation, SinkRule, operation_rule};
use imperium_api::framing::ratio::frame_data;

use super::{MAIN_CONVERSATION, RatioHost};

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
}

/// The most metrics one turn records.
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
            "context.append_turn" => {
                self.check_main(op)?;
                let turn = arg(op, "turn").ok_or_else(|| invalid("`turn` is missing"))?;
                let text = turn_text(turn);
                self.append_main("user", text);
                Ok(Value::unit())
            }
            "context.append_assistant" => {
                self.check_main(op)?;
                let text = text_arg(op, "text").unwrap_or_default();
                self.append_main("assistant", text);
                Ok(Value::unit())
            }
            // A task's `raw` is a `Json` value, which a host cannot build through Ratio's public
            // API at the pin: the run's task is not given (Consul then takes its defaults).
            "eval.task" => Ok(Value::none()),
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
            // `call_tool` answers `Unsupported` until dispatch: the only tool had is the turn's
            // change set, when the session has one and the frame's scope allows it.
            "tools.has" => {
                let named = text_arg(op, "name").unwrap_or_default();
                Ok(Value::bool(
                    named == crate::turn_changes::TOOL
                        && self.has_changes()
                        && frame.scope.tools.allows(&named),
                ))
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

    fn check_main(&self, op: &Operation) -> Result<(), HostError> {
        match arg(op, "conv").and_then(Value::as_int) {
            Some(MAIN_CONVERSATION) => Ok(()),
            _ => Err(HostError::NotFound {
                message: format!(
                    "`{}`: stage 1 keeps only the main conversation (more come in stage 2)",
                    op.builtin
                ),
            }),
        }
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
