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
    let location = effective_location(catalog, routing, request);
    let acceptable = |routed: &Routed, floor: Tier, location: Option<Location>| {
        !routed.fell_back
            && rest
                .iter()
                .find(|c| c.model.spec == routed.model.spec)
                .is_some_and(|c| {
                    c.tier >= floor && location.is_none_or(|wanted| c.location == wanted)
                })
    };
    let listed = listed_escalation(routing, request, attempt);
    // A model the user listed to escalate to is held to the location the user wrote (the call's
    // or the rule's), not to one only read from the rule's `use` list.
    let written = request
        .location
        .or_else(|| matching_rule(routing, request).and_then(|rule| rule.location));
    if let Some(id) = listed {
        let named = TaskRequest {
            named: Some(id),
            ..request
        };
        let routed = route_users_choice(&rest, routing, fallback, named, Some(id), local);
        if acceptable(&routed, request.tier, written)
            && catalog
                .iter()
                .any(|c| c.id == id && c.model.spec == routed.model.spec)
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
        location,
        tier: above,
        ..request
    };
    let routed = route_noted(&rest, routing, fallback, stronger, local);
    acceptable(&routed, above, location).then_some(routed)
}

/// The model the user's `escalate` list names for this attempt (1 for the first retry).
pub(crate) fn listed_escalation<'a>(
    routing: &'a RoutingSettings,
    request: TaskRequest<'_>,
    attempt: u32,
) -> Option<&'a str> {
    let index = usize::try_from(attempt.saturating_sub(1)).ok()?;
    matching_rule(routing, request)?
        .escalate
        .get(index)
        .map(String::as_str)
}
