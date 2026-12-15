//! Helpers shared by the turn loop: wait reasons, usage and cost sums, call speed.

use super::*;

/// The slots in use a wait for a slot reports: only that wait has a count.
pub(in crate::agent) fn slot_wait_in_use(
    reason: Option<imperium_api::LocalWait>,
    in_use: Option<u32>,
) -> Option<u32> {
    in_use.filter(|_| reason == Some(imperium_api::LocalWait::Slot))
}

/// A local runtime's wait reason as the protocol says it.
pub(in crate::agent) fn wait_reason(
    reason: imperium_api::LocalWait,
) -> imperium_protocol::session::LocalWaitReason {
    use imperium_api::LocalWait as Wait;
    use imperium_protocol::session::LocalWaitReason as Reason;
    match reason {
        Wait::Loading => Reason::Loading,
        Wait::GrowingPool => Reason::GrowingPool,
        Wait::KvRoom => Reason::KvRoom,
        Wait::Slot => Reason::Slot,
        Wait::OtherModel => Reason::OtherModel,
        Wait::MakingRoom => Reason::MakingRoom,
        Wait::SavingContext => Reason::SavingContext,
        Wait::RestoringContext => Reason::RestoringContext,
    }
}

/// The window to plan with: a hosted model's table value; a local model's planned value; the
/// default when neither is known.
pub(crate) fn effective_window(table: Option<u64>, local: bool, reported: Option<u64>) -> u64 {
    match table {
        Some(window) if !local => window,
        _ => reported.or(table).unwrap_or(DEFAULT_WINDOW_TOKENS),
    }
}

/// How a model request ended.
pub(in crate::agent) enum Streamed<T> {
    Done(T),
    /// The user steered the root: a pausable subagent stops its turn.
    Paused,
    /// The user stopped the session: the request is sent again on resume.
    Stopped,
}

/// [`signalled`] for an agent that may have no pause signal (then never).
pub(in crate::agent) async fn maybe_signalled(signal: Option<&mut watch::Receiver<u64>>) {
    match signal {
        Some(signal) => signalled(signal).await,
        None => std::future::pending().await,
    }
}

/// Resolves when `signal` changes (the user steered the root agent); never when its sender
/// is gone.
pub(in crate::agent) async fn signalled(signal: &mut watch::Receiver<u64>) {
    if signal.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

pub(in crate::agent) fn add_usage(a: &Usage, b: &Usage) -> Usage {
    let mut sum = *a;
    sum.add(b);
    sum
}

pub(in crate::agent) fn add_cost(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    }
}

/// What a turn has cost so far: each call's gateway charge and each locally priced call's cost,
/// added separately, so a turn that spans both (a model switched mid-turn) shows their sum
/// instead of whichever [`Usage::cost`] would pick for the pooled tokens.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(in crate::agent) struct TurnCost(Option<f64>);

impl TurnCost {
    /// Adds one call's cost (its gateway charge, else its price), when it has one.
    pub(in crate::agent) fn add_call(
        &mut self,
        usage: &Usage,
        pricing: Option<&imperium_api::Pricing>,
    ) {
        self.0 = add_cost(self.0, usage.cost(pricing));
    }

    /// Adds a gateway charge that came with a failure.
    pub(in crate::agent) fn add_charged(&mut self, charged: Option<imperium_api::Charged>) {
        self.0 = add_cost(self.0, charged.map(|charged| charged.amount()));
    }

    /// The turn's cost: what was added, else `pooled`'s (a turn that added nothing).
    pub(in crate::agent) fn total(self, pooled: Option<f64>) -> Option<f64> {
        self.0.or(pooled)
    }
}

/// The currency a gateway-charged cost is in (`AUD` or `USD`); `None` for a priced cost.
pub(in crate::agent) fn currency_of(usage: &Usage) -> Option<String> {
    usage
        .charged
        .map(|charged| charged.currency.code().to_string())
}

pub(in crate::agent) fn token_usage(usage: &Usage) -> TokenUsage {
    TokenUsage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        cached_tokens: usage.cached_tokens,
    }
}

/// A call's generation speed in tokens/s for its event, and the generation window to record as
/// the model's measured speed. The window runs from the first generated token (reasoning or
/// text) to the end. When it is under 100 ms, or nothing streamed (a tool call alone), the
/// event's speed falls back to the whole call's duration, prompt reading included; that is
/// shown but not recorded, since a short reply after a long prompt would understate the model.
pub(in crate::agent) fn generation_speed(
    completion_tokens: u64,
    duration: std::time::Duration,
    after_first: Option<std::time::Duration>,
) -> (Option<f64>, Option<std::time::Duration>) {
    let measured = after_first.filter(|window| window.as_millis() >= 100);
    let generating = measured.unwrap_or(duration);
    let tokens_per_sec = (completion_tokens > 0 && !generating.is_zero())
        .then(|| completion_tokens as f64 / generating.as_secs_f64());
    (
        tokens_per_sec,
        measured.filter(|_| tokens_per_sec.is_some()),
    )
}

/// The event that ends a run of thinking that began at `since`.
pub(super) fn thinking_finished(since: Instant) -> SessionEvent {
    SessionEvent::ThinkingFinished {
        duration_ms: millis(since.elapsed()),
    }
}

pub(in crate::agent) fn millis(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod cost_tests {
    use super::*;
    use imperium_api::{BillingCurrency, Charged, Pricing};

    /// A turn that spans a gateway-charged call and a locally priced one shows both costs
    /// added, not whichever `Usage::cost` would pick for the pooled tokens.
    #[test]
    fn a_mixed_turn_sums_the_charge_and_the_price() {
        let priced = Pricing {
            input_usd_per_mtok: 1.0,
            output_usd_per_mtok: 2.0,
            cached_input_usd_per_mtok: None,
        };
        let local_call = Usage {
            prompt_tokens: 1_000_000,
            completion_tokens: 500_000,
            ..Usage::default()
        };
        let gateway_call = Usage {
            prompt_tokens: 10,
            completion_tokens: 10,
            charged: Some(Charged {
                micro: 1_500,
                currency: BillingCurrency::Usd,
            }),
            ..Usage::default()
        };
        let mut cost = TurnCost::default();
        assert_eq!(cost.total(None), None);
        cost.add_call(&local_call, Some(&priced));
        cost.add_call(&gateway_call, None);
        cost.add_charged(Some(Charged {
            micro: 500,
            currency: BillingCurrency::Usd,
        }));
        // 1.0 + 1.0 for the priced call, 0.0015 and 0.0005 for the gateway's.
        assert!((cost.total(None).unwrap() - 2.002).abs() < 1e-9);
        // The pooled figure would have taken the charge alone.
        let mut pooled = local_call;
        pooled.add(&gateway_call);
        assert!((pooled.cost(Some(&priced)).unwrap() - 0.0015).abs() < 1e-9);
        // A turn that added nothing falls back to the pooled figure.
        assert_eq!(TurnCost::default().total(Some(3.0)), Some(3.0));
    }
}
