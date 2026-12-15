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
        let call = self.rewrite_call(&model, &holder, prompt_tokens, &request, budget);
        let mut stop = self.shared.controls.stop_signal();
        let outcome = tokio::select! {
            result = tokio::time::timeout(limit, call) => Some(result),
            Ok(_) = stop.wait_for(|stopped| *stopped) => None,
        };
        let completion = match outcome {
            None => return harness::Dereferenced::default(),
            Some(Ok(Ok(completion))) => completion,
            Some(Ok(Err(error))) => {
                tracing::debug!(%error, "the de-reference step failed; using the original message");
                return harness::Dereferenced::default();
            }
            Some(Err(_)) => {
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
    ) -> Result<Completion, String> {
        let (client, lease) = self.client_for(model, holder, prompt_tokens, false).await?;
        let mut ignore = |_: &str| {};
        let result = client
            .stream(
                ChatRequest {
                    model: &model.model,
                    messages: request,
                    tools: &[],
                    slot: None,
                    max_tokens: Some(
                        lease
                            .as_ref()
                            .and_then(|lease| lease.max_tokens)
                            .map_or(budget, |reserved| reserved.min(budget)),
                    ),
                    // A rewrite needs no deliberation: no reasoning control is sent.
                    effort: None,
                },
                &mut ignore,
            )
            .await
            .map_err(|error| error.to_string());
        drop(lease);
        result
    }
}
