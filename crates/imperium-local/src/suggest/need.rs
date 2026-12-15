//! What a request needs from a local model, read from the user's words and tool arguments.

/// What a session lacks, which decides the kind of model suggested. At most one suggestion is
/// made per need per session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Need {
    /// A general local model: there is none, or routing falls back to a cloud model although
    /// local models are preferred.
    Local,
    /// Images: no local model has a vision projector.
    Vision,
    /// Reliable tool calling (asked for by the agent).
    Tools,
    /// Code (asked for by the agent).
    Code,
    /// More context than any local model reads.
    Context,
}

impl Need {
    pub fn as_str(self) -> &'static str {
        match self {
            Need::Local => "local",
            Need::Vision => "vision",
            Need::Tools => "tools",
            Need::Code => "code",
            Need::Context => "context",
        }
    }

    /// Reads a need as the `suggest_local_model` tool names it (`chat` is a general model).
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "local" | "chat" | "general" => Some(Need::Local),
            "vision" | "image" | "images" => Some(Need::Vision),
            "tools" | "tool_use" | "tool-use" => Some(Need::Tools),
            "code" | "coding" => Some(Need::Code),
            "context" | "long_context" | "long-context" => Some(Need::Context),
            _ => None,
        }
    }

    /// The capability a candidate must list to meet the need.
    pub(super) fn capability(self) -> &'static str {
        match self {
            Need::Local | Need::Context => "chat",
            Need::Vision => "vision",
            Need::Tools => "tools",
            Need::Code => "code",
        }
    }
}

/// What a local model on disk can do, as far as suggestions care.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocalCapability {
    /// Its trained context length, when the header gives one.
    pub context: Option<u64>,
    /// It has a multimodal projector beside it.
    pub vision: bool,
}

/// What the caller knows about a session at the moment a model is needed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Signals<'a> {
    /// `routing.prefer = "local"`.
    pub prefer_local: bool,
    /// The session's own model runs on this machine.
    pub session_local: bool,
    /// Routing an ordinary task (default tier, no tags) picks a local model.
    pub routed_local: bool,
    /// Every local model found in the model folders.
    pub local: &'a [LocalCapability],
    /// The user's message, when a turn starts.
    pub text: Option<&'a str>,
    /// The prompt size of the model call just made, when known.
    pub prompt_tokens: Option<u64>,
}

/// A need and why it was detected, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub need: Need,
    pub reason: String,
    /// For [`Need::Context`]: the tokens the model must read.
    pub context_tokens: Option<u64>,
}

/// Decides whether a session needs a better local model, checking in this order:
///
/// 1. Nothing is suggested unless local models are wanted: `routing.prefer = "local"` or the
///    session's model is local.
/// 2. No local model at all: [`Need::Local`].
/// 3. The message names an image file (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.bmp`) and
///    no local model has a projector: [`Need::Vision`].
/// 4. The prompt is larger than every local model's context length: [`Need::Context`].
/// 5. `routing.prefer = "local"` but routing an ordinary task picks a cloud model (no local row
///    in the model table can run): [`Need::Local`].
pub fn detect(signals: &Signals<'_>) -> Option<Detected> {
    if !(signals.prefer_local || signals.session_local) {
        return None;
    }
    let found = |need: Need, reason: String| {
        Some(Detected {
            need,
            reason,
            context_tokens: None,
        })
    };
    if signals.local.is_empty() {
        return found(
            Need::Local,
            "local models are preferred but none is installed".into(),
        );
    }
    if signals.text.is_some_and(mentions_image) && !signals.local.iter().any(|m| m.vision) {
        return found(
            Need::Vision,
            "the message refers to an image and no local model can read images".into(),
        );
    }
    if let Some(tokens) = signals.prompt_tokens {
        let largest = signals.local.iter().filter_map(|m| m.context).max();
        if largest.is_some_and(|largest| tokens > largest) {
            return Some(Detected {
                need: Need::Context,
                reason: format!(
                    "the conversation ({tokens} tokens) is longer than any local model reads ({} tokens)",
                    largest.unwrap_or_default()
                ),
                context_tokens: Some(tokens),
            });
        }
    }
    if signals.prefer_local && !signals.routed_local {
        return found(
            Need::Local,
            "local models are preferred but routing falls back to a cloud model".into(),
        );
    }
    None
}

pub(super) const IMAGE_EXTENSIONS: &[&str] = &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"];

/// Whether `text` names an image file: a word ending in an image extension.
pub fn mentions_image(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '(' | ')' | ','))
        .map(|word| word.trim_end_matches(['.', ':', ';', '!', '?']))
        .any(|word| {
            let lower = word.to_ascii_lowercase();
            IMAGE_EXTENSIONS
                .iter()
                .any(|ext| lower.len() > ext.len() && lower.ends_with(ext))
        })
}
