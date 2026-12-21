use super::*;

/// The next tier up from `tier`; `None` for the highest.
fn tier_above(tier: Tier) -> Option<Tier> {
    match tier {
        Tier::Basic => Some(Tier::Standard),
        Tier::Standard => Some(Tier::Strong),
        Tier::Strong => Some(Tier::Frontier),
        Tier::Frontier => None,
    }
}

/// A stronger route for a task whose model `failed` (a `<endpoint>:<model>` spec) failed it or
/// answered with low confidence, or `None` when there is none to try. `attempt` counts the
/// retries including this one, starting at 1; the caller stops at
/// `routing.escalation_attempts`, which this function does not check, and checks the budget.
///
/// The first rule matching the task whose `escalate` list has an entry for this attempt names
/// the model (when it is usable and has the capabilities the task needs); otherwise the task
/// is routed again from the tier above the failed model's, never to the failed model. The
/// highest tier has nowhere to go.
pub fn escalate(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    failed: &str,
    attempt: u32,
    local: Option<&dyn LocalModels>,
) -> Option<Routed> {
    let rest: Vec<CatalogModel> = catalog
        .iter()
        .filter(|c| c.model.spec != failed)
        .cloned()
        .collect();
    // A route is acceptable only when it is a table row (never what the router falls back to
    // when nothing fits; a real row that happens to be the session's model is fine), in the
    // task's location (the call's, else the user's matching rule's), at or above `floor`.
    let location = effective_location(routing, request);
    let acceptable = |routed: &Routed, floor: Tier| {
        !routed.fell_back
            && rest
                .iter()
                .find(|c| c.model.spec == routed.model.spec)
                .is_some_and(|c| {
                    c.tier >= floor && location.is_none_or(|wanted| c.location == wanted)
                })
    };
    let listed = routing
        .rules
        .iter()
        .find(|rule| {
            rule.when_tier.is_none_or(|tier| tier == request.tier)
                && rule
                    .when_tag
                    .as_ref()
                    .is_none_or(|tag| request.tags.contains(tag))
        })
        .and_then(|rule| {
            let index = usize::try_from(attempt.saturating_sub(1)).ok()?;
            rule.escalate.get(index)
        });
    if let Some(id) = listed {
        let named = TaskRequest {
            named: Some(id.as_str()),
            ..request
        };
        let routed = route_noted(&rest, routing, fallback, named, local);
        if acceptable(&routed, request.tier)
            && catalog
                .iter()
                .any(|c| &c.id == id && c.model.spec == routed.model.spec)
        {
            return Some(routed);
        }
    }
    let failed_tier = catalog
        .iter()
        .find(|c| c.model.spec == failed)
        .map_or(request.tier, |c| c.tier);
    let above = tier_above(failed_tier)?;
    let stronger = TaskRequest {
        named: None,
        tier: above,
        ..request
    };
    let routed = route_noted(&rest, routing, fallback, stronger, local);
    acceptable(&routed, above).then_some(routed)
}
