//! The request seam: the options of a chat request beyond messages, tools and effort that a
//! caller who needs them sets (a structured reply's schema, the tool choice, token log
//! probabilities, a temperature), and what a client reports back (the log probabilities, and
//! how the schema was enforced).
//!
//! The seam is separate from [`crate::ChatRequest`] so a request that sets none of it is built
//! and sent exactly as it was. A client that does not know a field leaves it out and says so
//! through [`SeamSupport`] and [`SeamCompletion::enforced`], so the caller never takes a
//! dropped option for an applied one.

use serde_json::{Value, json};

use crate::chat::Completion;

/// How a reply's JSON Schema is enforced by an endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Enforced {
    /// Native schema output: `response_format` with a strict `json_schema`.
    Native,
    /// Grammar-constrained decoding: llama.cpp's `json_schema` field.
    Grammar,
}

/// What a client does with the seam's fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeamSupport {
    /// How it enforces a schema, `None` when it sends none (the schema then lives in the prompt
    /// only, and the caller validates the reply).
    pub schema: Option<Enforced>,
    /// Whether it asks for and returns token log probabilities.
    pub logprobs: bool,
    /// Whether it has a raw completions route ([`crate::ChatClient::stream_raw`]).
    pub raw: bool,
}

/// Which tool the model may or must call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    /// The model decides (the endpoints' default).
    Auto,
    /// The model calls no tool.
    None,
    /// The model calls some tool.
    Required,
    /// The model calls this tool.
    Named(String),
}

impl ToolChoice {
    /// The `tool_choice` field of a Chat Completions request.
    pub fn to_wire(&self) -> Value {
        match self {
            ToolChoice::Auto => json!("auto"),
            ToolChoice::None => json!("none"),
            ToolChoice::Required => json!("required"),
            ToolChoice::Named(name) => json!({ "type": "function", "function": { "name": name } }),
        }
    }
}

/// The options a request sets beyond its messages (see the module).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestSeam {
    /// The JSON Schema (as text) the reply must match.
    pub schema: Option<String>,
    /// Which tool to call, sent only when the request offers tools.
    pub tool_choice: Option<ToolChoice>,
    /// Token log probabilities wanted, with this many alternatives for each token (0 for the
    /// chosen token alone).
    pub logprobs: Option<u8>,
    /// The sampling temperature.
    pub temperature: Option<f64>,
    /// The most tokens the model may spend thinking. Reserved for a later Ratio slice: it is
    /// carried and never sent, whatever the endpoint.
    pub thinking_cap: Option<u32>,
}

impl RequestSeam {
    /// Whether no field is set.
    pub fn is_empty(&self) -> bool {
        *self == RequestSeam::default()
    }

    /// Adds the fields this seam sets to a request body, in the form `enforce` says the
    /// endpoint takes a schema in; a field the endpoint has no form for is left out.
    /// `has_tools` says whether the request offers tools, which `tool_choice` needs.
    pub(crate) fn apply(
        &self,
        body: &mut Value,
        enforce: Option<Enforced>,
        logprobs: bool,
        has_tools: bool,
    ) {
        if let Some(schema) = &self.schema
            && let Ok(schema) = serde_json::from_str::<Value>(schema)
        {
            match enforce {
                Some(Enforced::Native) => {
                    body["response_format"] = json!({
                        "type": "json_schema",
                        "json_schema": { "name": "reply", "strict": true, "schema": schema },
                    });
                }
                Some(Enforced::Grammar) => {
                    body["json_schema"] = schema;
                }
                None => {}
            }
        }
        if has_tools && let Some(choice) = &self.tool_choice {
            body["tool_choice"] = choice.to_wire();
        }
        if logprobs && let Some(top) = self.logprobs {
            body["logprobs"] = json!(true);
            if top > 0 {
                body["top_logprobs"] = json!(top);
            }
        }
        if let Some(temperature) = self.temperature {
            body["temperature"] = json!(temperature);
        }
        // `thinking_cap` is reserved: nothing is sent for it.
    }
}

/// A generated token with its log probability and the most likely alternatives.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenLogprob {
    pub token: String,
    pub logprob: f64,
    pub top: Vec<(String, f64)>,
}

/// A completion with what the seam added to it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SeamCompletion {
    pub completion: Completion,
    /// The tokens' log probabilities, when the request asked and the endpoint gave them.
    pub logprobs: Option<Vec<TokenLogprob>>,
    /// How the request's schema was enforced, `None` when it was not sent.
    pub enforced: Option<Enforced>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_field_is_written_in_the_form_the_endpoint_takes() {
        let seam = RequestSeam {
            schema: Some(r#"{"type":"string"}"#.into()),
            tool_choice: Some(ToolChoice::Named("read_file".into())),
            logprobs: Some(2),
            temperature: Some(0.5),
            thinking_cap: Some(2000),
        };
        let mut native = json!({});
        seam.apply(&mut native, Some(Enforced::Native), true, true);
        assert_eq!(native["response_format"]["type"], "json_schema");
        assert_eq!(native["response_format"]["json_schema"]["strict"], true);
        assert_eq!(native["tool_choice"]["function"]["name"], "read_file");
        assert_eq!(native["logprobs"], true);
        assert_eq!(native["top_logprobs"], 2);
        assert_eq!(native["temperature"], 0.5);
        assert!(native.get("json_schema").is_none());
        // Reserved: never on the wire.
        assert!(native.to_string().find("2000").is_none());

        let mut grammar = json!({});
        seam.apply(&mut grammar, Some(Enforced::Grammar), false, false);
        assert_eq!(grammar["json_schema"]["type"], "string");
        assert!(grammar.get("response_format").is_none());
        // No tools offered: no `tool_choice`. No log probabilities on this endpoint: none asked.
        assert!(grammar.get("tool_choice").is_none());
        assert!(grammar.get("logprobs").is_none());

        let mut none = json!({});
        seam.apply(&mut none, None, false, false);
        assert!(none.get("response_format").is_none() && none.get("json_schema").is_none());
        assert!(RequestSeam::default().is_empty() && !seam.is_empty());
    }

    #[test]
    fn tool_choices_have_their_wire_forms() {
        assert_eq!(ToolChoice::Auto.to_wire(), json!("auto"));
        assert_eq!(ToolChoice::None.to_wire(), json!("none"));
        assert_eq!(ToolChoice::Required.to_wire(), json!("required"));
    }
}
