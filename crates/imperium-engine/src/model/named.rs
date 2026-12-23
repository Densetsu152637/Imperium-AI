//! The rule for a model somebody named for a subagent (the call, or its agent file): it is used
//! as named, or the delegating agent is told why not. It is never replaced, so work meant for a
//! local model never reaches a hosted one unasked.

use super::router::Router;
use super::*;

/// Why a named model was not used, and what could be named instead.
#[derive(Debug, thiserror::Error)]
#[error(
    "the model {named} cannot be used: {reason}. No subagent was started. Available models: \
     {available}. Name one of them in `model`, or leave the model out to let routing choose"
)]
pub(crate) struct NamedUnavailable {
    named: String,
    reason: String,
    available: String,
}

/// Where a named model is looked up: the table, the rules and the local runtime.
#[derive(Clone, Copy)]
pub(crate) struct NamedRule<'a> {
    pub catalog: &'a [CatalogModel],
    pub routing: &'a RoutingSettings,
    /// The delegating agent's own model: naming it is allowed though no row has it.
    pub session: &'a ResolvedModel,
    pub local: Option<&'a dyn LocalModels>,
    /// The model named is the user's own choice (an agent file's), so a local session may use
    /// it though it is hosted.
    pub users_choice: Option<&'a str>,
}

impl NamedRule<'_> {
    /// [`route_noted`] for a request that names a model: that model, or why not.
    pub(crate) fn route(&self, request: TaskRequest<'_>) -> Result<Routed, NamedUnavailable> {
        let routed = self.router(request).route();
        let Some(named) = request.named else {
            return Ok(routed);
        };
        let rows = || {
            self.catalog
                .iter()
                .filter(move |c| c.id == named || c.model.spec == named)
        };
        let chosen = !routed.fell_back && rows().any(|c| c.model.spec == routed.model.spec);
        let id = rows()
            .find(|c| c.model.local)
            .map(|c| c.model.model.as_str())
            .or_else(|| {
                named
                    .strip_prefix(LLAMACPP_ENDPOINT)
                    .and_then(|rest| rest.strip_prefix(':'))
            });
        // A model the runtime cannot serve can still read as fitting in memory.
        let broken = id.and_then(|id| self.broken(id));
        match broken {
            None if chosen => Ok(routed),
            None if rows().next().is_none() && named == self.session.spec => Ok(Routed {
                model: self.session.clone(),
                notes: Vec::new(),
                fell_back: false,
            }),
            broken => {
                let reason = broken.unwrap_or_else(|| self.why_not(rows().next(), request));
                Err(self.refusal(named, reason, request))
            }
        }
    }

    /// The error for `named`, listing what could take `request` instead.
    pub(crate) fn refusal(
        &self,
        named: &str,
        reason: String,
        request: TaskRequest<'_>,
    ) -> NamedUnavailable {
        let open = TaskRequest {
            named: None,
            deadline_s: None,
            ..request
        };
        let router = self.router(open);
        // Hosted models are listed apart: naming one takes the work off this machine.
        let mut local = Vec::new();
        let mut hosted = Vec::new();
        for row in self
            .catalog
            .iter()
            .filter(|c| c.model.spec != named && c.id != named && router.usable(c))
        {
            let entry = format!("{} ({})", row.id, row.model.spec);
            if row.location == Location::Cloud {
                hosted.push(entry);
            } else if !row.model.local || self.broken(&row.model.model).is_none() {
                local.push(entry);
            }
        }
        let mut available = Vec::new();
        if !local.is_empty() {
            available.push(format!("local: {}", local.join(", ")));
        }
        if is_in(self.catalog, self.session, Location::Local) {
            available.push(
                "no hosted model: this session is local, so a hosted model runs only when your user \
                 names it in a routing rule or an agent file, or switches the session to it"
                    .into(),
            );
        } else if !hosted.is_empty() {
            available.push(format!(
                "hosted, so the task would leave this machine: {}",
                hosted.join(", ")
            ));
        }
        NamedUnavailable {
            named: named.into(),
            reason,
            available: if available.is_empty() {
                "none".into()
            } else {
                available.join("; ")
            },
        }
    }

    /// The refusal for a task confined to `wanted` that `routed` would have taken out of it,
    /// if it would.
    pub(crate) fn left_location(
        &self,
        routed: &Routed,
        wanted: Option<Location>,
        request: TaskRequest<'_>,
    ) -> Option<NamedUnavailable> {
        let wanted = wanted.filter(|w| !is_in(self.catalog, &routed.model, *w))?;
        let mut reason = format!(
            "the task is confined to {} models, none of which can take it",
            wanted.as_str()
        );
        for note in &routed.notes {
            reason.push_str("; ");
            reason.push_str(note);
        }
        Some(self.refusal(&routed.model.spec, reason, request))
    }

    fn router<'b>(&'b self, request: TaskRequest<'b>) -> Router<'b> {
        let mut router = Router::new(
            self.catalog,
            self.routing,
            self.session,
            request,
            request.tier,
            self.local,
        );
        router.users_choice = self.users_choice;
        router
    }

    /// Why the local model `id` cannot run at all.
    fn broken(&self, id: &str) -> Option<String> {
        let Some(local) = self.local else {
            return Some("local models are not set up".into());
        };
        if !local.has_model(id) {
            return Some("it was not found in the model folders".into());
        }
        local.problem(id).map(|problem| format!("it {problem}"))
    }

    fn why_not(&self, row: Option<&CatalogModel>, request: TaskRequest<'_>) -> String {
        let Some(row) = row else {
            return "it is not in the model table (switched off, not installed, or its endpoint \
                    cannot be used)"
                .into();
        };
        let router = self.router(request);
        if !router.permitted(row) {
            return "it is hosted and this session is local: only your user can choose a hosted \
                    model"
                .into();
        }
        router.skip(row).unwrap_or_else(|| {
            "the local runtime cannot run it now (it is stopped, or there is no room without \
             unloading a model in use)"
                .into()
        })
    }
}
