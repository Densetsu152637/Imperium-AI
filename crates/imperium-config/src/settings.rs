use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use imperium_api::{Effort, Pricing};
use serde::{Deserialize, Serialize};

use crate::SecretName;
use crate::local_models::{ContextLimit, LocalModelSettings, TableOverride};

/// Built-in defaults: the first configuration layer.
pub(crate) const DEFAULTS: &str = r#"
[daemon]
# Port for the local WebSocket listener; 0 picks a free port at each start.
port = 0
# Also serve the daemon on a local socket (a Unix domain socket, or a Windows named pipe) that
# only your user can open. On by default: the `imperium` command needs it for evaluation runs
# (`imperium run --headless`) and the desktop app for plugin approvals; it also lets an SSH
# forward reach the daemon. The token is still required.
socket = true
# Run as a server (the container image sets it with IMPERIUM_DAEMON__SERVER=true, which no
# config.toml overrides): the desktop-only features (plugin approvals, turning auto-merge on,
# trust and prompt grants of mods) and the container tier are refused, and clients are told.
server = false
# Where the local socket's folder is, on Unix (unset: `<data>/ipc`). A folder you choose must
# already be yours, a real folder (not a link) and mode 0700, or the daemon refuses to start; it
# then also holds `endpoint.json`, which `imperium remote connect --server-dir` reads. The server
# image sets it (IMPERIUM_DAEMON__SOCKET_DIR). Read only from your own config.toml and the
# environment.
# socket_dir = "/run/imperium"

[secrets]
# Where secrets are kept: "auto" (the OS keychain, or the encrypted file where there is none) or
# "directory" (read-only files in `directory`, as Docker secrets are; every write is refused).
# Read only from your own config.toml and the environment (IMPERIUM_SECRETS__STORE), never from
# a project's files. The server image sets "directory".
store = "auto"
# The folder `store = "directory"` reads: the secret named `x` is the file `<directory>/x`.
directory = "/run/secrets"

[remote.tls]
# The remote TLS listener (docs/02-architecture.md#remote-tls-listener): serves JSON-RPC on
# `/rpc` over TLS 1.3 to clients holding the remote token. Off unless `listen` is set, such as
# "127.0.0.1:7443". Every key here is read only from your own config.toml and the environment.
# listen = "127.0.0.1:7443"
# Allows a `listen` address other computers can reach (the server image's compose override
# sets it, because the container's own interface is not the host's).
allow_non_loopback = false
# The secret holding the token clients present: at least 32 bytes, or the listener stays off.
token_secret = "imperium-remote-token"
# The secrets holding an operator's PEM certificate (chain) and key. Without both, the daemon
# makes a P-256 key and a self-signed certificate under `<data>/tls/` and keeps them.
cert_secret = "imperium-tls-cert"
key_secret = "imperium-tls-key"

[api.openai_compatible]
# Serve the local models (and the hosted ones listed in `expose`) to other tools as an
# OpenAI-compatible API on `bind`:`port`. Off by default.
enabled = false
# Port to listen on; 0 means none is chosen yet: a free one is picked and saved when the API is
# first enabled.
port = 0
# Address to listen on. Only loopback addresses are accepted unless `allow_lan` is true.
bind = "127.0.0.1"
# Most calls the API serves at once (running or queued behind a model); one more is refused
# with a 429 so a runaway client cannot pile up work.
max_concurrent = 4
# Allows a `bind` that is not loopback, which lets other machines on the network use the API
# with its token over plain HTTP. Risky: leave it off unless you know the network is trusted.
allow_lan = false
# Specs (`<endpoint>:<model>`) of hosted models that other tools may use with your keys and money.
# Local models need no entry; nothing hosted is served unless listed here.
expose = []

[policy]
# The root agent's personality: the id of a file in <config>/personalities/ or a workflow pack's
# personalities/ folder, such as luxion. "none" (or empty) turns personalities off. An id that
# is not found falls back to this default.
personality = "marcus_aurelius"

[agents]
# Model calls an agent may make in one turn before it stops; 0 is no cap.
max_steps = 0
# Watch each turn for an agent going round in circles: the first detection tells it to change
# approach, the second ends the turn.
loop_detection = true
# How many times the same call (with the same result), cycle of calls, or reply must repeat.
loop_repeat_limit = 3
# How many recent calls the same-call check looks at.
loop_window = 12
# Sessions active within this many days continue after the daemon restarts.
resume_days = 7

[runtime.llamacpp]
# Runtime pack: auto, cpu, vulkan, cuda12, cuda13, rocm, or metal. custom_path overrides it.
backend = "auto"
# With no runtime installed and no custom_path, use a llama-server already on this machine (on
# PATH or in a llama.cpp build in the home folder) that starts and takes the flags Imperium passes.
find_existing = true
# With no usable llama-server (or only a CPU build on a machine with a GPU), offer llama.cpp's
# official build for this machine the first time a local model is needed. It is only offered:
# nothing is downloaded until you approve it (Local models, or `imperium runtime install`).
auto_install = true
# Updates of a llama-server installed by a package manager (winget, scoop, Chocolatey, Homebrew)
# when it is older than the llama.cpp release Imperium pins: off, ask (offer an Update button),
# or auto (run the package manager's upgrade while no model is loaded from it).
update_external = "ask"
# Look for a newer llama.cpp release once a day (a small request to GitHub, only while local
# models are on) and show "update available" in `imperium runtime status` and Local models.
# Nothing is downloaded by a check; `imperium runtime update` and the Update button ask first.
check_updates = true
# Use this user's own llama.cpp builds (in the data folder) before the machine-wide install. Off:
# a machine-wide build, once installed by an administrator, serves every account.
prefer_user_build = false
# Seconds a loaded model may sit unused before it is unloaded.
idle_unload_s = 900
# Most tokens one agent may use on a local model: "auto" (what the model was trained for, capped
# to what fits in free memory beside its weights) or a number of tokens (per-model override:
# [runtime.llamacpp.models."<id>"]). The KV pool starts small and grows on demand up to it.
context = "auto"
# Deprecated: with a fixed context, the starting KV pool is context x parallel (at most 16384).
# Slots (calls decoded at once; also written max_slots) are set by `slots` (default: the larger
# of 16 and parallel). They share one KV pool and reserve none of their own; no number of sessions is
# capped.
parallel = 2
# slots = 16
# Fixes the tokens of KV cache all slots of a model share, so it never grows (default: start at
# 16384 and grow on demand).
# pool_tokens = 65536
# KV cache type of keys and values: f32, f16, bf16, q8_0, q4_0, q4_1, iq4_nl, q5_0, or q5_1.
cache_type = "f16"
# Flash attention: auto, on, or off.
flash_attn = "auto"
# Most tokens one local reply may generate before it is retried without a cap; 0 = no cap.
max_output_tokens = 8192
# System memory kept free for everything else when placing models.
ram_headroom_mb = 2048
# Host memory (MiB) for llama.cpp's prompt cache, which keeps the prompts of agents that lost
# their slot to another so they are restored instead of read again. It is capped to the memory
# left after the model and the models loaded beside it, counts against the budget, and 0 turns
# it off.
cache_ram_mb = 8192
# Disk (MiB) for the slots of models swapped out to make room for another, so an agent's context
# is restored instead of read again when its model comes back. Oldest files go first, starting
# with the session holding the most; 0 turns saving off.
swap_cache_mb = 8192
# Seconds a model with an agent mid-turn on it stays loaded before a model another agent has
# been waiting for may swap it out; a model nothing is waiting for can go at once.
min_residency_s = 30
# Swaps allowed per minute; beyond it, a call for a model that does not fit beside the loaded
# ones waits for the minute to move on, and routing sends new work to a hosted model. 0 turns
# swapping off: such a call fails at once.
max_swaps_per_min = 6
# Idle models are swapped out for a model that fits beside them only when it gets this many
# times the GPU memory alone; 1.0 swaps whenever it gets more, so subagents run fully on the GPU.
swap_gain = 2.0
# Re-plan each running llama.cpp model's GPU offload as VRAM frees up: a model started with some
# layers on the CPU restarts with more (or all) on the GPU once the room is there and its calls
# have drained. Never moves layers off the GPU; at most one upgrade per model per 5 minutes.
gpu_rebalance = true
# Longest a call waits for room or a slot on a local model before it fails.
max_wait_s = 600

[plugins.marketplaces.claude-plugins-official]
# Anthropic's official plugin marketplace (see docs/06-extensibility.md#plugin-marketplaces).
# Listed without any download; its clone is made on the first browse or refresh. The name is
# reserved for this source in every layer: turn it off with `enabled = false`, never repoint it.
source = "anthropics/claude-plugins-official"
"#;

/// Typed view of the merged configuration. Keys this build does not know are ignored, so a
/// config written for a newer version still loads.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Settings {
    pub daemon: DaemonSettings,
    pub agents: AgentSettings,
    #[serde(default)]
    pub models: ModelSettings,
    /// OpenAI-compatible endpoints by id.
    #[serde(default)]
    pub endpoints: BTreeMap<String, EndpointSettings>,
    #[serde(default)]
    pub routing: RoutingSettings,
    pub runtime: RuntimeSettings,
    #[serde(default)]
    pub hardware: HardwareSettings,
    /// `[gpu]`: compute clock profiles while a GPU job runs (see docs/plans/gpu-clock-profiles.md).
    #[serde(default)]
    pub gpu: GpuSettings,
    #[serde(default)]
    pub mcp: McpSettings,
    #[serde(default)]
    pub extensions: ExtensionSettings,
    /// `[plugins]`: plugin marketplaces (see docs/06-extensibility.md#plugin-marketplaces).
    #[serde(default)]
    pub plugins: PluginSettings,
    #[serde(default)]
    pub memory: MemorySettings,
    #[serde(default)]
    pub workflow: WorkflowSettings,
    /// `[policy]`: the root agent's personality (see docs/08-agent-policy.md#personalities).
    #[serde(default)]
    pub policy: PolicySettings,
    #[serde(default)]
    pub github: GithubSettings,
    /// `[secrets]`: which store holds secrets.
    #[serde(default)]
    pub secrets: SecretsSettings,
    #[serde(default)]
    pub isolation: IsolationSettings,
    #[serde(default)]
    pub web: WebSettings,
    #[serde(default)]
    pub pets: PetSettings,
    #[serde(default)]
    pub media: MediaSettings,
    /// `[voice]`: where push-to-talk speech is transcribed (see docs/07).
    #[serde(default)]
    pub voice: VoiceSettings,
    #[serde(default)]
    pub phone: PhoneSettings,
    /// `[remote.tls]`: the remote TLS listener (see docs/02).
    #[serde(default)]
    pub remote: RemoteSettings,
    /// `[api.openai_compatible]`: the local API server for other tools (see docs/04).
    #[serde(default)]
    pub api: ApiSettings,
    #[serde(default)]
    pub resume: ResumeSettings,
    /// How busy the machine must be before autonomous work yields (see docs/14).
    #[serde(default)]
    pub load: LoadSettings,
    /// `[initiative]`: how often and how far environments' persistent agents act on their own
    /// (see docs/14).
    #[serde(default)]
    pub initiative: InitiativeSettings,
    #[serde(default)]
    pub sessions: SessionSettings,
    /// `[worktrees]`: where git worktrees go, what they are named and made from, and when they
    /// are cleaned up (see docs/14-projects-and-automation.md#worktrees).
    #[serde(default)]
    pub worktrees: WorktreeSettings,
    /// `[workspaces]`: where each environment's working folder lives (see docs/10).
    #[serde(default)]
    pub workspaces: WorkspacesSettings,
    /// `[context]`: when agents compact their conversations (see docs/03).
    #[serde(default)]
    pub context: ContextSettings,
    /// `[harness]`: aids for small models (see docs/03-agent-engine.md#harness-aids-for-small-models).
    #[serde(default)]
    pub harness: HarnessSettings,
    /// `[ratio]`: harnesses written in Ratio. Off unless the user's
    /// own config turns it on; an environment's config can only turn it off.
    #[serde(default)]
    pub ratio: RatioSettings,
    /// `[escalation]`: the user's opt-in to a takeover of a subagent task that keeps being
    /// rejected (see docs/03-agent-engine.md#escalation-takeover). Nothing is bound by default;
    /// read only from the user's own `config.toml`.
    #[serde(default)]
    pub escalation: EscalationSettings,
    /// `[knowledge]`: knowledge agents, subagents kept so others can ask them questions (see
    /// docs/21-knowledge-agents.md).
    #[serde(default)]
    pub knowledge: KnowledgeSettings,
    /// `[attachments]`: describing images for models that cannot see them (see docs/07).
    #[serde(default)]
    pub attachments: AttachmentSettings,
    /// `[permissions]`: path grants and rules for every environment (see docs/05).
    #[serde(default)]
    pub permissions: crate::PermissionSettings,
    /// `[budgets]`: token and cost budgets with alerts (see docs/10, Budgets).
    #[serde(default)]
    pub budgets: crate::BudgetSettings,
    /// `[[projects]]`: per-project settings, such as the project agent.
    #[serde(default)]
    pub projects: Vec<ProjectSettings>,
    /// `[[schedules]]`: tasks the daemon runs on a timetable (see docs/14).
    #[serde(default)]
    pub schedules: Vec<ScheduleSettings>,
    /// `[[hooks]]`: commands run at points in a session (see docs/06-extensibility.md#hooks).
    #[serde(default)]
    pub hooks: Vec<HookSettings>,
    /// `[terminal]`: the desktop app's terminal panes (see docs/10-configuration.md#implemented-settings).
    /// Read from the user's own layers only: an environment's `.imperium/config.toml` cannot
    /// set it.
    #[serde(default)]
    pub terminal: TerminalSettings,
    /// `[limits]`: caps on every process Imperium starts. Only the user's own layers raise a
    /// cap; an environment's file and `IMPERIUM_LIMITS__*` variables can only lower one (see
    /// docs/05-tools-and-isolation.md#resource-caps-implemented-in-part).
    #[serde(default)]
    pub limits: crate::LimitsSettings,
}

impl Settings {
    /// Whether the settings show local models set up on purpose: a model folder or download
    /// folder, a local model of the model table, per-model llama.cpp settings, a custom
    /// `llama-server`, or a local default model. The migration writes `models.local.enabled`
    /// as true for a user with any of these (or a non-empty download folder); until it has run
    /// (`models.local.migrated`), a config with none of the switch set is read the same way.
    pub fn has_local_setup(&self) -> bool {
        let models = &self.models;
        !models.folders.is_empty()
            || models.download_dir.is_some()
            || !self.runtime.llamacpp.models.is_empty()
            || self.runtime.llamacpp.custom_path.is_some()
            || models
                .catalog
                .iter()
                .any(|entry| entry.location == Location::Local || is_local_spec(&entry.spec))
            || models.default.as_deref().is_some_and(is_local_spec)
    }
}

/// The terminals the daemon runs for the desktop app's Terminal panel.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TerminalSettings {
    /// Off refuses every new terminal.
    pub enabled: bool,
    /// The program and its arguments; empty picks the account's shell (Unix) or PowerShell
    /// (Windows). A bare program name is looked up on `PATH`, skipping relative entries and
    /// entries inside the session's folders.
    pub shell: Vec<String>,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            shell: Vec::new(),
        }
    }
}

/// The endpoint id that names models served by the supervised llama.cpp runtime, as in
/// `llamacpp:<local model id>`.
pub const LLAMACPP_ENDPOINT: &str = "llamacpp";

/// The endpoint id that names Hugging Face models served by supervised vLLM, as in
/// `vllm:<folder name>`.
pub const VLLM_ENDPOINT: &str = "vllm";

/// The endpoint id that names NCM models (Princeps) served by a supervised `ncm-server`, as in
/// `ncm:<weight file stem>`.
pub const NCM_ENDPOINT: &str = "ncm";

/// The endpoint ids of the runtimes the daemon supervises: a spec on one of them names a local
/// model in `models.folders`.
pub const LOCAL_ENDPOINTS: [&str; 3] = [LLAMACPP_ENDPOINT, VLLM_ENDPOINT, NCM_ENDPOINT];

/// Whether `endpoint` is one of [`LOCAL_ENDPOINTS`].
pub fn is_local_endpoint(endpoint: &str) -> bool {
    LOCAL_ENDPOINTS.contains(&endpoint)
}

/// Why `isolation.tier = "container"` is refused in server mode (`daemon.server`).
pub const CONTAINER_TIER_ON_SERVER: &str = "isolation.tier = \"container\" is unavailable on a \
     server (daemon.server): it needs the Docker socket, which is root on the host; use \"os\" or \
     \"policy\"";

impl Settings {
    /// Checks rules that span keys: model table ids are unique, and routing rules name models
    /// that exist in the table.
    pub fn validate(&self) -> Result<(), String> {
        self.budgets.validate()?;
        self.limits.validate()?;
        self.worktrees.validate()?;
        self.sessions.validate_worktree_dir()?;
        if let Some((id, _)) = self
            .endpoints
            .iter()
            .find(|(_, endpoint)| endpoint.base_url.trim().is_empty())
        {
            return Err(format!("endpoints.{id}: base_url is required"));
        }
        let mut lowered = std::collections::BTreeSet::new();
        for name in self.plugins.marketplaces.keys() {
            if !crate::valid_marketplace_name(name) {
                return Err(format!(
                    "plugins.marketplaces.{name}: a marketplace name is 1-64 letters, digits, \
                     '.', '_' or '-', not starting or ending with a dot"
                ));
            }
            if name != OFFICIAL_MARKETPLACE && name.eq_ignore_ascii_case(OFFICIAL_MARKETPLACE) {
                return Err(format!(
                    "plugins.marketplaces.{name}: the name is reserved for the official \
                     marketplace, in any letter case"
                ));
            }
            if !lowered.insert(name.to_ascii_lowercase()) {
                return Err(format!(
                    "plugins.marketplaces.{name}: another marketplace has this name apart from \
                     letter case"
                ));
            }
        }
        if let Some(official) = self.plugins.marketplaces.get(OFFICIAL_MARKETPLACE)
            && !same_marketplace_source(&official.source, OFFICIAL_MARKETPLACE_SOURCE)
        {
            return Err(format!(
                "plugins.marketplaces.{OFFICIAL_MARKETPLACE}: the name is reserved for \
                 {OFFICIAL_MARKETPLACE_SOURCE}; it can be turned off with enabled = false, not \
                 pointed at another source"
            ));
        }
        for reserved in LOCAL_ENDPOINTS {
            if self.endpoints.contains_key(reserved) {
                return Err(format!(
                    "endpoints.{reserved} is reserved for local models in models.folders"
                ));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.models.catalog {
            if !seen.insert(entry.id.as_str()) {
                return Err(format!("models.catalog: id {:?} is used twice", entry.id));
            }
            let served_locally = entry
                .spec
                .split_once(':')
                .is_some_and(|(endpoint, _)| is_local_endpoint(endpoint));
            if served_locally && entry.location != Location::Local {
                return Err(format!(
                    "models.catalog: {:?} runs on this machine, so its location must be local",
                    entry.id
                ));
            }
            if entry.placement == ModelPlacement::Cpu {
                if entry.location != Location::Local {
                    return Err(format!(
                        "models.catalog: {:?} has placement = \"cpu\", which needs location = \"local\"",
                        entry.id
                    ));
                }
                if entry.llamacpp_model().is_none() {
                    return Err(format!(
                        "models.catalog: {:?} has placement = \"cpu\", which needs a llama.cpp model (spec = \"{LLAMACPP_ENDPOINT}:<id>\"), not {:?}",
                        entry.id, entry.spec
                    ));
                }
            } else if let Some(key) = entry.lane_key_set() {
                return Err(format!(
                    "models.catalog: {:?} sets {key}, which only applies to placement = \"cpu\"",
                    entry.id
                ));
            }
            for (key, value) in [
                ("parallel", entry.parallel.map(u64::from)),
                ("context", entry.context.map(u64::from)),
                ("max_wait_s", entry.max_wait_s),
            ] {
                if value == Some(0) {
                    return Err(format!(
                        "models.catalog: {:?} needs {key} of at least 1",
                        entry.id
                    ));
                }
            }
        }
        for pinned in self
            .models
            .catalog
            .iter()
            .filter(|entry| entry.placement == ModelPlacement::Cpu)
        {
            if let Some(other) =
                self.models.catalog.iter().find(|entry| {
                    entry.spec == pinned.spec && entry.placement != ModelPlacement::Cpu
                })
            {
                return Err(format!(
                    "models.catalog: {:?} and {:?} name the same model {:?}, so both must use placement = \"cpu\" or neither",
                    pinned.id, other.id, pinned.spec
                ));
            }
            // The model is served once, so rows naming it cannot ask for different shapes.
            if let Some(other) = self.models.catalog.iter().find(|entry| {
                entry.spec == pinned.spec
                    && (entry.parallel, entry.context, entry.max_wait_s)
                        != (pinned.parallel, pinned.context, pinned.max_wait_s)
            }) {
                return Err(format!(
                    "models.catalog: {:?} and {:?} name the same model {:?} with different parallel, context, or max_wait_s; a model is served once, so set them the same",
                    pinned.id, other.id, pinned.spec
                ));
            }
        }
        for (key, value) in [
            ("routing.score_mtok", self.routing.score_mtok),
            ("routing.wait_usd_per_min", self.routing.wait_usd_per_min),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(format!(
                    "{key} must be zero or more (a finite number), not {value}"
                ));
            }
        }
        for (index, rule) in self.routing.rules.iter().enumerate() {
            if let Some(unknown) = rule
                .use_models
                .iter()
                .find(|id| !seen.contains(id.as_str()))
            {
                return Err(format!(
                    "routing.rules[{index}]: {unknown:?} is not an id in models.catalog"
                ));
            }
            if let Some(unknown) = rule.escalate.iter().find(|id| !seen.contains(id.as_str())) {
                return Err(format!(
                    "routing.rules[{index}].escalate: {unknown:?} is not an id in models.catalog"
                ));
            }
        }
        let mut schedule_ids = std::collections::BTreeSet::new();
        for schedule in &self.schedules {
            if !schedule_ids.insert(schedule.id.as_str()) {
                return Err(format!("schedules: id {:?} is used twice", schedule.id));
            }
            let triggers = [
                &schedule.trigger.cron,
                &schedule.trigger.every,
                &schedule.trigger.at,
            ];
            if triggers.iter().filter(|t| t.is_some()).count() != 1 {
                return Err(format!(
                    "schedules.{}: set exactly one of trigger.cron, trigger.every, or trigger.at",
                    schedule.id
                ));
            }
            let action = &schedule.action;
            if action.project.as_os_str().is_empty() == action.environment.is_none() {
                return Err(format!(
                    "schedules.{}: set exactly one of action.project or action.environment",
                    schedule.id
                ));
            }
            if action.to_agent.is_some() && (action.agent.is_none() || action.environment.is_none())
            {
                return Err(format!(
                    "schedules.{}: action.to_agent needs action.agent and action.environment",
                    schedule.id
                ));
            }
            let kinds = [&action.prompt, &action.command, &action.agent];
            if kinds.iter().filter(|kind| kind.is_some()).count() != 1 {
                return Err(format!(
                    "schedules.{}: set exactly one of action.prompt, action.command, or action.agent",
                    schedule.id
                ));
            }
        }
        for (index, project) in self.projects.iter().enumerate() {
            if project.path.as_os_str().is_empty() == project.environment.is_none() {
                return Err(format!(
                    "projects[{index}]: set exactly one of path or environment"
                ));
            }
        }
        if !matches!(
            self.resume.mode.as_str(),
            "wait_for_reset" | "at_time" | "retry_every" | "stop"
        ) {
            return Err("resume.mode must be wait_for_reset, at_time, retry_every, or stop".into());
        }
        if self.resume.mode == "at_time" && self.resume.at_time.is_none() {
            return Err("resume.at_time (HH:MM) is needed when resume.mode = \"at_time\"".into());
        }
        if !matches!(
            self.web.search.as_str(),
            "none" | "searxng" | "brave" | "tavily" | "kagi" | "exa"
        ) {
            return Err("web.search must be none, searxng, brave, tavily, kagi, or exa".into());
        }
        if let Some(name) = self.web.search_fallback.iter().find(|name| {
            !matches!(
                name.as_str(),
                "searxng" | "brave" | "tavily" | "kagi" | "exa"
            )
        }) {
            return Err(format!(
                "web.search_fallback has {name:?}; each entry must be searxng, brave, tavily, kagi, or exa"
            ));
        }
        if self.web.cache_ttl_s > 30 * 24 * 3600 {
            return Err("web.cache_ttl_s must be at most 2592000 (30 days)".into());
        }
        if self.web.download_max_mb > 4096 {
            return Err("web.download_max_mb must be at most 4096 (4 GB)".into());
        }
        if let Some(dir) = &self.web.download_dir
            && !dir.as_os_str().is_empty()
            && !dir.is_absolute()
        {
            return Err("web.download_dir must be an absolute folder (or empty)".into());
        }
        if !matches!(self.voice.local.gpu.as_str(), "auto" | "off") {
            return Err("voice.local.gpu must be auto or off".into());
        }
        if self.voice.local.language.trim().is_empty() {
            return Err("voice.local.language must be a language code or auto".into());
        }
        for arg in &self.voice.local.extra_args {
            let name = arg.split('=').next().unwrap_or_default();
            if matches!(
                name,
                "--inference-path" | "--host" | "--port" | "-m" | "--model"
            ) {
                return Err(format!(
                    "voice.local.extra_args may not set {name}: the daemon chooses the model, \
                     address and route itself (use voice.local.model)"
                ));
            }
        }
        if self.voice.local.start_timeout_s == 0 {
            return Err("voice.local.start_timeout_s must be at least 1".into());
        }
        if !matches!(self.web.robots.as_str(), "respect" | "off") {
            return Err("web.robots must be respect or off".into());
        }
        if !matches!(self.web.robots_unreachable.as_str(), "allow" | "deny") {
            return Err("web.robots_unreachable must be allow or deny".into());
        }
        if !matches!(self.isolation.tier.as_str(), "policy" | "os" | "container") {
            return Err("isolation.tier must be policy, os, or container".into());
        }
        if !matches!(self.isolation.os_backend.as_str(), "bwrap" | "landlock") {
            return Err("isolation.os_backend must be bwrap or landlock".into());
        }
        if self.daemon.server && self.isolation.tier == "container" {
            return Err(CONTAINER_TIER_ON_SERVER.into());
        }
        if !matches!(self.github.autofix.push.as_str(), "ask" | "auto") {
            return Err("github.autofix.push must be ask or auto".into());
        }
        if !matches!(
            self.github.automerge.default_method.as_str(),
            "squash" | "merge" | "rebase"
        ) {
            return Err("github.automerge.default_method must be squash, merge or rebase".into());
        }
        if let Some(dir) = &self.models.download_dir
            && !dir.is_absolute()
        {
            return Err(format!(
                "models.download_dir must be an absolute path, not {:?}",
                dir.display().to_string()
            ));
        }
        self.runtime.ncm.validate()?;
        self.escalation.validate()?;
        let swap_gain = self.runtime.llamacpp.swap_gain;
        if !swap_gain.is_finite() || swap_gain < 1.0 {
            return Err(format!(
                "runtime.llamacpp.swap_gain must be a number of at least 1.0, not {swap_gain}"
            ));
        }
        for (name, server) in &self.mcp.servers {
            if server.command.is_some() == server.url.is_some() {
                return Err(format!(
                    "mcp.servers.{name}: set exactly one of command or url"
                ));
            }
        }
        self.validate_models()
    }
}

/// GitHub watching and auto-fix (see docs/14-projects-and-automation.md#github-auto-fix).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
pub struct GithubSettings {
    #[serde(default)]
    pub watch: Vec<GithubWatch>,
    #[serde(default)]
    pub autofix: AutofixSettings,
    /// Ids of environments whose sessions keep `gh`'s login: their commands keep `GH_TOKEN`,
    /// `GITHUB_TOKEN` and `GH_CONFIG_DIR`, and the OS sandbox does not hide `gh`'s config folder.
    /// Empty (the default) for every other environment (docs/14, "GitHub auto-fix").
    #[serde(default)]
    pub session_gh: Vec<String>,
    #[serde(default)]
    pub automerge: AutomergeSettings,
    /// Where the daemon gets its GitHub token: `gh` (the `gh` login, then `GH_TOKEN` or
    /// `GITHUB_TOKEN`; the default) or `secret` (the secret `github.token`, which the server image
    /// sets). Read from the user's own config and the environment only.
    #[serde(default)]
    pub token_source: GithubTokenSource,
}

/// `github.token_source`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GithubTokenSource {
    /// `gh auth token`, then `GH_TOKEN` or `GITHUB_TOKEN`.
    #[default]
    Gh,
    /// The secret named [`GITHUB_TOKEN_SECRET`].
    Secret,
}

/// The secret `github.token_source = "secret"` reads.
pub const GITHUB_TOKEN_SECRET: &str = "github.token";

/// `[secrets]`: which store holds secrets (see docs/10-configuration.md#directory-secrets).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SecretsSettings {
    /// `auto` (today's behaviour) or `directory` (read-only files, as Docker secrets).
    pub store: SecretsStore,
    /// The folder of the `directory` store.
    pub directory: PathBuf,
}

impl Default for SecretsSettings {
    fn default() -> Self {
        SecretsSettings {
            store: SecretsStore::Auto,
            directory: PathBuf::from("/run/secrets"),
        }
    }
}

/// `secrets.store`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretsStore {
    /// The OS keychain, or the encrypted file where there is none.
    #[default]
    Auto,
    /// One read-only file per secret in [`SecretsSettings::directory`].
    Directory,
}

/// `[github.automerge]`: whether the desktop app may ask GitHub to auto-merge a pull request, and
/// which merge method it offers first. Neither key turns auto-merge on for anything: only the
/// user's switch in the desktop app does. Read from the user's own config only (a project's
/// `.imperium` files are never merged as settings).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct AutomergeSettings {
    /// `false` refuses every request to turn auto-merge on.
    pub allowed: bool,
    /// `squash`, `merge` or `rebase`: preselected when the repository allows it.
    pub default_method: String,
}

impl Default for AutomergeSettings {
    fn default() -> Self {
        AutomergeSettings {
            allowed: true,
            default_method: "squash".into(),
        }
    }
}

/// One `[[github.watch]]` entry: a repository and the local clone fixes are made from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct GithubWatch {
    /// `owner/name`.
    pub repo: String,
    /// A local clone whose `origin` is the repository.
    pub project: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct AutofixSettings {
    pub enabled: bool,
    /// `ask` (default): pushes wait for approval; `auto` pushes without asking.
    pub push: String,
    pub max_attempts_per_pr: u32,
    pub poll_s: u64,
    /// Model for fix sessions; defaults to `models.default`.
    pub model: Option<String>,
    /// Which kinds of wake exist at all: `fix_ci`, `address_review`, `resolve_conflicts`. A pull
    /// request's own auto-fix switch then turns them on for that pull request; a wake needs
    /// both.
    pub responders: Vec<String>,
    /// `ask` (default): a reply to a review thread waits until the user approved its exact
    /// text; `auto` posts it without asking.
    pub comment: String,
    /// Replies the daemon posts per pull request per hour; more are held.
    pub comment_replies_per_hour: u32,
    /// What auto-fix wakes may spend per local day, in US dollars, counted over the model calls
    /// of their turns (models with prices only); `0` is no limit.
    pub budget_usd_per_day: f64,
}

impl Default for AutofixSettings {
    fn default() -> Self {
        AutofixSettings {
            enabled: false,
            push: "ask".into(),
            max_attempts_per_pr: 3,
            poll_s: 120,
            model: None,
            responders: vec![
                "fix_ci".into(),
                "address_review".into(),
                "resolve_conflicts".into(),
            ],
            comment: "ask".into(),
            comment_replies_per_hour: 6,
            budget_usd_per_day: 0.0,
        }
    }
}

/// `[context]`: how agents manage their context windows (see docs/03-agent-engine.md).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ContextSettings {
    /// Compact an agent's conversation mid-turn when the next model call would read this share
    /// of its model's context window (0.85 is 85%); 0 turns it off.
    pub auto_compact_at: f64,
}

impl Default for ContextSettings {
    fn default() -> Self {
        ContextSettings {
            auto_compact_at: 0.85,
        }
    }
}

/// `[knowledge]`: knowledge agents (see docs/21-knowledge-agents.md#settings).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct KnowledgeSettings {
    /// Whether agents may keep subagents as knowledge agents and ask them questions.
    pub enabled: bool,
    /// Most knowledge agents one session keeps.
    pub max_per_session: u32,
    /// Forks answering one knowledge agent's questions at once; a local model always uses 1.
    pub parallel_answers: u32,
    /// Most model calls one answer may make.
    pub answer_max_steps: u32,
    /// Most questions one agent may ask in one turn.
    pub max_questions_per_turn: u32,
    /// Share of the model's window kept free for answers when an agent is promoted (0.25 is
    /// 25%).
    pub answer_reserve: f64,
    /// Share of a local model's saved-slot cache the knowledge agents' slots may take (stage 2).
    pub slot_cache_share: f64,
    /// Share of a card's file sources that changed since they were read above which answers are
    /// marked degraded.
    pub stale_threshold: f64,
    /// Seconds a question waits for its answer unless the call asks for another time; a call
    /// may ask for at most 600.
    pub default_timeout_s: u32,
}

impl Default for KnowledgeSettings {
    fn default() -> Self {
        KnowledgeSettings {
            enabled: true,
            max_per_session: 4,
            parallel_answers: 2,
            answer_max_steps: 6,
            max_questions_per_turn: 20,
            answer_reserve: 0.25,
            slot_cache_share: 0.5,
            stale_threshold: 0.3,
            default_timeout_s: 300,
        }
    }
}

/// Whether a harness aid is on: `auto` turns it on for a root agent whose model runs on this
/// machine, which is the small model the aids are for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessMode {
    /// On when the root agent's model runs on this machine; off for hosted models.
    #[default]
    Auto,
    On,
    Off,
}

/// `[harness]`: aids that let a small model handle references and ambiguity (see
/// docs/03-agent-engine.md#harness-aids-for-small-models).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct HarnessSettings {
    /// Whether a small preprocessing call rewrites each message into a standalone prompt.
    pub dereference: HarnessMode,
    /// Most tokens the rewriting call may write.
    pub dereference_max_tokens: u32,
    /// Seconds the rewriting call may take before the original message is used.
    pub dereference_timeout_s: u64,
    /// Characters of earlier conversation the rewriting call reads.
    pub dereference_history_chars: u32,
    /// Keep the structured state (entities, goals, constraints) outside the free-text history
    /// and put it at the top of each turn; offers the root `update_state`.
    pub state: HarnessMode,
    /// Most characters the state may take when rendered; the oldest entries go first.
    pub state_max_chars: u32,
    /// Repeat the state at the top of a turn when its newest copy is this many user turns back,
    /// so a small model reads it near the end of its context; 0 repeats it only when it changes.
    pub state_reemit_turns: u32,
    /// Put the guidance of the ambiguity patterns that match a message at the top of its turn
    /// (see `imperium_protocol::patterns`).
    pub hints: HarnessMode,
    /// Offer the root `request_clarification` and tell it when to ask instead of guessing.
    pub clarify: HarnessMode,
    /// Confidence (0 to 1) below which the root agent is told to ask with
    /// `request_clarification` rather than guess.
    pub clarify_below: f64,
    /// Offer a small fixed tool list (the core file and command tools, `tool_search` and
    /// `call_tool`) and reach every other tool on demand, instead of sending every tool's
    /// schema on every call. `auto` is on for an agent whose
    /// own model runs on this machine. It stays `off` by default.
    pub tool_loading: HarnessMode,
    /// Tag the material each unit of work (a plan step, a finished subagent task) loads, so it
    /// can leave the conversation when the unit ends. `auto` is on for an agent whose own model
    /// runs on this machine, never for a knowledge agent. Off by default; with it off the
    /// conversation is unchanged. A project's files cannot set it (they ignore every
    /// `[harness]` key); an agent may only lower it (see [`HarnessSettings::narrows`]).
    pub task_scope: HarnessMode,
    /// Most tokens a scope's summary may take once the scope is ejected. A project's files
    /// cannot set it (they ignore every `[harness]` key); an agent may only lower it.
    pub task_scope_summary_tokens: u32,
    /// A scope whose results are smaller than this many tokens is not ejected: a summary would
    /// save little. A project's files cannot set it; an agent may only raise it (fewer scopes
    /// leave).
    pub task_scope_min_tokens: u32,
    /// Most MiB the scope store may take in all, for one session: it bounds what leaves the
    /// session. A project's files cannot set it; an agent may only lower it.
    pub task_scope_store_mib: u32,
    /// Most MiB one scope may take in the store; a scope past it is not ejected.
    /// [`HarnessSettings::task_scope_per_scope_bytes`] never reports more than the whole store.
    /// A project's files cannot set it; an agent may only lower it.
    pub task_scope_max_mib: u32,
    /// Save a tool result too large for the conversation to a file in the session's results
    /// folder and show the agent a preview and the path (docs/03-agent-engine.md#large-tool-results).
    pub result_spill: bool,
    /// The fewest characters of a tool result the conversation keeps whole before it is saved:
    /// the threshold is a sixteenth of the agent's context window in tokens (four characters
    /// each), never below this.
    pub result_spill_min_chars: u32,
    /// Think at `low` effort on a call that follows a tool result that worked, and at the
    /// session's effort on a turn's first call and after a failure (docs/04-models-and-routing.md#per-call-effort).
    /// Off by default: every call then carries the session's effort.
    pub adaptive_effort: bool,
    /// When a conversation reaches `context.auto_compact_at`, first replace the results of
    /// repeatable read-only tool calls (file reads, searches, fetches) from older turns with a
    /// short stub, and skip the summary when that frees enough room. Nothing changes below the
    /// compaction threshold.
    pub clear_stale_results: bool,
    /// How many of the latest user turns keep their tool results when stale ones are cleared
    /// (at least 1).
    pub clear_after_turns: u32,
    /// Most read-only file calls (`read_file`, `list_dir`, `glob`, `grep`) of one model step that
    /// run at the same time; 0 or 1 runs every call one after another. Results always go back
    /// in call order. Capped at 8.
    pub parallel_reads: u32,
    /// Offer the agent `run_script`: a short Python program whose functions are the agent's
    /// own tools, so it counts, filters and computes in a sandbox and only what it prints
    /// comes back. `auto` is on for an agent whose own model runs on this machine; a hosted
    /// model gets it only with `on`. Off by default, and not in the settings list yet.
    pub code_mode: HarnessMode,
    /// Most tool calls one program makes.
    pub script_calls: u32,
    /// Most requests of any kind (tool calls, name lookups, OS calls) one program makes.
    pub script_suspensions: u32,
    /// Seconds in all a program may wait for the user to answer its approval requests; the
    /// pending request and every later one in the program are then denied.
    pub script_approval_wait_secs: u64,
    /// Seconds of interpreter time a program may use (time spent waiting on tools is not
    /// counted).
    pub script_exec_secs: u32,
    /// Seconds a program may run in all, not counting its waits for approvals; the time its
    /// tool calls take counts, and a call still running when it runs out is stopped.
    pub script_wall_secs: u64,
    /// Memory limit of a program's interpreter, in MiB.
    pub script_memory_mb: u32,
    /// Programs that run at once across the daemon; others wait for a free worker. Read once,
    /// when the first session uses code mode: a change takes effect after a daemon restart.
    pub script_workers: u32,
    /// Most characters of a program's printed output that go back to the model.
    pub script_output_chars: u32,
    /// Longest program the engine accepts, in characters.
    pub script_code_chars: u32,
    /// `[harness.settings."<package>"]`: short text values a Ratio package reads with
    /// `meta.setting(key)`, by its qualified name (`user:consul`); from the user's own
    /// configuration only.
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
    /// The harness new sessions run: `native` (or unset), a harness profile, a package name or
    /// the absolute path of a `.ratio` file. Needs `ratio.enabled`; the user's own to set.
    pub select: Option<String>,
    /// The packages a model may name (patterns such as `std:*`), the user's own to set.
    pub offered: Vec<String>,
}

impl Default for HarnessSettings {
    fn default() -> Self {
        HarnessSettings {
            dereference: HarnessMode::Auto,
            dereference_max_tokens: 400,
            dereference_timeout_s: 20,
            dereference_history_chars: 6000,
            state: HarnessMode::Auto,
            state_max_chars: 1200,
            state_reemit_turns: 8,
            hints: HarnessMode::Auto,
            clarify: HarnessMode::Auto,
            clarify_below: 0.7,
            tool_loading: HarnessMode::Off,
            task_scope: HarnessMode::Off,
            task_scope_summary_tokens: 300,
            task_scope_min_tokens: 1_500,
            task_scope_store_mib: 512,
            task_scope_max_mib: 64,
            result_spill: true,
            result_spill_min_chars: 4000,
            adaptive_effort: false,
            clear_stale_results: true,
            clear_after_turns: 2,
            parallel_reads: 4,
            code_mode: HarnessMode::Off,
            script_calls: 40,
            script_suspensions: 200,
            script_approval_wait_secs: 600,
            script_exec_secs: 10,
            script_wall_secs: 300,
            script_memory_mb: 256,
            script_workers: 8,
            script_output_chars: 6000,
            script_code_chars: 20_000,
            settings: BTreeMap::new(),
            select: None,
            offered: vec!["std:*".into()],
        }
    }
}

const MIB: u64 = 1024 * 1024;

impl HarnessSettings {
    /// Whether setting `key` to `value` (null: back to the default) only narrows what the
    /// task-scope settings let leave the session, so an agent may do it: `task_scope` no higher
    /// than now (`off` < `auto` < `on`), the summary size and the two store sizes no higher,
    /// the smallest scope to eject no lower. Any other key, or a value of another kind, is
    /// not a narrowing.
    pub fn narrows(&self, key: &str, value: &serde_json::Value) -> bool {
        let defaults = HarnessSettings::default();
        let number = |default: u32| -> Option<u32> {
            match value {
                serde_json::Value::Null => Some(default),
                other => other.as_u64().and_then(|n| u32::try_from(n).ok()),
            }
        };
        let rank = |mode: HarnessMode| match mode {
            HarnessMode::Off => 0,
            HarnessMode::Auto => 1,
            HarnessMode::On => 2,
        };
        match key {
            "harness.task_scope" => {
                let new = match value {
                    serde_json::Value::Null => Some(defaults.task_scope),
                    serde_json::Value::String(text) => match text.as_str() {
                        "off" => Some(HarnessMode::Off),
                        "auto" => Some(HarnessMode::Auto),
                        "on" => Some(HarnessMode::On),
                        _ => None,
                    },
                    _ => None,
                };
                new.is_some_and(|new| rank(new) <= rank(self.task_scope))
            }
            "harness.task_scope_summary_tokens" => number(defaults.task_scope_summary_tokens)
                .is_some_and(|new| new <= self.task_scope_summary_tokens),
            "harness.task_scope_store_mib" => number(defaults.task_scope_store_mib)
                .is_some_and(|new| new <= self.task_scope_store_mib),
            "harness.task_scope_max_mib" => number(defaults.task_scope_max_mib)
                .is_some_and(|new| new <= self.task_scope_max_mib),
            "harness.task_scope_min_tokens" => number(defaults.task_scope_min_tokens)
                .is_some_and(|new| new >= self.task_scope_min_tokens),
            _ => false,
        }
    }

    /// Most bytes the scope store may take for one session.
    pub fn task_scope_store_bytes(&self) -> u64 {
        u64::from(self.task_scope_store_mib) * MIB
    }

    /// Most bytes one scope may take in the store: `task_scope_max_mib`, never above the whole
    /// store.
    pub fn task_scope_per_scope_bytes(&self) -> u64 {
        u64::from(self.task_scope_max_mib)
            .min(u64::from(self.task_scope_store_mib))
            .saturating_mul(MIB)
    }
}

/// `[attachments]`: what happens to an attached image (or a scanned PDF's pages) when the
/// session's model cannot see images (see docs/07-desktop-ui.md#attachments-and-voice-input-implemented).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct AttachmentSettings {
    /// Describe images for a model without vision, with a vision-capable model, and give the
    /// description to the model in place of the image.
    pub describe: bool,
    /// The model that describes them: a model table `id` or `<endpoint>:<model>` spec of a row
    /// in the table, used as given: naming a hosted row sends the image to that provider even
    /// when the session's model runs on this machine. Unset, a row tagged `vision` is picked by
    /// the routing rules: on this machine when the session's model is local (an image never
    /// leaves it unasked), and in a hosted session possibly another provider's.
    pub describe_with: Option<String>,
    /// Most tokens one description may take.
    pub describe_max_tokens: u32,
    /// Seconds one description may take, a local model's loading included. A message's
    /// descriptions take twice this at most, and a model that timed out or failed is not asked
    /// again for the message's other images.
    pub describe_timeout_s: u64,
    /// Most images described for one message; the rest are noted as not described.
    pub describe_max_images: u32,
    /// Most characters of descriptions one message may carry in all.
    pub describe_max_chars: u32,
}

impl Default for AttachmentSettings {
    fn default() -> Self {
        AttachmentSettings {
            describe: true,
            describe_with: None,
            describe_max_tokens: 400,
            describe_timeout_s: 60,
            describe_max_images: 8,
            describe_max_chars: 6000,
        }
    }
}

/// The kinds of rejection a subagent task can collect (`agent_rejected`).
pub const ESCALATION_KINDS: [&str; 3] = ["approval_declined", "tool_failed", "critic_rejected"];

/// The most rejections `escalation.threshold` may name.
pub const ESCALATION_MAX_THRESHOLD: u32 = 10;

/// `[escalation]`: the binding of the escalation hook (docs/03, "Escalation takeover"). Every key
/// is the user's alone: it is read only from the user's own `config.toml` (the app settings file,
/// the environment, a project's files and an environment's config cannot set it), and changing
/// one needs a person's approval in every permission mode.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EscalationSettings {
    /// The harness profile that takes over a task, a name from the user's own agent files or the
    /// built-in profiles (never a project's or a plugin's). Empty (the default): nothing is bound
    /// and the engine behaves as if escalation did not exist.
    pub profile: String,
    /// The rejection kinds that count (`approval_declined`, `tool_failed`, `critic_rejected`).
    /// Default: `critic_rejected` only.
    pub kinds: Vec<String>,
    /// Counted rejections of one task within one turn that fire the hook. Default 2 (1 to 10).
    pub threshold: u32,
}

impl Default for EscalationSettings {
    fn default() -> Self {
        EscalationSettings {
            profile: String::new(),
            kinds: vec!["critic_rejected".into()],
            threshold: 2,
        }
    }
}

impl EscalationSettings {
    /// Whether the user bound escalation to a profile.
    pub fn bound(&self) -> bool {
        !self.profile.trim().is_empty()
    }

    fn validate(&self) -> Result<(), String> {
        for kind in &self.kinds {
            if !ESCALATION_KINDS.contains(&kind.as_str()) {
                return Err(format!(
                    "escalation.kinds names {kind:?}; the kinds are {}",
                    ESCALATION_KINDS.join(", ")
                ));
            }
        }
        if self.bound() && self.kinds.is_empty() {
            return Err(
                "escalation.kinds must name at least one kind when a profile is bound".into(),
            );
        }
        if !(1..=ESCALATION_MAX_THRESHOLD).contains(&self.threshold) {
            return Err(format!(
                "escalation.threshold must be between 1 and {ESCALATION_MAX_THRESHOLD}, not {}",
                self.threshold
            ));
        }
        Ok(())
    }
}

/// `[ratio]`: Ratio harnesses. Every key is the user's to set:
/// an environment's `.imperium/config.toml` can only narrow it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioSettings {
    /// Whether a non-native harness may run at all, headless runs included. Off by default
    /// until RatioHost's security review.
    pub enabled: bool,
    /// What happens at a package's trust sites (Ratio chapter 03): `allow`, `ask` or `deny`.
    pub trust: RatioTrust,
    /// Project folders whose `.imperium/harnesses/` load as `project:<name>`. Only the user's
    /// own configuration sets it: an environment's file cannot.
    pub trusted_projects: Vec<PathBuf>,
    /// Secrecy labels (Ratio chapter 03), opt-in.
    pub secrets: RatioSecrets,
    /// Path globs whose contents are secret.
    pub secret_paths: Vec<String>,
    /// Command prefixes whose output is secret.
    pub secret_commands: Vec<String>,
    /// `debug`, `info`, `warn` or `error`.
    pub log_level: String,
    /// The interpreter's limits for one turn of a harness.
    pub limits: RatioLimits,
    /// Packages a model writes during a session (Ratio chapter 07).
    pub authored: RatioAuthored,
    /// Most live harness positions streamed to a client per second (at most 60).
    pub live_view_rate: u32,
}

impl Default for RatioSettings {
    fn default() -> Self {
        RatioSettings {
            enabled: false,
            trust: RatioTrust::Ask,
            trusted_projects: Vec::new(),
            secrets: RatioSecrets::default(),
            secret_paths: Vec::new(),
            secret_commands: Vec::new(),
            log_level: "info".into(),
            limits: RatioLimits::default(),
            authored: RatioAuthored::default(),
            live_view_rate: 10,
        }
    }
}

/// `ratio.trust`: what a trust site does, from the loosest to the strictest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RatioTrust {
    Allow,
    #[default]
    Ask,
    Deny,
}

impl RatioTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            RatioTrust::Allow => "allow",
            RatioTrust::Ask => "ask",
            RatioTrust::Deny => "deny",
        }
    }

    pub fn parse(text: &str) -> Option<RatioTrust> {
        match text {
            "allow" => Some(RatioTrust::Allow),
            "ask" => Some(RatioTrust::Ask),
            "deny" => Some(RatioTrust::Deny),
            _ => None,
        }
    }
}

/// `ratio.secrets`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioSecrets {
    pub enabled: bool,
}

/// `ratio.limits`: an interpreter's limits for one turn (Ratio chapter 08). An environment can
/// only lower each one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioLimits {
    pub steps: u64,
    pub heap_mb: u64,
    pub call_depth: u64,
    pub depth: u64,
    pub width: u64,
    pub tool_calls: u64,
    pub min_reply_tokens: u64,
}

impl Default for RatioLimits {
    fn default() -> Self {
        RatioLimits {
            steps: 5_000_000,
            heap_mb: 64,
            call_depth: 512,
            depth: 8,
            width: 16,
            tool_calls: 500,
            min_reply_tokens: 256,
        }
    }
}

impl RatioLimits {
    /// Every limit by its key, for narrowing leaf by leaf.
    pub fn entries_mut(&mut self) -> [(&'static str, &mut u64); 7] {
        [
            ("steps", &mut self.steps),
            ("heap_mb", &mut self.heap_mb),
            ("call_depth", &mut self.call_depth),
            ("depth", &mut self.depth),
            ("width", &mut self.width),
            ("tool_calls", &mut self.tool_calls),
            ("min_reply_tokens", &mut self.min_reply_tokens),
        ]
    }
}

/// `ratio.authored`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioAuthored {
    pub enabled: bool,
    pub contained_budget: RatioContainedBudget,
}

impl Default for RatioAuthored {
    fn default() -> Self {
        RatioAuthored {
            enabled: true,
            contained_budget: RatioContainedBudget::default(),
        }
    }
}

/// `ratio.authored.contained_budget`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioContainedBudget {
    pub tokens: u64,
    pub model_calls: u64,
    pub wall_s: u64,
}

impl Default for RatioContainedBudget {
    fn default() -> Self {
        RatioContainedBudget {
            tokens: 50_000,
            model_calls: 20,
            wall_s: 120,
        }
    }
}

/// `[sessions]`: how sessions are started, and when they are archived on their own (see
/// docs/14-projects-and-automation.md#archiving-sessions). An archived session stops running but
/// keeps its journal; unarchiving resumes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SessionSettings {
    /// Where sessions started on a git worktree put it: `<worktree_dir>/<repo>/<branch>`. When
    /// unset, worktrees go in `<repo>/.worktrees/<branch>` (excluded from git).
    ///
    /// Deprecated in favour of `worktrees.location`: while `worktrees.location` is left at its
    /// default, a set `worktree_dir` still applies, as [`WorktreeSettings::effective_location`]
    /// says.
    pub worktree_dir: Option<PathBuf>,
    /// Archive an idle session after this many days without activity; 0 turns it off.
    pub auto_archive_after_days: u32,
    /// Archive a session once the pull request it watches is merged or closed.
    pub auto_archive_on_pr_close: bool,
    /// Keep every agent's state (a subagent's conversation, plan, and usage) in
    /// `<data>/sessions/<id>.agents/`, so finished subagents can be resumed after a restart.
    pub agent_state_keep: bool,
    /// Record a git checkpoint of a session's files before each root turn that changes them, so
    /// the files and the conversation can be rewound (folders in git repositories only).
    pub checkpoints: bool,
    /// The largest file that can be attached to a message, in MiB.
    pub attachment_max_mib: u32,
}

impl SessionSettings {
    /// Forgets a `worktree_dir` that [`Self::validate_worktree_dir`] would refuse, so a bad value
    /// in the user's file costs only that setting. Returns the warning, if any.
    pub(crate) fn drop_invalid_worktree_dir(&mut self) -> Option<String> {
        let message = self.validate_worktree_dir().err()?;
        self.worktree_dir = None;
        Some(format!(
            "ignored sessions.worktree_dir: {message}; worktrees go in the repository"
        ))
    }

    /// Checks the deprecated `worktree_dir`: it stands in for `worktrees.custom_path`
    /// ([`WorktreeSettings::effective_location`]), so it must be absolute and must not hold a
    /// brace, which the template would read as a placeholder.
    pub fn validate_worktree_dir(&self) -> Result<(), String> {
        let Some(dir) = self
            .worktree_dir
            .as_ref()
            .filter(|dir| !dir.as_os_str().is_empty())
        else {
            return Ok(());
        };
        if !dir.is_absolute() {
            return Err(format!(
                "sessions.worktree_dir {} must be an absolute path",
                dir.display()
            ));
        }
        if dir.to_string_lossy().contains(['{', '}']) {
            return Err(format!(
                "sessions.worktree_dir {} must not contain {{ or }}: use worktrees.custom_path \
                 for a template",
                dir.display()
            ));
        }
        Ok(())
    }
}

impl Default for SessionSettings {
    fn default() -> Self {
        SessionSettings {
            worktree_dir: None,
            auto_archive_after_days: 0,
            auto_archive_on_pr_close: true,
            agent_state_keep: true,
            checkpoints: true,
            attachment_max_mib: 10,
        }
    }
}

/// When sessions start on worktrees (`worktrees.mode`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeMode {
    /// A request for a worktree shares the folders instead, with a notice, as outside git.
    Off,
    /// A session asks for a worktree (`worktree: true`), and a writer subagent has one
    /// (`access: "write"`): today's behaviour.
    #[default]
    OnRequest,
    /// Every new session in a git environment starts on a worktree unless it asks not to.
    PerSession,
}

/// Where worktrees are made (`worktrees.location`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeLocation {
    /// `<repo>/.worktrees/<branch>`, excluded from git: today's place.
    #[default]
    InRepo,
    /// `<data>/worktrees/<repo name>-<8 hex of the repository path's hash>/<branch>`.
    Data,
    /// `<repo>/../<repo name>.worktrees/<branch>`.
    Sibling,
    /// `worktrees.custom_path`, with `{repo}`, `{branch}`, `{session}` and `{task}` filled in.
    Custom,
}

/// When a session's worktrees are removed on their own (`worktrees.cleanup`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorktreeCleanup {
    /// Only `session.delete` with `remove_worktrees` removes them: today's behaviour.
    #[default]
    Manual,
    /// Archiving a session removes its and its writers' worktrees.
    OnArchive,
    /// A clean merge of a session's branch removes the merged worktree.
    OnMerge,
}

/// The `{repo}`-style template of `worktrees.custom_path` when `sessions.worktree_dir` is
/// migrated: today's layout, `<worktree_dir>/<repo>/<branch>`.
const MIGRATED_CUSTOM_SUFFIX: &str = "{repo}/{branch}";

/// The worktree place that applies once `sessions.worktree_dir` is taken into account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveWorktreeLocation {
    pub location: WorktreeLocation,
    /// The template when `location` is [`WorktreeLocation::Custom`], else empty.
    pub custom_path: String,
}

impl EffectiveWorktreeLocation {
    /// Where a worktree goes, for showing: `<repo>` and `<branch>` stand for the parts filled in
    /// per worktree, and a custom template is shown as it is.
    pub fn display_path(&self, data_dir: &Path) -> String {
        match self.location {
            WorktreeLocation::InRepo => "<repo>/.worktrees/<branch>".into(),
            WorktreeLocation::Data => {
                format!("{}/worktrees/<repo>-<hash>/<branch>", data_dir.display())
            }
            WorktreeLocation::Sibling => "<repo>/../<repo>.worktrees/<branch>".into(),
            WorktreeLocation::Custom => self.custom_path.clone(),
        }
    }
}

/// `[worktrees]`: how git worktrees are made and cleaned up. Every key is the user's to set: an
/// environment's `.imperium/config.toml` cannot change them. The defaults keep the behaviour
/// from before the section existed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorktreeSettings {
    pub mode: WorktreeMode,
    pub location: WorktreeLocation,
    /// The template for `location = "custom"`: an absolute path with `{repo}`, `{branch}`,
    /// `{session}` and `{task}`.
    pub custom_path: String,
    /// What a session's or writer's branch name starts with.
    pub branch_prefix: String,
    /// What new worktrees start from: `head` (the repository's current HEAD), `default` (the
    /// remote's default branch, else HEAD) or a ref name.
    pub base: String,
    pub cleanup: WorktreeCleanup,
    /// Automatic cleanup never removes a worktree with uncommitted changes or commits its
    /// base lacks.
    pub keep_unmerged: bool,
    /// Most worktrees the daemon makes per repository; a new one is refused above it.
    pub max_worktrees: u32,
    /// Most gigabytes the worktrees the daemon made may take per repository.
    pub max_disk_gb: u32,
}

impl Default for WorktreeSettings {
    fn default() -> Self {
        WorktreeSettings {
            mode: WorktreeMode::OnRequest,
            location: WorktreeLocation::InRepo,
            custom_path: String::new(),
            branch_prefix: "imperium/".into(),
            base: "head".into(),
            cleanup: WorktreeCleanup::Manual,
            keep_unmerged: true,
            max_worktrees: 20,
            max_disk_gb: 50,
        }
    }
}

impl WorktreeSettings {
    /// The place worktrees go: `location`, except that a set `sessions.worktree_dir` stands in
    /// for a `location` left at its default as `custom` with today's layout
    /// (`<worktree_dir>/<repo>/<branch>`). To put worktrees in the repository again, clear
    /// `sessions.worktree_dir`.
    pub fn effective_location(&self, sessions: &SessionSettings) -> EffectiveWorktreeLocation {
        let location = self.chosen_location();
        if location == WorktreeLocation::InRepo
            && let Some(dir) = sessions
                .worktree_dir
                .as_ref()
                .filter(|dir| !dir.as_os_str().is_empty())
        {
            return EffectiveWorktreeLocation {
                location: WorktreeLocation::Custom,
                custom_path: plain_folder_template(&dir.to_string_lossy()),
            };
        }
        let custom_path = match location {
            WorktreeLocation::Custom if !self.custom_path.contains(['{', '}']) => {
                plain_folder_template(self.custom_path.trim())
            }
            WorktreeLocation::Custom => self.custom_path.trim().to_string(),
            _ => String::new(),
        };
        EffectiveWorktreeLocation {
            location,
            custom_path,
        }
    }

    /// `location`, except that `custom` with no `custom_path` yet is a pending choice and
    /// counts as the default `in-repo` (with no warning) until the path is set.
    pub fn chosen_location(&self) -> WorktreeLocation {
        if self.location == WorktreeLocation::Custom && self.custom_path.trim().is_empty() {
            WorktreeLocation::InRepo
        } else {
            self.location
        }
    }

    /// The warning for a `sessions.worktree_dir` that `location` supersedes: set alongside a
    /// `location` other than the default, it no longer applies ([`Self::effective_location`]).
    /// The key is kept; the warning names it so the user can remove it.
    pub fn superseded_worktree_dir(&self, sessions: &SessionSettings) -> Option<String> {
        let dir = sessions
            .worktree_dir
            .as_ref()
            .filter(|dir| !dir.as_os_str().is_empty())?;
        let location = self.chosen_location();
        (location != WorktreeLocation::InRepo).then(|| {
            format!(
                "sessions.worktree_dir {} is superseded by worktrees.location = {:?} and has no \
                 effect; remove it (Settings → Worktrees, or imperium config set \
                 sessions.worktree_dir with no value)",
                dir.display(),
                location.as_str()
            )
        })
    }

    /// The folders that hold worktrees whatever the repository, for checks of where agents may
    /// write: `<data>/worktrees` for `data`, and for `custom` (a migrated `sessions.worktree_dir`
    /// included) the template's static part, up to the folder before its first placeholder.
    /// `in-repo` and `sibling` put worktrees inside or beside each repository, so they name no
    /// fixed folder. An environment's own worktree folder is not included: it is per environment.
    pub fn worktree_roots(&self, sessions: &SessionSettings, data_dir: &Path) -> Vec<PathBuf> {
        let effective = self.effective_location(sessions);
        match effective.location {
            WorktreeLocation::InRepo | WorktreeLocation::Sibling => Vec::new(),
            WorktreeLocation::Data => vec![data_dir.join("worktrees")],
            WorktreeLocation::Custom => template_root(&effective.custom_path).into_iter().collect(),
        }
    }
}

/// A plain folder (a `custom_path` without braces, or a migrated `sessions.worktree_dir`) as a
/// template: `<folder>/{repo}/{branch}`, the folder kept as given apart from trailing separators.
fn plain_folder_template(folder: &str) -> String {
    let folder = folder.trim_end_matches(['/', '\\']);
    format!("{folder}/{MIGRATED_CUSTOM_SUFFIX}")
}

/// The folder a `custom_path` template's worktrees all go under: the text before the first
/// placeholder, cut back to its last path separator. `None` when nothing fixed is left.
fn template_root(template: &str) -> Option<PathBuf> {
    let fixed = template.split('{').next().unwrap_or_default();
    let end = fixed.rfind(['/', '\\'])?;
    let root = &fixed[..=end];
    let trimmed = root.trim_end_matches(['/', '\\']);
    // A root folder (`/` or `C:\`) keeps its separator.
    let root = if trimmed.is_empty() || trimmed.ends_with(':') {
        root
    } else {
        trimmed
    };
    Some(PathBuf::from(root))
}

impl WorktreeLocation {
    /// The value as written in the config file.
    pub fn as_str(self) -> &'static str {
        match self {
            WorktreeLocation::InRepo => "in-repo",
            WorktreeLocation::Data => "data",
            WorktreeLocation::Sibling => "sibling",
            WorktreeLocation::Custom => "custom",
        }
    }
}

impl WorktreeSettings {
    /// Whether `prefix` can start a branch name: git accepts `<prefix>x` as a branch (the check
    /// `git check-ref-format --branch` makes), the folder made for the branch is a valid name
    /// on Windows too (no `"`, `<`, `>` or `|`, no part ending in a dot), and the prefix ends
    /// in `/` or `-` (or is empty).
    pub fn valid_branch_prefix(prefix: &str) -> bool {
        if prefix.is_empty() {
            return true;
        }
        if !(prefix.ends_with('/') || prefix.ends_with('-')) {
            return false;
        }
        if prefix.starts_with('-') || prefix.starts_with('/') || prefix.starts_with('.') {
            return false;
        }
        let forbidden = |c: char| {
            c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '"' | '<' | '>' | '|'
                )
        };
        if prefix.chars().any(forbidden)
            || prefix.contains("..")
            || prefix.contains("@{")
            || prefix.contains("//")
            || prefix == "@"
        {
            return false;
        }
        // No path component of the prefix may start with a dot, or end in a dot or `.lock`.
        prefix
            .split('/')
            .all(|part| !part.starts_with('.') && !part.ends_with('.') && !part.ends_with(".lock"))
    }

    /// Checks the keys that span or constrain each other.
    pub fn validate(&self) -> Result<(), String> {
        if !Self::valid_branch_prefix(&self.branch_prefix) {
            return Err(format!(
                "worktrees.branch_prefix {:?} is not a valid start for a git branch name",
                self.branch_prefix
            ));
        }
        self.validate_custom_path()?;
        if self.base.trim().is_empty()
            || self.base.starts_with('-')
            || self
                .base
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(format!(
                "worktrees.base {:?} must be \"head\", \"default\" or a ref name",
                self.base
            ));
        }
        if self.max_worktrees == 0 {
            return Err("worktrees.max_worktrees must be at least 1".into());
        }
        if self.max_disk_gb == 0 {
            return Err("worktrees.max_disk_gb must be at least 1".into());
        }
        Ok(())
    }

    /// Checks `location = "custom"` and the `custom_path` template.
    fn validate_custom_path(&self) -> Result<(), String> {
        let custom = self.custom_path.trim();
        // `location = "custom"` with no path yet is a pending choice, not an error: it resolves
        // as `in-repo` ([`Self::chosen_location`]), so the two keys can be set in either order.
        if custom.is_empty() {
            return Ok(());
        }
        if !Path::new(custom).is_absolute() {
            return Err(format!(
                "worktrees.custom_path {custom:?} must be an absolute path"
            ));
        }
        // A plain folder (no braces) gets `/{repo}/{branch}` ([`plain_folder_template`]). A
        // template without one of these would make every worktree at the same folder.
        if custom.contains(['{', '}'])
            && !["{branch}", "{session}", "{task}"]
                .iter()
                .any(|placeholder| custom.contains(placeholder))
        {
            return Err(format!(
                "worktrees.custom_path {custom:?} is a template without {{branch}}, {{session}} \
                 or {{task}}, so every worktree would get the same folder: add one, or give a \
                 plain folder (worktrees then go in <folder>/<repo>/<branch>)"
            ));
        }
        Ok(())
    }

    /// Puts back the defaults for a branch prefix or a custom path template that
    /// [`Self::validate`] would refuse, so a bad value in the user's file costs only that
    /// setting and not the daemon's start. A `custom` location with no usable template goes
    /// back to `in-repo`. Returns one warning per value ignored, for [`crate::Config::warnings`].
    pub(crate) fn drop_invalid(&mut self) -> Vec<String> {
        let defaults = WorktreeSettings::default();
        let mut warnings = Vec::new();
        if !Self::valid_branch_prefix(&self.branch_prefix) {
            warnings.push(format!(
                "ignored worktrees.branch_prefix {:?}: it is not a valid start for a git branch name; using {:?}",
                self.branch_prefix, defaults.branch_prefix
            ));
            self.branch_prefix = defaults.branch_prefix;
        }
        if let Err(message) = self.validate_custom_path() {
            warnings.push(format!(
                "ignored worktrees.custom_path and worktrees.location: {message}; worktrees go in the repository"
            ));
            self.custom_path = String::new();
            self.location = WorktreeLocation::InRepo;
        }
        warnings
    }
}

/// `[workspaces]`: the folder that holds a working folder for every environment: its
/// `Memory.md` and one scratch folder per session (see
/// docs/14-projects-and-automation.md#environment-working-folders-implemented). Changing it moves what is
/// there to the new place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspacesSettings {
    /// The folder, absolute. Unset: `<data>/workspaces`.
    pub root: Option<PathBuf>,
}

impl WorkspacesSettings {
    /// The folder in use: the setting, else `<data>/workspaces`.
    pub fn root(&self, paths: &crate::Paths) -> PathBuf {
        match self
            .root
            .as_ref()
            .filter(|root| !root.as_os_str().is_empty())
        {
            Some(root) => root.clone(),
            None => default_workspaces_root(paths),
        }
    }
}

/// `<data>/workspaces`, where environments' working folders are kept unless `workspaces.root`
/// says otherwise.
pub fn default_workspaces_root(paths: &crate::Paths) -> PathBuf {
    paths.data_dir().join("workspaces")
}

/// How sessions wait when a provider's usage or rate limit is hit (each session can override).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ResumeSettings {
    /// `wait_for_reset`, `at_time`, `retry_every`, or `stop`.
    pub mode: String,
    /// `HH:MM` local time, for `at_time`.
    pub at_time: Option<String>,
    pub retry_every_minutes: u32,
    pub max_wait_hours: u32,
}

impl Default for ResumeSettings {
    fn default() -> Self {
        ResumeSettings {
            mode: "wait_for_reset".into(),
            at_time: None,
            retry_every_minutes: 5,
            max_wait_hours: 12,
        }
    }
}

/// The phone listener (see docs/15-mobile-and-remote.md). Off unless `bind` is set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct PhoneSettings {
    /// Address to serve phones on, such as `127.0.0.1:7681`. Without `allow_lan` the listener
    /// speaks plain HTTP and WebSocket, so only a loopback address is accepted; reach it from a
    /// phone through an encrypting proxy such as `tailscale serve`.
    #[serde(default)]
    pub bind: Option<String>,
    /// Allows a `bind` that other computers can reach, and makes the listener serve HTTPS and WSS
    /// only, with a self-signed certificate whose fingerprint `imperium phone pair` prints. Risky
    /// on a shared network: a phone must accept the certificate warning, so compare the
    /// fingerprint first.
    #[serde(default)]
    pub allow_lan: bool,
}

/// `[remote]`: how clients on other computers reach the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RemoteSettings {
    pub tls: RemoteTlsSettings,
}

/// `[remote.tls]`: the remote TLS listener (docs/02-architecture.md#remote-tls-listener). Off
/// unless `listen` is set. Read only from the user's own `config.toml` and the environment.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RemoteTlsSettings {
    /// The address to listen on (`ip:port`); unset, the listener is off. Refused unless it is a
    /// loopback address or `allow_non_loopback` is set.
    pub listen: Option<String>,
    /// Allows a `listen` address that is not loopback.
    pub allow_non_loopback: bool,
    /// The secret holding the token a client presents; one shorter than 32 bytes is refused.
    pub token_secret: SecretName,
    /// The secret holding the operator's PEM certificate (with its chain).
    pub cert_secret: SecretName,
    /// The secret holding the operator's PEM private key.
    pub key_secret: SecretName,
}

/// What the daemon records when it starts the remote TLS listener, for `imperium server info`:
/// where it listens and the pin clients are given. Nothing secret.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RemoteTlsInfo {
    pub address: String,
    /// `sha256/<base64>` of the certificate's SubjectPublicKeyInfo.
    pub pin: String,
    /// The daemon that wrote it.
    pub pid: u32,
}

impl RemoteTlsInfo {
    /// The file it is kept in under the data folder, beside a generated certificate.
    pub fn file(data_dir: &Path) -> PathBuf {
        data_dir.join("tls").join("listener.json")
    }
}

/// The default name of the remote listener's token secret.
pub const REMOTE_TOKEN_SECRET: &str = "imperium-remote-token";

impl Default for RemoteTlsSettings {
    fn default() -> Self {
        let name = |name: &str| name.parse().expect("a valid, unreserved secret name");
        RemoteTlsSettings {
            listen: None,
            allow_non_loopback: false,
            token_secret: name(REMOTE_TOKEN_SECRET),
            cert_secret: name("imperium-tls-cert"),
            key_secret: name("imperium-tls-key"),
        }
    }
}

/// Servers the daemon offers to other programs, beside its JSON-RPC socket.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ApiSettings {
    pub openai_compatible: OpenAiApiSettings,
}

/// The OpenAI-compatible local API server (see docs/04-models-and-routing.md). Off unless
/// `enabled`. Requests need the API token kept in the secret store, never in this file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct OpenAiApiSettings {
    pub enabled: bool,
    /// 0 until a free port is chosen the first time the server is enabled.
    pub port: u16,
    /// The address to listen on; refused unless it is a loopback address or `allow_lan` is set.
    pub bind: String,
    /// Allows a `bind` that is not loopback.
    pub allow_lan: bool,
    /// Most calls in flight at once; the next is refused with `429`. At least 1.
    pub max_concurrent: u32,
    /// Specs of hosted models the server also offers; a model is never offered unless it is
    /// local or listed here.
    pub expose: Vec<String>,
}

impl Default for OpenAiApiSettings {
    fn default() -> Self {
        OpenAiApiSettings {
            enabled: false,
            port: 0,
            bind: "127.0.0.1".into(),
            allow_lan: false,
            max_concurrent: 4,
            expose: Vec::new(),
        }
    }
}

impl OpenAiApiSettings {
    /// The address `bind` listens on: an IP address (or `localhost`), and a loopback one unless
    /// `allow_lan`. The one check of `bind` and `allow_lan`, for `config.set`, `api.set` and
    /// the server itself.
    pub fn listen_ip(bind: &str, allow_lan: bool) -> Result<std::net::IpAddr, String> {
        use std::net::{IpAddr, Ipv4Addr};
        let bind = bind.trim();
        let ip = if bind.eq_ignore_ascii_case("localhost") {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            bind.parse::<IpAddr>().map_err(|_| {
                format!(
                    "api.openai_compatible.bind {bind:?} is not an IP address such as 127.0.0.1"
                )
            })?
        };
        if !ip.is_loopback() && !allow_lan {
            return Err(format!(
                "refusing to listen on {ip}: the API serves your models to anyone who has its \
                 token, so it stays on this computer unless api.openai_compatible.allow_lan is set"
            ));
        }
        Ok(ip)
    }

    /// Each exposed spec must be a hosted row of the model table: that is the opt-in being made.
    pub fn check_expose(expose: &[String], models: &ModelSettings) -> Result<(), String> {
        for spec in expose {
            let row = models
                .catalog
                .iter()
                .find(|entry| &entry.spec == spec)
                .ok_or_else(|| format!("{spec} is not a row of the model table"))?;
            let (endpoint, _) = row.spec.split_once(':').unwrap_or((&row.spec, ""));
            if crate::is_local_endpoint(endpoint) {
                return Err(format!(
                    "{spec} is a local model; local models are served without being listed"
                ));
            }
        }
        Ok(())
    }
}

/// The check of a `llama-server` the user names (`runtime.llamacpp.custom_path`): an absolute
/// path to a file on this machine whose name looks like a llama.cpp server. A filesystem check,
/// so it runs when the value is written, never when the settings load.
pub fn check_llama_server(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !path.is_file() {
        return Err(format!(
            "{} is not a file on this machine; choose the llama-server executable",
            path.display()
        ));
    }
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !name.contains("llama-server") && !name.contains("server") {
        return Err(format!(
            "{} does not look like llama-server; choose the llama-server executable from a \
             llama.cpp build",
            path.display()
        ));
    }
    Ok(())
}

/// Media tools (see docs/09-media-generation.md).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct MediaSettings {
    #[serde(default)]
    pub image: Option<ImageSettings>,
    #[serde(default)]
    pub speech: Option<MediaServiceSettings>,
    #[serde(default)]
    pub transcription: Option<MediaServiceSettings>,
}

/// Image generation through an `[endpoints]` entry's OpenAI-compatible images API, or ComfyUI.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ImageSettings {
    /// `openai` (an images API) or `comfyui`.
    pub backend: String,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub comfyui_url: Option<String>,
    /// An API-format ComfyUI workflow containing `{{prompt}}`.
    #[serde(default)]
    pub workflow: Option<PathBuf>,
}

/// An OpenAI-compatible speech or transcription service from `[endpoints]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MediaServiceSettings {
    pub endpoint: String,
    pub model: String,
    /// Speech only.
    #[serde(default)]
    pub voice: Option<String>,
}

/// Where push-to-talk speech is transcribed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTranscription {
    /// The `[media.transcription]` endpoint, which may be hosted.
    #[default]
    Hosted,
    /// A whisper.cpp `whisper-server` the daemon runs on this machine ([`LocalWhisperSettings`]).
    Local,
}

/// `[voice]`: push-to-talk transcription (see docs/07-desktop-ui.md#attachments-and-voice-input-implemented).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub transcription: VoiceTranscription,
    pub local: LocalWhisperSettings,
}

/// `[voice.local]`: the supervised whisper.cpp server used when `voice.transcription = "local"`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalWhisperSettings {
    /// The `whisper-server` executable; found on `PATH` when unset.
    pub binary: Option<PathBuf>,
    /// The ggml model file (`ggml-base.en.bin`, ...). Unset, `download` decides.
    pub model: Option<PathBuf>,
    /// With no `model`, fetch `model_file` from `model_repo` through the Hugging Face download
    /// path the first time speech is transcribed. Off by default: nothing downloads unasked.
    pub download: bool,
    pub model_repo: String,
    pub model_file: String,
    /// `auto` offloads to the GPU when it has room beside the loaded models and falls back to
    /// the CPU when it has not; `off` always runs on the CPU.
    pub gpu: String,
    /// CPU threads; 0 lets whisper.cpp choose.
    pub threads: u32,
    /// A language code such as `en`, or `auto`.
    pub language: String,
    /// Seconds without a transcription before the server stops and gives its memory back; 0
    /// keeps it running.
    pub idle_stop_s: u64,
    /// Seconds the server may take to load its model before the start is abandoned.
    pub start_timeout_s: u64,
    /// Decode recordings with ffmpeg first (`--convert`): the app records WebM/Opus, which
    /// whisper.cpp reads only through ffmpeg.
    pub convert: bool,
    /// Extra arguments for `whisper-server`.
    pub extra_args: Vec<String>,
}

impl Default for LocalWhisperSettings {
    fn default() -> Self {
        LocalWhisperSettings {
            binary: None,
            model: None,
            download: false,
            model_repo: "ggerganov/whisper.cpp".into(),
            model_file: "ggml-base.en.bin".into(),
            gpu: "auto".into(),
            threads: 0,
            language: "auto".into(),
            idle_stop_s: 300,
            start_timeout_s: 120,
            convert: true,
            extra_args: Vec::new(),
        }
    }
}

/// Pets (see docs/16-pets.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PetSettings {
    pub enabled: bool,
    /// The pet's id; the first found when unset.
    pub pet: Option<String>,
    /// Folders of Pixel Pets v3 packages, besides `<config>/pets`.
    pub folders: Vec<PathBuf>,
    pub sleep_after_minutes: u64,
    pub fidget: bool,
}

impl Default for PetSettings {
    fn default() -> Self {
        PetSettings {
            enabled: true,
            pet: None,
            folders: Vec::new(),
            sleep_after_minutes: 5,
            fidget: true,
        }
    }
}

/// Web tools (see docs/05-tools-and-isolation.md#built-in-tools).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WebSettings {
    /// Offer `web_fetch` and `web_search` to agents.
    pub enabled: bool,
    /// `none`, `searxng`, `brave`, `tavily`, `kagi`, or `exa`.
    pub search: String,
    /// A SearXNG instance with the JSON format enabled.
    pub searxng_url: String,
    /// The key for Brave, Tavily, Kagi, or Exa, from the keychain; a provider's own key
    /// below wins over it.
    pub api_key: Option<SecretRef>,
    /// Providers tried in this order after `search` when it is blocked, fails or finds
    /// nothing: names from `searxng`, `brave`, `tavily`, `kagi`, `exa`. Empty: no fallback.
    pub search_fallback: Vec<String>,
    /// Brave Search API key, from the keychain.
    pub brave_key: Option<SecretRef>,
    /// Tavily key, from the keychain.
    pub tavily_key: Option<SecretRef>,
    /// Kagi Search API token, from the keychain.
    pub kagi_key: Option<SecretRef>,
    /// Exa key, from the keychain.
    pub exa_key: Option<SecretRef>,
    /// When `web_fetch` meets a CAPTCHA or bot-protection challenge, ask the Wayback Machine
    /// for an archived copy of a public page (and say it is archived). Off by default.
    pub archive_fallback: bool,
    /// Domains `web_fetch` may read without asking (subdomains included).
    pub allow_domains: Vec<String>,
    /// How long `web_fetch` reuses a page it has read, in seconds; 0 turns the cache off.
    pub cache_ttl_s: u64,
    /// The most disk the `web_fetch` cache may use, in MB; 0 turns the cache off.
    pub cache_max_mb: u64,
    /// `respect` (refuse pages `robots.txt` disallows) or `off`.
    pub robots: String,
    /// With `respect`, what an unreadable `robots.txt` (a server error, no connection) means:
    /// `allow` (fail open) or `deny` (fail closed).
    pub robots_unreachable: String,
    /// Offer browser tools (Chrome, Chromium, or Edge over CDP).
    pub browser: bool,
    /// The browser to drive; found automatically when empty.
    pub browser_path: Option<PathBuf>,
    /// Run the browser without a window (the desktop app mirrors it either way).
    pub headless: bool,
    /// The folder `browser_download` saves into; empty means a `downloads` folder inside the
    /// session's scratch folder (or its working folder when it has none).
    pub download_dir: Option<PathBuf>,
    /// The largest file `browser_download` saves, in MB; 0 turns downloads off.
    pub download_max_mb: u64,
}

impl Default for WebSettings {
    fn default() -> Self {
        WebSettings {
            enabled: true,
            search: "none".into(),
            searxng_url: String::new(),
            api_key: None,
            search_fallback: Vec::new(),
            brave_key: None,
            tavily_key: None,
            kagi_key: None,
            exa_key: None,
            archive_fallback: false,
            allow_domains: Vec::new(),
            cache_ttl_s: 900,
            cache_max_mb: 50,
            robots: "respect".into(),
            robots_unreachable: "allow".into(),
            browser: true,
            browser_path: None,
            headless: true,
            download_dir: None,
            download_max_mb: 25,
        }
    }
}

/// Where agents' commands run (see docs/05-tools-and-isolation.md#isolation-tiers).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct IsolationSettings {
    /// `policy` (tier 0), `os` (tier 1), or `container` (tier 2).
    pub tier: String,
    /// What the OS tier (`os`) uses on Linux: `bwrap` (bubblewrap, the default) or `landlock`
    /// (the process restricts its own file and TCP access; works inside a container under
    /// Docker's default profiles, where bubblewrap does not). Ignored on macOS and by the other
    /// tiers.
    pub os_backend: String,
    pub container_runtime: String,
    pub container_image: String,
    /// Whether sandboxed and container commands may use the network.
    pub network: bool,
}

impl Default for IsolationSettings {
    fn default() -> Self {
        IsolationSettings {
            tier: "policy".into(),
            os_backend: "bwrap".into(),
            container_runtime: "docker".into(),
            container_image: "ubuntu:24.04".into(),
            network: true,
        }
    }
}

/// When the machine counts as `quiet`, `busy`, or `saturated` for autonomous work: sessions a
/// schedule or a project agent started defer to the user's own sessions (see docs/14).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct LoadSettings {
    /// How often (seconds) the daemon looks at the machine.
    pub sample_s: u64,
    /// How long (seconds) the machine must look calmer before the level drops, so a pause
    /// between two of the user's messages does not count as quiet.
    pub settle_s: u64,
    /// Overall CPU use (percent) at which the machine is busy.
    pub busy_cpu_pct: f32,
    /// Overall CPU use (percent) at which it is saturated.
    pub saturated_cpu_pct: f32,
    /// Available memory (MiB) below which the machine is busy. Keep it below
    /// `runtime.llamacpp.ram_headroom_mb`: placing models leaves that much free, so a machine
    /// with models loaded to the budget sits near it all day and would never be quiet.
    pub busy_free_ram_mb: u64,
    /// Available memory (MiB) below which it is saturated.
    pub saturated_free_ram_mb: u64,
    /// Local models swapped out in the last minute at which the machine is saturated.
    pub saturated_swaps_per_min: u32,
    /// Minutes after an interactive session last used a local model during which background
    /// work may not swap that model out.
    pub interactive_hold_min: u64,
}

impl Default for LoadSettings {
    fn default() -> Self {
        LoadSettings {
            sample_s: 5,
            settle_s: 60,
            busy_cpu_pct: 70.0,
            saturated_cpu_pct: 95.0,
            busy_free_ram_mb: 1024,
            saturated_free_ram_mb: 512,
            saturated_swaps_per_min: 3,
            interactive_hold_min: 5,
        }
    }
}

/// `[initiative]`: limits for the initiative of environments' persistent agents. Each
/// environment chooses `off`, `suggest` or `act` for its own agent; these say how often the
/// agent looks, when it counts the environment as idle, and what `act` may start.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct InitiativeSettings {
    /// Minutes between an agent's reviews of its environment.
    pub review_every_min: u64,
    /// Minutes an environment must have had no activity in the user's sessions before its agent
    /// takes initiative (a session working or waiting on the user counts as active).
    pub idle_min: u64,
    /// Hours between work-left digests (a reminder of the roadmap or plan items and unfinished
    /// sessions); 0 turns digests off.
    pub digest_every_hours: u64,
    /// Suggestions one review may make.
    pub max_suggestions: u32,
    /// Sessions an agent in `act` mode may start per day, and at once.
    pub max_sessions_per_day: u32,
    pub max_concurrent: u32,
    /// Seconds between the daemon's looks at whether any agent is due (it does nothing in
    /// between).
    pub poll_s: u64,
    /// Seconds a review may take before the agent is stopped.
    pub review_timeout_s: u64,
    /// Whether a review is shown the open issues and pull requests of the environment's GitHub
    /// repositories (read with the daemon's GitHub access; their text is untrusted).
    pub read_forge: bool,
    /// Most issues and pull requests a review is shown, from all the environment's repositories.
    pub forge_max_items: u32,
}

impl Default for InitiativeSettings {
    fn default() -> Self {
        InitiativeSettings {
            review_every_min: 240,
            idle_min: 10,
            digest_every_hours: 24,
            max_suggestions: 5,
            max_sessions_per_day: 2,
            max_concurrent: 1,
            poll_s: 60,
            review_timeout_s: 1800,
            read_forge: true,
            forge_max_items: 15,
        }
    }
}

/// One `[[projects]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProjectSettings {
    /// The project folder. Set this or `environment`.
    #[serde(default)]
    pub path: PathBuf,
    /// An environment, by id or name, to attach the project agent to instead of a folder: the
    /// agent and the sessions it starts work in the environment (all its folders, its
    /// permissions, its own configuration file).
    #[serde(default)]
    pub environment: Option<String>,
    /// Run a project agent for this project while the daemon runs (off by default).
    #[serde(default)]
    pub agent: bool,
    /// Model for the agent itself; defaults to `models.default`.
    #[serde(default)]
    pub agent_model: Option<String>,
    /// Sessions the agent may have running at once.
    #[serde(default = "default_max_sessions")]
    pub max_sessions: usize,
    /// Sessions the agent may start per day.
    #[serde(default = "default_max_sessions_per_day")]
    pub max_sessions_per_day: u32,
    /// Hold the agent's sessions back until the machine is quiet (default on), for at most
    /// `max_defer`.
    #[serde(default = "enabled")]
    pub prefer_quiet: bool,
    /// Longest the agent's sessions wait for a quiet machine, such as `90m` or `2h` (default
    /// 2 h); after that they run anyway.
    #[serde(default)]
    pub max_defer: Option<String>,
}

fn default_max_sessions() -> usize {
    2
}

fn default_max_sessions_per_day() -> u32 {
    20
}

/// One `[[schedules]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ScheduleSettings {
    pub id: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub trigger: TriggerSettings,
    pub action: ActionSettings,
    /// `run_once_on_wake` (default) or `skip`.
    #[serde(default)]
    pub missed: Option<String>,
    /// `skip` (default): do not start a run while the previous one is going; `allow`.
    #[serde(default)]
    pub overlap: Option<String>,
    /// `os` shows a system notification when a run finishes.
    #[serde(default)]
    pub notify: Vec<String>,
    /// Hold a run back until the machine is quiet, for at most `max_defer`, then run anyway.
    #[serde(default)]
    pub prefer_quiet: bool,
    /// Longest a `prefer_quiet` run waits for a quiet machine, such as `90m` or `2h` (default
    /// 2 h).
    #[serde(default)]
    pub max_defer: Option<String>,
    /// Conditions that must hold for a run to start.
    #[serde(default)]
    pub conditions: ConditionSettings,
}

/// What must be true for a scheduled run to start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ConditionSettings {
    /// Wait for a quiet machine however long it takes (unlike `prefer_quiet`, which gives up
    /// after `max_defer`). A person can still start the run from a client.
    #[serde(default)]
    pub when_quiet: bool,
}

/// Exactly one of `cron` (five fields, local time), `every` (`30m`), or `at` (a local time).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct TriggerSettings {
    #[serde(default)]
    pub cron: Option<String>,
    #[serde(default)]
    pub every: Option<String>,
    #[serde(default)]
    pub at: Option<String>,
}

/// A prompt for a new session in `project`, or a shell command run there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ActionSettings {
    /// The folder the action works in. Set this or `environment`.
    #[serde(default)]
    pub project: PathBuf,
    /// An environment, by id or name, to run the action in instead of a folder: a prompt starts
    /// a session there (all its folders, its permissions, its own configuration file), a
    /// command runs in its first folder, and an agent message wakes its agents.
    #[serde(default)]
    pub environment: Option<String>,
    /// With `environment` and `agent`: the one persistent agent of the environment (by name
    /// or id) that gets the message; without it, all of the environment's agents do.
    #[serde(default)]
    pub to_agent: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    /// A message for the project's agent (the project needs `agent = true`).
    #[serde(default)]
    pub agent: Option<String>,
    /// Model for prompt runs, as `<endpoint>:<model>`; defaults to `models.default`.
    #[serde(default)]
    pub model: Option<String>,
    /// Longest a run may take; default one hour.
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

/// Workflow packs and context retrieval (see docs/18-workflow-contract.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkflowSettings {
    /// Off turns off workflow packs and project instruction files entirely.
    pub enabled: bool,
    /// Workflow folders, such as a clone of Imperium Doctrine.
    pub packs: Vec<PathBuf>,
    pub enforce: Enforce,
    /// With no `packs`, use the bundled Imperium Doctrine snapshot.
    pub default_pack: bool,
}

impl Default for WorkflowSettings {
    fn default() -> Self {
        WorkflowSettings {
            enabled: true,
            packs: Vec::new(),
            enforce: Enforce::Warn,
            default_pack: true,
        }
    }
}

/// The pack-level policy choices Imperium makes for the user.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PolicySettings {
    /// The root agent's personality id; empty or `none` turns personalities off. Resolved when
    /// a session starts: an id that is not found (or cannot name a file) falls back to
    /// the default with a notice, so a typo never stops the config from loading.
    pub personality: String,
}

impl Default for PolicySettings {
    fn default() -> Self {
        PolicySettings {
            // imperium_workflow::DEFAULT_PERSONALITY, which resolves without any pack.
            personality: "marcus_aurelius".into(),
        }
    }
}

/// Whether agents must load their required context before writing or running anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Enforce {
    RequiredBeforeAction,
    Warn,
    Off,
}

/// Global memory and environments' `Memory.md` (see docs/17-memory.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct MemorySettings {
    pub enabled: bool,
    /// Whether agents may save memories in each scope: `auto`, `ask`, or `off`.
    pub write: MemoryWrite,
    /// Add the best-matching memories to each message before the root agent sees it.
    pub recall: bool,
    pub max_index_tokens: usize,
    pub max_recall_tokens: usize,
    /// Index session journals in the background for `session.search` and offer agents the
    /// `search_sessions` tool.
    pub session_search: bool,
    /// Which sessions an agent's `search_sessions` reaches: its own environment, or every
    /// environment.
    pub session_search_scope: SessionSearchScope,
    /// A model table id (or `<endpoint>:<model>`) of an embedding model on an OpenAI-compatible
    /// endpoint; empty means keyword search only.
    pub embedding_model: String,
}

impl Default for MemorySettings {
    fn default() -> Self {
        MemorySettings {
            enabled: true,
            write: MemoryWrite::default(),
            recall: true,
            max_index_tokens: 1500,
            max_recall_tokens: 1500,
            session_search: true,
            session_search_scope: SessionSearchScope::Environment,
            embedding_model: String::new(),
        }
    }
}

/// Which sessions an agent's `search_sessions` tool reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSearchScope {
    /// Sessions in the agent's own environment (or, outside any environment, its folder).
    Environment,
    /// Sessions in every environment.
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct MemoryWrite {
    pub global: WritePolicy,
    /// An environment's `Memory.md`, which also holds what used to be the project's private
    /// and shared memory (see docs/17-memory.md#environment-memory-implemented). The older
    /// `project` and `project_private` keys are ignored.
    pub environment: WritePolicy,
}

impl Default for MemoryWrite {
    fn default() -> Self {
        MemoryWrite {
            global: WritePolicy::Ask,
            environment: WritePolicy::Ask,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WritePolicy {
    Auto,
    Ask,
    Off,
}

/// Where plugins are loaded from, besides `<config>/plugins`, and what loads up front.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ExtensionSettings {
    /// Plugin folders, or folders of plugins, in the Claude Code layout.
    #[serde(default)]
    pub plugin_dirs: Vec<PathBuf>,
    /// Plugins, by name, that are found but not loaded.
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
    /// Load skills and plugins on first use: agents start with only each one's name and
    /// description. Off, every skill's instructions are in the prompt and every plugin's
    /// servers start with the session.
    #[serde(default = "default_true")]
    pub lazy: bool,
    /// Skills and plugins, by name, loaded up front even when `lazy` is on.
    #[serde(default)]
    pub eager: Vec<String>,
}

impl Default for ExtensionSettings {
    fn default() -> Self {
        ExtensionSettings {
            plugin_dirs: Vec::new(),
            disabled_plugins: Vec::new(),
            lazy: true,
            eager: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct HookSettings {
    /// `session.start`, `session.end`, `prompt.submit`, `turn.start`, `turn.end`,
    /// `tool.before`, `tool.after`, `agent.spawn`, `agent.complete`, `permission.requested`, or
    /// `github.pr.review` (Claude Code names such as `PreToolUse` also work).
    pub event: String,
    /// Tool names, `|`-separated; empty matches every tool.
    #[serde(default)]
    pub matcher: String,
    /// The command to run; or `url`, not both.
    #[serde(default)]
    pub command: String,
    /// An HTTP hook: the payload is POSTed here (`https`, or `http` to this machine).
    #[serde(default)]
    pub url: Option<String>,
    /// An HTTP hook's extra headers; a value may use `${secret:name}` (the keychain).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

/// MCP servers available to every session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct McpSettings {
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerSettings>,
    /// Project folders whose `.mcp.json` servers may start. Other projects' files are reported
    /// but not run, since a cloned repository could otherwise run any command.
    #[serde(default)]
    pub trusted_projects: Vec<PathBuf>,
}

impl McpSettings {
    /// Whether `folder` is one of the trusted projects (compared as the same folder, whatever
    /// its spelling). Trust covers what a repository's own files would run: its `.mcp.json`
    /// servers, and the servers and plugins of an environment's `.imperium/config.toml`.
    pub fn trusts(&self, folder: &Path) -> bool {
        self.trusted_projects.iter().any(|trusted| {
            match (trusted.canonicalize(), folder.canonicalize()) {
                (Ok(a), Ok(b)) => a == b,
                _ => trusted == folder,
            }
        })
    }
}

/// One `[mcp.servers.<name>]` entry: a local command or a streamable-HTTP URL.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct McpServerSettings {
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Environment variables read from the keychain, such as API tokens:
    /// `secret_env = { GITHUB_TOKEN = { secret = "github" } }`.
    #[serde(default)]
    pub secret_env: BTreeMap<String, SecretRef>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Sent as `Authorization: Bearer <secret>` to an HTTP server.
    #[serde(default)]
    pub bearer_token: Option<SecretRef>,
    /// Tools that run without asking, by MCP tool name, or `"*"` for all of them.
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub timeout_s: Option<u64>,
    /// Lets the server ask the session's model to write replies (MCP sampling); each request
    /// still waits for the user's approval. Set in the user's own config only: a repository's
    /// servers never get it, and the connector forms leave it as it is.
    #[serde(default)]
    pub sampling: bool,
    /// The connector catalogue entry it was added from, if any.
    #[serde(default)]
    pub catalog: Option<String>,
}

impl Default for McpServerSettings {
    fn default() -> Self {
        McpServerSettings {
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            secret_env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            bearer_token: None,
            allow: Vec::new(),
            enabled: true,
            timeout_s: None,
            sampling: false,
            catalog: None,
        }
    }
}

fn enabled() -> bool {
    true
}

/// The official marketplace's name: reserved for [`OFFICIAL_MARKETPLACE_SOURCE`] in every layer.
pub const OFFICIAL_MARKETPLACE: &str = "claude-plugins-official";

/// The official marketplace's source, pinned in the build: Anthropic's Claude Code documentation
/// (https://code.claude.com/docs/en/discover-plugins) adds it with
/// `/plugin marketplace add anthropics/claude-plugins-official`, a GitHub repository with
/// `.claude-plugin/marketplace.json` whose `name` is `claude-plugins-official`.
pub const OFFICIAL_MARKETPLACE_SOURCE: &str = "anthropics/claude-plugins-official";

/// Plugin marketplaces by name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PluginSettings {
    /// `[plugins.marketplaces.<name>]`. The official marketplace is built in (and may be turned
    /// off); an entry the user adds is read from its source.
    #[serde(default)]
    pub marketplaces: BTreeMap<String, MarketplaceSettings>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        PluginSettings {
            marketplaces: BTreeMap::from([(
                OFFICIAL_MARKETPLACE.to_string(),
                MarketplaceSettings {
                    source: OFFICIAL_MARKETPLACE_SOURCE.to_string(),
                    revision: None,
                    enabled: true,
                },
            )]),
        }
    }
}

/// One `[plugins.marketplaces.<name>]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MarketplaceSettings {
    /// A git URL, a folder on this machine, or `owner/repo` on GitHub.
    pub source: String,
    /// A branch, tag, or commit (git only).
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

/// Whether two marketplace sources name the same repository: `owner/repo` is
/// `https://github.com/owner/repo.git`, GitHub names are case-insensitive, and a trailing `/` or
/// `.git` does not matter. Any other source compares as written.
pub fn same_marketplace_source(a: &str, b: &str) -> bool {
    fn canonical(source: &str) -> String {
        let source = source.trim();
        let shorthand = source.split_once('/').is_some_and(|(owner, repo)| {
            let part = |text: &str| {
                !text.is_empty()
                    && !text.starts_with(['.', '-'])
                    && text
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            };
            part(owner) && part(repo)
        });
        let github = if shorthand {
            Some(source.to_string())
        } else {
            source
                .strip_prefix("https://github.com/")
                .map(|rest| rest.trim_end_matches('/').to_string())
        };
        match github {
            Some(path) => {
                let path = path.strip_suffix(".git").unwrap_or(&path);
                format!("github:{}", path.to_ascii_lowercase())
            }
            None => source.to_string(),
        }
    }
    canonical(a) == canonical(b)
}

fn socket_on() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DaemonSettings {
    pub port: u16,
    /// Whether the daemon also listens on a same-user local socket; see `imperium-ipc`. On by
    /// default (the built-in defaults layer and a missing key alike).
    #[serde(default = "socket_on")]
    pub socket: bool,
    /// Server mode (docs/02-architecture.md#server-mode-implemented): refuses the desktop-only
    /// features and the container tier, and says so in the handshake. It only ever removes
    /// capabilities.
    #[serde(default)]
    pub server: bool,
    /// The folder of the local socket (`daemon.sock`), on Unix; unset means `<data>/ipc`. The
    /// server image sets it to a folder bind-mounted from the host, which the daemon accepts
    /// only if it is its own, a real folder and mode 0700, and where it also writes
    /// `endpoint.json` for `imperium remote connect --server-dir`. Read only from the user's own
    /// `config.toml` and the environment.
    #[serde(default)]
    pub socket_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct AgentSettings {
    /// Model calls one turn may make; 0 is no cap.
    pub max_steps: u32,
    pub loop_detection: bool,
    pub loop_repeat_limit: u32,
    pub loop_window: u32,
    pub resume_days: u64,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct ModelSettings {
    /// Model for new sessions, as `<endpoint>:<model>`, for example `openrouter:qwen/qwen3-coder`.
    #[serde(default)]
    pub default: Option<String>,
    /// Models subagents may be routed to.
    #[serde(default)]
    pub catalog: Vec<CatalogEntry>,
    /// Folders scanned recursively for GGUF models.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// Where models downloaded from Hugging Face go; see [`ModelSettings::download_dir`].
    #[serde(default)]
    pub download_dir: Option<PathBuf>,
    /// `[models.overrides."<id>"]`: what the app changes on model-table rows.
    #[serde(default)]
    pub overrides: BTreeMap<String, TableOverride>,
    /// Sessions may offer to download a suitable local model from Hugging Face when the best
    /// model available is poor for the task (see docs/04-models-and-routing.md). Nothing is
    /// downloaded without the user's consent.
    #[serde(default = "enabled")]
    pub suggest_downloads: bool,
    /// `[[models.suggestions]]`: the repositories suggestions choose from. Setting it replaces
    /// the built-in list ([`default_suggestions`]).
    #[serde(default = "default_suggestions")]
    pub suggestions: Vec<SuggestionCandidate>,
    /// Reasoning effort new sessions start with (`low`, `medium`, `high`, `max`); a session
    /// changes its own, and models that cannot reason are sent none.
    #[serde(default)]
    pub effort: Effort,
    /// Specs of models the user hid (`<endpoint>:<model>`, `llamacpp:<id>` for a local model):
    /// the desktop app keeps it in step with its hidden marks. `list_models` leaves them out, and
    /// a hidden local model outside the model table is not offered for delegation by name.
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Specs of models the user switched off in the model configuration dialog ("Use this
    /// model"): `llamacpp:<id>` or `vllm:<id>` for a local model, the row's spec for a hosted
    /// one. A disabled model is never routed or escalated to, never offered to agents by
    /// `list_models`, the API or a model picker, and cannot be the default model or picked for
    /// a session. Unlike [`ModelSettings::hidden`], which only tidies lists, it stops the model
    /// being used. A row's own `enabled = false` (see [`ModelSettings::is_disabled`]) counts too.
    #[serde(default)]
    pub disabled: Vec<String>,
    /// Which agents get the `list_models` tool: `root` (the default), `all` (subagents too), or
    /// `off`.
    #[serde(default)]
    pub list_models: ListModelsScope,
    /// `[models.local]`: the global switch for local models.
    #[serde(default)]
    pub local: LocalModelsSettings,
}

/// `[models.local]`: whether local models (llama.cpp, vLLM) may be used at all. They are off
/// until the user turns them on; the one-time migration at the first start of the version
/// that introduced the switch keeps them on for a user who had set them up before (see
/// [`Settings::has_local_setup`]). A local model runs only when this and its
/// own switch (`models.disabled`, or a row's `enabled`) are both on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalModelsSettings {
    /// Whether local models may be routed to, selected or started. Models and runtimes stay
    /// listed (as "off") and can be configured while this is false. Nothing local downloads,
    /// installs or starts while it is false.
    pub enabled: bool,
    /// Set by the daemon's one-time migration ([`crate::migrate_local_switch`]), which writes
    /// `enabled` explicitly (on for a setup that had local models, else off). Once set, an
    /// unset `enabled` means off and is never inferred from other settings. Not a setting a
    /// client can change.
    pub migrated: bool,
}

/// Whether `spec` names a local model (`llamacpp:<id>` or `vllm:<id>`).
pub fn is_local_spec(spec: &str) -> bool {
    spec.split_once(':')
        .is_some_and(|(endpoint, _)| endpoint == LLAMACPP_ENDPOINT || endpoint == VLLM_ENDPOINT)
}

impl ModelSettings {
    /// Whether the global local-models switch holds `spec` (or a row of that spec located
    /// locally) back: it names a local model and `models.local.enabled` is off.
    pub fn local_off_for(&self, spec: &str) -> bool {
        !self.local.enabled
            && (is_local_spec(spec)
                || self
                    .catalog
                    .iter()
                    .any(|entry| entry.spec == spec && entry.location == Location::Local))
    }

    /// Whether the model's own switch is off: it is in `disabled`, or the model table names it
    /// and every row that does has `enabled = false`. Ignores the global local switch.
    pub fn is_switched_off(&self, spec: &str) -> bool {
        if self.disabled.iter().any(|disabled| disabled == spec) {
            return true;
        }
        let mut rows = self
            .catalog
            .iter()
            .filter(|entry| entry.spec == spec)
            .peekable();
        rows.peek().is_some() && rows.all(|entry| !entry.enabled)
    }

    /// Whether the model `spec` may not be used: its own switch is off, or it is a local model
    /// and local models are off (`models.local.enabled`).
    pub fn is_disabled(&self, spec: &str) -> bool {
        self.local_off_for(spec) || self.is_switched_off(spec)
    }

    /// The spec a model table id or a spec names: the row's spec when `name` is a row id, else
    /// `name` itself (`models.default` and `--model` take either).
    pub fn spec_of<'a>(&'a self, name: &'a str) -> &'a str {
        self.catalog
            .iter()
            .find(|entry| entry.id == name)
            .map_or(name, |entry| entry.spec.as_str())
    }

    /// Whether `models.default` names a model that is switched off (by spec or table id).
    pub fn default_is_disabled(&self) -> bool {
        self.default
            .as_deref()
            .is_some_and(|name| self.is_disabled(self.spec_of(name)))
    }

    /// Whether routing may use `entry`: the row is enabled, its model is not disabled, and it is
    /// not a local model while local models are off.
    pub fn row_enabled(&self, entry: &CatalogEntry) -> bool {
        entry.enabled
            && !self.disabled.iter().any(|disabled| disabled == &entry.spec)
            && !(!self.local.enabled
                && (entry.location == Location::Local || is_local_spec(&entry.spec)))
    }
}

/// Which agents of a session get the `list_models` tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListModelsScope {
    /// The root agent only: it is the one that delegates.
    #[default]
    Root,
    /// Every agent, subagents included.
    All,
    /// No agent.
    Off,
}

impl Default for ModelSettings {
    fn default() -> Self {
        ModelSettings {
            effort: Effort::default(),
            default: None,
            catalog: Vec::new(),
            folders: Vec::new(),
            download_dir: None,
            overrides: BTreeMap::new(),
            suggest_downloads: true,
            suggestions: default_suggestions(),
            hidden: Vec::new(),
            disabled: Vec::new(),
            list_models: ListModelsScope::Root,
            local: LocalModelsSettings::default(),
        }
    }
}

/// A Hugging Face GGUF repository that model suggestions may offer, written as
/// `[[models.suggestions]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SuggestionCandidate {
    /// `owner/name` of a GGUF repository.
    pub repo: String,
    /// What it is good for: `chat`, `code`, `tools` (reliable tool calling), `vision` (needs
    /// `mmproj`).
    pub capabilities: Vec<String>,
    /// `small`, `medium`, or `large`: among choices that fit equally well, larger is preferred.
    #[serde(default = "default_size_class")]
    pub size: String,
    /// The context length the model supports, in tokens.
    pub context: u32,
    /// Download the multimodal projector too (vision models).
    #[serde(default)]
    pub mmproj: bool,
}

fn default_size_class() -> String {
    "small".into()
}

/// The built-in suggestion list: well-known GGUF repositories for general chat (small and
/// medium), code, and vision.
pub fn default_suggestions() -> Vec<SuggestionCandidate> {
    let row = |repo: &str, capabilities: &[&str], size: &str, context: u32, mmproj: bool| {
        SuggestionCandidate {
            repo: repo.into(),
            capabilities: capabilities.iter().map(|c| c.to_string()).collect(),
            size: size.into(),
            context,
            mmproj,
        }
    };
    vec![
        row(
            "Qwen/Qwen3-4B-GGUF",
            &["chat", "tools"],
            "small",
            32_768,
            false,
        ),
        row(
            "Qwen/Qwen3-14B-GGUF",
            &["chat", "tools"],
            "medium",
            32_768,
            false,
        ),
        row(
            "Qwen/Qwen2.5-Coder-7B-Instruct-GGUF",
            &["code", "chat", "tools"],
            "small",
            32_768,
            false,
        ),
        row(
            "unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF",
            &["code", "chat", "tools"],
            "medium",
            262_144,
            false,
        ),
        row(
            "unsloth/gemma-3-4b-it-GGUF",
            &["vision", "chat"],
            "small",
            131_072,
            true,
        ),
        row(
            "unsloth/gemma-3-12b-it-GGUF",
            &["vision", "chat"],
            "medium",
            131_072,
            true,
        ),
    ]
}

impl ModelSettings {
    /// Where downloads go: `download_dir`, else the first of `folders`, else
    /// `<data_dir>/models`. Each repository lands in `<owner>/<repo>/` below it.
    pub fn download_dir(&self, data_dir: &Path) -> PathBuf {
        self.download_dir
            .clone()
            .or_else(|| self.folders.first().cloned())
            .unwrap_or_else(|| data_dir.join("models"))
    }
}

/// Inference runtimes the daemon supervises.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct RuntimeSettings {
    pub llamacpp: LlamaCppSettings,
    #[serde(default)]
    pub vllm: VllmSettings,
    #[serde(default)]
    pub ncm: NcmSettings,
}

/// `ncm-server` serves NCM weight files (Princeps). There are no release builds yet: it runs
/// only from a binary the user built and approved (`imperium runtime ncm use <path>`), which is
/// copied into the data folder and re-hashed at every launch.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct NcmSettings {
    /// The `ncm-server` the user built and approved, as they named it; what runs is the approved
    /// copy in `<data>/runtimes/ncm-server/user/<sha256>/`. Unset, NCM models cannot load. Never
    /// searched for on `PATH`.
    pub custom_path: Option<PathBuf>,
    /// `auto` (CUDA when the model fits on the GPU, else the CPU), `cuda`, or `cpu`.
    pub device: String,
    // TODO: `quant` (`--quant`) and `speculate` (`--speculate`) return when the published
    // ncm-server (Imperium-Models main) takes those flags.
    /// Most tokens one call may use: `auto` (the model's ceiling, capped to what fits) or a
    /// number. Prefill, not memory, is the cost of a long context.
    pub context: ContextLimit,
    /// Extra arguments passed to every `ncm-server`; `--host` and `--port` are refused.
    pub extra_args: Vec<String>,
}

/// `runtime.ncm.context` by default: 32k tokens per call.
pub const NCM_DEFAULT_CONTEXT: u32 = 32_768;

impl Default for NcmSettings {
    fn default() -> Self {
        NcmSettings {
            custom_path: None,
            device: "auto".into(),
            context: ContextLimit::Tokens(NCM_DEFAULT_CONTEXT),
            extra_args: Vec::new(),
        }
    }
}

/// Whether `arg` moves where a server listens: `--host`, `--port`, their `=` forms, and any
/// abbreviation a flag parser could take for them (`--ho`, `--po`, ...).
pub fn moves_listener(arg: &str) -> bool {
    let flag = arg.split('=').next().unwrap_or(arg).to_ascii_lowercase();
    let Some(name) = flag.strip_prefix("--") else {
        return false;
    };
    name.len() >= 2 && ("host".starts_with(name) || "port".starts_with(name))
}

impl NcmSettings {
    /// Checks the choices and that `extra_args` cannot move the server off `127.0.0.1`.
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.device.as_str(), "auto" | "cuda" | "cpu") {
            return Err(format!(
                "runtime.ncm.device must be auto, cuda or cpu, not {:?}",
                self.device
            ));
        }
        if let Some(path) = &self.custom_path
            && !path.is_absolute()
        {
            return Err(format!(
                "runtime.ncm.custom_path must be an absolute path, not {:?}",
                path.display().to_string()
            ));
        }
        if let Some(arg) = self.extra_args.iter().find(|arg| moves_listener(arg)) {
            return Err(format!(
                "runtime.ncm.extra_args cannot set {arg:?}: ncm-server always listens on 127.0.0.1 \
                 at a port Imperium picks"
            ));
        }
        Ok(())
    }
}

/// vLLM serves Hugging Face model folders (Linux, WSL2 including from Windows, or a remote host).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct VllmSettings {
    /// The `vllm` executable. Empty (the default) is the managed environment when one is set up
    /// (`imperium runtime vllm setup`), else `vllm` on `PATH`; any value, `vllm` included, is
    /// used as it is.
    pub command: String,
    /// Upper bound for vLLM's `--gpu-memory-utilization`.
    pub max_gpu_memory_utilization: f64,
    pub extra_args: Vec<String>,
    /// The vLLM release `imperium runtime vllm setup` installs; empty is the pinned one
    /// (`runtimes/vllm.env`).
    pub version: String,
    /// The Docker image `imperium runtime vllm setup --docker` pulls; empty is the pinned one.
    pub docker_image: String,
    /// The WSL2 distribution vLLM runs in on Windows (`imperium runtime vllm setup --wsl`);
    /// empty is WSL's default distribution.
    pub wsl_distro: String,
}

impl Default for VllmSettings {
    fn default() -> Self {
        VllmSettings {
            command: String::new(),
            max_gpu_memory_utilization: 0.9,
            extra_args: Vec::new(),
            version: String::new(),
            docker_image: String::new(),
            wsl_distro: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct LlamaCppSettings {
    pub backend: String,
    /// A `llama-server` executable to use instead of a runtime pack.
    #[serde(default)]
    pub custom_path: Option<PathBuf>,
    /// With no runtime installed and no `custom_path`, use a `llama-server` found on this
    /// machine.
    #[serde(default = "default_true")]
    pub find_existing: bool,
    /// With no usable `llama-server` (or only a CPU build on a machine with a GPU), offer
    /// llama.cpp's build for this machine the first time a local model is needed; nothing is
    /// downloaded until the user approves it.
    #[serde(default = "default_true")]
    pub auto_install: bool,
    /// `off`, `ask`, or `auto`: updating a `llama-server` a package manager installed when it
    /// is older than the pinned llama.cpp release.
    #[serde(default = "default_update_external")]
    pub update_external: String,
    /// Look for a newer llama.cpp release at most once a day (while local models are on) and
    /// show it; a check downloads nothing.
    #[serde(default = "default_true")]
    pub check_updates: bool,
    /// Use this user's own llama.cpp builds (in the data folder) before the machine-wide
    /// install; off, a machine-wide build installed by an administrator serves every account.
    #[serde(default)]
    pub prefer_user_build: bool,
    pub idle_unload_s: u64,
    /// Most tokens one agent may use on a local model: `auto` or a number.
    pub context: ContextLimit,
    /// Deprecated: with a fixed context, sizes the starting KV pool (`context × parallel`).
    pub parallel: u32,
    /// Default `--parallel` of each model (also written `max_slots`); unset takes the larger of
    /// 16 and `parallel`.
    #[serde(alias = "max_slots")]
    #[serde(default)]
    pub slots: Option<u32>,
    /// Default tokens of KV cache all slots of a model share.
    #[serde(default)]
    pub pool_tokens: Option<u32>,
    /// Default type of the K and V cache.
    pub cache_type: String,
    /// `auto`, `on`, or `off`.
    #[serde(default = "default_flash_attn")]
    pub flash_attn: String,
    /// Most tokens one reply may generate before it is retried without a cap; 0 = no cap.
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    /// Settings of single local models, by model id.
    #[serde(default)]
    pub models: BTreeMap<String, LocalModelSettings>,
    pub ram_headroom_mb: u64,
    /// Host memory for llama.cpp's prompt cache (`--cache-ram`), before it is capped to the RAM
    /// the model leaves free; 0 disables it.
    pub cache_ram_mb: u64,
    /// Disk for the saved slots of swapped-out models (`--slot-save-path`); 0 turns saving off.
    pub swap_cache_mb: u64,
    /// How long a model with an agent mid-turn on it is kept before another may swap it out.
    pub min_residency_s: u64,
    /// Swaps per minute before swapping pauses; 0 turns swapping off.
    pub max_swaps_per_min: u32,
    /// How many times the GPU memory a model must get alone, over beside idle models, for them
    /// to be swapped out for it.
    pub swap_gain: f64,
    /// Re-plans a running model's GPU offload when VRAM frees up: it restarts, once its calls
    /// have drained, with more of its layers on the GPU.
    #[serde(default = "default_true")]
    pub gpu_rebalance: bool,
    /// Longest a call waits for room or a slot on a local model.
    pub max_wait_s: u64,
    /// Extra arguments passed to every `llama-server`.
    #[serde(default)]
    pub extra_args: Vec<String>,
}

fn default_update_external() -> String {
    "ask".into()
}

fn default_flash_attn() -> String {
    "auto".into()
}

fn default_max_output_tokens() -> u32 {
    8192
}

/// Overrides for the hardware probe, for machines it cannot read (or to plan as if memory were
/// smaller). Values are in MiB.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct HardwareSettings {
    #[serde(default)]
    pub vram_mb: Option<u64>,
    #[serde(default)]
    pub ram_mb: Option<u64>,
}

/// Where MSI Afterburner usually installs its executable.
pub const AFTERBURNER_DEFAULT_PATH: &str =
    r"C:\Program Files (x86)\MSI Afterburner\MSIAfterburner.exe";
/// Afterburner saves five profiles, selected with `-Profile1` to `-Profile5`.
pub const GPU_PROFILE_SLOTS: std::ops::RangeInclusive<u8> = 1..=5;

/// The program that switches the GPU's clock profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuBackend {
    /// MSI Afterburner: `MSIAfterburner.exe -ProfileN`.
    Afterburner,
}

/// `[gpu]`: switch the GPU to a saved compute profile while a local model, training run or media
/// job uses it, and back to the user's own profile when the last one stops. Imperium only
/// selects profiles the user saved in the backend; it never sets clocks itself. Off by default.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct GpuSettings {
    pub enabled: bool,
    pub backend: GpuBackend,
    /// The Afterburner executable.
    pub afterburner_path: PathBuf,
    /// The saved profile (1 to 5) to select while the GPU is in use: the user's stock or
    /// otherwise compute-stable one. Unset keeps switching off.
    #[serde(deserialize_with = "deserialize_profile")]
    pub compute_profile: Option<u8>,
    /// The saved profile (1 to 5) to select when the last GPU job stops: the user's own. Unset
    /// keeps switching off, so Imperium never leaves the GPU on a profile it cannot undo.
    #[serde(deserialize_with = "deserialize_profile")]
    pub restore_profile: Option<u8>,
    /// Highest graphics clock (MHz) `nvidia-smi` may report before a job's start is warned about.
    pub max_clock_mhz: Option<u32>,
}

/// Reads a saved-profile number, refusing anything outside [`GPU_PROFILE_SLOTS`] with a message
/// that names the range (a bare `u8` would fail the whole config with "expected u8" for 300).
fn deserialize_profile<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<i64>::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(n) => u8::try_from(n)
            .ok()
            .filter(|p| GPU_PROFILE_SLOTS.contains(p))
            .map(Some)
            .ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "gpu profile {n} is not a saved profile; use a number from 1 to 5"
                ))
            }),
    }
}

impl Default for GpuSettings {
    fn default() -> Self {
        GpuSettings {
            enabled: false,
            backend: GpuBackend::Afterburner,
            afterburner_path: PathBuf::from(AFTERBURNER_DEFAULT_PATH),
            compute_profile: None,
            restore_profile: None,
            max_clock_mhz: None,
        }
    }
}

impl GpuSettings {
    /// Whether profile switching is on and both profiles are valid saved-profile numbers.
    pub fn switching(&self) -> bool {
        let valid = |p: Option<u8>| p.is_some_and(|p| GPU_PROFILE_SLOTS.contains(&p));
        self.enabled && valid(self.compute_profile) && valid(self.restore_profile)
    }
}

/// One row of the model table, written as `[[models.catalog]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CatalogEntry {
    /// Short, unique name that delegation rules and agents use to refer to the model.
    pub id: String,
    /// `<endpoint>:<model>`.
    pub spec: String,
    /// A display name clients show instead of the id, such as `Qwen 3 (4B)`; the id stays
    /// what rules, agents and `--model` use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// The model card: what the model is good at (coding, writing, research, ...) and notes,
    /// which agents read through `list_models` when they pick a model to delegate to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// Whether the model runs on this machine (or one you control) or at a hosted provider.
    pub location: Location,
    pub tier: Tier,
    /// Free-form labels, such as `code` or `vision`, that rules can match.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Tokens the model reads per request, for context breakdowns. llama.cpp models report
    /// their own; for other models the window is unknown unless given here.
    #[serde(default)]
    pub context_window: Option<u32>,
    /// Whether the model can reason, so sessions on it send their reasoning effort. Unset, a
    /// `reasoning` or `thinking` tag says yes (`no-reasoning` says no), else a local model's
    /// chat template decides, else the model's name (known reasoning models).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    /// `cpu` pins a llama.cpp model to the CPU lane: its own server with no GPU layers, its
    /// weights and KV cache in system RAM, never taking VRAM or part in GPU swaps.
    #[serde(default)]
    pub placement: ModelPlacement,
    /// Slots of a CPU-pinned model (model calls served at once). A CPU lane is slow, so it
    /// serves one call at a time unless the cores allow more; only valid with
    /// `placement = "cpu"`.
    #[serde(default)]
    pub parallel: Option<u32>,
    /// Context (tokens) per slot of a CPU-pinned row; default `runtime.llamacpp.context`. Only
    /// valid with `placement = "cpu"`.
    #[serde(default)]
    pub context: Option<u32>,
    /// Longest (seconds) a call waits for a slot on, or room to load, a CPU-pinned row; the
    /// default is an hour or `runtime.llamacpp.max_wait_s` if longer, since calls queue behind
    /// tasks that take minutes. Only valid with `placement = "cpu"`.
    #[serde(default)]
    pub max_wait_s: Option<u64>,
    /// How long (seconds) a hosted provider keeps a prompt cached for this model, which a
    /// knowledge agent's cost estimate uses (docs/21); unset, 5 minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_lifetime_s: Option<u32>,
    /// False leaves the row out of routing.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

impl CatalogEntry {
    /// Whether the row says its model reasons: its `reasoning` setting, else its tags; `None`
    /// when it says neither (the model's template or name then decides).
    pub fn reasoning_setting(&self) -> Option<bool> {
        self.reasoning
            .or_else(|| imperium_api::reasoning_from_tags(&self.tags))
    }

    /// The name of a CPU-lane-only key this row sets, if any.
    fn lane_key_set(&self) -> Option<&'static str> {
        if self.parallel.is_some() {
            Some("parallel")
        } else if self.context.is_some() {
            Some("context")
        } else if self.max_wait_s.is_some() {
            Some("max_wait_s")
        } else {
            None
        }
    }

    /// The id of the local llama.cpp model a `llamacpp:<id>` spec names.
    pub fn llamacpp_model(&self) -> Option<&str> {
        self.spec
            .strip_prefix(LLAMACPP_ENDPOINT)
            .and_then(|rest| rest.strip_prefix(':'))
            .filter(|id| !id.is_empty())
    }
}

/// Where a local model is placed in memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelPlacement {
    /// The memory planner decides: the GPU when it fits, otherwise split with system memory.
    #[default]
    Auto,
    /// The CPU lane: entirely in system RAM, served on the CPU.
    Cpu,
}

impl ModelPlacement {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelPlacement::Auto => "auto",
            ModelPlacement::Cpu => "cpu",
        }
    }
}

/// Where a model runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    Local,
    Cloud,
}

impl Location {
    pub fn as_str(self) -> &'static str {
        match self {
            Location::Local => "local",
            Location::Cloud => "cloud",
        }
    }
}

impl std::str::FromStr for Location {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "local" => Ok(Location::Local),
            "cloud" => Ok(Location::Cloud),
            other => Err(format!("unknown location {other:?}; use local or cloud")),
        }
    }
}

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

fn default_true() -> bool {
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

impl Settings {
    /// Drops every entry whose secret reference names a secret its holder may not use
    /// ([`crate::foreign_reference`]: an MCP server another owner's secret, a setting or an
    /// endpoint a server's or plugin's, anything one of Imperium's own), so the URL or command
    /// beside it never carries that secret away: the web key or the endpoint is left out, and the
    /// MCP server stays, turned off and without its secret references, so a project's or an
    /// environment's server of the same name cannot take its place (and its `mcp.<name>.oauth.…`
    /// tokens). The rest loads. Returns one warning per entry, for [`crate::Config::warnings`].
    pub(crate) fn drop_foreign_secret_references(&mut self) -> Vec<String> {
        use crate::{SecretUser, foreign_reference};
        let mut warnings = Vec::new();
        for (server, settings) in &mut self.mcp.servers {
            let user = SecretUser::Connector(server);
            let refused = settings
                .bearer_token
                .iter()
                .map(|reference| ("bearer_token".to_string(), reference))
                .chain(
                    settings
                        .secret_env
                        .iter()
                        .map(|(key, reference)| (format!("secret_env.{key}"), reference)),
                )
                .find_map(|(field, reference)| {
                    foreign_reference(user, &reference.secret).map(|why| (field, why))
                });
            if let Some((field, why)) = refused {
                warnings.push(format!(
                    "mcp.servers.{server} is turned off and its secrets left out: its {field}: {why}"
                ));
                settings.enabled = false;
                settings.bearer_token = None;
                settings.secret_env.clear();
            }
        }
        for (key, reference) in [
            ("web.api_key", &mut self.web.api_key),
            ("web.brave_key", &mut self.web.brave_key),
            ("web.tavily_key", &mut self.web.tavily_key),
            ("web.kagi_key", &mut self.web.kagi_key),
            ("web.exa_key", &mut self.web.exa_key),
        ] {
            if let Some(why) = reference
                .as_ref()
                .and_then(|reference| foreign_reference(SecretUser::Setting, &reference.secret))
            {
                warnings.push(format!("{key} is left out: {why}"));
                *reference = None;
            }
        }
        warnings.extend(crate::cloud_endpoint::apply(&mut self.endpoints));
        self.endpoints.retain(|id, endpoint| {
            // The `imperium` endpoint's key reference was settled by `cloud_endpoint::apply`.
            if crate::cloud_endpoint::is_imperium_kind(endpoint) {
                return true;
            }
            match endpoint
                .api_key
                .as_ref()
                .and_then(|reference| foreign_reference(SecretUser::Setting, &reference.secret))
            {
                Some(why) => {
                    warnings.push(format!("endpoints.{id} is left out: its api_key: {why}"));
                    false
                }
                None => true,
            }
        });
        warnings
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct EndpointSettings {
    /// Base URL ending before `/chat/completions`, for example `https://openrouter.ai/api/v1`.
    /// Required, except on the `imperium` endpoint, which defaults to the built-in Imperium Cloud
    /// host (and sends its key to no other).
    #[serde(default)]
    pub base_url: String,
    /// Keychain secret holding the API key, written as `api_key = { secret = "name" }`.
    #[serde(default)]
    pub api_key: Option<SecretRef>,
    /// Prices per model id, for cost accounting. Models without prices report no cost.
    #[serde(default)]
    pub pricing: BTreeMap<String, Pricing>,
    /// The API the endpoint speaks, naming its model client: `openai` (OpenAI-compatible Chat
    /// Completions, the default), `llamacpp` (the same, with llama.cpp's tokenizer) or
    /// `imperium` (the Imperium Cloud gateway, only as the endpoint `imperium`).
    #[serde(default = "default_endpoint_kind")]
    pub kind: String,
}

fn default_endpoint_kind() -> String {
    "openai".into()
}

/// A reference to a keychain secret by name. A configuration file's reference is read by the
/// name's form alone, so one naming one of Imperium's own secrets still loads, to be left out with
/// a warning ([`Settings::drop_foreign_secret_references`]) rather than stop the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SecretRef {
    #[serde(deserialize_with = "crate::secrets::deserialize_stored")]
    pub secret: SecretName,
}

#[cfg(test)]
mod task_scope_tests {
    use super::*;

    #[test]
    fn task_scope_sizes_default_to_the_engine_constants() {
        let harness = HarnessSettings::default();
        assert_eq!(harness.task_scope, HarnessMode::Off);
        assert_eq!(harness.task_scope_summary_tokens, 300);
        assert_eq!(harness.task_scope_min_tokens, 1_500);
        assert_eq!(harness.task_scope_store_bytes(), 512 * MIB);
        assert_eq!(harness.task_scope_per_scope_bytes(), 64 * MIB);
    }

    #[test]
    fn a_file_without_the_new_keys_loads_with_their_defaults() {
        let harness: HarnessSettings = toml::from_str(
            "task_scope = \"auto\"
clarify = \"off\"
unknown_key = 1",
        )
        .unwrap();
        assert_eq!(harness.task_scope, HarnessMode::Auto);
        assert_eq!(harness.clarify, HarnessMode::Off);
        assert_eq!(harness.task_scope_summary_tokens, 300);
        assert_eq!(harness.task_scope_store_mib, 512);
    }

    #[test]
    fn the_sizes_round_trip_and_a_scope_never_outgrows_the_store() {
        let harness: HarnessSettings = toml::from_str(
            "task_scope_summary_tokens = 150
task_scope_min_tokens = 800
             task_scope_store_mib = 32
task_scope_max_mib = 128",
        )
        .unwrap();
        assert_eq!(harness.task_scope_summary_tokens, 150);
        assert_eq!(harness.task_scope_min_tokens, 800);
        assert_eq!(harness.task_scope_per_scope_bytes(), 32 * MIB);
        let again: HarnessSettings = toml::from_str(&toml::to_string(&harness).unwrap()).unwrap();
        assert_eq!(again, harness);
    }

    #[test]
    fn an_agent_may_only_narrow_what_task_scopes_let_leave() {
        use serde_json::json;
        let mut harness = HarnessSettings {
            task_scope: HarnessMode::Auto,
            ..HarnessSettings::default()
        };
        assert!(harness.narrows("harness.task_scope", &json!("off")));
        assert!(harness.narrows("harness.task_scope", &json!("auto")));
        assert!(!harness.narrows("harness.task_scope", &json!("on")));
        assert!(!harness.narrows("harness.task_scope", &json!(true)));
        assert!(harness.narrows("harness.task_scope", &json!(null)));
        harness.task_scope = HarnessMode::Off;
        assert!(!harness.narrows("harness.task_scope", &json!("auto")));
        assert!(harness.narrows("harness.task_scope_summary_tokens", &json!(100)));
        assert!(!harness.narrows("harness.task_scope_summary_tokens", &json!(301)));
        assert!(harness.narrows("harness.task_scope_store_mib", &json!(512)));
        assert!(!harness.narrows("harness.task_scope_store_mib", &json!(513)));
        assert!(!harness.narrows("harness.task_scope_max_mib", &json!(65)));
        assert!(harness.narrows("harness.task_scope_min_tokens", &json!(3000)));
        assert!(!harness.narrows("harness.task_scope_min_tokens", &json!(100)));
        assert!(!harness.narrows("harness.task_scope_min_tokens", &json!("x")));
        assert!(!harness.narrows("harness.clarify", &json!("off")));
    }
}
