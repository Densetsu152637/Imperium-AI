//! Token categories for the chat messages and tools a Ratio conversation sends.

use std::collections::HashMap;
use std::sync::Arc;

use imperium_api::{ChatMessage, ToolSpec, Usage};
use imperium_protocol::session::SessionEvent;

use crate::ResolvedModel;
use crate::breakdown::{Category, Request, Spans, estimated_breakdown, tool_texts};

/// The categories of the tools the session's agent may offer.
#[derive(Clone)]
pub(crate) struct ContextAccounting {
    tool_categories: Arc<HashMap<String, Category>>,
}

impl ContextAccounting {
    pub(crate) fn new(tools: &[ToolSpec], categories: Vec<Category>) -> Self {
        let tool_categories = tools
            .iter()
            .zip(categories)
            .map(|(tool, category)| (tool.name.clone(), category))
            .collect();
        Self {
            tool_categories: Arc::new(tool_categories),
        }
    }

    /// Maps conversation indices onto the chat request, which may prepend a system prompt.
    pub(super) fn request(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        spans: HashMap<usize, Spans>,
        system_offset: usize,
    ) -> RequestContext {
        let mut spans: HashMap<usize, Spans> = spans
            .into_iter()
            .map(|(index, spans)| (index + system_offset, spans))
            .collect();
        // Use only categories recorded by the engine. A harness can write arbitrary text to
        // the conversation, including text that resembles a context manifest.
        for (index, message) in messages.iter().enumerate() {
            if let ChatMessage::User { content, .. } = message {
                spans
                    .entry(index)
                    .or_insert_with(|| vec![(Category::User, 0..content.len())]);
            }
        }
        let categories: Vec<_> = tools
            .iter()
            .map(|tool| {
                self.tool_categories
                    .get(&tool.name)
                    .copied()
                    .unwrap_or(Category::ToolsBuiltin)
            })
            .collect();
        RequestContext {
            spans,
            tools: tool_texts(tools, &categories),
        }
    }
}

/// The accounting inputs for one model request.
pub(super) struct RequestContext {
    spans: HashMap<usize, Spans>,
    tools: Vec<(Category, String)>,
}

impl RequestContext {
    pub(super) fn event(
        &self,
        model: &ResolvedModel,
        usage: Option<Usage>,
        reserved_output: Option<u32>,
        messages: &[ChatMessage],
    ) -> SessionEvent {
        estimated_breakdown(
            model,
            usage,
            reserved_output,
            &Request {
                messages,
                spans: &self.spans,
                tools: &self.tools,
            },
        )
    }
}
