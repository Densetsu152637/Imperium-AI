//! How a turn reaches its model: clients, local slots, budgets and the call's accounting.

use super::*;

impl Agent {
    /// Tokens the next call's prompt is expected to take, for a local model's reservation: the
    /// last call's exact count plus the messages added since, or on the first call every
    /// message and the tool specs; estimates carry a 1.25 margin, each message 8 tokens of chat
    /// template and the whole prompt 64.
    pub(in crate::agent) fn prompt_estimate(&self, tools: &[(Category, String)]) -> u32 {
        let message = |message: &ChatMessage| {
            let text = serde_json::to_string(message).unwrap_or_default();
            8.0 + estimate_tokens(&text) as f64 * 1.25
        };
        let total = match self.last_call {
            Some((exact, covered)) if covered <= self.messages.len() => {
                exact as f64 + self.messages[covered..].iter().map(message).sum::<f64>()
            }
            _ => {
                let tools: u64 = tools.iter().map(|(_, text)| estimate_tokens(text)).sum();
                64.0 + self.messages.iter().map(message).sum::<f64>() + tools as f64 * 1.25
            }
        };
        total.ceil().min(f64::from(u32::MAX)) as u32
    }

    /// The client for one model call, with the slot held on a local model until the call ends.
    pub(in crate::agent) async fn client(
        &self,
        holder: &str,
        prompt_tokens: u32,
        uncapped: bool,
    ) -> Result<(Arc<dyn ChatClient>, Option<LocalLease>), String> {
        self.client_for(&self.model, holder, Some(prompt_tokens), uncapped)
            .await
    }

    /// A client for one call to `model`, with the slot held on a local model until the lease
    /// is dropped. `prompt_tokens` is the call's estimated prompt; `None` reserves the whole
    /// context (a summary or a measurement outside the turn loop).
    pub(in crate::agent) async fn client_for(
        &self,
        model: &ResolvedModel,
        holder: &str,
        prompt_tokens: Option<u32>,
        uncapped: bool,
    ) -> Result<(Arc<dyn ChatClient>, Option<LocalLease>), String> {
        let (endpoint, lease) = self
            .endpoint(model, holder, prompt_tokens, uncapped)
            .await?;
        let kind = &model.kind;
        let client = self
            .shared
            .clients
            .build(kind, &self.shared.http, endpoint)
            .ok_or_else(|| format!("no model client for endpoint kind {kind:?}"))?;
        Ok((client, lease))
    }

    /// Where to send one call to `model`, with the slot held on a local model. Waits for a slot
    /// when every one is busy, and loads the model first if it is not loaded.
    pub(in crate::agent) async fn endpoint(
        &self,
        model: &ResolvedModel,
        holder: &str,
        prompt_tokens: Option<u32>,
        uncapped: bool,
    ) -> Result<(Endpoint, Option<LocalLease>), String> {
        if !model.local {
            return Ok((model.endpoint.clone(), None));
        }
        let local = self
            .shared
            .local
            .as_deref()
            .ok_or("local models are not available: no llama.cpp runtime is configured")?;
        // A session a person ran now, or that waited out its deferral, ranks as the user's.
        let priority =
            if self.shared.background.is_some() && !self.shared.controls.run_now().released() {
                Priority::Background
            } else {
                Priority::Interactive
            };
        let acquire = local.acquire_with(
            &model.model,
            holder,
            LocalRequest {
                priority,
                prompt_tokens,
                uncapped,
            },
        );
        tokio::pin!(acquire);
        // Says why the call waits, each time the reason changes (or, for a slot, how many are
        // in use), so clients can show it.
        let mut told: (Option<imperium_api::LocalWait>, Option<u32>) = (None, None);
        let lease = loop {
            tokio::select! {
                lease = &mut acquire => break lease,
                () = tokio::time::sleep(WAIT_REASON_POLL) => {
                    let reason = local.wait_reason(holder);
                    let in_use = slot_wait_in_use(reason, local.slots_in_use(&model.model));
                    if (reason, in_use) != told {
                        if let Some(reason) = reason {
                            self.emit(SessionEvent::LocalModelWaiting {
                                agent_id: self.id.clone(),
                                model: model.model.clone(),
                                reason: wait_reason(reason),
                                slots_in_use: in_use,
                            });
                        }
                        told = (reason, in_use);
                    }
                }
            }
        }
        .map_err(|error| format!("could not load local model {}: {error}", model.model))?;
        let endpoint = Endpoint {
            base_url: lease.base_url.clone(),
            api_key: None,
        };
        Ok((endpoint, Some(lease)))
    }

    /// Why the next call to this agent's model must not happen.
    pub(in crate::agent) async fn budget_stop(&self) -> Option<String> {
        self.budget_stop_for(&self.model.spec).await
    }

    /// Why a call to the model `spec` must not happen: a used-up budget that blocks, or one
    /// that asks and the person declined. A budget that asks waits here for approval, once for
    /// the rest of the session's window; agents running in parallel raise one prompt, not one
    /// each (the check is repeated once the prompt lock is held).
    pub(in crate::agent) async fn budget_stop_for(&self, spec: &str) -> Option<String> {
        let gate = self.shared.budget_gate.as_ref()?;
        let mut turn = None;
        loop {
            match gate.check(spec) {
                crate::BudgetVerdict::Go => return None,
                crate::BudgetVerdict::Blocked(message) => return Some(message),
                crate::BudgetVerdict::Ask { message, key } => {
                    if turn.is_none() {
                        turn = Some(self.shared.budget_ask.lock().await);
                        continue;
                    }
                    if !self
                        .approve_with("budget", &message, None, false, true)
                        .await
                    {
                        return Some(format!("{message} The call was not approved."));
                    }
                    gate.confirm(&key);
                }
            }
        }
    }

    pub(in crate::agent) fn outcome(&self, text: String, ok: bool, usage: Usage) -> TurnOutcome {
        TurnOutcome {
            text,
            ok,
            paused: false,
            cost_usd: self.cost(&usage),
            usage,
        }
    }

    /// Books what the gateway charged for a model call that failed anyway (a charged conflict, a
    /// stream that failed after it began): a `ModelCallCompleted` with no tokens and the charged
    /// cost, which budgets and the usage record count like any other call. A charge of unknown
    /// amount is booked as a call of unknown cost, with a notice. Does nothing for a failure that
    /// carried no charge.
    pub(in crate::agent) fn book_failed_call(
        &self,
        error: &imperium_models::ModelError,
        spec: &str,
    ) {
        let charged = error.charged();
        if charged.is_none() && !error.cost_unknown() {
            return;
        }
        let usage = Usage {
            charged,
            ..Usage::default()
        };
        self.emit(SessionEvent::ModelCallCompleted {
            model: spec.to_string(),
            usage: token_usage(&usage),
            duration_ms: 0,
            queue_wait_ms: None,
            time_to_first_token_ms: None,
            tokens_per_sec: None,
            cost_usd: usage.cost(None),
            cost_currency: currency_of(&usage),
        });
        if charged.is_none() {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "a call to {spec} was charged by an amount that is not known yet; the usage \
                     reconciliation books it"
                ),
            });
        }
    }

    pub(in crate::agent) fn cost(&self, usage: &Usage) -> Option<f64> {
        usage.cost(self.model.pricing.as_ref())
    }

    pub(in crate::agent) fn call_telemetry(
        &self,
        usage: &Usage,
        started: Instant,
        first_token: Option<Instant>,
        queue_wait: Option<std::time::Duration>,
    ) -> SessionEvent {
        let duration = started.elapsed();
        let (tokens_per_sec, measured) = generation_speed(
            usage.completion_tokens,
            duration,
            first_token.map(|first| first.elapsed()),
        );
        // The local runtime keeps the measured speed per model, which routing and the model
        // listing report; only a real generation window goes into it.
        if let Some(generating) = measured
            && let Some(local) = self.local_models()
        {
            local.record_throughput(&self.model.model, usage.completion_tokens, generating);
        }
        SessionEvent::ModelCallCompleted {
            model: self.model.spec.clone(),
            usage: token_usage(usage),
            duration_ms: millis(duration),
            queue_wait_ms: queue_wait.map(millis),
            time_to_first_token_ms: first_token.map(|first| millis(first - started)),
            tokens_per_sec,
            cost_usd: self.cost(usage),
            cost_currency: currency_of(usage),
        }
    }
}
