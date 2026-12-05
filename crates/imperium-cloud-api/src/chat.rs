//! OpenAI-compatible Chat Completions types, plus the streaming chunk whose final usage carries
//! the amount the ledger charged (`usage.cost_micro` and `usage.currency`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::currency::Currency;
use crate::error::Charge;

/// `POST /v1/chat/completions` request body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    /// The gateway's catalogue id (`<provider>/<model>`), passed unchanged.
    pub model: String,
    /// The conversation.
    pub messages: Vec<Message>,
    /// Tools the model may call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Tool>>,
    /// How the model may use `tools`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    /// Stream the answer as server-sent events.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream: bool,
    /// Streaming options; the client always sends `include_usage: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<StreamOptions>,
    /// `response_format`, passed through (for example `{"type": "json_object"}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<Value>,
    /// Output limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Reasoning effort in OpenRouter's form, `{"effort": ...}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Reasoning>,
    /// Reasoning effort in OpenAI's flat form; the gateway accepts both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Whether the model may call several tools at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    /// Any other field, kept so an unknown parameter survives a round trip.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, Value>,
}

impl ChatRequest {
    /// A request for `model` with one user message.
    pub fn user(model: &str, text: &str) -> Self {
        Self {
            model: model.to_string(),
            messages: vec![Message::text(Role::User, text)],
            tools: None,
            tool_choice: None,
            stream: false,
            stream_options: None,
            response_format: None,
            max_tokens: None,
            reasoning: None,
            reasoning_effort: None,
            parallel_tool_calls: None,
            extra: serde_json::Map::new(),
        }
    }

    /// Turns streaming on with the final usage chunk, as the client always does.
    pub fn streaming(mut self) -> Self {
        self.stream = true;
        self.stream_options = Some(StreamOptions {
            include_usage: true,
        });
        self
    }

    /// Whether the caller asked for the final usage chunk.
    pub fn wants_usage_chunk(&self) -> bool {
        self.stream_options
            .is_some_and(|options| options.include_usage)
    }
}

/// `stream_options`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamOptions {
    /// Send a last chunk with an empty `choices` and the usage.
    #[serde(default)]
    pub include_usage: bool,
}

/// `reasoning: {"effort": ...}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reasoning {
    /// The effort level.
    pub effort: ReasoningEffort,
}

/// Reasoning effort; `max` is accepted and the gateway maps it per provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    /// Least reasoning.
    Low,
    /// Moderate reasoning.
    Medium,
    /// Extended reasoning.
    High,
    /// The most the provider offers (sent to OpenAI as `high`).
    Max,
}

/// A message's author.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// System prompt.
    System,
    /// OpenAI's newer name for the system prompt.
    Developer,
    /// The user.
    User,
    /// The model.
    Assistant,
    /// A tool result.
    Tool,
}

/// Message content: a plain string or a list of content parts (text, images).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    /// Plain text.
    Text(String),
    /// Typed parts, passed through unchanged.
    Parts(Vec<Value>),
}

/// One message in a conversation or one choice of a response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Who wrote it.
    pub role: Role,
    /// The content; absent on an assistant message that only calls tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Content>,
    /// An optional participant name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Tool calls an assistant message makes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    /// The call a `tool` message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl Message {
    /// A text message.
    pub fn text(role: Role, text: &str) -> Self {
        Self {
            role,
            content: Some(Content::Text(text.to_string())),
            name: None,
            tool_calls: None,
            tool_call_id: None,
        }
    }
}

/// The only tool type there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolType {
    /// A function tool.
    #[default]
    Function,
}

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    /// Always `function`.
    #[serde(rename = "type", default)]
    pub kind: ToolType,
    /// The function's definition.
    pub function: FunctionDef,
}

/// A function tool's definition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionDef {
    /// The function name.
    pub name: String,
    /// What it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema of the arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Value>,
}

/// `tool_choice`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolChoice {
    /// `none`, `auto` or `required`.
    Mode(ToolChoiceMode),
    /// Force one named function.
    Function(NamedToolChoice),
}

/// The string forms of `tool_choice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolChoiceMode {
    /// Never call a tool.
    None,
    /// The model decides.
    Auto,
    /// The model must call a tool.
    Required,
}

/// `{"type": "function", "function": {"name": ...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedToolChoice {
    /// Always `function`.
    #[serde(rename = "type", default)]
    pub kind: ToolType,
    /// The function to force.
    pub function: FunctionName,
}

/// A function name alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionName {
    /// The function name.
    pub name: String,
}

/// A tool call in a finished message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The call id, echoed in the `tool` message that answers it.
    pub id: String,
    /// Always `function`.
    #[serde(rename = "type", default)]
    pub kind: ToolType,
    /// Name and arguments.
    pub function: FunctionCall,
}

/// A function call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionCall {
    /// The function name.
    pub name: String,
    /// The arguments as a JSON text.
    pub arguments: String,
}

/// Why a choice ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    /// A natural stop.
    Stop,
    /// The output limit.
    Length,
    /// The model called tools.
    ToolCalls,
    /// The provider filtered the content.
    ContentFilter,
    /// Any reason this crate does not know.
    #[serde(other)]
    Other,
}

/// Token counts and the charge. `cost_micro` and `currency` are Imperium's addition: the amount
/// the ledger actually charged, in micro-units of the account's currency.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens.
    pub prompt_tokens: u64,
    /// Completion tokens, reasoning included.
    pub completion_tokens: u64,
    /// Prompt plus completion.
    pub total_tokens: u64,
    /// Prompt breakdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    /// Completion breakdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
    /// The amount charged, in micro-units of `currency`.
    pub cost_micro: i64,
    /// The account's billing currency.
    pub currency: Currency,
}

impl Usage {
    /// The charge this usage reports.
    pub fn charge(&self) -> Charge {
        Charge {
            cost_micro: self.cost_micro,
            currency: self.currency,
        }
    }
}

/// `usage.prompt_tokens_details`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptTokensDetails {
    /// Input tokens served from the provider's prompt cache.
    #[serde(default)]
    pub cached_tokens: u64,
}

/// `usage.completion_tokens_details`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionTokensDetails {
    /// Tokens spent on hidden reasoning (billed as output).
    #[serde(default)]
    pub reasoning_tokens: u64,
}

/// A non-streaming answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    /// The completion id.
    pub id: String,
    /// Always `chat.completion`.
    pub object: String,
    /// Unix seconds.
    pub created: u64,
    /// The model that answered.
    pub model: String,
    /// The choices.
    pub choices: Vec<Choice>,
    /// Usage and charge.
    pub usage: Usage,
}

/// One choice of a non-streaming answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    /// Choice index.
    pub index: u32,
    /// The answer.
    pub message: Message,
    /// Why it ended.
    pub finish_reason: Option<FinishReason>,
}

/// One server-sent chunk of a streamed answer. The last chunk has an empty `choices` and the
/// final `usage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatChunk {
    /// The completion id, the same on every chunk.
    pub id: String,
    /// Always `chat.completion.chunk`.
    pub object: String,
    /// Unix seconds.
    pub created: u64,
    /// The model that answers.
    pub model: String,
    /// The choice deltas; empty on the usage chunk.
    pub choices: Vec<ChunkChoice>,
    /// Present only on the final usage chunk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// One choice's delta.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChunkChoice {
    /// Choice index.
    pub index: u32,
    /// What this chunk adds.
    pub delta: Delta,
    /// Set on the choice's last content chunk.
    #[serde(default)]
    pub finish_reason: Option<FinishReason>,
}

/// What a chunk adds to a message.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Delta {
    /// The role, on the first chunk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    /// Text to append.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Tool-call pieces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallDelta>>,
}

/// A piece of a tool call: `id`, `type` and `name` arrive once, `arguments` in fragments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallDelta {
    /// Which call of the message this piece belongs to.
    pub index: u32,
    /// The call id (first piece).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Always `function` (first piece).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolType>,
    /// Name and argument fragment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<FunctionDelta>,
}

/// The function part of a [`ToolCallDelta`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionDelta {
    /// The function name (first piece).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A fragment of the arguments text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

/// A message rebuilt from a stream.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Assembled {
    /// The text, concatenated.
    pub content: String,
    /// The tool calls, with their arguments concatenated.
    pub tool_calls: Vec<ToolCall>,
    /// The last finish reason seen.
    pub finish_reason: Option<FinishReason>,
    /// The usage from the final chunk.
    pub usage: Option<Usage>,
}

/// Rebuilds one message from a stream of chunks (choice 0 only).
#[derive(Debug, Default)]
pub struct StreamAssembler {
    assembled: Assembled,
}

impl StreamAssembler {
    /// A fresh assembler.
    pub fn new() -> Self {
        Self::default()
    }

    /// Folds one chunk in.
    pub fn push(&mut self, chunk: &ChatChunk) {
        if let Some(usage) = &chunk.usage {
            self.assembled.usage = Some(usage.clone());
        }
        for choice in chunk.choices.iter().filter(|choice| choice.index == 0) {
            if let Some(text) = &choice.delta.content {
                self.assembled.content.push_str(text);
            }
            for piece in choice.delta.tool_calls.iter().flatten() {
                let slot = piece.index as usize;
                while self.assembled.tool_calls.len() <= slot {
                    self.assembled.tool_calls.push(ToolCall {
                        id: String::new(),
                        kind: ToolType::Function,
                        function: FunctionCall {
                            name: String::new(),
                            arguments: String::new(),
                        },
                    });
                }
                let call = &mut self.assembled.tool_calls[slot];
                if let Some(id) = &piece.id {
                    call.id.clone_from(id);
                }
                if let Some(function) = &piece.function {
                    if let Some(name) = &function.name {
                        call.function.name.push_str(name);
                    }
                    if let Some(arguments) = &function.arguments {
                        call.function.arguments.push_str(arguments);
                    }
                }
            }
            if choice.finish_reason.is_some() {
                self.assembled.finish_reason = choice.finish_reason;
            }
        }
    }

    /// The message so far.
    pub fn finish(self) -> Assembled {
        self.assembled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_serialises_like_the_client_sends_it() {
        let mut request = ChatRequest::user("anthropic/claude-test", "hi").streaming();
        request.reasoning = Some(Reasoning {
            effort: ReasoningEffort::Max,
        });
        request.max_tokens = Some(64);
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["stream"], true);
        assert_eq!(json["stream_options"]["include_usage"], true);
        assert_eq!(json["reasoning"]["effort"], "max");
        assert!(json.get("tools").is_none());
        assert_eq!(
            serde_json::from_value::<ChatRequest>(json).unwrap(),
            request
        );
    }

    #[test]
    fn unknown_request_fields_survive() {
        let text = r#"{"model":"m","messages":[],"parallel_tool_calls":false,"top_p":0.5}"#;
        let request: ChatRequest = serde_json::from_str(text).unwrap();
        assert_eq!(request.parallel_tool_calls, Some(false));
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["top_p"], 0.5);
        assert_eq!(json["parallel_tool_calls"], false);
    }

    #[test]
    fn final_usage_chunk_names_cost_and_currency() {
        let text = r#"{"id":"c1","object":"chat.completion.chunk","created":1,"model":"m","choices":[],
            "usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7,
            "cost_micro":1500,"currency":"AUD"}}"#;
        let chunk: ChatChunk = serde_json::from_str(text).unwrap();
        let usage = chunk.usage.unwrap();
        assert_eq!(usage.cost_micro, 1500);
        assert_eq!(usage.currency, Currency::Aud);
        assert!(chunk.choices.is_empty());
    }

    #[test]
    fn assembler_joins_tool_call_fragments() {
        let chunk = |delta: Delta, finish: Option<FinishReason>| ChatChunk {
            id: "c".into(),
            object: "chat.completion.chunk".into(),
            created: 0,
            model: "m".into(),
            choices: vec![ChunkChoice {
                index: 0,
                delta,
                finish_reason: finish,
            }],
            usage: None,
        };
        let piece = |id: Option<&str>, name: Option<&str>, args: &str| Delta {
            tool_calls: Some(vec![ToolCallDelta {
                index: 0,
                id: id.map(str::to_string),
                kind: id.map(|_| ToolType::Function),
                function: Some(FunctionDelta {
                    name: name.map(str::to_string),
                    arguments: Some(args.to_string()),
                }),
            }]),
            ..Delta::default()
        };
        let mut assembler = StreamAssembler::new();
        assembler.push(&chunk(piece(Some("call_1"), Some("lookup"), ""), None));
        assembler.push(&chunk(piece(None, None, "{\"q\":"), None));
        assembler.push(&chunk(piece(None, None, "1}"), None));
        assembler.push(&chunk(Delta::default(), Some(FinishReason::ToolCalls)));
        let assembled = assembler.finish();
        assert_eq!(assembled.tool_calls.len(), 1);
        assert_eq!(assembled.tool_calls[0].id, "call_1");
        assert_eq!(assembled.tool_calls[0].function.name, "lookup");
        assert_eq!(assembled.tool_calls[0].function.arguments, "{\"q\":1}");
        assert_eq!(assembled.finish_reason, Some(FinishReason::ToolCalls));
    }

    #[test]
    fn tool_choice_accepts_both_forms() {
        let mode: ToolChoice = serde_json::from_str("\"auto\"").unwrap();
        assert_eq!(mode, ToolChoice::Mode(ToolChoiceMode::Auto));
        let named: ToolChoice =
            serde_json::from_str(r#"{"type":"function","function":{"name":"f"}}"#).unwrap();
        assert!(matches!(named, ToolChoice::Function(_)));
    }
}
