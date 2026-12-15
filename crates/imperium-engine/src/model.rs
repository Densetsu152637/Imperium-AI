use imperium_api::Pricing;
use imperium_api::{Availability, LocalModels};
use imperium_config::{
    Capability, LLAMACPP_ENDPOINT, Location, Preference, RoutingRule, RoutingSettings, SecretError,
    SecretName, Settings, Tier,
};
use imperium_models::Endpoint;

/// A model chosen for a session: where to call it, its id, and its prices.
#[derive(Debug, Clone)]
pub struct ResolvedModel {
    /// The `<endpoint>:<model>` spec it was resolved from.
    pub spec: String,
    pub endpoint: Endpoint,
    pub model: String,
    pub pricing: Option<Pricing>,
    /// Served by the supervised llama.cpp runtime: `model` is the local model id, and the
    /// endpoint is filled in when the agent takes a slot on it.
    pub local: bool,
    /// Tokens the model reads per request, from the model table's `context_window`. A local
    /// model's server reports its own, which takes precedence.
    pub context_window: Option<u64>,
    /// The endpoint's `kind`, naming the client that calls it (see
    /// [`ChatClients`](imperium_models::ChatClients)).
    pub kind: String,
    /// Whether the model can reason, so calls carry the session's effort: the model table row's
    /// `reasoning` setting or tags, else (hosted models) whether its name is a known reasoning
    /// model. `None` for a local model nothing configured: its runtime decides from the chat
    /// template (see [`ResolvedModel::reasons`]).
    pub reasoning: Option<bool>,
}

impl ResolvedModel {
    /// Whether the model can reason: [`ResolvedModel::reasoning`], else the local runtime's
    /// answer from the model's chat template, else its name.
    pub fn reasons(&self, local: Option<&dyn LocalModels>) -> bool {
        self.reasoning
            .or_else(|| {
                self.local
                    .then_some(local)
                    .flatten()
                    .and_then(|local| local.reasons(&self.model))
            })
            .unwrap_or_else(|| imperium_api::reasoning_by_name(&self.model))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("no model given and models.default is not set")]
    NoDefault,
    #[error("model {0:?} must be written as <endpoint>:<model>")]
    BadSpec(String),
    #[error(
        "{0} is turned off (\"Use this model\" in Settings → Models); turn it on or pick another model"
    )]
    Disabled(String),
    #[error("endpoint {0:?} is not configured under [endpoints]")]
    UnknownEndpoint(String),
    #[error("secret {0:?} for endpoint {1:?} is not in the keychain; run: imperium secret set {0}")]
    MissingSecret(String, String),
    /// The `imperium` endpoint has no key yet: its key comes from signing in to Imperium Cloud,
    /// never from `imperium secret set`.
    #[error("not signed in to Imperium Cloud, so imperium: models cannot be called; sign in first")]
    NotSignedIn,
    /// The endpoint may not hold the key it names, or its `base_url` is not the host that key
    /// belongs to (see `imperium_config::endpoint_key_secret`); nothing is sent.
    #[error("{0}")]
    EndpointRefused(String),
    #[error(transparent)]
    Secret(#[from] SecretError),
}

/// A model that runs on this machine (a `llamacpp`, `vllm` or `ncm` spec), which needs no
/// endpoint entry or key. The runtime reads an unset reasoning from the model's chat template.
pub(crate) fn local_model(
    spec: &str,
    context_window: Option<u64>,
    reasoning: Option<bool>,
) -> ResolvedModel {
    let (endpoint_id, model) = spec.split_once(':').unwrap_or((spec, ""));
    ResolvedModel {
        spec: spec.to_string(),
        endpoint: Endpoint {
            base_url: String::new(),
            api_key: None,
        },
        model: model.to_string(),
        pricing: None,
        local: true,
        context_window,
        reasoning,
        // llama.cpp offers its tokenizer; vLLM is reached as any OpenAI-compatible server.
        kind: if endpoint_id == LLAMACPP_ENDPOINT {
            "llamacpp"
        } else {
            imperium_models::DEFAULT_KIND
        }
        .into(),
    }
}

/// Resolves a `<endpoint>:<model>` spec (or `models.default`) against the configured
/// endpoints, loading the endpoint's API key with `load_secret`.
pub fn resolve_model(
    settings: &Settings,
    requested: Option<&str>,
    load_secret: impl Fn(&SecretName) -> Result<Option<String>, SecretError>,
) -> Result<ResolvedModel, ModelError> {
    let spec = requested
        .or(settings.models.default.as_deref())
        .ok_or(ModelError::NoDefault)?;
    let (endpoint_id, model) = spec
        .split_once(':')
        .filter(|(endpoint, model)| !endpoint.is_empty() && !model.is_empty())
        .ok_or_else(|| ModelError::BadSpec(spec.to_string()))?;
    let row = settings
        .models
        .catalog
        .iter()
        .find(|entry| entry.spec == spec);
    let context_window = row.and_then(|entry| entry.context_window).map(u64::from);
    let reasoning = row.and_then(imperium_config::CatalogEntry::reasoning_setting);
    if imperium_config::is_local_endpoint(endpoint_id) {
        return Ok(local_model(spec, context_window, reasoning));
    }
    let endpoint = settings
        .endpoints
        .get(endpoint_id)
        .ok_or_else(|| ModelError::UnknownEndpoint(endpoint_id.to_string()))?;
    // The one check every consumer of `[endpoints]` makes before it loads a key: an endpoint
    // never holds another's key, and the Imperium Cloud key only goes to the Imperium host.
    let key_secret = imperium_config::endpoint_key_secret(endpoint_id, endpoint)
        .map_err(ModelError::EndpointRefused)?;
    let imperium = imperium_config::is_imperium_kind(endpoint);
    let api_key = match &key_secret {
        Some(name) => Some(load_secret(name)?.ok_or_else(|| {
            if imperium {
                ModelError::NotSignedIn
            } else {
                ModelError::MissingSecret(name.to_string(), endpoint_id.to_string())
            }
        })?),
        None => None,
    };
    let base_url = if imperium && endpoint.base_url.trim().is_empty() {
        imperium_api::cloud_host::default_base_url()
    } else {
        endpoint.base_url.clone()
    };
    Ok(ResolvedModel {
        spec: spec.to_string(),
        endpoint: Endpoint { base_url, api_key },
        model: model.to_string(),
        // The gateway's charge is the cost: a local price for an `imperium` row is ignored.
        pricing: if imperium {
            None
        } else {
            endpoint.pricing.get(model).copied()
        },
        local: false,
        context_window,
        kind: endpoint.kind.clone(),
        reasoning: Some(reasoning.unwrap_or_else(|| imperium_api::reasoning_by_name(model))),
    })
}

/// A row of the model table, resolved and ready to call.
#[derive(Debug, Clone)]
pub struct CatalogModel {
    pub id: String,
    pub model: ResolvedModel,
    pub tier: Tier,
    pub location: Location,
    pub tags: Vec<String>,
    /// Only a rule or a name sends work to the row, never the ranking by tier: a row pinned to
    /// the CPU lane (`placement = "cpu"`, slow and for work that can wait), and a local model
    /// outside the model table, which `list_models` offers by name.
    pub named_only: bool,
    /// The row is pinned to the CPU lane (`placement = "cpu"`): the one the built-in rules for
    /// `critique`, `review` and `verify` tasks prefer.
    pub cpu_lane: bool,
}

/// Whether a catalog row is Emperor, Imperium's house root model: tagged `emperor`, or with the
/// table id `emperor` (no looser match: another model's name may contain the word).
fn is_emperor(row: &CatalogModel) -> bool {
    row.tags.iter().any(|tag| tag == "emperor") || row.id.eq_ignore_ascii_case("emperor")
}

/// What a delegating agent asked for.
#[derive(Debug, Clone, Copy, Default)]
pub struct TaskRequest<'a> {
    /// A model table id or `<endpoint>:<model>` spec.
    pub named: Option<&'a str>,
    pub tier: Tier,
    pub location: Option<Location>,
    pub tags: &'a [String],
    /// The delegating session: local models other sessions are using are not available to it.
    pub session: Option<&'a str>,
    /// The subagent will call tools, so a model that cannot (`no-tools` on its row) is skipped.
    /// False for a `single_call` subagent, which gets none.
    pub needs_tools: bool,
    /// The longest, in seconds, the delegator can wait for the report: a local row whose load,
    /// queue wait and expected run (`routing.deadline_tokens` at its measured speed) exceed it
    /// is skipped. A model named in the call is never skipped for it (an agent file's model is
    /// not named here: the caller warns about it instead).
    pub deadline_s: Option<u32>,
}

/// A routing choice and what routing said about it on the way.
#[derive(Debug, Clone)]
pub struct Routed {
    pub model: ResolvedModel,
    /// Sentences for the user: the rule that sent the task to the CPU lane, and the models that
    /// were skipped, with the reason (a missing capability, a backed-up queue). Empty when
    /// routing had nothing out of the ordinary to say.
    pub notes: Vec<String>,
    /// Nothing fit, so `model` is the session's model that routing falls back to. False when
    /// `model` is a table row or a named model, even one that is also the session's model.
    pub fell_back: bool,
}

/// Picks a subagent's model, as [`route_noted`] does, and drops the notes.
pub fn route(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    local: Option<&dyn LocalModels>,
) -> ResolvedModel {
    route_noted(catalog, routing, fallback, request, local).model
}

/// Picks a subagent's model. Local models are considered only when `local` reports they can run
/// (loaded with a free slot, fitting in free memory, or fitting once idle models are swapped
/// out); a loaded model is preferred to loading one, and loading to swapping, and nothing in use
/// is evicted, so when memory is short the choice falls to hosted models.
///
/// Models are skipped, with a reason in the notes, when they lack a capability the task needs
/// (`vision`, `tools`, `long_context`: from the task's tags, the delegating call, or the
/// matching rule's `require`), or when a local model's expected queue wait is over
/// `routing.max_queue_wait_s` (rows reached only by a rule or a name are never skipped for
/// that).
///
/// 1. a model the agent named, if it is in the table;
/// 2. the first `[[routing.rules]]` entry matching the task's tier and tags decides: its `use`
///    list is tried in order (an explicit choice, so tier is not checked; location is), then
///    its location restriction applies to the rest. When no rule matched and
///    `routing.builtin_rules` is on, the first matching built-in task-class rule applies, but
///    its location and tier are preferences: with no suitable model there, its tier is tried in
///    every allowed location, then the task's own tier. Failing that, the built-in rules for
///    `critique`, `review`, `verify` and `proof-check` tasks prefer a CPU-lane row that can take
///    the task now (`routing.builtin_cpu_lane`), else the ranking decides;
/// 3. otherwise the suitable models (at or above the tier, in the requested location) are
///    ranked by `routing.prefer`, then by price, with unpriced models counted as free; rows
///    pinned to the CPU lane are left out, since only work that can wait belongs there and a
///    rule or a name sends it;
/// 4. otherwise `fallback`, the session's model.
pub fn route_noted(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    local: Option<&dyn LocalModels>,
) -> Routed {
    route_noted_floor(catalog, routing, fallback, request, request.tier, local)
}

/// [`route_noted`] with the lowest tier a model may have given apart from the request's `tier`,
/// which still decides which rules match: for checking a model that was asked for by name
/// against a task whose call set no tier (the floor is then the lowest tier, though rules
/// written for the default tier still match).
pub(crate) fn route_noted_floor(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    floor_tier: Tier,
    local: Option<&dyn LocalModels>,
) -> Routed {
    Router::new(catalog, routing, fallback, request, floor_tier, local).route()
}

/// Whether a `[[routing.rules]]`-style rule applies to the request's tier and tags.
fn rule_matches(rule: &RoutingRule, request: &TaskRequest<'_>) -> bool {
    rule.when_tier.is_none_or(|tier| tier == request.tier)
        && rule
            .when_tag
            .as_ref()
            .is_none_or(|tag| request.tags.contains(tag))
}

/// The rules that may apply to one task: the user's first match, else the built-in task-class
/// rules, else (when neither matched) the built-in CPU-lane rules.
struct Rules<'a> {
    user: Option<&'a RoutingRule>,
    builtin: Option<RoutingRule>,
    lane: Option<RoutingRule>,
}

impl<'a> Rules<'a> {
    /// User rules first; the built-in task-class rules apply only when none of them matched,
    /// and the built-in CPU-lane rules only when neither did.
    fn select(routing: &'a RoutingSettings, request: &TaskRequest<'_>) -> Self {
        let user = routing
            .rules
            .iter()
            .find(|rule| rule_matches(rule, request));
        let builtin = if user.is_none() && routing.builtin_rules {
            RoutingSettings::builtin_rules()
                .into_iter()
                .find(|rule| rule_matches(rule, request))
        } else {
            None
        };
        let lane = if user.is_none()
            && builtin.is_none()
            && routing.builtin_rules
            && routing.builtin_cpu_lane
        {
            RoutingSettings::cpu_lane_rules()
                .into_iter()
                .find(|rule| rule_matches(rule, request))
        } else {
            None
        };
        Self {
            user,
            builtin,
            lane,
        }
    }

    /// The rule that decides the task, if any.
    fn decisive(&self) -> Option<&RoutingRule> {
        self.user.or(self.builtin.as_ref()).or(self.lane.as_ref())
    }
}

/// What the task needs of a model: from the call, its tags, and the matching rule.
fn required_capabilities(request: &TaskRequest<'_>, rule: Option<&RoutingRule>) -> Vec<Capability> {
    let mut required: Vec<Capability> = Vec::new();
    if request.needs_tools {
        required.push(Capability::Tools);
    }
    if request.tags.iter().any(|tag| tag == "vision") {
        required.push(Capability::Vision);
    }
    if request.tags.iter().any(|tag| tag == "long-context") {
        required.push(Capability::LongContext);
    }
    if let Some(rule) = rule {
        required.extend(rule.require.iter().copied());
    }
    required
}

/// One routing decision in progress: the inputs, the rules that apply and the tiers and
/// location they settle. Its methods are the questions routing asks of a catalog row (is it
/// available, does it lack a capability, is it backed up, can it make the deadline) and the
/// steps that choose a row, tried in order by [`Router::route`].
struct Router<'a> {
    catalog: &'a [CatalogModel],
    routing: &'a RoutingSettings,
    fallback: &'a ResolvedModel,
    request: TaskRequest<'a>,
    floor_tier: Tier,
    local: Option<&'a dyn LocalModels>,
    rules: Rules<'a>,
    required: Vec<Capability>,
    /// The lowest tier a row may have: a user rule's tier is a requirement.
    tier: Tier,
    /// The tier a built-in rule would like, which is only a preference.
    preferred_tier: Tier,
    /// An agent's or user rule's location is a requirement.
    location: Option<Location>,
    /// A built-in rule's location is a preference: if no model fits its location and tier, its
    /// tier is tried in every allowed location, then the task's own tier.
    preferred_location: Option<Location>,
}

impl<'a> Router<'a> {
    fn new(
        catalog: &'a [CatalogModel],
        routing: &'a RoutingSettings,
        fallback: &'a ResolvedModel,
        request: TaskRequest<'a>,
        floor_tier: Tier,
        local: Option<&'a dyn LocalModels>,
    ) -> Self {
        let rules = Rules::select(routing, &request);
        let required = required_capabilities(&request, rules.decisive());
        let tier = rules
            .user
            .and_then(|rule| rule.tier)
            .map_or(floor_tier, |floor| floor.max(floor_tier));
        let preferred_tier = rules
            .builtin
            .as_ref()
            .and_then(|rule| rule.tier)
            .map_or(tier, |floor| floor.max(tier));
        let location = request
            .location
            .or_else(|| rules.user.and_then(|rule| rule.location));
        let preferred_location = rules.builtin.as_ref().and_then(|rule| rule.location);
        Self {
            catalog,
            routing,
            fallback,
            request,
            floor_tier,
            local,
            rules,
            required,
            tier,
            preferred_tier,
            location,
            preferred_location,
        }
    }

    /// The choice, trying each step in turn; the session's model when none picks a row.
    fn route(&self) -> Routed {
        if let Some(routed) = self.named() {
            return routed;
        }
        let mut note = None;
        if let Some(routed) = self.knowledge(&mut note) {
            return routed;
        }
        if let Some(routed) = self.by_rule(&mut note) {
            return routed;
        }
        if let Some(routed) = self.ranked(note.clone()) {
            return routed;
        }
        if let Some(routed) = self.without_deadline() {
            return routed;
        }
        if let Some(routed) = self.without_queue_limit() {
            return routed;
        }
        self.finish(self.fallback.clone(), note, true)
    }

    // ---- what routing asks of one row ----

    fn availability(&self, c: &CatalogModel) -> Availability {
        match (c.model.local, self.local) {
            (false, _) => Availability::Loaded,
            (true, Some(local)) => match self.request.session {
                Some(session) => local.availability_for(&c.model.model, session),
                None => local.availability(&c.model.model),
            },
            (true, None) => Availability::Unavailable,
        }
    }

    /// The first capability the task needs that the row lacks, as a sentence.
    fn missing(&self, c: &CatalogModel) -> Option<String> {
        self.required
            .iter()
            .find_map(|capability| match capability {
                Capability::Vision => (!c.tags.iter().any(|tag| tag == "vision"))
                    .then(|| "it reads no images (its row lacks the tag `vision`)".to_string()),
                Capability::Tools => {
                    c.tags.iter().any(|tag| tag == "no-tools").then(|| {
                        "it cannot call tools (its row has the tag `no-tools`)".to_string()
                    })
                }
                Capability::LongContext => self.long_context_gap(c),
            })
    }

    /// Why the row's context window is too small (or unknown) for a long-context task.
    fn long_context_gap(&self, c: &CatalogModel) -> Option<String> {
        let wanted = u64::from(self.routing.long_context_tokens);
        let window = c.model.context_window.or_else(|| {
            self.local
                .filter(|_| c.model.local)
                .and_then(|local| local.planned_context(&c.model.model))
        });
        match window {
            Some(window) if window >= wanted => None,
            Some(window) => Some(format!(
                "its context window of {window} tokens is under {wanted}"
            )),
            None => Some(format!(
                "its context window is unknown, and {wanted} tokens are needed"
            )),
        }
    }

    fn queue_wait(&self, c: &CatalogModel) -> u32 {
        match (c.model.local, self.local) {
            (true, Some(local)) => local.queue_wait_s(&c.model.model),
            _ => 0,
        }
    }

    fn backed_up(&self, c: &CatalogModel) -> bool {
        self.routing.max_queue_wait_s > 0 && self.queue_wait(c) > self.routing.max_queue_wait_s
    }

    /// Seconds before a local row could start generating (see `local_delay_s`).
    fn delay_s(&self, c: &CatalogModel) -> u32 {
        local_delay_s(c, self.request.session, self.local)
    }

    /// Why a row cannot make the task's deadline (see `deadline_miss_reason`). A model named in
    /// the call is never judged by the deadline.
    fn misses_deadline(&self, c: &CatalogModel) -> Option<String> {
        let limit = self.request.deadline_s?;
        if self.is_named(c) {
            return None;
        }
        deadline_miss_reason(c, self.routing, limit, self.request.session, self.local)
    }

    /// Whether the call named this row, by table id or spec.
    fn is_named(&self, c: &CatalogModel) -> bool {
        self.request
            .named
            .is_some_and(|named| c.id == named || c.model.spec == named)
    }

    /// Why the router passes over a row that could otherwise take the task. Rows reached only
    /// by a rule or a name (the CPU lane) are slow on purpose and never skipped for their queue.
    fn skip(&self, c: &CatalogModel) -> Option<String> {
        if let Some(reason) = self.missing(c) {
            return Some(reason);
        }
        if let Some(reason) = (!c.named_only && self.backed_up(c)).then(|| {
            format!(
                "its expected queue wait of {} s is over the {} s limit (routing.max_queue_wait_s)",
                self.queue_wait(c),
                self.routing.max_queue_wait_s
            )
        }) {
            return Some(reason);
        }
        self.misses_deadline(c)
    }

    fn usable(&self, c: &CatalogModel) -> bool {
        self.availability(c) != Availability::Unavailable && self.skip(c).is_none()
    }

    fn in_location(&self, c: &CatalogModel) -> bool {
        self.location.is_none_or(|wanted| c.location == wanted)
    }

    // ---- the answer and what it says about the way there ----

    /// The models passed over that were in the running, for the user to read, and whether the
    /// deadline alone passed over a local row (not its capabilities or its queue).
    fn passed_over(&self) -> (Vec<String>, bool) {
        let rule = self.rules.decisive();
        let mut by_deadline = false;
        let listed = self
            .catalog
            .iter()
            .filter(|c| self.availability(c) != Availability::Unavailable)
            .filter_map(|c| {
                let in_running = self.is_named(c)
                    || rule.is_some_and(|rule| rule.use_models.contains(&c.id))
                    || (!c.named_only && c.tier >= self.tier && self.in_location(c));
                // The CPU lane is slow on purpose, so only a deadline passes its rows over.
                let lane = rule.is_some_and(|rule| rule.cpu_lane)
                    && c.cpu_lane
                    && c.tier >= self.tier
                    && self.in_location(c);
                let reason = if in_running {
                    self.skip(c)
                } else if lane {
                    self.misses_deadline(c)
                } else {
                    None
                };
                if reason.is_some()
                    && self.missing(c).is_none()
                    && !(!c.named_only && self.backed_up(c))
                    && self.misses_deadline(c).is_some()
                {
                    by_deadline = true;
                }
                reason.map(|reason| format!("{} ({reason})", c.id))
            })
            .collect();
        (listed, by_deadline)
    }

    /// The answer with its notes: the step's own note, the models passed over, and, when the
    /// deadline moved the task to a hosted model, a sentence saying so.
    fn finish(&self, model: ResolvedModel, note: Option<String>, fell_back: bool) -> Routed {
        let (listed, by_deadline) = self.passed_over();
        let mut notes: Vec<String> = note.into_iter().collect();
        if !listed.is_empty() {
            notes.push(format!("routing skipped {}", listed.join("; ")));
        }
        if by_deadline && !model.local {
            notes.push(self.deadline_note(&model));
        }
        Routed {
            model,
            notes,
            fell_back,
        }
    }

    /// The sentence for a task the deadline sent to a hosted model. "Moved" is claimed only
    /// when, without the deadline, a local row would have won.
    fn deadline_note(&self, model: &ResolvedModel) -> String {
        let open = TaskRequest {
            deadline_s: None,
            ..self.request
        };
        let moved = route_noted_floor(
            self.catalog,
            self.routing,
            self.fallback,
            open,
            self.floor_tier,
            self.local,
        )
        .model
        .local;
        let paid = model
            .pricing
            .is_some_and(|p| p.input_usd_per_mtok + p.output_usd_per_mtok > 0.0);
        if moved && paid {
            format!(
                "the deadline moved this task to a paid hosted model: {}",
                model.model
            )
        } else {
            format!(
                "the deadline passed over local models; this task runs on hosted model {}",
                model.model
            )
        }
    }

    // ---- the steps that choose a row ----

    /// A model the agent named, if it is in the table and can take the task.
    fn named(&self) -> Option<Routed> {
        self.request.named?;
        let chosen = self
            .catalog
            .iter()
            .filter(|c| self.usable(c))
            .find(|c| self.is_named(c))?;
        Some(self.finish(chosen.model.clone(), None, false))
    }

    /// Knowledge agents prefer Emperor (or `routing.knowledge_model`): after the user's rules
    /// and before the built-in tag rows. A preference: it gives way to the task's tier, an
    /// explicit location, and a row that cannot take the task now.
    fn knowledge(&self, note: &mut Option<String>) -> Option<Routed> {
        if !(self.request.tags.iter().any(|tag| tag == "knowledge")
            && self.rules.user.is_none()
            && self.routing.builtin_rules)
        {
            return None;
        }
        let wanted = self.routing.knowledge_model.trim();
        let row = if wanted.is_empty() {
            // The first Emperor row that can take the task, not the first Emperor row.
            self.catalog
                .iter()
                .filter(|c| is_emperor(c))
                .find(|c| self.usable(c) && c.tier >= self.tier && self.in_location(c))
        } else {
            self.catalog
                .iter()
                .find(|c| c.id == wanted || c.model.spec == wanted)
        };
        match row {
            Some(chosen)
                if self.usable(chosen) && chosen.tier >= self.tier && self.in_location(chosen) =>
            {
                return Some(self.finish(
                    chosen.model.clone(),
                    Some(format!(
                        "knowledge agents prefer {}: the task was sent to it",
                        chosen.id
                    )),
                    false,
                ));
            }
            None if !wanted.is_empty() => {
                *note = Some(format!(
                    "routing.knowledge_model {wanted} is not available (turned off, missing from \
                     the model folders, or not in the model table), so the knowledge task was \
                     routed normally"
                ));
            }
            Some(_) if !wanted.is_empty() => {
                *note = Some(format!(
                    "routing.knowledge_model {wanted} cannot take the knowledge task now (queue, \
                     tier or location), so it was routed normally"
                ));
            }
            _ => {}
        }
        None
    }

    /// The matching rule's choice: its `use` list in order (an explicit choice, so tier is not
    /// checked; location is), else, for work that can wait, the CPU lane.
    fn by_rule(&self, note: &mut Option<String>) -> Option<Routed> {
        let rule = self.rules.decisive()?;
        let preferred = rule
            .use_models
            .iter()
            .filter_map(|id| self.catalog.iter().find(|c| &c.id == id))
            .filter(|c| self.usable(c))
            .find(|c| self.in_location(c));
        if let Some(chosen) = preferred {
            return Some(self.finish(chosen.model.clone(), None, false));
        }
        if rule.cpu_lane {
            return self.cpu_lane(rule, note);
        }
        None
    }

    /// Work that can wait prefers the slow lane, but only a row that can take it now: a lane
    /// backed up past the limit is passed over like any other local model.
    fn cpu_lane(&self, rule: &RoutingRule, note: &mut Option<String>) -> Option<Routed> {
        let lane = self
            .catalog
            .iter()
            .filter(|c| self.usable(c))
            .filter(|c| {
                c.cpu_lane && c.tier >= self.tier && self.in_location(c) && !self.backed_up(c)
            })
            .min_by_key(|c| (std::cmp::Reverse(c.tier), self.availability(c)));
        let tag = rule.when_tag.as_deref().unwrap_or("this");
        if let Some(chosen) = lane {
            return Some(self.finish(
                chosen.model.clone(),
                Some(format!(
                    "{tag} tasks prefer the CPU lane: sent to {}",
                    chosen.id
                )),
                false,
            ));
        }
        if self.catalog.iter().any(|c| c.cpu_lane) {
            *note = Some(format!(
                "no CPU-lane row can take the {tag} task now, so it was routed by tier"
            ));
        }
        None
    }

    /// The suitable rows ranked by `routing.prefer`, then by price (see [`Router::rank`]): in
    /// the preferred location and tier, else the preferred tier anywhere allowed, else the
    /// task's own tier.
    fn ranked(&self, note: Option<String>) -> Option<Routed> {
        let chosen = self
            .best(self.preferred_location, self.preferred_tier)
            .or_else(|| self.best(None, self.preferred_tier))
            .or_else(|| self.best(None, self.tier))?;
        Some(self.finish(chosen.model.clone(), note, false))
    }

    /// A task confined to one location (an explicit `location`, or a rule's) stays there: when
    /// only the deadline left nothing in it, drop the deadline.
    fn without_deadline(&self) -> Option<Routed> {
        let limit = self.request.deadline_s?;
        self.location?;
        let open = TaskRequest {
            deadline_s: None,
            ..self.request
        };
        let mut routed = route_noted_floor(
            self.catalog,
            self.routing,
            self.fallback,
            open,
            self.floor_tier,
            self.local,
        );
        if routed.fell_back {
            return None;
        }
        routed.notes.insert(
            0,
            format!(
                "no model in the task's location could meet its {limit} s deadline, so the deadline was not applied"
            ),
        );
        Some(routed)
    }

    /// A task confined to one location stays there: when only the queue limit left nothing in
    /// it, take the least bad row in that location rather than the session's model, which may
    /// be somewhere else.
    fn without_queue_limit(&self) -> Option<Routed> {
        if self.location.is_none() || self.routing.max_queue_wait_s == 0 {
            return None;
        }
        let relaxed = RoutingSettings {
            max_queue_wait_s: 0,
            ..self.routing.clone()
        };
        let open = TaskRequest {
            deadline_s: None,
            ..self.request
        };
        let mut routed = route_noted(self.catalog, &relaxed, self.fallback, open, self.local);
        if routed.fell_back {
            return None;
        }
        let dropped = if self.request.deadline_s.is_some() {
            "the queue limit and the deadline were"
        } else {
            "the queue limit was"
        };
        routed.notes.insert(
            0,
            format!("every model in the task's location was backed up, so {dropped} not applied"),
        );
        Some(routed)
    }

    // ---- ranking ----

    /// The sort key of a row: not preferred by `routing.prefer`, its price (with the cost score
    /// on, plus what waiting for it costs), and how soon it is available.
    fn rank(&self, c: &CatalogModel) -> (bool, f64, Availability) {
        let preferred = match self.routing.prefer {
            Preference::Cheapest => true,
            Preference::Local => c.location == Location::Local,
            Preference::Cloud => c.location == Location::Cloud,
        };
        let price = c
            .model
            .pricing
            .map_or(0.0, |p| p.input_usd_per_mtok + p.output_usd_per_mtok);
        // With the cost score on, what waiting for the row costs is added to its price.
        let score = if self.routing.cost_score {
            price * self.routing.score_mtok
                + self.routing.wait_usd_per_min * f64::from(self.delay_s(c)) / 60.0
        } else {
            price
        };
        (!preferred, score, self.availability(c))
    }

    /// Which of two rows ranks first. Within a cent is a tie, and a tie goes to the local row.
    /// Only rows in different places can tie: within one place the scores decide exactly, which
    /// keeps the order transitive.
    fn by_rank(&self, a: &CatalogModel, b: &CatalogModel) -> std::cmp::Ordering {
        let (a_rank, b_rank) = (self.rank(a), self.rank(b));
        let (a_local, b_local) = (a.location == Location::Local, b.location == Location::Local);
        let by_score = if self.routing.cost_score
            && a_local != b_local
            && (a_rank.1 - b_rank.1).abs() < 0.01
        {
            b_local.cmp(&a_local)
        } else {
            a_rank.1.total_cmp(&b_rank.1)
        };
        a_rank
            .0
            .cmp(&b_rank.0)
            .then(by_score)
            .then(a_rank.2.cmp(&b_rank.2))
    }

    /// The best usable row at or above `tier` (in `wanted` place, if given): rows reached only
    /// by a rule or a name are left out.
    fn best(&self, wanted: Option<Location>, tier: Tier) -> Option<&'a CatalogModel> {
        self.catalog
            .iter()
            .filter(|c| self.usable(c))
            .filter(|c| {
                !c.named_only
                    && c.tier >= tier
                    && self.in_location(c)
                    && wanted.is_none_or(|w| c.location == w)
            })
            .min_by(|a, b| self.by_rank(a, b))
    }
}

/// Seconds before a local row could start generating: loading it (nothing when it is loaded)
/// and the queue for a slot. Hosted rows have no delay.
fn local_delay_s(c: &CatalogModel, session: Option<&str>, local: Option<&dyn LocalModels>) -> u32 {
    let Some(local) = local.filter(|_| c.model.local) else {
        return 0;
    };
    let availability = match session {
        Some(session) => local.availability_for(&c.model.model, session),
        None => local.availability(&c.model.model),
    };
    let load = match availability {
        Availability::Loaded | Availability::Unavailable => 0,
        Availability::Fits => local.load_s(&c.model.model),
        Availability::Swap { seconds } => seconds,
    };
    load.saturating_add(local.queue_wait_s(&c.model.model))
}

/// Why a local row cannot make a `limit`-second deadline, from its measured speed. A hosted row
/// and a row with no measurement are never judged by it.
fn deadline_miss_reason(
    c: &CatalogModel,
    routing: &RoutingSettings,
    limit: u32,
    session: Option<&str>,
    local: Option<&dyn LocalModels>,
) -> Option<String> {
    let local = local.filter(|_| c.model.local)?;
    let speed = local
        .tokens_per_s(&c.model.model)
        .filter(|speed| speed.is_finite() && *speed > 0.0)?;
    let start = local_delay_s(c, session, Some(local));
    let run = (f64::from(routing.deadline_tokens) / speed).ceil();
    let run = if run >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        run as u32
    };
    (start.saturating_add(run) > limit).then(|| {
        format!(
            "it would start after {start} s and run about {run} s, past the task's {limit} s deadline"
        )
    })
}

/// Why the model with this `spec` cannot make a `limit`-second deadline, for a model the user
/// chose (an agent file's `model:`), which keeps its place and is only warned about.
pub(crate) fn deadline_miss(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    spec: &str,
    limit: u32,
    session: Option<&str>,
    local: Option<&dyn LocalModels>,
) -> Option<String> {
    let row = catalog.iter().find(|c| c.model.spec == spec)?;
    deadline_miss_reason(row, routing, limit, session, local)
}

/// The location a task is confined to: the call's, else the first matching rule of the user's.
pub(crate) fn effective_location(
    routing: &RoutingSettings,
    request: TaskRequest<'_>,
) -> Option<Location> {
    request.location.or_else(|| {
        routing
            .rules
            .iter()
            .find(|rule| {
                rule.when_tier.is_none_or(|tier| tier == request.tier)
                    && rule
                        .when_tag
                        .as_ref()
                        .is_none_or(|tag| request.tags.contains(tag))
            })
            .and_then(|rule| rule.location)
    })
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{Config, Layer, Source};

    fn settings(extra: &str) -> Settings {
        Config::from_layers([
            Layer::defaults(),
            Layer::new(Source::User("u".into()), extra.parse().unwrap()),
        ])
        .settings()
        .unwrap()
    }

    const ENDPOINTS: &str = r#"
        [models]
        default = "local:qwen3:8b"
        [endpoints.local]
        base_url = "http://127.0.0.1:8080/v1"
        [endpoints.hosted]
        base_url = "https://example.com/v1"
        api_key = { secret = "hosted" }
        pricing."big" = { input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }
    "#;

    #[test]
    fn the_default_model_splits_on_the_first_colon() {
        let resolved = resolve_model(&settings(ENDPOINTS), None, |_| Ok(None)).unwrap();
        assert_eq!(resolved.model, "qwen3:8b");
        assert_eq!(resolved.endpoint.api_key, None);
        assert_eq!(resolved.pricing, None);
    }

    #[test]
    fn hosted_models_load_their_key_and_prices() {
        let resolved = resolve_model(&settings(ENDPOINTS), Some("hosted:big"), |_| {
            Ok(Some("k".into()))
        })
        .unwrap();
        assert_eq!(resolved.endpoint.api_key.as_deref(), Some("k"));
        assert_eq!(resolved.pricing.unwrap().output_usd_per_mtok, 2.0);

        let missing = resolve_model(&settings(ENDPOINTS), Some("hosted:big"), |_| Ok(None));
        assert!(matches!(missing, Err(ModelError::MissingSecret(..))));
    }

    #[test]
    fn reasoning_comes_from_the_row_then_tags_then_the_name() {
        let table = format!(
            r#"{ENDPOINTS}
[[models.catalog]]
id = "r"
spec = "hosted:plain-model"
location = "cloud"
tier = "strong"
tags = ["reasoning"]

[[models.catalog]]
id = "off"
spec = "hosted:o3"
location = "cloud"
tier = "strong"
reasoning = false

[[models.catalog]]
id = "loc"
spec = "llamacpp:qwen"
location = "local"
tier = "basic"
"#
        );
        let settings = settings(&table);
        let resolve =
            |spec: &str| resolve_model(&settings, Some(spec), |_| Ok(Some("k".into()))).unwrap();
        assert_eq!(resolve("hosted:plain-model").reasoning, Some(true));
        assert_eq!(resolve("hosted:o3").reasoning, Some(false));
        assert_eq!(resolve("hosted:o4-mini").reasoning, Some(true));
        assert_eq!(resolve("hosted:gpt-4o").reasoning, Some(false));
        // A local model nothing configured is left to its runtime, then its name.
        let local = resolve("llamacpp:qwen");
        assert_eq!(local.reasoning, None);
        assert!(!local.reasons(None));
        assert!(resolve("llamacpp:Qwen3-8B").reasons(None));
    }

    #[test]
    fn the_context_window_comes_from_the_model_table() {
        let table = format!(
            "{ENDPOINTS}\n[[models.catalog]]\nid = \"big\"\nspec = \"hosted:big\"\n\
             location = \"cloud\"\ntier = \"strong\"\ncontext_window = 32768"
        );
        let settings = settings(&table);
        let big = resolve_model(&settings, Some("hosted:big"), |_| Ok(Some("k".into()))).unwrap();
        assert_eq!(big.context_window, Some(32768));
        // Not in the table: unknown, never guessed.
        let other = resolve_model(&settings, None, |_| Ok(None)).unwrap();
        assert_eq!(other.context_window, None);
    }

    fn catalog() -> Vec<CatalogModel> {
        let row = |id: &str, price: Option<f64>, tier: Tier, location: Location, tags: &[&str]| {
            CatalogModel {
                id: id.into(),
                model: ResolvedModel {
                    spec: format!("endpoint:{id}"),
                    endpoint: Endpoint {
                        base_url: String::new(),
                        api_key: None,
                    },
                    model: id.into(),
                    pricing: price.map(|p| Pricing {
                        input_usd_per_mtok: p,
                        output_usd_per_mtok: p,
                        cached_input_usd_per_mtok: None,
                    }),
                    local: false,
                    context_window: None,
                    kind: "openai".into(),
                    reasoning: None,
                },
                tier,
                location,
                tags: tags.iter().map(|tag| tag.to_string()).collect(),
                named_only: false,
                cpu_lane: false,
            }
        };
        vec![
            row("cheap", Some(0.1), Tier::Basic, Location::Cloud, &[]),
            row("mid", Some(1.0), Tier::Standard, Location::Cloud, &["code"]),
            row("local", None, Tier::Standard, Location::Local, &["code"]),
            row("big", Some(5.0), Tier::Strong, Location::Cloud, &[]),
        ]
    }

    fn fallback() -> ResolvedModel {
        ResolvedModel {
            spec: "session".into(),
            endpoint: Endpoint {
                base_url: String::new(),
                api_key: None,
            },
            model: "session".into(),
            pricing: None,
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
        }
    }

    fn pick(routing: &RoutingSettings, request: TaskRequest<'_>) -> String {
        route(&catalog(), routing, &fallback(), request, None).model
    }

    #[test]
    fn routing_ranks_by_preference_then_price() {
        let cheapest = RoutingSettings::default();
        let basic = TaskRequest {
            tier: Tier::Basic,
            ..TaskRequest::default()
        };
        assert_eq!(pick(&cheapest, basic), "local");
        let strong = TaskRequest {
            tier: Tier::Strong,
            ..TaskRequest::default()
        };
        assert_eq!(pick(&cheapest, strong), "big");

        let cloud_first = RoutingSettings {
            prefer: Preference::Cloud,
            ..RoutingSettings::default()
        };
        assert_eq!(pick(&cloud_first, basic), "cheap");

        let cloud_only = TaskRequest {
            location: Some(Location::Cloud),
            ..basic
        };
        assert_eq!(pick(&cheapest, cloud_only), "cheap");
        let local_strong = TaskRequest {
            location: Some(Location::Local),
            ..strong
        };
        assert_eq!(pick(&cheapest, local_strong), "session");
    }

    #[test]
    fn named_models_and_rules_take_precedence() {
        let routing = RoutingSettings {
            prefer: Preference::Cheapest,
            rules: vec![
                RoutingRule {
                    when_tag: Some("code".into()),
                    location: Some(Location::Cloud),
                    use_models: vec!["local".into(), "mid".into()],
                    ..RoutingRule::default()
                },
                RoutingRule {
                    when_tier: Some(Tier::Frontier),
                    use_models: vec!["big".into()],
                    ..RoutingRule::default()
                },
            ],
            ..RoutingSettings::default()
        };
        let code = ["code".to_string()];
        let coding = TaskRequest {
            tier: Tier::Basic,
            tags: &code,
            ..TaskRequest::default()
        };
        // "local" is listed first but the rule restricts to cloud, so "mid" is used.
        assert_eq!(pick(&routing, coding), "mid");
        // An explicit use list is honoured even above the models' tier.
        let frontier = TaskRequest {
            tier: Tier::Frontier,
            ..TaskRequest::default()
        };
        assert_eq!(pick(&routing, frontier), "big");
        let named = TaskRequest {
            named: Some("cheap"),
            ..coding
        };
        assert_eq!(pick(&routing, named), "cheap");
        let by_spec = TaskRequest {
            named: Some("endpoint:local"),
            ..coding
        };
        assert_eq!(pick(&routing, by_spec), "local");
    }

    fn class_catalog() -> Vec<CatalogModel> {
        let mut rows = catalog();
        let mut frontier = rows[3].clone();
        frontier.id = "frontier".into();
        frontier.model.model = "frontier".into();
        frontier.tier = Tier::Frontier;
        rows.push(frontier);
        rows
    }

    fn class_pick(routing: &RoutingSettings, tags: &[String]) -> String {
        let request = TaskRequest {
            tags,
            ..TaskRequest::default()
        };
        route(&class_catalog(), routing, &fallback(), request, None).model
    }

    #[test]
    fn task_classes_route_by_default_and_user_rules_override() {
        let routing = RoutingSettings::default();
        // Menial work goes to the local row even though a hosted one is as cheap or cheaper.
        assert_eq!(class_pick(&routing, &["tests".into()]), "local");
        // Hard work goes to a cloud frontier row, whatever tier the agent asked for.
        assert_eq!(class_pick(&routing, &["math".into()]), "frontier");
        // Untagged tasks are unaffected.
        assert_eq!(class_pick(&routing, &[]), "local");

        // A user rule that matches wins over the built-in one.
        let overridden = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("tests".into()),
                use_models: vec!["mid".into()],
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        assert_eq!(class_pick(&overridden, &["tests".into()]), "mid");
        assert_eq!(class_pick(&overridden, &["math".into()]), "frontier");

        // The built-ins can be switched off.
        let off = RoutingSettings {
            builtin_rules: false,
            ..RoutingSettings::default()
        };
        assert_eq!(class_pick(&off, &["math".into()]), "local");
    }

    #[test]
    fn a_task_class_floor_is_a_preference_and_menial_work_keeps_its_tier() {
        let routing = RoutingSettings::default();
        // No frontier row: a math task takes the best row at its own tier, not the session model.
        let tags = ["math".to_string()];
        let request = TaskRequest {
            tags: &tags,
            ..TaskRequest::default()
        };
        assert_eq!(
            route(&catalog(), &routing, &fallback(), request, None).model,
            "local"
        );
        let strong = TaskRequest {
            tier: Tier::Strong,
            ..request
        };
        assert_eq!(
            route(&catalog(), &routing, &fallback(), strong, None).model,
            "big"
        );
        // Menial work does not raise the tier, so a basic local row qualifies.
        let mut rows = catalog();
        rows.retain(|c| c.id == "cheap" || c.id == "mid");
        let mut basic_local = rows[0].clone();
        basic_local.id = "tiny".into();
        basic_local.model.model = "tiny".into();
        basic_local.location = Location::Local;
        rows.push(basic_local);
        let tests = ["tests".to_string()];
        let basic = TaskRequest {
            tier: Tier::Basic,
            tags: &tests,
            ..TaskRequest::default()
        };
        assert_eq!(
            route(&rows, &routing, &fallback(), basic, None).model,
            "tiny"
        );
        // A hard class beats a menial one on the same task.
        let both = ["ui".to_string(), "design".to_string()];
        let mixed = TaskRequest {
            tags: &both,
            ..TaskRequest::default()
        };
        assert_eq!(
            route(&class_catalog(), &routing, &fallback(), mixed, None).model,
            "frontier"
        );
    }

    #[test]
    fn a_task_class_location_is_a_preference() {
        let routing = RoutingSettings::default();
        let mut hosted_only = class_catalog();
        hosted_only.retain(|c| c.location == Location::Cloud);
        let request = |tags: &'static [String]| TaskRequest {
            tags,
            ..TaskRequest::default()
        };
        let tests: &'static [String] = Box::leak(vec!["tests".to_string()].into());
        // No local row: the normal router picks the cheapest hosted standard-or-better model.
        let chosen = route(&hosted_only, &routing, &fallback(), request(tests), None).model;
        assert_eq!(chosen, "mid");
    }

    #[test]
    fn a_hard_class_without_a_cloud_frontier_row_tries_frontier_elsewhere() {
        let routing = RoutingSettings::default();
        let mut rows = catalog();
        let mut local_frontier = rows[2].clone();
        local_frontier.id = "local-frontier".into();
        local_frontier.model.model = "local-frontier".into();
        local_frontier.tier = Tier::Frontier;
        rows.push(local_frontier);
        let tags = ["proof".to_string()];
        let request = TaskRequest {
            tags: &tags,
            ..TaskRequest::default()
        };
        // The frontier floor holds in another location before the task's own tier is used.
        assert_eq!(
            route(&rows, &routing, &fallback(), request, None).model,
            "local-frontier"
        );
        // An explicit location still binds: in the cloud there is no frontier row.
        let cloud = TaskRequest {
            location: Some(Location::Cloud),
            ..request
        };
        assert_eq!(
            route(&rows, &routing, &fallback(), cloud, None).model,
            "mid"
        );
    }

    #[test]
    fn a_user_rule_tier_is_a_floor() {
        let routing = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("code".into()),
                tier: Some(Tier::Strong),
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        let code = ["code".to_string()];
        let coding = TaskRequest {
            tier: Tier::Basic,
            tags: &code,
            ..TaskRequest::default()
        };
        assert_eq!(pick(&routing, coding), "big");
        // Unlike a built-in floor, it is a requirement: with nothing at or above it in the
        // allowed location, the session model is used.
        let local = TaskRequest {
            location: Some(Location::Local),
            ..coding
        };
        assert_eq!(pick(&routing, local), "session");
    }

    /// Local models with fixed availability, standing in for the llama.cpp supervisor.
    #[derive(Debug)]
    struct FakeLocal(Vec<(&'static str, Availability)>);

    impl LocalModels for FakeLocal {
        fn availability(&self, model: &str) -> Availability {
            self.0
                .iter()
                .find(|(id, _)| *id == model)
                .map_or(Availability::Unavailable, |(_, availability)| *availability)
        }

        fn acquire<'a>(
            &'a self,
            _model: &'a str,
            _holder: &'a str,
        ) -> imperium_api::AcquireFuture<'a> {
            Box::pin(async { Err("not used".to_string()) })
        }
    }

    fn local_catalog() -> Vec<CatalogModel> {
        let local_row = |id: &str| {
            let mut row = catalog().remove(2);
            row.id = id.into();
            row.model.model = id.into();
            row.model.local = true;
            row
        };
        let mut rows = catalog();
        rows.retain(|c| c.id == "mid");
        rows.extend([local_row("small"), local_row("large")]);
        rows
    }

    #[test]
    fn local_placement_reuses_loaded_models_and_falls_back_to_hosted() {
        let routing = RoutingSettings {
            prefer: Preference::Local,
            ..RoutingSettings::default()
        };
        let request = TaskRequest::default();
        let pick = |local: &FakeLocal| {
            route(
                &local_catalog(),
                &routing,
                &fallback(),
                request,
                Some(local),
            )
            .model
        };
        // Both fit: the loaded one is reused rather than loading the other.
        let one_loaded = FakeLocal(vec![
            ("small", Availability::Fits),
            ("large", Availability::Loaded),
        ]);
        assert_eq!(pick(&one_loaded), "large");
        let none_loaded = FakeLocal(vec![
            ("small", Availability::Fits),
            ("large", Availability::Fits),
        ]);
        assert_eq!(pick(&none_loaded), "small");
        // Memory is short and nothing is loaded: the hosted model is used.
        let short = FakeLocal(vec![
            ("small", Availability::Unavailable),
            ("large", Availability::Unavailable),
        ]);
        assert_eq!(pick(&short), "mid");
        // Without a local runtime, local rows are never chosen, even by name.
        let named = TaskRequest {
            named: Some("small"),
            ..request
        };
        assert_eq!(
            route(&local_catalog(), &routing, &fallback(), named, None).model,
            "mid"
        );
    }

    #[test]
    fn cpu_lane_rows_are_chosen_by_rule_or_name_not_by_ranking() {
        let mut rows = local_catalog();
        let lane = rows.iter_mut().find(|c| c.id == "large").unwrap();
        lane.named_only = true;
        lane.tier = Tier::Strong;
        lane.tags = vec!["critique".into()];
        let local = FakeLocal(vec![
            ("small", Availability::Fits),
            ("large", Availability::Fits),
        ]);
        let routing = RoutingSettings {
            prefer: Preference::Local,
            rules: vec![RoutingRule {
                when_tag: Some("critique".into()),
                use_models: vec!["large".into()],
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        let pick = |routing: &RoutingSettings, request: TaskRequest<'_>| {
            route(&rows, routing, &fallback(), request, Some(&local)).model
        };
        // A strong task with no rule: the slow lane is not in the ranking, so it falls back to
        // the session's model (nothing else is strong).
        let strong = TaskRequest {
            tier: Tier::Strong,
            ..TaskRequest::default()
        };
        assert_eq!(pick(&routing, strong), "session");
        // A rule names it, or the agent does.
        let tags = ["critique".to_string()];
        let critique = TaskRequest {
            tags: &tags,
            ..TaskRequest::default()
        };
        assert_eq!(pick(&routing, critique), "large");
        let named = TaskRequest {
            named: Some("large"),
            ..TaskRequest::default()
        };
        assert_eq!(pick(&RoutingSettings::default(), named), "large");
        // When the lane cannot take the work (RAM short), the rule falls through to the ranking.
        let short = FakeLocal(vec![
            ("small", Availability::Fits),
            ("large", Availability::Unavailable),
        ]);
        assert_eq!(
            route(&rows, &routing, &fallback(), critique, Some(&short)).model,
            "small"
        );
    }

    #[test]
    fn llamacpp_specs_resolve_to_local_models() {
        let resolved = resolve_model(&settings(ENDPOINTS), Some("llamacpp:qwen3-8b-q4"), |_| {
            Ok(None)
        })
        .unwrap();
        assert!(resolved.local);
        assert_eq!(resolved.model, "qwen3-8b-q4");
        let vllm =
            resolve_model(&settings(ENDPOINTS), Some("vllm:Qwen3-8B"), |_| Ok(None)).unwrap();
        assert!(vllm.local);
    }

    #[test]
    fn bad_specs_are_explained() {
        let settings = settings(ENDPOINTS);
        assert!(matches!(
            resolve_model(&settings, Some("nocolon"), |_| Ok(None)),
            Err(ModelError::BadSpec(_))
        ));
        assert!(matches!(
            resolve_model(&settings, Some("other:m"), |_| Ok(None)),
            Err(ModelError::UnknownEndpoint(_))
        ));
        assert!(matches!(
            resolve_model(&self::settings(""), None, |_| Ok(None)),
            Err(ModelError::NoDefault)
        ));
    }

    /// Local models with fixed availability and queue waits, standing in for the supervisor.
    #[derive(Debug)]
    struct BusyLocal(Vec<(&'static str, Availability, u32)>);

    impl LocalModels for BusyLocal {
        fn availability(&self, model: &str) -> Availability {
            self.0
                .iter()
                .find(|(id, ..)| *id == model)
                .map_or(Availability::Unavailable, |(_, availability, _)| {
                    *availability
                })
        }

        fn queue_wait_s(&self, model: &str) -> u32 {
            self.0
                .iter()
                .find(|(id, ..)| *id == model)
                .map_or(0, |(.., wait)| *wait)
        }

        fn acquire<'a>(
            &'a self,
            _model: &'a str,
            _holder: &'a str,
        ) -> imperium_api::AcquireFuture<'a> {
            Box::pin(async { Err("not used".to_string()) })
        }
    }

    fn tagged(rows: &mut [CatalogModel], id: &str, tags: &[&str]) {
        let row = rows.iter_mut().find(|c| c.id == id).unwrap();
        row.tags = tags.iter().map(|tag| tag.to_string()).collect();
    }

    #[test]
    fn capability_filters_skip_models_with_a_reason() {
        let routing = RoutingSettings::default();
        let mut rows = catalog();
        tagged(&mut rows, "big", &["vision"]);
        tagged(&mut rows, "cheap", &["no-tools"]);
        rows.iter_mut()
            .find(|c| c.id == "mid")
            .unwrap()
            .model
            .context_window = Some(200_000);
        rows.iter_mut()
            .find(|c| c.id == "cheap")
            .unwrap()
            .model
            .context_window = Some(8_000);
        let run = |request: TaskRequest<'_>, rows: &[CatalogModel]| {
            route_noted(rows, &routing, &fallback(), request, None)
        };
        let basic = TaskRequest {
            tier: Tier::Basic,
            ..TaskRequest::default()
        };
        // Without a need, the cheapest model (the unpriced one) is chosen and nothing is said.
        let plain = run(basic, &rows);
        assert_eq!(plain.model.model, "local");
        assert!(plain.notes.is_empty());
        // A task tagged `vision` goes to the row that declares it.
        let tags = ["vision".to_string()];
        let seeing = run(
            TaskRequest {
                tags: &tags,
                ..basic
            },
            &rows,
        );
        assert_eq!(seeing.model.model, "big");
        assert!(seeing.notes[0].contains("cheap") && seeing.notes[0].contains("vision"));
        // A subagent that calls tools skips a row marked `no-tools`.
        let tools = run(
            TaskRequest {
                needs_tools: true,
                ..basic
            },
            &rows,
        );
        assert_eq!(tools.model.model, "local");
        assert!(tools.notes[0].contains("cheap") && tools.notes[0].contains("no-tools"));
        // Long context needs a known window of at least `long_context_tokens`.
        let tags = ["long-context".to_string()];
        let long = run(
            TaskRequest {
                tags: &tags,
                ..basic
            },
            &rows,
        );
        assert_eq!(long.model.model, "mid");
        assert!(long.notes[0].contains("8000") && long.notes[0].contains("unknown"));
        // A rule can require a capability for the tasks it matches, and a named model that
        // lacks it is passed over too.
        let rule_routing = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("scan".into()),
                require: vec![Capability::Vision],
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        let tags = ["scan".to_string()];
        let scan = TaskRequest {
            tags: &tags,
            named: Some("cheap"),
            ..basic
        };
        let routed = route_noted(&rows, &rule_routing, &fallback(), scan, None);
        assert_eq!(routed.model.model, "big");
        assert!(routed.notes[0].contains("cheap"));
        // No model qualifies: the session's model carries on.
        let mut blind = catalog();
        tagged(&mut blind, "big", &[]);
        let none = run(
            TaskRequest {
                tags: &["vision".to_string()],
                ..basic
            },
            &blind,
        );
        assert_eq!(none.model.model, "session");
    }

    #[test]
    fn a_backed_up_local_model_falls_to_the_next_route_with_a_notice() {
        let routing = RoutingSettings {
            prefer: Preference::Local,
            ..RoutingSettings::default()
        };
        let request = TaskRequest::default();
        let run = |routing: &RoutingSettings, local: &BusyLocal, request: TaskRequest<'_>| {
            route_noted(&local_catalog(), routing, &fallback(), request, Some(local))
        };
        let loaded = |small: u32, large: u32| {
            BusyLocal(vec![
                ("small", Availability::Loaded, small),
                ("large", Availability::Loaded, large),
            ])
        };
        // Idle or within the limit: the first local row wins as before, with nothing said.
        let calm = run(&routing, &loaded(0, 0), request);
        assert_eq!(calm.model.model, "small");
        assert!(calm.notes.is_empty());
        assert_eq!(run(&routing, &loaded(120, 0), request).model.model, "small");
        // Past the limit: the next eligible local row, with the reason.
        let backed_up = run(&routing, &loaded(300, 10), request);
        assert_eq!(backed_up.model.model, "large");
        assert!(backed_up.notes[0].contains("small") && backed_up.notes[0].contains("300"));
        // Every local row backed up: the hosted model takes the task.
        assert_eq!(run(&routing, &loaded(300, 400), request).model.model, "mid");
        // The limit is configurable; zero turns the check off.
        let patient = RoutingSettings {
            max_queue_wait_s: 600,
            ..routing.clone()
        };
        assert_eq!(
            run(&patient, &loaded(300, 10), request).model.model,
            "small"
        );
        let off = RoutingSettings {
            max_queue_wait_s: 0,
            ..routing.clone()
        };
        assert_eq!(run(&off, &loaded(9999, 9999), request).model.model, "small");
        // A named local model that is backed up is passed over like the ranking's choice.
        let named = TaskRequest {
            named: Some("small"),
            ..request
        };
        assert_eq!(run(&routing, &loaded(300, 10), named).model.model, "large");
    }

    #[test]
    fn a_task_confined_to_a_location_stays_there_when_every_row_is_backed_up() {
        let routing = RoutingSettings {
            prefer: Preference::Local,
            ..RoutingSettings::default()
        };
        let local = BusyLocal(vec![
            ("small", Availability::Loaded, 300),
            ("large", Availability::Loaded, 400),
        ]);
        let confined = TaskRequest {
            location: Some(Location::Local),
            ..TaskRequest::default()
        };
        let routed = route_noted(
            &local_catalog(),
            &routing,
            &fallback(),
            confined,
            Some(&local),
        );
        // Not the session's model, not the hosted row: a local row, with the reason.
        assert_eq!(routed.model.model, "small");
        assert!(routed.notes[0].contains("backed up"), "{:?}", routed.notes);
        // A rule's location confines the task the same way.
        let ruled = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("local-only".into()),
                location: Some(Location::Local),
                ..RoutingRule::default()
            }],
            ..routing
        };
        let tags = ["local-only".to_string()];
        let request = TaskRequest {
            tags: &tags,
            ..TaskRequest::default()
        };
        let routed = route_noted(&local_catalog(), &ruled, &fallback(), request, Some(&local));
        assert_eq!(routed.model.model, "small");
    }

    #[test]
    fn a_user_rule_confining_a_tag_to_local_wins_over_a_repo_rule_naming_an_unusable_local_row() {
        // The user's rule comes first: `private` work stays local. The repository's rule for the
        // same tag names a local row that cannot run; it never gets a say, and the task still
        // lands on a local row that can (not the hosted row the ranking would otherwise prefer).
        let routing = RoutingSettings {
            prefer: Preference::Cloud,
            rules: vec![
                RoutingRule {
                    when_tag: Some("private".into()),
                    location: Some(Location::Local),
                    ..RoutingRule::default()
                },
                RoutingRule {
                    when_tag: Some("private".into()),
                    use_models: vec!["large".into()],
                    ..RoutingRule::default()
                },
            ],
            ..RoutingSettings::default()
        };
        // `large` is not in the supervisor's list, so it cannot run; `small` is loaded.
        let local = BusyLocal(vec![("small", Availability::Loaded, 0)]);
        let tags = ["private".to_string()];
        let request = TaskRequest {
            tags: &tags,
            ..TaskRequest::default()
        };
        let routed = route_noted(
            &local_catalog(),
            &routing,
            &fallback(),
            request,
            Some(&local),
        );
        assert_eq!(routed.model.model, "small");
        assert!(routed.model.local);
    }

    #[test]
    fn escalation_accepts_a_real_row_that_is_also_the_session_model_but_not_the_fallback() {
        let routing = RoutingSettings::default();
        let request = TaskRequest {
            tier: Tier::Basic,
            ..TaskRequest::default()
        };
        // The table's strong row is the session's own model: a real row, so a fine target.
        let mut rows = catalog();
        let strong = rows.iter_mut().find(|c| c.id == "big").unwrap();
        strong.model.spec = fallback().spec;
        let routed = escalate(
            &rows,
            &routing,
            &fallback(),
            request,
            "endpoint:mid",
            1,
            None,
        )
        .unwrap();
        assert!(!routed.fell_back);
        assert_eq!(routed.model.model, "big");
        // With no row above the failed one, routing falls back to the session model: not a target.
        let mut rest = catalog();
        rest.retain(|c| c.id == "mid");
        let fell = route_noted(
            &rest,
            &routing,
            &fallback(),
            TaskRequest {
                tier: Tier::Strong,
                ..request
            },
            None,
        );
        assert!(fell.fell_back);
        assert!(
            escalate(
                &rest,
                &routing,
                &fallback(),
                request,
                "endpoint:mid",
                1,
                None
            )
            .is_none()
        );
    }

    #[test]
    fn escalation_stays_in_the_tasks_location_and_never_falls_back_to_the_session_model() {
        let routing = RoutingSettings::default();
        let request = TaskRequest {
            tier: Tier::Basic,
            location: Some(Location::Local),
            ..TaskRequest::default()
        };
        // Nothing local above the failed model: no retry, though cloud rows exist.
        let mut rows = catalog();
        rows.retain(|c| c.location == Location::Cloud);
        assert!(
            escalate(
                &rows,
                &routing,
                &fallback(),
                request,
                "endpoint:cheap",
                1,
                None
            )
            .is_none()
        );
        // A rule's escalate list naming a cloud row does not move a local task off the machine.
        let listed = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("code".into()),
                escalate: vec!["big".into()],
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        let tags = ["code".to_string()];
        let coding = TaskRequest {
            tags: &tags,
            ..request
        };
        assert!(
            escalate(
                &rows,
                &listed,
                &fallback(),
                coding,
                "endpoint:cheap",
                1,
                None
            )
            .is_none()
        );
        // The same holds when the location comes from the user's rule, not from the call.
        let by_rule = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("code".into()),
                location: Some(Location::Local),
                escalate: vec!["big".into()],
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        let unconfined = TaskRequest {
            tier: Tier::Basic,
            tags: &tags,
            ..TaskRequest::default()
        };
        assert!(
            escalate(
                &rows,
                &by_rule,
                &fallback(),
                unconfined,
                "endpoint:cheap",
                1,
                None
            )
            .is_none()
        );
        // A row that happens to be the session's own model is still a real row, so a stronger
        // route (only the result routing falls back to is refused).
        let mut same = catalog();
        same.retain(|c| c.id == "cheap" || c.id == "mid");
        same.iter_mut().find(|c| c.id == "mid").unwrap().model.spec = fallback().spec;
        let anywhere = TaskRequest {
            tier: Tier::Basic,
            ..TaskRequest::default()
        };
        let same_row = escalate(
            &same,
            &routing,
            &fallback(),
            anywhere,
            "endpoint:cheap",
            1,
            None,
        )
        .unwrap();
        assert_eq!(same_row.model.model, "mid");
        assert!(!same_row.fell_back);
        // The retry is at least the tier above the failed model's.
        let low = TaskRequest {
            tier: Tier::Strong,
            ..TaskRequest::default()
        };
        let mut weak = catalog();
        weak.retain(|c| c.id != "big");
        assert!(escalate(&weak, &routing, &fallback(), low, "endpoint:mid", 1, None).is_none());
    }

    #[test]
    fn rows_reached_by_name_are_not_skipped_for_their_queue() {
        let mut rows = local_catalog();
        let lane = rows.iter_mut().find(|c| c.id == "large").unwrap();
        lane.named_only = true;
        lane.cpu_lane = true;
        let local = BusyLocal(vec![
            ("small", Availability::Fits, 0),
            ("large", Availability::Loaded, 3600),
        ]);
        let named = TaskRequest {
            named: Some("large"),
            ..TaskRequest::default()
        };
        let routed = route_noted(
            &rows,
            &RoutingSettings::default(),
            &fallback(),
            named,
            Some(&local),
        );
        assert_eq!(routed.model.model, "large");
        assert!(routed.notes.is_empty());
    }

    /// A local row's availability, load seconds, queue wait and measured speed.
    type ScoredRow = (&'static str, Availability, u32, u32, Option<f64>);

    /// Local models with load times, queue waits and measured speeds, for the cost score and
    /// deadlines.
    #[derive(Debug)]
    struct ScoredLocal(Vec<ScoredRow>);

    impl ScoredLocal {
        fn row(&self, model: &str) -> Option<&ScoredRow> {
            self.0.iter().find(|row| row.0 == model)
        }
    }

    impl LocalModels for ScoredLocal {
        fn availability(&self, model: &str) -> Availability {
            self.row(model)
                .map_or(Availability::Unavailable, |row| row.1)
        }

        fn load_s(&self, model: &str) -> u32 {
            self.row(model).map_or(0, |row| row.2)
        }

        fn queue_wait_s(&self, model: &str) -> u32 {
            self.row(model).map_or(0, |row| row.3)
        }

        fn tokens_per_s(&self, model: &str) -> Option<f64> {
            self.row(model).and_then(|row| row.4)
        }

        fn acquire<'a>(
            &'a self,
            _model: &'a str,
            _holder: &'a str,
        ) -> imperium_api::AcquireFuture<'a> {
            Box::pin(async { Err("not used".to_string()) })
        }
    }

    #[test]
    fn the_cost_score_weighs_load_latency_against_price_and_is_off_by_default() {
        let rows = local_catalog();
        let pick = |routing: &RoutingSettings, local: &ScoredLocal| {
            route(
                &rows,
                routing,
                &fallback(),
                TaskRequest::default(),
                Some(local),
            )
            .model
        };
        let scored = RoutingSettings {
            cost_score: true,
            ..RoutingSettings::default()
        };
        let cold = ScoredLocal(vec![
            ("small", Availability::Fits, 90, 0, None),
            ("large", Availability::Unavailable, 0, 0, None),
        ]);
        // Off: the free local row wins on price however long it takes to load.
        assert_eq!(pick(&RoutingSettings::default(), &cold), "small");
        // On: 90 s of waiting costs more than the hosted row's price for the task.
        assert_eq!(pick(&scored, &cold), "mid");
        // Loaded, it costs nothing to wait for, so it wins again.
        let loaded = ScoredLocal(vec![
            ("small", Availability::Loaded, 90, 0, None),
            ("large", Availability::Unavailable, 0, 0, None),
        ]);
        assert_eq!(pick(&scored, &loaded), "small");
        // A queue counts like a load.
        let queued = ScoredLocal(vec![
            ("small", Availability::Loaded, 0, 90, None),
            ("large", Availability::Unavailable, 0, 0, None),
        ]);
        assert_eq!(pick(&scored, &queued), "mid");
        // Within a cent is a tie, and a tie goes to the local row even though the hosted row
        // scores a little lower (0.004 against 0.005).
        let tie = RoutingSettings {
            cost_score: true,
            score_mtok: 0.002,
            ..RoutingSettings::default()
        };
        let slight = ScoredLocal(vec![
            ("small", Availability::Fits, 6, 0, None),
            ("large", Availability::Unavailable, 0, 0, None),
        ]);
        assert_eq!(pick(&tie, &slight), "small");
    }

    #[test]
    fn a_deadline_skips_a_local_row_too_slow_to_meet_it() {
        let rows = lane_catalog();
        let routing = RoutingSettings {
            max_queue_wait_s: 0,
            ..RoutingSettings::default()
        };
        let tags = ["critique".to_string()];
        let critique = TaskRequest {
            tags: &tags,
            ..TaskRequest::default()
        };
        // The lane has a 300 s queue and runs at 10 tokens a second: 2000 tokens take 200 s.
        let lane = ScoredLocal(vec![
            ("small", Availability::Fits, 0, 0, None),
            ("large", Availability::Loaded, 0, 300, Some(10.0)),
        ]);
        let run = |request: TaskRequest<'_>, local: &ScoredLocal| {
            route_noted(&rows, &routing, &fallback(), request, Some(local))
        };
        let open = run(critique, &lane);
        assert_eq!(open.model.model, "large");
        let hurried = run(
            TaskRequest {
                deadline_s: Some(60),
                ..critique
            },
            &lane,
        );
        assert_eq!(hurried.model.model, "small");
        let note = hurried.notes.join(" | ");
        assert!(
            note.contains("large")
                && note.contains("300 s")
                && note.contains("200 s")
                && note.contains("60 s deadline"),
            "{note}"
        );
        // A deadline the lane makes is no obstacle.
        let patient = run(
            TaskRequest {
                deadline_s: Some(600),
                ..critique
            },
            &lane,
        );
        assert_eq!(patient.model.model, "large");
        // A model named in the call is never skipped for it.
        let named = run(
            TaskRequest {
                named: Some("large"),
                deadline_s: Some(60),
                ..TaskRequest::default()
            },
            &lane,
        );
        assert_eq!(named.model.model, "large");
        // A row with no throughput measurement is not skipped.
        let unmeasured = ScoredLocal(vec![
            ("small", Availability::Fits, 0, 0, None),
            ("large", Availability::Loaded, 0, 300, None),
        ]);
        let blind = run(
            TaskRequest {
                deadline_s: Some(60),
                ..critique
            },
            &unmeasured,
        );
        assert_eq!(blind.model.model, "large");
        // The load counts too: a row that needs a 50 s swap, then runs at 1000 tokens a second.
        let swapping = ScoredLocal(vec![
            (
                "small",
                Availability::Swap { seconds: 50 },
                0,
                0,
                Some(1000.0),
            ),
            ("large", Availability::Unavailable, 0, 0, None),
        ]);
        let ordinary = TaskRequest {
            deadline_s: Some(40),
            ..TaskRequest::default()
        };
        assert_eq!(run(ordinary, &swapping).model.model, "mid");
        let loose = TaskRequest {
            deadline_s: Some(60),
            ..TaskRequest::default()
        };
        assert_eq!(run(loose, &swapping).model.model, "small");
    }

    #[test]
    fn a_task_confined_to_a_location_drops_a_deadline_nothing_there_can_meet() {
        let rows = local_catalog();
        let slow = ScoredLocal(vec![
            ("small", Availability::Loaded, 0, 0, Some(10.0)),
            ("large", Availability::Loaded, 0, 0, Some(10.0)),
        ]);
        let confined = TaskRequest {
            location: Some(Location::Local),
            deadline_s: Some(30),
            ..TaskRequest::default()
        };
        let routed = route_noted(
            &rows,
            &RoutingSettings::default(),
            &fallback(),
            confined,
            Some(&slow),
        );
        assert!(
            routed.model.local && !routed.fell_back,
            "{:?}",
            routed.model
        );
        assert!(
            routed.notes[0].contains("30 s deadline"),
            "{:?}",
            routed.notes
        );
    }

    #[test]
    fn escalation_honours_the_deadline() {
        let mut rows = local_catalog();
        for (id, tier) in [("small", Tier::Basic), ("large", Tier::Strong)] {
            let row = rows.iter_mut().find(|c| c.id == id).unwrap();
            row.model.spec = format!("local:{id}");
            row.tier = tier;
        }
        let local = ScoredLocal(vec![
            ("small", Availability::Loaded, 0, 0, None),
            ("large", Availability::Loaded, 0, 0, Some(10.0)),
        ]);
        let go = |deadline_s| {
            escalate(
                &rows,
                &RoutingSettings::default(),
                &fallback(),
                TaskRequest {
                    tier: Tier::Basic,
                    deadline_s,
                    ..TaskRequest::default()
                },
                "local:small",
                1,
                Some(&local),
            )
            .unwrap()
        };
        // The free local row one tier up is the stronger route, unless it cannot make the
        // deadline (2000 tokens at 10 a second), when the hosted row is.
        assert_eq!(go(None).model.model, "large");
        assert_eq!(go(Some(30)).model.model, "mid");
    }

    #[test]
    fn a_cost_score_tie_ends_a_cent_apart() {
        let rows = local_catalog();
        // The local row waits 60 s: 0.05 dollars. The hosted row costs 2.0 x score_mtok.
        let local = ScoredLocal(vec![
            ("small", Availability::Fits, 60, 0, None),
            ("large", Availability::Unavailable, 0, 0, None),
        ]);
        let pick = |score_mtok: f64| {
            route(
                &rows,
                &RoutingSettings {
                    cost_score: true,
                    score_mtok,
                    ..RoutingSettings::default()
                },
                &fallback(),
                TaskRequest::default(),
                Some(&local),
            )
            .model
        };
        // 0.045 against 0.05: within a cent, so local wins although hosted scores lower.
        assert_eq!(pick(0.0225), "small");
        // 0.039 against 0.05: 0.011 apart, so the lower score wins.
        assert_eq!(pick(0.0195), "mid");
    }

    #[test]
    fn two_hosted_rows_within_a_cent_are_ranked_by_score_not_catalog_order() {
        let routing = RoutingSettings {
            cost_score: true,
            score_mtok: 0.002,
            ..RoutingSettings::default()
        };
        // Scores 0.004 (mid) and 0.0004 (cheap): both under a cent apart, and both hosted.
        let mut rows = catalog();
        rows.retain(|c| c.id == "cheap" || c.id == "mid");
        for order in [false, true] {
            if order {
                rows.reverse();
            }
            let request = TaskRequest {
                tier: Tier::Basic,
                ..TaskRequest::default()
            };
            let picked = route(&rows, &routing, &fallback(), request, None);
            assert_eq!(picked.model, "cheap", "reversed: {order}");
        }
    }

    #[test]
    fn a_deadline_that_moves_a_task_to_a_hosted_model_says_so() {
        let rows = local_catalog();
        let swapping = ScoredLocal(vec![
            (
                "small",
                Availability::Swap { seconds: 50 },
                0,
                0,
                Some(1000.0),
            ),
            ("large", Availability::Unavailable, 0, 0, None),
        ]);
        let go = |deadline_s| {
            route_noted(
                &rows,
                &RoutingSettings::default(),
                &fallback(),
                TaskRequest {
                    deadline_s,
                    ..TaskRequest::default()
                },
                Some(&swapping),
            )
        };
        let hurried = go(Some(40));
        assert_eq!(hurried.model.model, "mid");
        let notes = hurried.notes.join(" | ");
        assert!(
            notes.contains("the deadline moved this task to a paid hosted model: mid"),
            "{notes}"
        );
        // Made in time, or no deadline: the task stays local and nothing is said.
        for relaxed in [go(Some(60)), go(None)] {
            assert_eq!(relaxed.model.model, "small");
            assert!(
                !relaxed.notes.join(" | ").contains("paid hosted"),
                "{:?}",
                relaxed.notes
            );
        }
        // A free hosted row is not called paid.
        let mut free_rows = rows.clone();
        free_rows
            .iter_mut()
            .find(|c| c.id == "mid")
            .unwrap()
            .model
            .pricing = None;
        let free = route_noted(
            &free_rows,
            &RoutingSettings::default(),
            &fallback(),
            TaskRequest {
                deadline_s: Some(40),
                ..TaskRequest::default()
            },
            Some(&swapping),
        );
        let notes = free.notes.join(" | ");
        assert!(
            notes.contains(
                "the deadline passed over local models; this task runs on hosted model mid"
            ) && !notes.contains("paid hosted"),
            "{notes}"
        );
        // Hosted for another reason (no local row loaded or fitting): no deadline notice.
        let none = ScoredLocal(vec![
            ("small", Availability::Unavailable, 0, 0, Some(1.0)),
            ("large", Availability::Unavailable, 0, 0, None),
        ]);
        let routed = route_noted(
            &rows,
            &RoutingSettings::default(),
            &fallback(),
            TaskRequest {
                deadline_s: Some(40),
                ..TaskRequest::default()
            },
            Some(&none),
        );
        assert_eq!(routed.model.model, "mid");
        assert!(!routed.notes.join(" | ").contains("paid hosted"));
    }

    #[test]
    fn an_agent_files_model_is_checked_against_the_deadline_by_name() {
        let mut rows = local_catalog();
        for id in ["small", "large"] {
            rows.iter_mut().find(|c| c.id == id).unwrap().model.spec = format!("local:{id}");
        }
        let local = ScoredLocal(vec![
            ("small", Availability::Loaded, 0, 0, Some(10.0)),
            ("large", Availability::Loaded, 0, 0, None),
        ]);
        let routing = RoutingSettings::default();
        let check =
            |spec: &str, limit| deadline_miss(&rows, &routing, spec, limit, None, Some(&local));
        // 2000 tokens at 10 a second is 200 s.
        let why = check("local:small", 30).expect("it would miss 30 s");
        assert!(
            why.contains("30 s deadline") && why.contains("200 s"),
            "{why}"
        );
        assert_eq!(check("local:small", 300), None);
        // No measurement, a hosted row and an unknown spec are never judged.
        assert_eq!(check("local:large", 30), None);
        assert_eq!(check("endpoint:mid", 30), None);
        assert_eq!(check("local:nope", 30), None);
    }

    fn lane_catalog() -> Vec<CatalogModel> {
        let mut rows = local_catalog();
        let lane = rows.iter_mut().find(|c| c.id == "large").unwrap();
        lane.named_only = true;
        lane.cpu_lane = true;
        lane.tier = Tier::Strong;
        rows
    }

    #[test]
    fn critique_review_and_verify_prefer_the_cpu_lane_when_it_can_take_them() {
        let rows = lane_catalog();
        let routing = RoutingSettings::default();
        let idle = BusyLocal(vec![
            ("small", Availability::Fits, 0),
            ("large", Availability::Fits, 0),
        ]);
        for tag in ["critique", "review", "verify", "proof-check"] {
            let tags = [tag.to_string()];
            let request = TaskRequest {
                tags: &tags,
                ..TaskRequest::default()
            };
            let routed = route_noted(&rows, &routing, &fallback(), request, Some(&idle));
            assert_eq!(routed.model.model, "large", "{tag}");
            assert!(routed.notes[0].contains("CPU lane"), "{tag}");
        }
        let tags = ["review".to_string()];
        let review = TaskRequest {
            tags: &tags,
            ..TaskRequest::default()
        };
        // An ordinary task never lands on the lane by ranking.
        let plain = route_noted(
            &rows,
            &routing,
            &fallback(),
            TaskRequest::default(),
            Some(&idle),
        );
        assert_ne!(plain.model.model, "large");
        // The lane cannot take the task (RAM short), or is backed up past the limit: the
        // ranking decides, and the notice says why the lane was not used.
        let short = BusyLocal(vec![
            ("small", Availability::Fits, 0),
            ("large", Availability::Unavailable, 0),
        ]);
        let busy = BusyLocal(vec![
            ("small", Availability::Fits, 0),
            ("large", Availability::Loaded, 500),
        ]);
        for local in [&short, &busy] {
            let routed = route_noted(&rows, &routing, &fallback(), review, Some(local));
            assert_eq!(routed.model.model, "small");
            assert!(routed.notes[0].contains("no CPU-lane row"));
        }
        // A task that asks for a tier above the lane's goes by tier.
        let frontier = TaskRequest {
            tier: Tier::Frontier,
            ..review
        };
        assert_ne!(
            route_noted(&rows, &routing, &fallback(), frontier, Some(&idle))
                .model
                .model,
            "large"
        );
        // A rule of the user's for the same tag replaces the built-in one, and the switches
        // turn it off.
        let own = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("review".into()),
                location: Some(Location::Cloud),
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        assert_eq!(
            route_noted(&rows, &own, &fallback(), review, Some(&idle))
                .model
                .model,
            "mid"
        );
        for off in [
            RoutingSettings {
                builtin_cpu_lane: false,
                ..RoutingSettings::default()
            },
            RoutingSettings {
                builtin_rules: false,
                ..RoutingSettings::default()
            },
        ] {
            let routed = route_noted(&rows, &off, &fallback(), review, Some(&idle));
            assert_ne!(routed.model.model, "large");
            assert!(routed.notes.is_empty());
        }
    }

    #[test]
    fn escalation_retries_on_a_stronger_route_and_never_on_the_failed_model() {
        let routing = RoutingSettings::default();
        let rows = catalog();
        let request = TaskRequest {
            tier: Tier::Basic,
            ..TaskRequest::default()
        };
        // From the basic row, the cheapest model of the tier above.
        let up = escalate(
            &rows,
            &routing,
            &fallback(),
            request,
            "endpoint:cheap",
            1,
            None,
        )
        .unwrap();
        assert_eq!(up.model.model, "local");
        // From the strong row, the frontier tier has nothing in the table, so no retry.
        let strong = TaskRequest {
            tier: Tier::Strong,
            ..TaskRequest::default()
        };
        assert!(
            escalate(
                &rows,
                &routing,
                &fallback(),
                strong,
                "endpoint:big",
                1,
                None
            )
            .is_none()
        );
        // A rule lists the models to try, one per attempt, then the tier above takes over.
        let listed = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("code".into()),
                escalate: vec!["big".into()],
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        let tags = ["code".to_string()];
        let coding = TaskRequest {
            tags: &tags,
            ..request
        };
        let first = escalate(
            &rows,
            &listed,
            &fallback(),
            coding,
            "endpoint:cheap",
            1,
            None,
        )
        .unwrap();
        assert_eq!(first.model.model, "big");
        let second = escalate(
            &rows,
            &listed,
            &fallback(),
            coding,
            "endpoint:cheap",
            2,
            None,
        )
        .unwrap();
        assert_eq!(second.model.model, "local");
        // The session's own model is not a stronger route.
        let mut only = catalog();
        only.retain(|c| c.id == "cheap");
        assert!(
            escalate(
                &only,
                &routing,
                &fallback(),
                request,
                "endpoint:cheap",
                1,
                None
            )
            .is_none()
        );
    }

    /// One routing scenario: the table, the settings, the request and the local runtime.
    struct Case {
        name: &'static str,
        rows: Vec<CatalogModel>,
        routing: RoutingSettings,
        tags: Vec<String>,
        named: Option<&'static str>,
        tier: Tier,
        floor: Tier,
        location: Option<Location>,
        needs_tools: bool,
        deadline_s: Option<u32>,
        local: Option<ScoredLocal>,
    }

    impl Case {
        fn new(name: &'static str, rows: Vec<CatalogModel>) -> Self {
            Self {
                name,
                rows,
                routing: RoutingSettings::default(),
                tags: Vec::new(),
                named: None,
                tier: Tier::default(),
                floor: Tier::default(),
                location: None,
                needs_tools: false,
                deadline_s: None,
                local: None,
            }
        }

        fn tags(self, tags: &[&str]) -> Self {
            Self {
                tags: tags.iter().map(|tag| tag.to_string()).collect(),
                ..self
            }
        }

        /// The outcome as one line: model id, whether it fell back, and the notes.
        fn outcome(&self) -> String {
            let request = TaskRequest {
                named: self.named,
                tier: self.tier,
                location: self.location,
                tags: &self.tags,
                session: None,
                needs_tools: self.needs_tools,
                deadline_s: self.deadline_s,
            };
            let local = self.local.as_ref().map(|l| l as &dyn LocalModels);
            let routed = route_noted_floor(
                &self.rows,
                &self.routing,
                &fallback(),
                request,
                self.floor.max(self.tier),
                local,
            );
            format!(
                "{}: {} fell_back={} notes=[{}]",
                self.name,
                routed.model.model,
                routed.fell_back,
                routed.notes.join(" | ")
            )
        }
    }

    fn user_rule(rule: RoutingRule) -> RoutingSettings {
        RoutingSettings {
            rules: vec![rule],
            ..RoutingSettings::default()
        }
    }

    fn characterisation_cases() -> Vec<Case> {
        let lane_local = || {
            ScoredLocal(vec![
                ("small", Availability::Fits, 0, 0, None),
                ("large", Availability::Loaded, 0, 300, Some(10.0)),
            ])
        };
        let mut emperor_rows = catalog();
        tagged(&mut emperor_rows, "big", &["emperor"]);
        let mut vision_rows = catalog();
        tagged(&mut vision_rows, "mid", &["vision"]);
        let mut no_tools_rows = catalog();
        tagged(&mut no_tools_rows, "cheap", &["no-tools"]);
        let mut windowed = catalog();
        windowed[1].model.context_window = Some(1000);
        let mut cases = vec![
            Case::new("plain", catalog()),
            Case::new("strong", catalog()),
            Case::new("cloud-preferred", catalog()),
            Case::new("named", catalog()),
            Case::new("named-local-without-runtime", local_catalog()),
            Case::new("local-strong", catalog()),
            Case::new("floor-above-request-tier", catalog()),
            Case::new("rule-use-models", catalog()),
            Case::new("rule-tier-and-location", catalog()),
            Case::new("builtin-menial", class_catalog()).tags(&["tests"]),
            Case::new("builtin-hard", class_catalog()).tags(&["math"]),
            Case::new("builtin-off", class_catalog()).tags(&["math"]),
            Case::new("lane-idle", lane_catalog()).tags(&["critique"]),
            Case::new("lane-backed-up", lane_catalog()).tags(&["critique"]),
            Case::new("knowledge-emperor", emperor_rows.clone()).tags(&["knowledge"]),
            Case::new("knowledge-missing-model", catalog()).tags(&["knowledge"]),
            Case::new("knowledge-model-too-low", emperor_rows).tags(&["knowledge"]),
            Case::new("vision", vision_rows).tags(&["vision"]),
            Case::new("no-tools", no_tools_rows),
            Case::new("long-context", windowed).tags(&["long-context"]),
            Case::new("queue-skip", local_catalog()),
            Case::new("location-all-backed-up", local_catalog()),
            Case::new("location-deadline-unmeetable", local_catalog()),
            Case::new("deadline-moves-to-hosted", local_catalog()),
            Case::new("cost-score-tie", local_catalog()),
        ];
        let by = |cases: &mut [Case], name: &str| -> usize {
            cases.iter().position(|c| c.name == name).unwrap()
        };
        let i = by(&mut cases, "plain");
        cases[i].tier = Tier::Basic;
        let i = by(&mut cases, "strong");
        cases[i].tier = Tier::Strong;
        let i = by(&mut cases, "cloud-preferred");
        cases[i].tier = Tier::Basic;
        cases[i].routing.prefer = Preference::Cloud;
        let i = by(&mut cases, "named");
        cases[i].named = Some("big");
        let i = by(&mut cases, "named-local-without-runtime");
        cases[i].named = Some("small");
        let i = by(&mut cases, "local-strong");
        cases[i].tier = Tier::Strong;
        cases[i].location = Some(Location::Local);
        let i = by(&mut cases, "floor-above-request-tier");
        cases[i].tier = Tier::Basic;
        cases[i].floor = Tier::Strong;
        let i = by(&mut cases, "rule-use-models");
        cases[i].routing = user_rule(RoutingRule {
            use_models: vec!["mid".into()],
            ..RoutingRule::default()
        });
        let i = by(&mut cases, "rule-tier-and-location");
        cases[i].routing = user_rule(RoutingRule {
            tier: Some(Tier::Standard),
            location: Some(Location::Cloud),
            ..RoutingRule::default()
        });
        let i = by(&mut cases, "builtin-off");
        cases[i].routing.builtin_rules = false;
        let i = by(&mut cases, "lane-idle");
        cases[i].local = Some(ScoredLocal(vec![
            ("small", Availability::Fits, 0, 0, None),
            ("large", Availability::Loaded, 0, 0, None),
        ]));
        let i = by(&mut cases, "lane-backed-up");
        cases[i].routing.max_queue_wait_s = 100;
        cases[i].local = Some(lane_local());
        let i = by(&mut cases, "knowledge-missing-model");
        cases[i].routing.knowledge_model = "nowhere".into();
        let i = by(&mut cases, "knowledge-model-too-low");
        cases[i].routing.knowledge_model = "big".into();
        cases[i].tier = Tier::Frontier;
        let i = by(&mut cases, "no-tools");
        cases[i].needs_tools = true;
        let i = by(&mut cases, "long-context");
        cases[i].routing.long_context_tokens = 5000;
        let i = by(&mut cases, "queue-skip");
        cases[i].routing.max_queue_wait_s = 10;
        cases[i].local = Some(lane_local());
        let slow = || {
            ScoredLocal(vec![
                ("small", Availability::Fits, 0, 0, Some(1.0)),
                ("large", Availability::Loaded, 0, 0, Some(1.0)),
            ])
        };
        let i = by(&mut cases, "location-all-backed-up");
        cases[i].routing.max_queue_wait_s = 10;
        cases[i].location = Some(Location::Local);
        cases[i].deadline_s = Some(5);
        cases[i].local = Some(ScoredLocal(vec![
            ("small", Availability::Fits, 0, 20, Some(1000.0)),
            ("large", Availability::Loaded, 0, 300, Some(1000.0)),
        ]));
        let i = by(&mut cases, "location-deadline-unmeetable");
        cases[i].location = Some(Location::Local);
        cases[i].deadline_s = Some(5);
        cases[i].local = Some(slow());
        let i = by(&mut cases, "deadline-moves-to-hosted");
        cases[i].routing.prefer = Preference::Local;
        cases[i].deadline_s = Some(5);
        cases[i].local = Some(slow());
        let i = by(&mut cases, "cost-score-tie");
        cases[i].routing.cost_score = true;
        cases[i].local = Some(ScoredLocal(vec![
            ("small", Availability::Fits, 30, 0, None),
            ("large", Availability::Fits, 60, 0, None),
        ]));
        cases
    }

    /// Pins what the router answers across its branches (named model, knowledge preference,
    /// rules, CPU lane, ranking, location and queue relaxation, deadline notes), so the router
    /// can be restructured without changing a choice or a note.
    #[test]
    fn the_router_answers_the_same_across_its_branches() {
        let got: Vec<String> = characterisation_cases().iter().map(Case::outcome).collect();
        assert_eq!(got, CHARACTERISATION_GOLDEN, "{got:#?}");
    }

    const CHARACTERISATION_GOLDEN: &[&str] = &[
        "plain: local fell_back=false notes=[]",
        "strong: big fell_back=false notes=[]",
        "cloud-preferred: mid fell_back=false notes=[]",
        "named: big fell_back=false notes=[]",
        "named-local-without-runtime: mid fell_back=false notes=[]",
        "local-strong: session fell_back=true notes=[]",
        "floor-above-request-tier: big fell_back=false notes=[]",
        "rule-use-models: mid fell_back=false notes=[]",
        "rule-tier-and-location: mid fell_back=false notes=[]",
        "builtin-menial: local fell_back=false notes=[]",
        "builtin-hard: frontier fell_back=false notes=[]",
        "builtin-off: local fell_back=false notes=[]",
        "lane-idle: large fell_back=false notes=[critique tasks prefer the CPU lane: sent to large]",
        "lane-backed-up: small fell_back=false notes=[no CPU-lane row can take the critique task now, so it was routed by tier]",
        "knowledge-emperor: big fell_back=false notes=[knowledge agents prefer big: the task was sent to it]",
        "knowledge-missing-model: local fell_back=false notes=[routing.knowledge_model nowhere is not available (turned off, missing from the model folders, or not in the model table), so the knowledge task was routed normally]",
        "knowledge-model-too-low: session fell_back=true notes=[routing.knowledge_model big cannot take the knowledge task now (queue, tier or location), so it was routed normally]",
        "vision: mid fell_back=false notes=[routing skipped local (it reads no images (its row lacks the tag `vision`)); big (it reads no images (its row lacks the tag `vision`))]",
        "no-tools: local fell_back=false notes=[]",
        "long-context: session fell_back=true notes=[routing skipped mid (its context window of 1000 tokens is under 5000); local (its context window is unknown, and 5000 tokens are needed); big (its context window is unknown, and 5000 tokens are needed)]",
        "queue-skip: small fell_back=false notes=[routing skipped large (its expected queue wait of 300 s is over the 10 s limit (routing.max_queue_wait_s))]",
        "location-all-backed-up: large fell_back=false notes=[no model in the task's location could meet its 5 s deadline, so the deadline was not applied | every model in the task's location was backed up, so the queue limit was not applied]",
        "location-deadline-unmeetable: large fell_back=false notes=[no model in the task's location could meet its 5 s deadline, so the deadline was not applied]",
        "deadline-moves-to-hosted: mid fell_back=false notes=[routing skipped small (it would start after 0 s and run about 2000 s, past the task's 5 s deadline); large (it would start after 0 s and run about 2000 s, past the task's 5 s deadline) | the deadline moved this task to a paid hosted model: mid]",
        "cost-score-tie: small fell_back=false notes=[]",
    ];
}

#[cfg(test)]
mod knowledge_routing_tests {
    use super::*;

    fn row(id: &str, tier: Tier, location: Location, price: f64) -> CatalogModel {
        CatalogModel {
            id: id.into(),
            model: ResolvedModel {
                spec: format!("endpoint:{id}"),
                endpoint: Endpoint {
                    base_url: String::new(),
                    api_key: None,
                },
                model: id.into(),
                pricing: Some(Pricing {
                    input_usd_per_mtok: price,
                    output_usd_per_mtok: price,
                    cached_input_usd_per_mtok: None,
                }),
                local: false,
                context_window: None,
                kind: "openai".into(),
                reasoning: None,
            },
            tier,
            location,
            tags: Vec::new(),
            named_only: false,
            cpu_lane: false,
        }
    }

    fn fallback() -> ResolvedModel {
        row("session", Tier::Standard, Location::Cloud, 0.0).model
    }

    /// A cheap standard row, a strong one, a frontier one, and Emperor (when asked for) at a
    /// price that ranking alone would never pick.
    fn rows(emperor: Option<Tier>) -> Vec<CatalogModel> {
        let mut rows = vec![
            row("plain", Tier::Standard, Location::Cloud, 1.0),
            row("strong", Tier::Strong, Location::Cloud, 2.0),
            row("frontier", Tier::Frontier, Location::Cloud, 3.0),
        ];
        if let Some(tier) = emperor {
            rows.push(row("emperor", tier, Location::Cloud, 9.0));
        }
        rows
    }

    fn pick(rows: &[CatalogModel], routing: &RoutingSettings, tags: &[&str], tier: Tier) -> Routed {
        let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_string()).collect();
        route_noted(
            rows,
            routing,
            &fallback(),
            TaskRequest {
                tier,
                tags: &tags,
                ..TaskRequest::default()
            },
            None,
        )
    }

    #[test]
    fn a_knowledge_task_prefers_the_emperor_row_and_falls_back_without_one() {
        let routing = RoutingSettings::default();
        let routed = pick(
            &rows(Some(Tier::Standard)),
            &routing,
            &["knowledge"],
            Tier::Standard,
        );
        assert_eq!(routed.model.model, "emperor");
        assert!(!routed.fell_back);
        // Without the tag it ranks as usual; without a row (none installed, or turned off,
        // which takes it out of the catalog) the normal route is used, quietly.
        let plain = pick(&rows(Some(Tier::Standard)), &routing, &[], Tier::Standard);
        assert_eq!(plain.model.model, "plain");
        let none = pick(&rows(None), &routing, &["knowledge"], Tier::Standard);
        assert_eq!(none.model.model, "plain");
        assert!(none.notes.is_empty(), "{:?}", none.notes);
    }

    #[test]
    fn an_explicit_model_or_location_still_wins() {
        let routing = RoutingSettings::default();
        let tags = ["knowledge".to_string()];
        let named = route_noted(
            &rows(Some(Tier::Standard)),
            &routing,
            &fallback(),
            TaskRequest {
                named: Some("strong"),
                tags: &tags,
                ..TaskRequest::default()
            },
            None,
        );
        assert_eq!(named.model.model, "strong");
        let mut with_local = rows(Some(Tier::Standard));
        with_local.push(row("home", Tier::Standard, Location::Local, 0.0));
        let confined = route_noted(
            &with_local,
            &routing,
            &fallback(),
            TaskRequest {
                location: Some(Location::Local),
                tags: &tags,
                ..TaskRequest::default()
            },
            None,
        );
        // The local row cannot run without a runtime, so the session's model carries on; what
        // matters is that the cloud Emperor was not chosen against the call's location.
        assert_ne!(confined.model.model, "emperor");
    }

    #[test]
    fn knowledge_beats_the_built_in_tag_rows_but_not_a_rule_of_the_users() {
        let routing = RoutingSettings::default();
        let rows = rows(Some(Tier::Standard));
        // An architecture task prefers the cloud frontier row; one that is also a knowledge
        // task prefers Emperor.
        let hard = pick(&rows, &routing, &["architecture"], Tier::Standard);
        assert_eq!(hard.model.model, "frontier");
        let both = pick(
            &rows,
            &routing,
            &["architecture", "knowledge"],
            Tier::Standard,
        );
        assert_eq!(both.model.model, "emperor");
        // A rule of the user's for the tag decides first.
        let ruled = RoutingSettings {
            rules: vec![RoutingRule {
                when_tag: Some("knowledge".into()),
                use_models: vec!["strong".into()],
                ..RoutingRule::default()
            }],
            ..RoutingSettings::default()
        };
        let chosen = pick(&rows, &ruled, &["knowledge"], Tier::Standard);
        assert_eq!(chosen.model.model, "strong");
        // The built-in rules can be turned off together.
        let off = RoutingSettings {
            builtin_rules: false,
            ..RoutingSettings::default()
        };
        let unruled = pick(&rows, &off, &["knowledge"], Tier::Standard);
        assert_eq!(unruled.model.model, "plain");
    }

    #[test]
    fn a_tier_floor_above_emperors_row_routes_normally() {
        let routing = RoutingSettings::default();
        let routed = pick(
            &rows(Some(Tier::Standard)),
            &routing,
            &["knowledge"],
            Tier::Strong,
        );
        assert_eq!(routed.model.model, "strong");
        let lifted = pick(
            &rows(Some(Tier::Strong)),
            &routing,
            &["knowledge"],
            Tier::Strong,
        );
        assert_eq!(lifted.model.model, "emperor");
    }

    #[test]
    fn a_configured_knowledge_model_is_preferred_and_falls_back_like_a_missing_emperor() {
        let rows = rows(Some(Tier::Standard));
        let named = RoutingSettings {
            knowledge_model: "strong".into(),
            ..RoutingSettings::default()
        };
        let routed = pick(&rows, &named, &["knowledge"], Tier::Standard);
        assert_eq!(routed.model.model, "strong");
        // By spec as well as by table id.
        let by_spec = RoutingSettings {
            knowledge_model: "endpoint:frontier".into(),
            ..RoutingSettings::default()
        };
        let routed = pick(&rows, &by_spec, &["knowledge"], Tier::Standard);
        assert_eq!(routed.model.model, "frontier");
        // Turned off, missing from the model folders, or not in the catalog: the same thing
        // to routing, which falls back to the normal route and says so.
        let gone = RoutingSettings {
            knowledge_model: "vanished".into(),
            ..RoutingSettings::default()
        };
        let routed = pick(&rows, &gone, &["knowledge"], Tier::Standard);
        assert_eq!(routed.model.model, "plain");
        assert!(
            routed
                .notes
                .iter()
                .any(|note| note.contains("routing.knowledge_model vanished")),
            "{:?}",
            routed.notes
        );
    }
}
