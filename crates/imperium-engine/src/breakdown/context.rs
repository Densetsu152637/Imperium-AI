//! Context breakdown events for the native loop and Ratio conversation calls.

use imperium_api::Usage;
use imperium_models::{ChatClient, ModelError};
use imperium_protocol::session::{ContextCategory, SessionEvent, TokenCountMethod};

use super::{
    Call, Category, Request, TOKENIZE_BUDGET, TokenCounter, Tokenized, calibrate, estimate_tokens,
};
use crate::ResolvedModel;
use crate::session::lock;

impl TokenCounter {
    /// The breakdown of `request` as sent on `call`. Never fails: when tokenizing fails or
    /// takes too long, it falls back to calibrating against the reported total.
    pub(crate) async fn breakdown(&self, call: Call<'_>, request: &Request<'_>) -> SessionEvent {
        let segments = request.segments();
        let tokenized = self
            .tokenize(call.client, call.model, &segments, request.tools)
            .await;
        breakdown_event(
            call.model,
            call.usage,
            call.reserved_output,
            request,
            &segments,
            tokenized,
        )
    }

    /// Counts `segments` with the client's tokenizer, if it has one, within the time budget:
    /// each segment's count (when the tokenizer answered), the tool block as the template
    /// renders it, and the server's context window.
    pub(super) async fn tokenize(
        &self,
        client: &dyn ChatClient,
        model: &ResolvedModel,
        segments: &[(Category, &str)],
        tools: &[(Category, String)],
    ) -> Tokenized {
        let mut tokenized = Tokenized {
            counts: None,
            rendered_tools: None,
            window: None,
        };
        // A client with a tokenizer (llama.cpp) has counts and properties to ask.
        let Some(tokenizer) = client.tokenizer() else {
            return tokenized;
        };
        let root = tokenizer.server().to_string();
        let refused = lock(&self.no_tokenizer).contains(&root);
        let work = async {
            let counted = if refused {
                None
            } else {
                Some(self.count_all(tokenizer, &model.spec, segments).await)
            };
            let rendered = match &counted {
                Some(Ok(_)) => self.rendered_tools(tokenizer, &model.spec, tools).await,
                _ => None,
            };
            (counted, rendered, self.window(tokenizer, &root).await)
        };
        match tokio::time::timeout(TOKENIZE_BUDGET, work).await {
            Ok((counted, rendered, server_window)) => {
                tokenized.window = server_window;
                tokenized.rendered_tools = rendered;
                match counted {
                    None => {}
                    Some(Ok(counts)) => tokenized.counts = Some(counts),
                    Some(Err(error)) => {
                        tracing::debug!(model = %model.spec, %error, "tokenizer unavailable; calibrating");
                        if matches!(
                            error,
                            ModelError::Status {
                                status: 400..=499,
                                ..
                            }
                        ) {
                            lock(&self.no_tokenizer).insert(root.clone());
                        }
                    }
                }
            }
            Err(_) => {
                tracing::debug!(model = %model.spec, "tokenizing took too long; calibrating");
            }
        }
        tokenized
    }
}

/// Counts the request without contacting the model server. A provider total, if supplied,
/// calibrates the estimates.
pub(crate) fn estimated_breakdown(
    model: &ResolvedModel,
    usage: Option<Usage>,
    reserved_output: Option<u32>,
    request: &Request<'_>,
) -> SessionEvent {
    breakdown_event(
        model,
        usage,
        reserved_output,
        request,
        &request.segments(),
        Tokenized {
            counts: None,
            rendered_tools: None,
            window: None,
        },
    )
}

fn breakdown_event(
    model: &ResolvedModel,
    usage: Option<Usage>,
    reserved_output: Option<u32>,
    request: &Request<'_>,
    segments: &[(Category, &str)],
    tokenized: Tokenized,
) -> SessionEvent {
    let reported = usage.filter(|usage| usage.prompt_tokens > 0);
    let Tokenized {
        counts: exact,
        rendered_tools,
        window,
    } = tokenized;
    let mut totals = [0u64; Category::ALL.len()];
    match &exact {
        Some(counts) => {
            for ((category, _), count) in segments.iter().zip(counts) {
                totals[category.index()] += count;
            }
            // The tools as the template renders them, not as the JSON sent; outside tools
            // are split between MCP and plugin tools as their JSON is.
            // Only the tool block is replaced: the schemas inside `tool_search` results are
            // message text, counted under the same categories, and stay as counted.
            if let Some((builtin, outside)) = rendered_tools {
                let skip = segments.len().saturating_sub(request.tools.len());
                let block = |category: Category| -> u64 {
                    segments
                        .iter()
                        .zip(counts)
                        .skip(skip)
                        .filter(|((c, _), _)| *c == category)
                        .map(|(_, count)| *count)
                        .sum()
                };
                let (json_builtin, mcp, plugins) = (
                    block(Category::ToolsBuiltin),
                    block(Category::ToolsMcp),
                    block(Category::ToolsPlugins),
                );
                let split = calibrate(&[mcp, plugins], outside);
                let replace = |totals: &mut [u64], category: Category, old: u64, new: u64| {
                    let slot = &mut totals[category.index()];
                    *slot = slot.saturating_sub(old) + new;
                };
                replace(&mut totals, Category::ToolsBuiltin, json_builtin, builtin);
                replace(&mut totals, Category::ToolsMcp, mcp, split[0]);
                replace(&mut totals, Category::ToolsPlugins, plugins, split[1]);
            }
        }
        None => {
            for (category, text) in segments {
                totals[category.index()] += estimate_tokens(text);
            }
        }
    }
    // Images have no text to count; they are estimated with the attachments.
    totals[Category::Attachments.index()] += request.image_tokens();
    let overhead = Category::Overhead.index();
    let (method, overhead_tokens) = match (reported, &exact) {
        (Some(usage), Some(_)) => {
            let parts: u64 = totals.iter().sum();
            let overhead = i64::try_from(usage.prompt_tokens).unwrap_or(i64::MAX)
                - i64::try_from(parts).unwrap_or(i64::MAX);
            (TokenCountMethod::Exact, overhead)
        }
        (Some(usage), None) => {
            totals[overhead] = request.formatting_estimate();
            let scaled = calibrate(&totals, usage.prompt_tokens);
            totals.copy_from_slice(&scaled);
            let overhead = i64::try_from(totals[overhead]).unwrap_or(i64::MAX);
            (TokenCountMethod::Calibrated, overhead)
        }
        (None, _) => {
            let estimate = request.formatting_estimate();
            (
                TokenCountMethod::Estimated,
                i64::try_from(estimate).unwrap_or(i64::MAX),
            )
        }
    };
    SessionEvent::ContextBreakdown {
        model: model.spec.clone(),
        context_window: window.or(model.context_window),
        method,
        categories: context_categories(&totals, overhead_tokens),
        prompt_tokens: reported.map(|usage| usage.prompt_tokens),
        cached_tokens: usage.map_or(0, |usage| usage.cached_tokens),
        configured_window: model.context_window,
        reserved_output_tokens: reserved_output.map(u64::from),
        // Only a local server allocates context ahead of use; its slot's window is it.
        allocated_context: window.filter(|_| model.local),
    }
}

fn context_categories(
    totals: &[u64; Category::ALL.len()],
    overhead_tokens: i64,
) -> Vec<ContextCategory> {
    Category::ALL
        .iter()
        .filter_map(|&category| {
            let tokens = if category == Category::Overhead {
                overhead_tokens
            } else {
                i64::try_from(totals[category.index()]).unwrap_or(i64::MAX)
            };
            (tokens != 0).then(|| ContextCategory {
                key: category.key().into(),
                label: category.label().into(),
                tokens,
            })
        })
        .collect()
}
