//! One turn of a harness: the host built from the agent, the entry run on it, and what it spent.

use super::*;

/// The card of an alias that resolved to a model of its own: the run's card with that model's
/// prices (micro-units of money per million tokens) and window.
fn alias_card(model: &crate::ResolvedModel, run: Card) -> Card {
    let micros = |usd: f64| (usd * 1_000_000.0).round().max(0.0) as u64;
    Card {
        max_output: None,
        window: model.context_window,
        prices: model.pricing.as_ref().map(|p| ::ratio::frame::Prices {
            input: micros(p.input_usd_per_mtok),
            output: micros(p.output_usd_per_mtok),
        }),
        local: model.local,
        ..run
    }
}

/// The turn's usage, as the stream charged it.
#[derive(Default)]
struct Spent {
    total: Mutex<RatioUsage>,
    /// How many model calls were charged.
    calls: std::sync::atomic::AtomicU64,
}

impl UsageSink for Spent {
    fn charge(&self, _spec: &str, usage: &RatioUsage) {
        let mut total = self.total.lock().unwrap_or_else(PoisonError::into_inner);
        total.input_tokens += usage.input_tokens;
        total.output_tokens += usage.output_tokens;
        total.cost += usage.cost;
    }

    fn charge_model_call(
        &self,
        spec: &str,
        _model_id: &str,
        usage: &RatioUsage,
        _duration: std::time::Duration,
    ) {
        self.charge(spec, usage);
        // The call's `ModelCallCompleted` is the runtime's, told as the call ends.
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Runs one turn of `harness` for the message `text` (or, for a subagent with a task, its
/// `@task` entry).
pub(crate) async fn run(
    harness: &Harness,
    side: AgentSide,
    text: &str,
    index: i64,
) -> (HarnessTurn, Usage) {
    let spent = Arc::new(Spent {
        total: Mutex::default(),
        calls: std::sync::atomic::AtomicU64::new(0),
    });
    // A subagent started from a harness frame runs on what that frame has left.
    let carved = side
        .carve
        .as_ref()
        .map(|turn| turn.carve.begin(turn.frame.as_ref()))
        .transpose();
    let scope = carved.and_then(|carved| match scope::scope(harness, &side) {
        Ok(mut scope) => {
            if let Some(carved) = &carved {
                scope.budget = scope.budget.meet(&carved.caps);
            }
            Ok((scope, carved))
        }
        Err(message) => {
            // Nothing ran: the hold is given back uncharged.
            if let Some(carved) = carved {
                carved.complete(Amounts::default());
            }
            Err(message)
        }
    });
    let (scope, carved) = match scope {
        Ok(scope) => scope,
        Err(message) => {
            let turn = HarnessTurn {
                reply: Err(("Denied".to_owned(), message)),
                notices: Vec::new(),
                record: RunRecord::default(),
                tape: None,
                labels: ::ratio::Labels::NONE,
            };
            return (turn, Usage::default());
        }
    };
    let mut config = HostConfig::new(side.runtime.clone(), scope);
    // What the card says the backend enforces and returns is what the client does (an `ncm:`
    // row, which has no schema route, enforces none).
    let support = side.model_runtime.seam_support(&side.model);
    let ncm = side.spec.starts_with("ncm:");
    let card = Card {
        local: side.local,
        structured: match support.schema {
            Some(_) if ncm => Structured::None,
            Some(imperium_models::Enforced::Native) => Structured::JsonSchema,
            Some(imperium_models::Enforced::Grammar) => Structured::Grammar,
            None => Structured::None,
        },
        logprobs: support.logprobs,
        ..harness.card
    };
    let entry = |name: &str, model: &crate::ResolvedModel, card: Card| {
        ModelEntry::new(name, model.clone(), Arc::clone(&side.model_runtime), card).calling_as(
            &side.agent,
            &side.holder,
            side.priority,
            Arc::clone(&side.emit),
        )
    };
    let mut models = vec![entry(ROOT_MODEL, &side.model, card)];
    let mut aliases = BTreeMap::new();
    aliases.insert("default".to_owned(), ROOT_MODEL.to_owned());
    for (name, other) in &harness.aliases {
        match other {
            None => {
                aliases.insert(name.clone(), ROOT_MODEL.to_owned());
            }
            Some(id) => {
                if !models.iter().any(|m| m.name == *id) {
                    models.push(match side.alias_models.get(id) {
                        // A model of the session's table: its own endpoint, prices and window.
                        Some(model) => entry(id, model, alias_card(model, card)),
                        // Pinned to the run's own endpoint (a headless run's alias), with
                        // another model id. Its card is its own: the run's prices and window
                        // are the run's model's, which this one is not.
                        None => {
                            let pinned = crate::ResolvedModel {
                                model: id.clone(),
                                ..side.model.clone()
                            };
                            entry(
                                id,
                                &pinned,
                                Card {
                                    max_output: None,
                                    window: None,
                                    prices: None,
                                    ..card
                                },
                            )
                        }
                    });
                }
                aliases.insert(name.clone(), id.clone());
            }
        }
    }
    config.models = models;
    config.aliases = aliases;
    config.gate = side.gate.clone();
    config.usage = Some(spent.clone() as Arc<dyn UsageSink>);
    config.headless = harness.headless;
    config.harness_settings = harness.settings.clone();
    config.changes = side.changes.clone();
    config.system_default = side.system.clone();
    config.history = side.history.clone();
    // Only the packages Imperium ships and the user's own may replace the system prompt.
    config.entry_package = harness.program.name.clone();
    config.entry_may_replace = matches!(harness.source.as_str(), "std" | "user (shipped)" | "user");
    config.text = side.text.clone();
    config.observer = side.observer.clone();
    config.dispatcher = side.dispatcher.clone();
    config.redact_key = Some(harness.keys.redact());
    config.tool_specs = side.tools.clone();
    config.info = side.info.clone();
    config.plan = side.plan.clone();
    let host = RatioHost::new(config);
    let input = match side.task.clone() {
        Some(task) => EntryInput::Task(task),
        None => EntryInput::Turn(TurnInput {
            message: text.to_owned(),
            index,
            resumed: false,
        }),
    };
    let mut opened = Vec::new();
    let store = {
        let mut slot = harness.store.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            match AgentStore::open(&harness.keys, Arc::clone(&harness.journal), &side.agent) {
                Ok((store, notice)) => {
                    opened.extend(notice);
                    *slot = Some(store);
                }
                Err(message) => opened.push(format!("the harness has no store: {message}")),
            }
        }
        slot.as_ref().map(AgentStore::store)
    };
    let tape = harness.tape.as_ref().map(|tape| match tape {
        HarnessTape::Record => TapeMode::Record {
            key: harness.keys.tape(),
        },
        HarnessTape::Replay(text) => TapeMode::Replay {
            tape: text.clone(),
            key: harness.keys.tape(),
        },
    });
    // Dropped with the turn (its task aborted, its session gone): the evaluation is cancelled,
    // as an explicit cancellation of the token would.
    let mut cancel_on_drop = cancel::CancelOnDrop(Some(side.cancel.clone()));
    let outcome = crate::ratio::run_entry(
        &host,
        &harness.program,
        &input,
        harness.limits,
        side.cancel.clone(),
        TurnExtras { store, tape },
    )
    .await;
    cancel_on_drop.disarm();
    let mut turn = match outcome {
        Ok(outcome) => HarnessTurn {
            labels: match &outcome.reply {
                Ok(reply) => reply.labels | host.main_labels(),
                Err(_) => host.main_labels(),
            },
            reply: outcome.reply,
            notices: outcome.notices,
            record: host.run_record(),
            tape: outcome.tape,
        },
        Err(message) => HarnessTurn {
            labels: host.main_labels(),
            reply: Err(("Invalid".to_owned(), message)),
            notices: host.take_notices(),
            record: host.run_record(),
            tape: None,
        },
    };
    // After every turn, completed or not: the store's records as one batch.
    if let Some(store) = harness
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        && let Err(message) = store.commit()
    {
        turn.notices
            .push(format!("the harness's state was not journalled: {message}"));
    }
    opened.append(&mut turn.notices);
    turn.notices = opened;
    if let Some(watch) = &harness.watch {
        watch.turn(&turn);
    }
    let calls = spent.calls.load(std::sync::atomic::Ordering::Relaxed);
    let spent = *spent.total.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(carved) = carved {
        carved.complete(Amounts {
            tokens: spent.input_tokens.saturating_add(spent.output_tokens),
            cost: spent.cost,
            model_calls: calls,
            ..Amounts::default()
        });
    }
    let usage = Usage {
        prompt_tokens: spent.input_tokens,
        completion_tokens: spent.output_tokens,
        cached_tokens: 0,
        charged: None,
        cost_unknown: false,
    };
    (turn, usage)
}
