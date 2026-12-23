use super::*;

/// How subagents are assigned to models.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct RoutingSettings {
    /// Tie-breaker among suitable models: the cheapest, or local or cloud models first.
    #[serde(default)]
    pub prefer: Preference,
    /// Checked in order; the first rule matching a task decides its candidates.
    #[serde(default)]
    pub rules: Vec<RoutingRule>,
    /// Whether the built-in task-class rules apply after `rules` (see
    /// [`RoutingSettings::builtin_rules`]). Default true.
    #[serde(default = "default_true")]
    pub builtin_rules: bool,
    /// Whether the built-in rules sending `critique`, `review`, `verify` and `proof-check`
    /// tasks to a CPU-lane row apply (see [`RoutingSettings::cpu_lane_rules`]). A rule of your
    /// own for the same tag replaces them. Default true.
    #[serde(default = "default_true")]
    pub builtin_cpu_lane: bool,
    /// Longest expected wait (seconds) for a slot on a local model that routing accepts: past
    /// it the next eligible route is used, with a notice. `0` turns the check off. Rows reached
    /// only by a rule or a name (the CPU lane) are never skipped for this. Default 120.
    #[serde(default = "default_max_queue_wait_s")]
    pub max_queue_wait_s: u32,
    /// Whether routing weighs load latency against price (docs/04): rows are ranked by
    /// `price x score_mtok + wait_usd_per_min x delay`, ties within a cent going to local,
    /// instead of by price alone. Default false.
    #[serde(default)]
    pub cost_score: bool,
    /// Millions of tokens a task is priced at in the cost score (price per million tokens, in
    /// and out, times this). Default 0.02 (about 20,000 tokens).
    #[serde(default = "default_score_mtok")]
    pub score_mtok: f64,
    /// What a minute of waiting (loading a model, then queueing for a slot) costs in the cost
    /// score, in US dollars. Default 0.05.
    #[serde(default = "default_wait_usd_per_min")]
    pub wait_usd_per_min: f64,
    /// Tokens a task is assumed to generate when a `deadline_s` is checked against a local
    /// model's measured speed. Default 2000.
    #[serde(default = "default_deadline_tokens")]
    pub deadline_tokens: u32,
    /// Tokens of context a model needs to count as `long_context` for a task that requires it.
    /// Default 100000.
    #[serde(default = "default_long_context_tokens")]
    pub long_context_tokens: u32,
    /// How many times a failed subagent is retried on a stronger route; `0` turns escalation
    /// off. Default 0 (off): a retry costs another model run.
    #[serde(default = "default_escalation_attempts")]
    pub escalation_attempts: u32,
    /// The model knowledge agents prefer (a model table id or `<endpoint>:<model>`); empty
    /// prefers Emperor when it is installed. A model that is turned off, missing or not in the
    /// catalog falls back like a missing Emperor.
    #[serde(default)]
    pub knowledge_model: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_max_queue_wait_s() -> u32 {
    120
}

fn default_score_mtok() -> f64 {
    0.02
}

fn default_wait_usd_per_min() -> f64 {
    0.05
}

fn default_deadline_tokens() -> u32 {
    2_000
}

fn default_long_context_tokens() -> u32 {
    100_000
}

fn default_escalation_attempts() -> u32 {
    0
}

pub(super) fn default_true() -> bool {
    true
}

impl Default for RoutingSettings {
    fn default() -> Self {
        RoutingSettings {
            prefer: Preference::default(),
            rules: Vec::new(),
            builtin_rules: true,
            builtin_cpu_lane: true,
            max_queue_wait_s: default_max_queue_wait_s(),
            cost_score: false,
            score_mtok: default_score_mtok(),
            wait_usd_per_min: default_wait_usd_per_min(),
            deadline_tokens: default_deadline_tokens(),
            long_context_tokens: default_long_context_tokens(),
            escalation_attempts: default_escalation_attempts(),
            knowledge_model: String::new(),
        }
    }
}

/// Task tags the built-in rules send to small local models.
pub(crate) const MENIAL_TAGS: [&str; 5] = ["refactor", "tests", "ui", "format", "docs"];

/// Task tags the built-in rules send to the CPU lane when it can take them.
pub(crate) const CPU_LANE_TAGS: [&str; 4] = ["critique", "review", "verify", "proof-check"];

/// Task tags the built-in rules send to cloud frontier models.
pub(crate) const HARD_TAGS: [&str; 5] = ["architecture", "math", "proof", "algorithm", "design"];

impl RoutingSettings {
    /// The built-in task-class rules, hard classes first so a task tagged with both a hard
    /// and a menial class counts as hard. Hard tags prefer cloud `frontier` models; menial
    /// tags prefer local models and keep the task's own tier. They are checked only when no
    /// entry of `rules` matched, and their location and tier floor are preferences: when no
    /// model fits, the tier floor is tried in every location, then the normal router chooses
    /// from every location at the task's own tier.
    pub fn builtin_rules() -> Vec<RoutingRule> {
        let class = |tag: &str, location, tier| RoutingRule {
            when_tag: Some(tag.to_string()),
            location: Some(location),
            tier,
            ..RoutingRule::default()
        };
        HARD_TAGS
            .iter()
            .map(|tag| class(tag, Location::Cloud, Some(Tier::Frontier)))
            .chain(
                MENIAL_TAGS
                    .iter()
                    .map(|tag| class(tag, Location::Local, None)),
            )
            .collect()
    }

    /// The built-in rules preferring the CPU lane for work that can wait: checked after the
    /// task-class rules, and only when `builtin_cpu_lane` is on and none of `rules` matched.
    /// With no CPU-lane row that can take the task, routing carries on as if they were absent.
    pub fn cpu_lane_rules() -> Vec<RoutingRule> {
        CPU_LANE_TAGS
            .iter()
            .map(|tag| RoutingRule {
                when_tag: Some((*tag).to_string()),
                cpu_lane: true,
                ..RoutingRule::default()
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Preference {
    #[default]
    Cheapest,
    Local,
    Cloud,
}

impl Preference {
    pub fn as_str(self) -> &'static str {
        match self {
            Preference::Cheapest => "cheapest",
            Preference::Local => "local",
            Preference::Cloud => "cloud",
        }
    }
}

/// A delegation rule, written as `[[routing.rules]]`. Absent conditions match every task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct RoutingRule {
    /// Matches tasks asking for exactly this tier.
    #[serde(default)]
    pub when_tier: Option<Tier>,
    /// Matches tasks carrying this tag.
    #[serde(default)]
    pub when_tag: Option<String>,
    /// Restricts matching tasks to local or cloud models.
    #[serde(default)]
    pub location: Option<Location>,
    /// Raises the task's minimum tier to at least this one.
    #[serde(default)]
    pub tier: Option<Tier>,
    /// Model table ids to use, in order of preference.
    #[serde(default, rename = "use")]
    pub use_models: Vec<String>,
    /// Capabilities every model chosen for a matching task must have (`vision`, `tools`,
    /// `long_context`); a model without one is skipped, with a reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub require: Vec<Capability>,
    /// Prefer a model pinned to the CPU lane (`placement = "cpu"`) that can take the task now;
    /// when none can, the usual choice applies.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cpu_lane: bool,
    /// Model table ids to retry a failed task on, in order, one per escalation attempt; when
    /// they run out the next tier up is used.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub escalate: Vec<String>,
    /// Not written: set by the daemon when the model table says every `use` model is local,
    /// which it still says of a model that is switched off.
    #[serde(skip)]
    pub local_only: bool,
}

/// What a model must be able to do for a task to be sent to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Reads images; a model table row declares it with the tag `vision`.
    Vision,
    /// Calls tools; every model has it unless its row carries the tag `no-tools`.
    Tools,
    /// Reads at least `routing.long_context_tokens` per request.
    LongContext,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::Vision => "vision",
            Capability::Tools => "tools",
            Capability::LongContext => "long_context",
        }
    }
}

/// How capable a model is; tasks ask for a minimum tier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Basic,
    #[default]
    Standard,
    Strong,
    Frontier,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Basic => "basic",
            Tier::Standard => "standard",
            Tier::Strong => "strong",
            Tier::Frontier => "frontier",
        }
    }
}

impl std::str::FromStr for Tier {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "basic" => Ok(Tier::Basic),
            "standard" => Ok(Tier::Standard),
            "strong" => Ok(Tier::Strong),
            "frontier" => Ok(Tier::Frontier),
            other => Err(format!(
                "unknown tier {other:?}; use basic, standard, strong, or frontier"
            )),
        }
    }
}
