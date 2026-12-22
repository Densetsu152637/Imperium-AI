//! The harness's de-reference step: one small model call that rewrites a message into a
//! standalone prompt.

use imperium_models::Completion;

use super::*;

/// What the rewrite call reads, as the token count a local runtime reserves room for.
fn rewrite_prompt_tokens(request: &[ChatMessage]) -> Option<u32> {
    let estimate: u64 = request
        .iter()
        .map(|message| {
            estimate_tokens(&serde_json::to_string(message).unwrap_or_default())
                + compact::MESSAGE_FORMATTING
        })
        .sum();
    u32::try_from(estimate).ok()
}

/// The error a local rewrite reports when its call ran past the limit.
const REWRITE_TIMED_OUT: &str = "the rewrite timed out";

impl Agent {
    /// The de-reference step: one small call that rewrites `text` into a standalone prompt and
    /// names the entities it mentions. Skipped when the conversation and the state hold nothing
    /// to resolve against. Any failure (no model, a budget that would ask, a stopped session, a
    /// timeout, an unreadable reply) leaves the message as it is; the turn goes on with the
    /// original. The call is bounded in tokens, seconds and history, whatever the settings say,
    /// and it is not pinned to the root's slot, so it does not evict the root's cached prompt.
    pub(super) async fn dereference(&self, text: &str) -> harness::Dereferenced {
        let settings = &self.shared.harness;
        let history = (settings.dereference_history_chars as usize).min(MAX_REWRITE_HISTORY_CHARS);
        let excerpt = harness::digest(&self.messages, history);
        if excerpt.is_empty() && self.state.is_empty() {
            return harness::Dereferenced::default();
        }
        let model = self.model.clone();
        if !self.budget_allows(&model.spec) {
            return harness::Dereferenced::default();
        }
        let request = harness::dereference_request(&self.state, &excerpt, text);
        let limit = std::time::Duration::from_secs(
            settings.dereference_timeout_s.clamp(1, MAX_REWRITE_SECONDS),
        );
        let budget = settings.dereference_max_tokens.clamp(1, MAX_REWRITE_TOKENS);
        let prompt_tokens = rewrite_prompt_tokens(&request);
        let holder = self.holder();
        let started = Instant::now();
        let call = self.rewrite_call(&model, &holder, prompt_tokens, &request, budget, limit);
        let mut stop = self.shared.controls.stop_signal();
        // A hosted call is bounded as a whole; a local one inside `call`, once it holds a slot.
        let whole = if model.local {
            std::time::Duration::from_secs(24 * 3600)
        } else {
            limit
        };
        let outcome = tokio::select! {
            result = tokio::time::timeout(whole, call) => Some(result),
            Ok(_) = stop.wait_for(|stopped| *stopped) => None,
        };
        let completion = match outcome {
            None => return harness::Dereferenced::default(),
            Some(Ok(Ok(completion))) => completion,
            Some(Ok(Err(error))) if error != REWRITE_TIMED_OUT => {
                tracing::debug!(%error, "the de-reference step failed; using the original message");
                return harness::Dereferenced::default();
            }
            Some(Ok(Err(_)) | Err(_)) => {
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "the message was not rewritten: the rewrite took longer than {} s",
                        limit.as_secs()
                    ),
                });
                return harness::Dereferenced::default();
            }
        };
        // The rewrite was a model call: it counts toward budgets like any other. (A call that
        // failed or timed out reported no usage, so it is not counted.)
        if let Some(usage) = &completion.usage {
            self.emit(SessionEvent::ModelCallCompleted {
                model: model.spec.clone(),
                usage: token_usage(usage),
                duration_ms: millis(started.elapsed()),
                queue_wait_ms: None,
                time_to_first_token_ms: None,
                tokens_per_sec: None,
                cost_usd: usage.cost(model.pricing.as_ref()),
                cost_currency: currency_of(usage),
            });
        }
        harness::parse_dereference(&completion.text, text).unwrap_or_default()
    }

    /// The rewrite's model call, holding the local slot only for as long as it streams.
    async fn rewrite_call(
        &self,
        model: &ResolvedModel,
        holder: &str,
        prompt_tokens: Option<u32>,
        request: &[ChatMessage],
        budget: u32,
        limit: std::time::Duration,
    ) -> Result<Completion, String> {
        let ticket = self.client_for(model, holder, prompt_tokens, false).await?;
        let mut ignore = |_: StreamDelta<'_>| {};
        let seam = crate::thinking::side_call(model.local);
        let streamed = ticket.client.stream_seam(
            ChatRequest {
                model: &model.model,
                messages: request,
                tools: &[],
                slot: None,
                max_tokens: Some(
                    ticket
                        .max_tokens()
                        .map_or(budget, |reserved| reserved.min(budget)),
                ),
                effort: None,
            },
            &seam,
            &mut ignore,
        );
        // A local model's clock starts when its slot is held: waiting for a slot or for the
        // model to load is no sign of a slow rewrite, and the turn needs both anyway.
        let result = if model.local {
            match tokio::time::timeout(limit, streamed).await {
                Ok(done) => done.map_err(|error| error.to_string()),
                Err(_) => Err(REWRITE_TIMED_OUT.to_string()),
            }
        } else {
            streamed.await.map_err(|error| error.to_string())
        };
        drop(ticket);
        result.map(|sent| sent.completion)
    }
}
