//! The settings a user can change from an app: one table listing each key with its label,
//! description, and kind, plus reading their effective values and writing them to the user's
//! `config.toml`.
//!
//! Structured lists and maps (`endpoints`, `models.catalog`, `routing.rules`, `mcp.servers`,
//! `projects`, `schedules`, `hooks`, `github.watch`, `media.speech`, `media.transcription`)
//! are not listed; they are edited in the file. `permissions` (grants and rules) has its own
//! methods, `permissions.get` and `permissions.set`; so has `budgets` (`budgets.get`,
//! `budgets.set`). Add a new scalar or list setting by adding a
//! row to [`SETTINGS`].

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value as Json;
use toml_edit::{DocumentMut, Item, TableLike};

use crate::layers::{Config, ConfigError, Layer, Source, load};
use crate::{Paths, SecretName};

/// The type of a setting's value, which decides how an app edits it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Integer,
    Number,
    String,
    /// A file or folder path, as a string.
    Path,
    PathList,
    StringList,
    /// One of the setting's `options`.
    Enum,
    /// The name of a keychain secret, written as `{ secret = "<name>" }`; never the secret.
    SecretRef,
}

impl SettingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SettingKind::Bool => "bool",
            SettingKind::Integer => "integer",
            SettingKind::Number => "number",
            SettingKind::String => "string",
            SettingKind::Path => "path",
            SettingKind::PathList => "path_list",
            SettingKind::StringList => "string_list",
            SettingKind::Enum => "enum",
            SettingKind::SecretRef => "secret_ref",
        }
    }
}

/// One user-settable key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingDef {
    /// Dotted path, such as `runtime.llamacpp.context`.
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: SettingKind,
    /// Allowed values of an [`SettingKind::Enum`].
    pub options: &'static [&'static str],
    /// Whether the daemon must restart before a change applies. The daemon reads its
    /// configuration once at start, so this is true for nearly every setting; the few it
    /// applies at once are marked with `live`.
    pub restart: bool,
}

impl SettingDef {
    /// The top-level table, for grouping.
    pub fn section(&self) -> &'static str {
        self.key.split('.').next().unwrap_or(self.key)
    }
}

const fn def(
    key: &'static str,
    label: &'static str,
    kind: SettingKind,
    description: &'static str,
) -> SettingDef {
    SettingDef {
        key,
        label,
        description,
        kind,
        options: &[],
        restart: true,
    }
}

const fn choice(
    key: &'static str,
    label: &'static str,
    options: &'static [&'static str],
    description: &'static str,
) -> SettingDef {
    SettingDef {
        key,
        label,
        description,
        kind: SettingKind::Enum,
        options,
        restart: true,
    }
}

/// A setting the running daemon applies at once, without a restart.
const fn live(def: SettingDef) -> SettingDef {
    SettingDef {
        restart: false,
        ..def
    }
}

use SettingKind::{Bool, Integer, Number, Path as PathKind, PathList, SecretRef, StringList};
const STRING: SettingKind = SettingKind::String;
const WRITE_POLICY: &[&str] = &["auto", "ask", "off"];
const SESSION_SEARCH_SCOPE: &[&str] = &["environment", "all"];
const LIST_MODELS: &[&str] = &["root", "all", "off"];
const HARNESS_MODE: &[&str] = &["auto", "on", "off"];

/// Every setting an app may show and change, in display order.
#[rustfmt::skip]
pub static SETTINGS: &[SettingDef] = &[
    def("daemon.port", "Port", Integer, "Port of the local WebSocket listener; 0 picks a free port at each start."),
    def("daemon.server", "Server mode", Bool, "Run as a server: plugin approvals, turning auto-merge on, trust and prompt grants of mods, and the container tier are refused, and clients are told. The server image sets it through IMPERIUM_DAEMON__SERVER, which config.toml cannot override."),
    def("daemon.socket", "Local socket", Bool, "Also listen on a local socket only your user can open (a Unix domain socket, or a Windows named pipe), speaking the same protocol with the same token, which the `imperium` command needs for evaluation runs and the desktop app for plugin approvals, and which an SSH forward can reach. On by default."),
    def("agents.max_steps", "Steps per turn", Integer, "Model calls an agent may make in one turn before it stops; 0 (the default) is no cap. Token, cost and time budgets and the loop guard still end a turn."),
    def("agents.loop_detection", "Loop detection", Bool, "Watch each turn for an agent going round in circles (the same call with the same result, a cycle of 2 to 4 calls, or the same reply with no new tool result). The first detection tells the agent to change approach and shows a notice; a second in the same turn ends the turn (needs attention)."),
    def("agents.loop_repeat_limit", "Loop repeat limit", Integer, "How many times the same call with the same result, a cycle, or a reply must repeat to count as a loop (at least 2)."),
    def("agents.loop_window", "Loop window", Integer, "How many recent calls the same-call check looks at."),
    def("agents.resume_days", "Resume sessions (days)", Integer, "Sessions active within this many days continue after the daemon restarts."),
    live(def("sessions.worktree_dir", "Worktree folder", PathKind, "Deprecated: use worktrees.location. Where sessions started in a git worktree put it, as <folder>/<repo>/<branch>; an absolute folder without { or }. Only the user changes it, as with worktrees.*. Empty: inside the repository, in .worktrees/<branch> (excluded from git). While worktrees.location is in-repo, a folder set here still applies, as worktrees.location = custom with this layout; with any other worktrees.location it has no effect and the config warnings say so. Settings → Worktrees moves it there (Move to Worktrees settings, which rewrites only your config.toml); the settings window no longer shows it.")),
    live(choice("worktrees.mode", "Worktrees for new sessions (default)", &["off", "on-request", "per-session"], "When sessions start on a git worktree: off (a request for one shares the folders instead, with a warning in the session.create result; writer subagents share the session's folders too), on-request (a session asks with worktree: true, and a writer subagent with access: write; today's behaviour), or per-session (every new session in a git environment starts on one unless it asks not to). A session's writers keep the worktree settings it started with: a change reaches them from the next session.")),
    live(choice("worktrees.location", "Worktree location", &["in-repo", "data", "sibling", "custom"], "Where worktrees go: in-repo (<repo>/.worktrees/<branch>, excluded from git), data (<data>/worktrees/<repo>-<8 hex>/<branch>), sibling (<repo>/../<repo>.worktrees/<branch>), or custom (worktrees.custom_path). An environment's own worktree folder wins over this. A running session's writers keep the location it started with: a change reaches them from the next session.")),
    live(def("worktrees.custom_path", "Custom worktree path", STRING, "Where worktrees go with worktrees.location = custom: an absolute folder outside the repository. A plain folder such as D:\\Worktrees is fine: worktrees go in <folder>/<repo>/<branch>. Placeholders are optional: a template with {repo}, {branch}, {session} or {task} sets the layout itself, and then needs {branch}, {session} or {task} so each worktree gets its own folder. Until it is set, worktrees.location = custom keeps worktrees in the repository.")),
    live(def("worktrees.branch_prefix", "Worktree branch prefix", STRING, "What the branch of a session's or writer's worktree starts with, such as imperium/. Empty, or ending in / or -, and valid at the start of a git branch name and in a Windows folder name. A running session's writers keep the prefix it started with: a change reaches them from the next session.")),
    live(def("worktrees.base", "Worktree base", STRING, "What a new worktree starts from: head (the repository's current HEAD; a writer always starts from its delegator's HEAD when that is itself a worktree), default (the remote's default branch, else HEAD), or a ref name. It is ignored when the environment's folder is itself a linked worktree: the new worktree starts from where that one is. A running session's writers keep the base it started with: a change reaches them from the next session.")),
    live(choice("worktrees.cleanup", "Worktree cleanup", &["manual", "on-archive", "on-merge"], "When worktrees are removed on their own: manual (only session.delete with remove_worktrees does), on-archive (archiving a session removes its and its writers' worktrees), or on-merge (a clean merge removes the merged worktree).")),
    live(def("worktrees.keep_unmerged", "Keep unmerged worktrees", Bool, "Automatic cleanup never removes a worktree with uncommitted changes or commits its base lacks; it is listed in the result instead.")),
    live(def("worktrees.max_worktrees", "Most worktrees", Integer, "Most worktrees the daemon makes per repository; a new one is refused above it.")),
    live(def("worktrees.max_disk_gb", "Most worktree disk (GB)", Integer, "Most disk the worktrees the daemon made may take per repository, in gigabytes; a new one is refused above it.")),
    live(def("workspaces.root", "Working folders", PathKind, "The folder that holds a working folder for every environment: its Memory.md and a scratch folder per session (deleted when the session is archived). Changing it moves what is there. Empty: <data>/workspaces.")),
    live(def("models.default", "Default model", STRING, "Model for new sessions, as <endpoint>:<model>.")),
    live(def("models.folders", "Model folders", PathList, "Folders scanned for GGUF models, LM Studio and Hugging Face cache folders, and Hugging Face model folders; scanned again at once when changed.")),
    live(def("models.local.enabled", "Local models", Bool, "Local models (llama.cpp, vLLM) are off until you turn them on: while off, none is routed to, picked for a session, started, downloaded or installed, though they and their runtimes stay listed (as off) and can be set up. Each model also has its own switch; a local model runs only when both are on. The daemon writes it once, at the first start of the version that introduced it: on if you had set up local models before (a model folder or download folder with models, a local model row, per-model settings, a custom llama-server, a local default), else off. After that an unset value means off, and adding a folder or a download folder never turns it on. Downloads and runtime installs are refused while it is off. An agent cannot turn it on.")),
    def("models.download_dir", "Model downloads folder", PathKind, "Where Hugging Face downloads go (absolute). Defaults to the first model folder, else <data>/models."),
    live(choice("models.effort", "Reasoning effort", &["low", "medium", "high", "max"], "How hard models that can reason think before answering, for new sessions; each session can change its own. Models that cannot reason are sent nothing.")),
    live(def("models.suggest_downloads", "Suggest model downloads", Bool, "Sessions offer to download a suitable local model from Hugging Face when the best one available is poor for the task. Nothing downloads without your consent.")),
    live(choice("models.list_models", "Model list for agents", LIST_MODELS, "Which agents of new sessions get list_models, which lists the models they may delegate to with their cards and whether each fits in memory: root (the agent that delegates), all (subagents too), or off.")),
    choice("routing.prefer", "Routing preference", &["cheapest", "local", "cloud"], "Tie-breaker among suitable models for subagents."),
    def("routing.builtin_cpu_lane", "CPU lane for critiques", Bool, "Send critique, review, verify and proof-check subagent tasks to a model pinned to the CPU lane when one can take them now, unless a rule of yours matches the task."),
    def("routing.max_queue_wait_s", "Longest queue wait (seconds)", Integer, "A local model whose expected wait for a slot is longer than this is skipped for the next eligible route, with a notice; 0 turns the check off."),
    def("routing.cost_score", "Cost score", Bool, "Rank subagent models by price plus the cost of waiting for them to load and queue, instead of by price alone; ties within a cent go to local models. Off by default."),
    def("routing.score_mtok", "Cost score task size (Mtok)", Number, "Millions of tokens a task is priced at in the cost score (0.02 is about 20,000 tokens)."),
    def("routing.wait_usd_per_min", "Cost of waiting (USD per minute)", Number, "What a minute of model load and queue time counts for in the cost score."),
    def("routing.deadline_tokens", "Deadline check (tokens)", Integer, "Tokens a task is assumed to generate when a task's deadline_s is checked against a local model's measured speed; a model too slow to finish in time is skipped."),
    def("routing.long_context_tokens", "Long context (tokens)", Integer, "Context window a model needs to count as long-context for a task that requires it."),
    def("routing.escalation_attempts", "Escalation retries", Integer, "Times a failed subagent is retried on a stronger route (a rule's escalate list, else the next tier up); Off by default (0): each retry is another model run and is charged to its budget. An unsure local model is never retried on a hosted one."),
    def("routing.knowledge_model", "Knowledge agent model", STRING, "The model subagents meant to be kept as knowledge agents prefer, as a model table id or <endpoint>:<model>. Empty prefers Emperor when it is installed. A model that is turned off, missing or not in the model table falls back to normal routing, with a note."),
    def("escalation.profile", "Escalation profile", STRING, "The harness profile (one of your own agent files, or a built-in one such as consul) that takes over a subagent task that keeps being rejected: it continues that task from where it stands, with the same conversation, tools, permission mode, budget and location, at most once per task. Empty (the default) binds nothing. Only you set it, in your own config.toml: an agent, a project file, the environment or the app settings file cannot, and changing it asks you every time."),
    def("escalation.kinds", "Escalation counts", StringList, "Which rejections count toward a takeover: approval_declined (you declined an approval), tool_failed (a tool did not run or returned an error) and critic_rejected (a critic the engine started for that task refused its result). Default: critic_rejected only."),
    def("escalation.threshold", "Escalation threshold", Integer, "Counted rejections of one subagent task within one turn that start a takeover (1 to 10). Default 2. The count is per task, never across tasks."),
    def("knowledge.enabled", "Knowledge agents", Bool, "Let agents keep finished research subagents as knowledge agents and ask them questions instead of reading the same files again."),
    def("knowledge.max_per_session", "Knowledge agents per session", Integer, "Most knowledge agents one session keeps."),
    def("knowledge.parallel_answers", "Parallel answers", Integer, "Questions one knowledge agent answers at once on a hosted model (a local model always answers one at a time)."),
    def("knowledge.answer_max_steps", "Steps per answer", Integer, "Most model calls one answer may make."),
    def("knowledge.max_questions_per_turn", "Questions per turn", Integer, "Most questions one agent may ask in one turn."),
    def("knowledge.answer_reserve", "Answer reserve", Number, "Share of the model's context window a knowledge agent's conversation must leave free for answers (0.25 is 25%)."),
    def("knowledge.stale_threshold", "Stale share", Number, "Share of a knowledge agent's file sources that changed since they were read, above which its answers are marked degraded."),
    def("knowledge.default_timeout_s", "Question timeout (seconds)", Integer, "How long a question waits for its answer unless the call asks for another time (at most 600). The wait pauses while the session is stopped."),
    choice("runtime.llamacpp.backend", "llama.cpp backend", &["auto", "cpu", "vulkan", "cuda12", "cuda13", "rocm", "metal"], "Runtime pack used to run local GGUF models."),
    live(def("runtime.llamacpp.custom_path", "Custom llama-server", PathKind, "Your own llama-server executable, used instead of an installed runtime for models loaded from then on.")),
    def("runtime.llamacpp.find_existing", "Use a llama-server found here", Bool, "With no runtime installed and no custom llama-server, use one already on this computer (on PATH or in a llama.cpp build in your home folder) that starts and supports the flags Imperium passes."),
    def("runtime.llamacpp.context", "Max context per agent", STRING, "Most tokens one agent may use on a local model: auto (what the model was trained for, capped to what fits in memory) or a number of tokens. The KV cache starts small and grows on demand up to it."),
    def("runtime.llamacpp.auto_install", "Offer to download llama.cpp", Bool, "With no usable llama-server (or only a CPU build on a machine with a GPU), offer llama.cpp's official build for this computer the first time a local model is needed. It is only offered: nothing is downloaded until you approve it, in Local models or with `imperium runtime install`."),
    choice("runtime.llamacpp.update_external", "Update a package-manager llama.cpp", &["off", "ask", "auto"], "When a llama-server installed with winget, scoop, Chocolatey, or Homebrew is older than the llama.cpp release Imperium pins: off, ask (offer Update in Local models), or auto (upgrade it while no model is loaded from it)."),
    def("runtime.llamacpp.check_updates", "Check for llama.cpp updates", Bool, "Look for a newer llama.cpp release at most once a day (a small request to GitHub, only while local models are on) and show it as an available update. A check downloads nothing; updating always asks first."),
    def("runtime.llamacpp.parallel", "Parallel slots", Integer, "Slots per loaded model (agents served at once)."),
    choice("runtime.llamacpp.cache_type", "KV cache type", &["f16", "q8_0", "q4_0"], "Precision of the KV cache."),
    def("runtime.llamacpp.idle_unload_s", "Idle unload (seconds)", Integer, "Seconds an unused model stays loaded."),
    def("runtime.llamacpp.gpu_rebalance", "Rebalance GPU offload", Bool, "Re-plan how many layers of each running llama.cpp model sit on the GPU as VRAM frees up. A model that started with layers on the CPU restarts, once its calls have drained and its saved slots are restored, with more (or all) of them on the GPU. Never moves layers off the GPU; at most one upgrade per model per 5 minutes."),
    def("runtime.llamacpp.ram_headroom_mb", "RAM headroom (MB)", Integer, "System memory kept free when placing models."),
    def("runtime.llamacpp.extra_args", "Extra llama-server arguments", StringList, "Arguments added to every llama-server, such as --flash-attn on."),
    def("runtime.vllm.command", "vLLM command", STRING, "The vllm executable for Hugging Face model folders (Linux, and Windows through WSL2). Empty uses the managed environment (`imperium runtime vllm setup`) when there is one, else `vllm` on PATH; `vllm` forces the one on PATH."),
    def("runtime.vllm.max_gpu_memory_utilization", "vLLM GPU memory share", Number, "Upper bound for vLLM's share of GPU memory (0-1)."),
    def("runtime.vllm.extra_args", "Extra vLLM arguments", StringList, "Arguments added to vllm serve."),
    def("runtime.vllm.version", "vLLM version", STRING, "The vLLM release the managed environment installs (`imperium runtime vllm setup`); empty is the one Imperium pins."),
    def("runtime.vllm.docker_image", "vLLM Docker image", STRING, "The Docker image the managed environment pulls (`imperium runtime vllm setup --docker`); empty is the one Imperium pins."),
    def("runtime.vllm.wsl_distro", "vLLM WSL distribution", STRING, "On Windows, the WSL2 distribution vLLM runs in (`imperium runtime vllm setup --wsl`); empty is WSL's default distribution."),
    def("runtime.ncm.custom_path", "ncm-server", PathKind, "The ncm-server you built (cargo build --release -p ncm-server --features cuda in Imperium-Models models/ncm), for Princeps (ncm:) models. Set it with `imperium runtime ncm use <path>` at a terminal, which shows its SHA-256 without running it and, once you confirm, copies it into Imperium's data folder and records whether it has CUDA; that copy is what runs. There are no ncm-server releases yet, and none is looked for on PATH."),
    choice("runtime.ncm.device", "NCM device", &["auto", "cuda", "cpu"], "Where ncm-server runs a model: auto (CUDA when the approved build has it and the model fits on the GPU, else the CPU), cuda, or cpu."),
    // TODO: `runtime.ncm.quant` (--quant) and `runtime.ncm.speculate` (--speculate) return once a
    // published ncm-server (Imperium-Models main) takes those flags; until then either one would
    // make every NCM load fail on an unknown argument.
    def("runtime.ncm.context", "NCM context per call", STRING, "Most tokens one call to an NCM model may use: auto (the model's ceiling, capped to what fits) or a number of tokens. Default 32768: prefill, not memory, is what a long context costs."),
    def("runtime.ncm.extra_args", "Extra ncm-server arguments", StringList, "Arguments added to every ncm-server. --host and --port are refused: it always listens on 127.0.0.1."),
    live(choice("limits.mode", "Resource caps", &["enforce", "warn", "off"], "What happens when a process Imperium started reaches its cap: enforce (the OS stops it and the agent is told), warn (only noted), or off (no caps at all; the low-memory watchdog keeps its own switch). Only you can change it: an agent's `imperium config set limits.mode` is refused, and a project's file or an environment variable can only move it towards enforce.")),
    live(def("limits.commands.memory_mb", "Commands: memory (MiB)", STRING, "Memory of one unit of an agent's commands (foreground, background, scheduled, environment runtimes, installs): auto (25% of RAM, between 2 and 16 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started.")),
    live(def("limits.commands.processes", "Commands: processes", STRING, "Processes in one unit of an agent's commands (foreground, background, scheduled, environment runtimes, installs): auto (1024) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this.")),
    live(def("limits.commands.cpu_percent", "Commands: CPU (%)", Integer, "Share of the whole machine's CPU one unit of an agent's commands (foreground, background, scheduled, environment runtimes, installs) may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup.")),
    live(def("limits.mcp.memory_mb", "MCP servers: memory (MiB)", STRING, "Memory of one unit of stdio MCP servers, plugin servers included: auto (2 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started.")),
    live(def("limits.mcp.processes", "MCP servers: processes", STRING, "Processes in one unit of stdio MCP servers, plugin servers included: auto (256) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this.")),
    live(def("limits.mcp.cpu_percent", "MCP servers: CPU (%)", Integer, "Share of the whole machine's CPU one unit of stdio MCP servers, plugin servers included may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup.")),
    live(def("limits.hooks.memory_mb", "Hooks: memory (MiB)", STRING, "Memory of one unit of command hooks: auto (2 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started.")),
    live(def("limits.hooks.processes", "Hooks: processes", STRING, "Processes in one unit of command hooks: auto (64) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this.")),
    live(def("limits.hooks.cpu_percent", "Hooks: CPU (%)", Integer, "Share of the whole machine's CPU one unit of command hooks may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup.")),
    live(def("limits.browser.memory_mb", "Browser: memory (MiB)", STRING, "Memory of one unit of the browser an agent drives: auto (4 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started.")),
    live(def("limits.browser.processes", "Browser: processes", STRING, "Processes in one unit of the browser an agent drives: auto (512) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this.")),
    live(def("limits.browser.cpu_percent", "Browser: CPU (%)", Integer, "Share of the whole machine's CPU one unit of the browser an agent drives may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup.")),
    live(def("limits.internal.memory_mb", "Daemon tools: memory (MiB)", STRING, "Memory of one unit of git, gh, probes and the updater: auto (2 GiB) or a number of MiB (at least 64). A unit that reaches it is stopped whole, with everything it started.")),
    live(def("limits.internal.processes", "Daemon tools: processes", STRING, "Processes in one unit of git, gh, probes and the updater: auto (128) or a number (at least 8). Linux counts tasks, threads included, so its cap is a multiple of this.")),
    live(def("limits.internal.cpu_percent", "Daemon tools: CPU (%)", Integer, "Share of the whole machine's CPU one unit of git, gh, probes and the updater may use, 5 to 100; 0 is no cap. Not enforced on macOS or on Linux without a delegated cgroup.")),
    live(choice("limits.models.mode", "Model caps", &["enforce", "warn", "off"], "What happens when a local model's server passes its cap (1.5 times the planner's estimate plus the margin): enforce, warn (the default), or off.")),
    live(def("limits.models.margin_mb", "Model cap margin (MiB)", Integer, "Memory added to a local model's cap above the residency planner's estimate.")),
    live(def("limits.session.memory_mb", "Session: memory (MiB)", STRING, "Memory of every capped unit of one session together: auto (half of RAM, at most 48 GiB) or a number of MiB. The unit using most is stopped when it is passed.")),
    live(def("limits.session.processes", "Session: processes", STRING, "Processes of every capped unit of one session together: auto (4096) or a number.")),
    live(def("limits.total.memory_mb", "Total: memory (MiB)", STRING, "Memory of every capped unit of every session together: auto (75% of RAM less the watchdog's reserve) or a number of MiB.")),
    live(def("limits.total.processes", "Total: processes", STRING, "Processes of every capped unit together: auto (8192) or a number.")),
    live(def("limits.watchdog.enabled", "Low-memory watchdog", Bool, "Stop Imperium's own processes, lowest value first, before the machine runs out of memory, whatever is using it. It never touches a program Imperium did not start.")),
    live(def("limits.watchdog.reserve_mb", "Watchdog reserve (MiB)", STRING, "Free memory the watchdog keeps: auto (8% of RAM, at least 2 GiB) or a number of MiB.")),
    def("hardware.vram_mb", "VRAM override (MB)", Integer, "Overrides the probed GPU memory; empty uses the probe."),
    def("hardware.ram_mb", "RAM override (MB)", Integer, "Overrides the probed system memory; empty uses the probe."),
    def("gpu.enabled", "GPU compute profile", Bool, "While a local model, training run or media job uses the GPU, select the saved compute profile; select your own again when the last stops. Imperium only selects saved profiles; it never changes clocks. If Afterburner is not running, the first job can wait up to 10 seconds for the switch."),
    choice("gpu.backend", "GPU profile backend", &["afterburner"], "The program that selects the saved profile."),
    def("gpu.afterburner_path", "Afterburner executable", PathKind, "MSIAfterburner.exe, started with -ProfileN."),
    def("gpu.compute_profile", "Compute profile (1-5)", Integer, "The saved profile to use while the GPU computes, such as one at stock clocks. Unset keeps switching off."),
    def("gpu.restore_profile", "Your profile (1-5)", Integer, "The saved profile to select when the last GPU job stops. Unset keeps switching off."),
    def("gpu.max_clock_mhz", "Clock warning (MHz)", Integer, "Warn when the GPU's graphics clock is above this as a job starts. Empty never warns."),
    def("mcp.trusted_projects", "Trusted MCP projects", PathList, "Project folders whose .mcp.json servers may start."),
    def("extensions.plugin_dirs", "Plugin folders", PathList, "More plugin folders (Claude Code layout), besides <config>/plugins."),
    def("extensions.disabled_plugins", "Disabled plugins", StringList, "Plugins, by name, whose skills, commands, hooks, and servers are not loaded."),
    def("extensions.lazy", "Load extensions on use", Bool, "Agents start with each skill's and plugin's name and description, and load the rest on first use. Off loads every skill's instructions and starts every plugin's servers up front."),
    def("extensions.eager", "Always-loaded extensions", StringList, "Skills and plugins, by name, loaded up front even when extensions load on use."),
    def("memory.enabled", "Memory", Bool, "Global memory and each environment's Memory.md for agents."),
    choice("memory.write.global", "Save global memories", WRITE_POLICY, "Whether agents may save global memories (about you, everywhere)."),
    choice("memory.write.environment", "Save environment memory", WRITE_POLICY, "Whether agents may write to an environment's Memory.md, which holds what is true of that environment and its projects. Every later session there reads it, so ask shows the whole entry."),
    def("memory.recall", "Recall memories", Bool, "Put the best-matching memories before each message."),
    def("memory.max_index_tokens", "Memory index budget", Integer, "Tokens for the memory index in agent instructions."),
    def("memory.max_recall_tokens", "Recall budget", Integer, "Tokens for recalled memories per message."),
    def("memory.session_search", "Session search", Bool, "Index sessions in the background so they can be searched, and let agents search earlier sessions."),
    choice("memory.session_search_scope", "Agents search sessions in", SESSION_SEARCH_SCOPE, "environment: only the agent's own environment; all: every environment."),
    def("memory.embedding_model", "Embedding model", STRING, "Model table id or <endpoint>:<model> of an embedding model for search by meaning; empty searches by keyword only."),
    live(def("policy.personality", "Personality", STRING, "The root agent's voice with the user, by id: a file in <config>/personalities/ (which wins) or a workflow pack's personalities/ folder. none turns it off; an id that is not found uses marcus_aurelius. Applies to new sessions; subagents never get one.")),
    def("workflow.enabled", "Workflow packs", Bool, "Serve workflow packs and project instruction files to agents."),
    def("workflow.packs", "Workflow folders", PathList, "Workflow folders, such as a clone of Imperium Doctrine."),
    def("workflow.default_pack", "Bundled workflow", Bool, "With no workflow folders, use the bundled Imperium Doctrine snapshot."),
    choice("workflow.enforce", "Enforce workflow", &["required-before-action", "warn", "off"], "Whether writes and commands wait until required context is loaded."),
    def("github.autofix.enabled", "GitHub auto-fix", Bool, "Fix your pull requests whose checks fail."),
    choice("github.autofix.push", "Auto-fix pushes", &["ask", "auto"], "Ask before each push, or push without asking."),
    def("github.autofix.max_attempts_per_pr", "Auto-fix attempts", Integer, "Failing commits per pull request before auto-fix stops."),
    def("github.automerge.allowed", "Allow auto-merge", Bool, "Whether the desktop app may ask GitHub to auto-merge a pull request when you turn the switch on. Off refuses every request. It never turns auto-merge on by itself, and only this file (not a project's) is read for it."),
    choice("github.automerge.default_method", "Preferred merge method", &["squash", "merge", "rebase"], "The merge method the pull-request card preselects when the repository allows it; otherwise the first allowed of squash, merge and rebase. It never turns auto-merge on."),
    def("github.session_gh", "Environments that keep gh's login", StringList, "Ids of environments whose sessions keep the GitHub CLI's login: their commands keep GH_TOKEN, GITHUB_TOKEN and GH_CONFIG_DIR and the OS sandbox does not hide gh's config folder. Off for every other environment."),
    def("github.autofix.poll_s", "Auto-fix polling (seconds)", Integer, "How often pull requests are checked."),
    def("github.autofix.responders", "Auto-fix responders", StringList, "Which kinds of wake exist at all: fix_ci, address_review and resolve_conflicts. A pull request's own auto-fix switch then turns them on for that pull request; a wake needs both."),
    def("github.autofix.model", "Auto-fix model", STRING, "Model for fix sessions; empty uses the default model."),
    choice("github.autofix.comment", "Auto-fix replies", &["ask", "auto"], "Ask before each reply to a review thread, showing its exact text (which you may edit), or post replies without asking. auto is risky: a reviewer with write access can steer the session into reading a file and the summary is then posted publicly; a reply that looks like a key or token still asks."),
    def("github.autofix.comment_replies_per_hour", "Auto-fix replies per hour", Integer, "Replies to review threads per pull request per hour; more are held and not posted."),
    def("github.autofix.budget_usd_per_day", "Auto-fix daily budget (USD)", Number, "What auto-fix wakes may spend per day on models with prices; once spent, wakes stop until the next day. 0 is no limit."),
    live(choice("permissions.mode", "Permission mode", &["ask", "default", "auto", "accept_edits", "plan", "full"], "How new sessions approve their agents' actions: ask (before anything that is not read-only, whatever the allow rules say), default (writes and commands ask unless a rule allows them), auto (like default, but a small classifier model lets routine in-scope calls run; anything it is unsure of asks you, and the safety floor, deny rules and ask rules are never put to it), accept_edits (file edits run without asking), plan (read and plan only: no writes or commands), or full (everything runs except what deny rules or the safety floor stop). Each session can change its own.")),
    live(choice("permissions.subagent_push", "Subagent pushes", &["deny", "ask"], "What a subagent's git push does: deny (the default) refuses it in every permission mode, since only the root agent publishes work, or ask puts each push to you. Applies to sessions started afterwards.")),
    live(def("permissions.read_only_commands", "Read-only commands without asking", Bool, "Off by default. On, commands that only read or print (ls, cat, head, tail, grep, find, wc, diff, stat, du, cd, pwd, echo, which, read-only git, and dir, type, findstr and where on Windows) run without a rule in every mode but ask. Every path they name is still checked: a secret file (.env, keys) or a credential folder (~/.ssh, ~/.aws, ...) asks, and a Read deny rule refuses. Interpreters (python -c, node -e) are never covered. Only you can turn it on. Applies to sessions started afterwards.")),
    live(def("permissions.check_redirect_targets", "Allow rules may cover redirects", Bool, "Off by default: any redirect to or from a file keeps an allow rule from matching the command. On, the command may match an allow rule once every redirect target is plainly named, lies in the working directory, is not a protected or secret file and no ask rule names it. Only you can turn it on. Applies to sessions started afterwards.")),
    live(def("permissions.accept_edits_commands", "accept_edits runs file commands", Bool, "Off by default. On, the accept_edits mode will also run mkdir, touch, mv, cp, rm, rmdir and sed -i inside the working folders once the modes update lands; until then it changes nothing. Only you can turn it on.")),
    live(def("permissions.auto.model", "Auto-mode classifier", STRING, "The model that classifies calls in the auto permission mode: a model table id or <endpoint>:<model> spec of a row in the model table. Empty: routing picks the cheapest basic-tier model, on this machine when the session's model runs here. A hosted row is refused for a local session (the call would leave the machine) and the call asks you instead.")),
    live(def("permissions.auto.timeout_s", "Auto-mode timeout (seconds)", Integer, "Seconds one classification may take, a local model's loading included; a late answer asks you.")),
    live(def("permissions.auto.max_fallbacks", "Auto-mode fallbacks before resting", Integer, "Consecutive classifications that ended in an ask or an error after which the classifier rests and every call asks you; 0 never rests.")),
    live(def("permissions.auto.cooldown_s", "Auto-mode rest (seconds)", Integer, "Seconds the classifier rests after the fallbacks in a row above.")),
    choice("isolation.tier", "Isolation tier", &["policy", "os", "container"], "Where agents' commands run."),
    choice("isolation.os_backend", "OS tier backend", &["bwrap", "landlock"], "What the OS tier uses on Linux: bwrap (bubblewrap) or landlock (the command restricts its own file and TCP access; needs Linux 5.13 or later, and 6.7 or later with the network off). A host without it refuses commands rather than running them unconfined."),
    def("isolation.container_runtime", "Container runtime", STRING, "Container runtime for the container tier, such as docker."),
    def("isolation.container_image", "Container image", STRING, "Image commands run in for the container tier."),
    def("isolation.network", "Network in sandbox", Bool, "Whether sandboxed and container commands may use the network."),
    def("web.enabled", "Web tools", Bool, "Offer web_fetch (and web_search with a provider) to agents."),
    choice("web.search", "Web search provider", &["none", "searxng", "brave", "tavily", "kagi", "exa"], "Provider behind web_search. With none, web_search tells the agent to ask you to set one up: give a SearXNG URL below, or a Brave, Tavily, Kagi or Exa key (the key settings below hold keychain secret names; store the key itself with `imperium secret set <name>`)."),
    def("web.searxng_url", "SearXNG URL", STRING, "A SearXNG instance with the JSON format enabled."),
    def("web.api_key", "Search API key", SecretRef, "Keychain secret holding the Brave, Tavily, Kagi, or Exa key; a provider's own key below wins over it."),
    def("web.search_fallback", "Search fallback providers", StringList, "Providers tried in this order after the one above when it is blocked, fails or finds nothing: searxng, brave, tavily, kagi, or exa. The result says which one answered. Empty: no fallback."),
    def("web.brave_key", "Brave Search API key", SecretRef, "Keychain secret holding your Brave Search API key."),
    def("web.tavily_key", "Tavily API key", SecretRef, "Keychain secret holding your Tavily key."),
    def("web.kagi_key", "Kagi API token", SecretRef, "Keychain secret holding your Kagi Search API token."),
    def("web.exa_key", "Exa API key", SecretRef, "Keychain secret holding your Exa key."),
    def("web.archive_fallback", "Archived copies of blocked pages", Bool, "Off by default. When web_fetch meets a CAPTCHA or bot-protection challenge, ask the Wayback Machine (web.archive.org) for a copy; the result says it is archived and when. Sends only the page's URL, and only for public pages: never for URLs with credentials, single-label or private-network names (.local, .internal, .corp, .lan, .home.arpa), private or loopback addresses, or names that resolve to them."),
    def("web.allow_domains", "Allowed domains", StringList, "Domains web_fetch reads without asking (subdomains included)."),
    def("web.cache_ttl_s", "Fetch cache lifetime (seconds)", Integer, "How long web_fetch reuses a page it has read; 0 turns the cache off. Pages with Cache-Control no-store, private or no-cache, cookies, or authentication are never cached."),
    def("web.cache_max_mb", "Fetch cache size (MB)", Integer, "The most disk the web_fetch cache may use; the oldest pages go first. 0 turns the cache off."),
    choice("web.robots", "robots.txt", &["respect", "off"], "respect: web_fetch refuses pages the host's robots.txt disallows for Imperium; off: it does not check."),
    choice("web.robots_unreachable", "Unreadable robots.txt", &["allow", "deny"], "When a host's robots.txt cannot be read (a server error or no connection): allow fetching (fail open) or refuse it (fail closed). A missing file (404) always allows."),
    def("web.browser", "Browser tools", Bool, "Offer browser tools (Chrome, Chromium, or Edge over CDP)."),
    def("web.browser_path", "Browser path", PathKind, "The browser to drive; found automatically when empty."),
    def("web.headless", "Headless browser", Bool, "Run the browser without a window."),
    def("web.download_dir", "Browser downloads folder", PathKind, "Where browser_download saves files, an absolute folder. Empty means a downloads folder in the session's scratch folder."),
    def("web.download_max_mb", "Largest download (MB)", Integer, "The largest file browser_download saves; 0 turns downloads off. Browsers never download on their own."),
    choice("media.image.backend", "Image backend", &["openai", "comfyui"], "Image generation through an images API endpoint or ComfyUI."),
    def("media.image.endpoint", "Image endpoint", STRING, "The [endpoints] entry for the openai backend."),
    def("media.image.model", "Image model", STRING, "Model for the openai backend."),
    def("media.image.comfyui_url", "ComfyUI URL", STRING, "ComfyUI server for the comfyui backend."),
    def("media.image.workflow", "ComfyUI workflow", PathKind, "API-format ComfyUI workflow containing {{prompt}}."),
    choice("voice.transcription", "Push-to-talk transcription", &["hosted", "local"], "hosted: send recordings to the [media.transcription] endpoint. local: the daemon runs a whisper.cpp whisper-server on this machine for you, starting it when you speak and stopping it when idle; recordings never leave the machine."),
    def("voice.local.binary", "whisper-server", PathKind, "The whisper.cpp whisper-server executable for local transcription; found on PATH when empty."),
    def("voice.local.model", "Whisper model", PathKind, "The ggml whisper model file (such as ggml-base.en.bin) for local transcription."),
    def("voice.local.download", "Download the whisper model", Bool, "With no model file set, download voice.local.model_file from voice.local.model_repo on Hugging Face the first time local transcription is used. Off: nothing is downloaded."),
    def("voice.local.model_repo", "Whisper model repository", STRING, "The Hugging Face repository the model is downloaded from."),
    def("voice.local.model_file", "Whisper model file", STRING, "The file in that repository to download."),
    choice("voice.local.gpu", "Whisper on the GPU", &["auto", "off"], "auto: use the GPU when it has room beside the loaded language models, else the CPU; off: always the CPU. The server never makes a language model leave, and leaves the GPU itself when a language model needs the room."),
    def("voice.local.threads", "Whisper threads", Integer, "CPU threads for whisper-server; 0 lets it choose."),
    def("voice.local.language", "Whisper language", STRING, "A language code such as en, or auto to detect it."),
    def("voice.local.idle_stop_s", "Stop whisper after idle (seconds)", Integer, "Seconds without a transcription before whisper-server stops and gives its memory back; 0 keeps it running."),
    def("voice.local.start_timeout_s", "Whisper start timeout (seconds)", Integer, "Seconds whisper-server may take to load its model before starting is abandoned."),
    def("voice.local.convert", "Decode recordings with ffmpeg", Bool, "Start whisper-server with --convert so the app's WebM/Opus recordings are decoded by ffmpeg, which must be installed."),
    def("voice.local.extra_args", "Whisper extra arguments", StringList, "Extra command-line arguments for whisper-server."),
    def("phone.bind", "Phone listener address", STRING, "Address and port to serve paired phones on, such as 127.0.0.1:7681; empty is off. Only loopback addresses are accepted unless the next setting allows more: reach it from a phone through an encrypting proxy such as tailscale serve."),
    def("phone.allow_lan", "Allow the phone listener on the network", Bool, "Lets the phone address be one that other computers can reach, and makes the listener serve HTTPS with a self-signed certificate. Risky on a shared network: the phone must accept the certificate warning, so compare the fingerprint `imperium phone pair` prints before you do."),
    live(def("api.openai_compatible.enabled", "OpenAI-compatible API", Bool, "Serve your local models to other tools as an OpenAI-compatible API on this computer. Requests need the API token shown in Settings → API; the server starts and stops at once.")),
    live(def("api.openai_compatible.port", "API port", Integer, "Port of the API server; 0 picks a free one the first time the API is enabled and keeps it.")),
    live(def("api.openai_compatible.bind", "API address", STRING, "Address the API server listens on. Only loopback addresses (127.0.0.1) are accepted unless the next setting allows more.")),
    live(def("api.openai_compatible.allow_lan", "Allow the API on the network", Bool, "Lets the API address be one that other computers can reach. Risky: the API uses plain HTTP, so anyone on the network who learns the token can use your models (and the hosted ones you expose).")),
    live(def("api.openai_compatible.max_concurrent", "API calls at once", Integer, "Most calls the API serves at once, running or waiting for a model; one more is refused with a 429 error so a runaway tool cannot pile up work.")),
    live(def("api.openai_compatible.expose", "Hosted models in the API", StringList, "Specs (<endpoint>:<model>) of hosted models other tools may use through the API, spending your keys and money. Local models need no entry; hosted ones are never served unless listed.")),
    def("pets.enabled", "Pets", Bool, "Show a desktop pet."),
    def("pets.pet", "Pet", STRING, "The pet's id; the first found when empty."),
    def("pets.folders", "Pet folders", PathList, "More folders of Pixel Pets v3 packages, besides <config>/pets."),
    def("pets.sleep_after_minutes", "Pet sleeps after (minutes)", Integer, "Idle minutes before the pet sleeps."),
    def("pets.fidget", "Pet fidgets", Bool, "Idle fidget animations."),
    choice("resume.mode", "When usage runs out", &["wait_for_reset", "at_time", "retry_every", "stop"], "How sessions wait when a provider's usage or rate limit is hit."),
    def("resume.at_time", "Resume at", STRING, "Local HH:MM time to resume, for at_time."),
    def("resume.retry_every_minutes", "Retry every (minutes)", Integer, "Retry interval, for retry_every."),
    def("resume.max_wait_hours", "Longest wait (hours)", Integer, "Longest a session waits in one turn."),
    live(def("context.auto_compact_at", "Compact at", Number, "Compact an agent's conversation mid-turn when the next model call would use this share of its model's context window (0.85 is 85%); 0 never does. Needs a known context window.")),
    choice("harness.dereference", "Rewrite messages", HARNESS_MODE, "Before the root agent reads a message, a small call rewrites it into a standalone prompt (pronouns and \"that file\" replaced by what they refer to). auto does it only when the root agent's model runs on this machine; the original message stays in the transcript, and a failed or slow rewrite is skipped."),
    def("harness.dereference_max_tokens", "Rewrite length (tokens)", Integer, "Most tokens the rewriting call may write."),
    def("harness.dereference_timeout_s", "Rewrite timeout (seconds)", Integer, "Seconds the rewriting call may take before the original message is used."),
    def("harness.dereference_history_chars", "Rewrite history (characters)", Integer, "Characters of earlier conversation the rewriting call reads."),
    choice("harness.state", "Session state", HARNESS_MODE, "Keep the entities, goals and constraints of the conversation as a small JSON object kept with the session, and put it at the top of each turn (offers update_state). auto: only when the root agent's model runs on this machine."),
    def("harness.state_max_chars", "Session state size (characters)", Integer, "Most characters the session state may take; the oldest entries are dropped first."),
    def("harness.state_reemit_turns", "Repeat the state after (turns)", Integer, "Repeat the session state at the top of a turn when its newest copy is this many user turns back; 0 repeats it only when it changes."),
    choice("harness.hints", "Ambiguity hints", HARNESS_MODE, "Put guidance for messages that point at something unseen (\"that file\", \"the issue from earlier\", \"deploy it\") at the top of the turn they arrive in. auto: only when the root agent's model runs on this machine."),
    choice("harness.clarify", "Ask instead of guessing", HARNESS_MODE, "Offer the root agent request_clarification and tell it to ask when its confidence is low instead of guessing. auto: only when the root agent's model runs on this machine; never in unattended sessions."),
    def("harness.clarify_below", "Ask below confidence", Number, "Confidence (0 to 1) below which the root agent asks with request_clarification instead of guessing."),
    def("harness.adaptive_effort", "Adaptive reasoning effort", Bool, "Think at low effort on a model call that follows a tool result that worked, and at the session's effort on the first call of a turn and after a failure. Off sends the session's effort on every call."),
    choice("harness.tool_loading", "Reach tools on demand", HARNESS_MODE, "Offer the agent a small fixed list (the file and command tools, tool_search and call_tool) and let it find and run every other tool by name, instead of sending every tool's schema on every call. auto: only when the agent's model runs on this machine. Off by default."),
    choice("harness.task_scope", "Scope context to the task", HARNESS_MODE, "Tag what each plan step or finished subagent task loads, so that material can leave the conversation when the task ends. auto: only when the agent's model runs on this machine. Off by default; off leaves the conversation unchanged."),
    def("harness.task_scope_summary_tokens", "Scope summary size (tokens)", Integer, "Most tokens the summary that replaces a finished task's tool results may take."),
    def("harness.task_scope_min_tokens", "Smallest scope to eject (tokens)", Integer, "A finished task whose tool results are smaller than this stays in the conversation: a summary would save little."),
    def("harness.task_scope_store_mib", "Scope store size (MiB)", Integer, "Most MiB the scope store may take for one session. Only your own configuration sets it."),
    def("harness.task_scope_max_mib", "Largest scope (MiB)", Integer, "Most MiB one finished task's results may take in the scope store; a larger one is not ejected. Never more than the whole store."),
    def("harness.result_spill", "Save large tool results to a file", Bool, "When a tool result is too large for the conversation (a sixteenth of the agent's context window, never below the minimum), save it to a file in the session's results folder and show the agent its first and last lines and the path, so it reads ranges with read_file or searches with grep. Applies to every agent. Off keeps results in the conversation."),
    def("harness.result_spill_min_chars", "Large result minimum (characters)", Integer, "The fewest characters of a tool result kept whole in the conversation before it is saved to a file, whatever the context window."),
    def("harness.clear_stale_results", "Clear stale tool results first", Bool, "When a conversation reaches the compaction threshold, first replace the results of file reads, searches and fetches from older turns with a short stub (the call and its arguments stay), and skip the summary when that frees enough room. Nothing changes below the threshold."),
    def("harness.parallel_reads", "Parallel read-only calls", Integer, "When a model step makes several file reads, listings or searches in a row, run up to this many at the same time (0 or 1 runs them one after another, 8 is the most). Results go back to the model in the order it called them; anything that writes, runs a command or asks for approval keeps its place in the order."),
    def("harness.clear_after_turns", "Keep tool results of the last (turns)", Integer, "How many of the latest user turns keep their tool results when stale ones are cleared; at least 1."),
    def("sessions.auto_archive_after_days", "Archive idle sessions after (days)", Integer, "Archive a session after this many days without activity; 0 never does. Working, waiting, pinned, and project-agent sessions are never archived."),
    def("sessions.auto_archive_on_pr_close", "Archive when the pull request closes", Bool, "Archive a session once the pull request it watches is merged or closed."),
    def("sessions.agent_state_keep", "Keep agent state", Bool, "Keep each agent's conversation, plan, and usage beside the session's files, so finished subagents can be resumed with a follow-up, also after a restart. Deleted with the session."),
    def("sessions.checkpoints", "Checkpoints", Bool, "Before each turn that changes files in a git repository, record the session's files as a commit on a private ref (refs/imperium/checkpoints/<session>/<n>), so the files and the conversation can be rewound. The index, HEAD, and branches are never touched."),
    def("attachments.describe", "Describe images", Bool, "When the session's model cannot see images, describe an attached image (or the pages of a scanned PDF) with a vision-capable model and give the model the description, marked as machine-generated, in place of the image. Off, or with no such model, the model is told the image could not be seen."),
    def("attachments.describe_with", "Describing model", STRING, "The model that describes images: a model table id or <endpoint>:<model> spec of a row in the model table, used as given: naming a hosted row sends the image to that provider even when the session's model runs on this machine. Empty: a row tagged vision, picked by routing (on this machine when the session's model runs here; in a hosted session possibly another provider's)."),
    def("attachments.describe_max_tokens", "Description length (tokens)", Integer, "Most tokens one image's description may take."),
    def("attachments.describe_timeout_s", "Description timeout (seconds)", Integer, "Seconds one description may take, a local model's loading included, before the image is noted as not described. A message's descriptions take twice this at most; a model that timed out or failed is not asked again for its other images."),
    def("attachments.describe_max_images", "Images described per message", Integer, "Most images described for one message; the rest are noted as not described."),
    def("attachments.describe_max_chars", "Description budget (characters)", Integer, "Most characters of image descriptions one message may carry in all."),
    live(def("terminal.enabled", "Terminals", Bool, "Let the desktop app open terminals in a session's working folder. Off refuses new terminals. Only this file is read for it, never a project's.")),
    live(def("terminal.shell", "Terminal shell", StringList, "The shell terminals run, as the program and its arguments. Empty: your account's login shell on macOS and Linux (when /etc/shells lists it), PowerShell on Windows. A bare name is looked up on PATH, skipping relative folders and the session's own folders. Only this file is read for it, never a project's.")),
    live(def("sessions.attachment_max_mib", "Largest attachment (MiB)", Integer, "The largest file that can be attached to a message. Files pasted or dropped from outside the session's folders are copied into its attachments folder; uploads from the app travel over the daemon connection, which takes about 12 MiB at most.")),
];

/// The setting with this dotted key.
pub fn setting(key: &str) -> Option<&'static SettingDef> {
    SETTINGS.iter().find(|def| def.key == key)
}

/// A setting with its default and effective values (JSON) and the layer that set it.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingState {
    pub def: &'static SettingDef,
    pub default: Json,
    /// The effective value; for a secret reference, the secret's name.
    pub value: Json,
    pub source: Source,
}

impl SettingState {
    /// Whether a layer above the user file (the app's model settings, a project, or an
    /// environment variable) sets it, so the user file's value does not apply.
    pub fn overridden(&self) -> bool {
        matches!(
            self.source,
            Source::App(_) | Source::Project(_) | Source::Environment(_)
        )
    }
}

/// Every setting's state in `config`.
pub fn describe(config: &Config) -> Vec<SettingState> {
    let defaults = default_values();
    SETTINGS
        .iter()
        .map(|def| state(def, config, &defaults))
        .collect()
}

/// One setting's state in `config`, or `None` for an unknown key.
pub fn describe_key(config: &Config, key: &str) -> Option<SettingState> {
    setting(key).map(|def| state(def, config, &default_values()))
}

fn default_values() -> Json {
    let settings = Config::from_layers([Layer::defaults()])
        .settings()
        .expect("built-in defaults are valid (covered by tests)");
    serde_json::to_value(settings).expect("settings serialise to JSON")
}

fn state(def: &'static SettingDef, config: &Config, defaults: &Json) -> SettingState {
    let default = lookup(defaults, def.key);
    let default = match def.kind {
        SettingKind::SecretRef => secret_name(&default),
        _ => default,
    };
    let leaf = match def.kind {
        SettingKind::SecretRef => format!("{}.secret", def.key),
        _ => def.key.to_string(),
    };
    let explained = config.explain(def.key);
    let source = config
        .explain(&leaf)
        .and_then(|explained| explained.source.cloned())
        .unwrap_or(Source::Default);
    let value = match explained {
        // Unset, `models.local.enabled` follows whether local models were set up before.
        None if def.key == "models.local.enabled" => config.settings().map_or_else(
            |_| default.clone(),
            |settings| Json::Bool(settings.models.local.enabled),
        ),
        Some(explained) => match def.kind {
            SettingKind::SecretRef => secret_name(&toml_to_json(explained.value)),
            _ => toml_to_json(explained.value),
        },
        None => default.clone(),
    };
    SettingState {
        def,
        default,
        value,
        source,
    }
}

fn lookup(value: &Json, key: &str) -> Json {
    key.split('.')
        .try_fold(value, |value, part| value.get(part))
        .cloned()
        .unwrap_or(Json::Null)
}

fn secret_name(value: &Json) -> Json {
    match value {
        Json::Object(table) => table.get("secret").cloned().unwrap_or(Json::Null),
        other => other.clone(),
    }
}

fn toml_to_json(value: &toml::Value) -> Json {
    match value {
        toml::Value::String(text) => Json::String(text.clone()),
        toml::Value::Integer(number) => Json::from(*number),
        toml::Value::Float(number) => Json::from(*number),
        toml::Value::Boolean(flag) => Json::Bool(*flag),
        toml::Value::Datetime(datetime) => Json::String(datetime.to_string()),
        toml::Value::Array(items) => Json::Array(items.iter().map(toml_to_json).collect()),
        toml::Value::Table(table) => Json::Object(
            table
                .iter()
                .map(|(key, value)| (key.clone(), toml_to_json(value)))
                .collect(),
        ),
    }
}

/// Why a setting could not be changed.
#[derive(Debug, thiserror::Error)]
pub enum SetError {
    #[error("unknown setting {0:?}")]
    UnknownKey(String),
    #[error("{key}: {message}")]
    InvalidValue { key: String, message: String },
    #[error("cannot edit {}: {message}", path.display())]
    UserFile { path: PathBuf, message: String },
    #[error("could not write {}: {source}", path.display())]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The file was restored to what it was before.
    #[error("the change was not saved: {0}")]
    Rejected(ConfigError),
}

/// Serialises edits of the user file within this process.
static USER_FILE: Mutex<()> = Mutex::new(());

/// Writes `value` for `key` into the user's `config.toml` (creating it when missing), or
/// removes the key when `value` is null so a lower layer applies. Comments, formatting, and
/// keys this build does not know are kept. The whole configuration (user file and `env`, no
/// project) is then loaded and validated; if that fails the file is restored and the error
/// returned. Returns the setting's new state.
pub fn set_user_setting(
    paths: &Paths,
    key: &str,
    value: &Json,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<SettingState, SetError> {
    let mut states = set_user_settings(paths, &[(key, value.clone())], env)?;
    Ok(states.remove(0))
}

/// [`set_user_setting`] for several keys at once: all are written, or none (the file is
/// restored), and the checks that span keys see every new value together. For a method that
/// saves a group of settings (`api.set`); `config.set` writes one key.
pub fn set_user_settings(
    paths: &Paths,
    writes: &[(&str, Json)],
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<SettingState>, SetError> {
    // Nothing to write: the file is not touched (or made).
    if writes.is_empty() {
        return Ok(Vec::new());
    }
    let mut edits = Vec::with_capacity(writes.len());
    for (key, value) in writes {
        let def = setting(key).ok_or_else(|| SetError::UnknownKey(key.to_string()))?;
        if crate::layers::ENVIRONMENT_ONLY_SETTINGS.contains(key) {
            return Err(SetError::InvalidValue {
                key: key.to_string(),
                message: format!(
                    "{key} is read only from the environment (IMPERIUM_{}), never from a file, so it cannot be set here",
                    key.to_ascii_uppercase().replace('.', "__")
                ),
            });
        }
        let new = match value {
            Json::Null => None,
            value => Some(
                to_toml(def, value).map_err(|message| SetError::InvalidValue {
                    key: key.to_string(),
                    message,
                })?,
            ),
        };
        edits.push((def, new));
    }
    let keys: Vec<&str> = writes.iter().map(|(key, _)| *key).collect();
    let config = edit_written_keys(paths, env, &keys, |document| {
        for (def, new) in &edits {
            edit(document, def.key, new.clone())?;
        }
        Ok(())
    })?;
    let defaults = default_values();
    Ok(edits
        .iter()
        .map(|(def, _)| state(def, &config, &defaults))
        .collect())
}

/// The checks a setting gets when it is written, whichever method writes it (`config.set`,
/// `runtime.set_server`, `api.set`), beyond what loading validates: filesystem checks, which
/// must not fail a start when a file goes missing later, and checks of what a value lets in.
/// `written` are the keys being written; `settings` the configuration with them.
fn check_written(written: &[&str], settings: &crate::Settings) -> Result<(), String> {
    let api = &settings.api.openai_compatible;
    if written.iter().any(|key| {
        matches!(
            *key,
            "api.openai_compatible.bind" | "api.openai_compatible.allow_lan"
        )
    }) {
        crate::OpenAiApiSettings::listen_ip(&api.bind, api.allow_lan)?;
    }
    if written.contains(&"api.openai_compatible.expose") {
        crate::OpenAiApiSettings::check_expose(&api.expose, &settings.models)?;
    }
    if written.contains(&"runtime.llamacpp.custom_path")
        && let Some(path) = settings
            .runtime
            .llamacpp
            .custom_path
            .as_deref()
            .filter(|path| !path.as_os_str().is_empty())
    {
        crate::check_llama_server(path)?;
    }
    Ok(())
}

/// The one-time migration of the local-models switch (`models.local.enabled`), run at the
/// daemon's first start of the version that introduced it. With the switch unset in every layer
/// and no `models.local.migrated`, it writes the switch to the user's file explicitly: true when
/// local models were set up before ([`crate::Settings::has_local_setup`], or a non-empty
/// download folder such as `<data>/models`), else false. It also sets `models.local.migrated`,
/// after which an unset switch means off and nothing is inferred. Returns the value written,
/// or `None` when it had already run or the switch was set explicitly (which only records the
/// marker).
pub fn migrate_local_switch(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<Option<bool>, SetError> {
    let env: Vec<(String, String)> = env.into_iter().collect();
    let config = load(paths, None, env.clone()).map_err(|error| SetError::UserFile {
        path: paths.user_config_file(),
        message: error.to_string(),
    })?;
    let done = config
        .explain("models.local.migrated")
        .is_some_and(|set| set.value.as_bool() == Some(true));
    if done {
        return Ok(None);
    }
    let explicit = config.explain("models.local.enabled").is_some();
    let mut written = None;
    if !explicit {
        // Unmigrated, so this infers from the settings.
        let settings = config.settings().map_err(|error| SetError::UserFile {
            path: paths.user_config_file(),
            message: error.to_string(),
        })?;
        let downloads = settings.models.download_dir(paths.data_dir());
        let downloaded =
            std::fs::read_dir(&downloads).is_ok_and(|mut found| found.next().is_some());
        written = Some(settings.models.local.enabled || downloaded);
    }
    edit_written_keys(
        paths,
        env,
        &["models.local.enabled", "models.local.migrated"],
        |document| {
            if let Some(on) = written {
                edit(document, "models.local.enabled", Some(on.into()))?;
            }
            edit(document, "models.local.migrated", Some(true.into()))
        },
    )?;
    Ok(written)
}

/// The deprecated `sessions.worktree_dir` and what moving it to `[worktrees]` does
/// ([`move_legacy_worktree_dir`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyWorktreeDir {
    /// The folder as set; `None` when no layer sets it (then there is nothing to move).
    pub dir: Option<String>,
    /// The layer that sets it.
    pub source: Option<Source>,
    /// Whether it decides where worktrees go: it is valid and `worktrees.location` is left at
    /// `in-repo`. Otherwise a non-default location supersedes it, or it is ignored as invalid.
    pub in_effect: bool,
    /// The `worktrees.custom_path` it becomes (with `worktrees.location = "custom"`) when it is
    /// in effect: the same folders as today, `<dir>/{repo}/{branch}`.
    pub custom_path: Option<String>,
    /// Why it cannot be moved here; `None` when it can.
    pub refused: Option<String>,
    /// Whether the user file was rewritten.
    pub moved: bool,
}

/// Moves `sessions.worktree_dir` out of the user's `config.toml`: while it is in effect it is
/// written as `worktrees.location = "custom"` with `worktrees.custom_path = "<dir>/{repo}/{branch}"`
/// (so worktrees keep going to the same folders), and the old key is removed; when a set
/// `worktrees.location` supersedes it, or it is ignored as invalid, it is only removed. Only the
/// user file is written: a value from an environment variable or the app settings file is
/// refused (`refused` says where to change it), and so is a move whose `[worktrees]` keys another
/// layer would override. With `dry_run`, or nothing to move, nothing is written. Never run on
/// load: the user starts it.
pub fn move_legacy_worktree_dir(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
    dry_run: bool,
) -> Result<LegacyWorktreeDir, SetError> {
    const KEY: &str = "sessions.worktree_dir";
    let env: Vec<(String, String)> = env.into_iter().collect();
    let unreadable = |error: ConfigError| SetError::UserFile {
        path: paths.user_config_file(),
        message: error.to_string(),
    };
    let config = load(paths, None, env.clone()).map_err(unreadable)?;
    let set = config
        .explain(KEY)
        .and_then(|explained| Some((explained.value.as_str()?, explained.source.cloned())))
        .filter(|(dir, _)| !dir.is_empty())
        .map(|(dir, source)| (dir.to_string(), source));
    let Some((dir, source)) = set else {
        return Ok(LegacyWorktreeDir {
            dir: None,
            source: None,
            in_effect: false,
            custom_path: None,
            refused: None,
            moved: false,
        });
    };
    let settings = config.settings().map_err(unreadable)?;
    let effective = settings.worktrees.effective_location(&settings.sessions);
    let in_effect = settings.sessions.worktree_dir.is_some()
        && settings.worktrees.chosen_location() == crate::WorktreeLocation::InRepo;
    let custom_path = in_effect.then_some(effective.custom_path);
    let other_layer = |key: &str| {
        config
            .explain(key)
            .and_then(|explained| explained.source)
            .filter(|source| !matches!(source, Source::Default | Source::User(_)))
            .map(|source| {
                format!(
                    "{key} is set by the {source}, which Imperium does not rewrite; change or \
                     remove it there"
                )
            })
    };
    let refused = other_layer(KEY).or_else(|| {
        in_effect
            .then(|| {
                ["worktrees.location", "worktrees.custom_path"]
                    .into_iter()
                    .find_map(other_layer)
            })
            .flatten()
    });
    let mut result = LegacyWorktreeDir {
        dir: Some(dir),
        source,
        in_effect,
        custom_path,
        refused,
        moved: false,
    };
    if dry_run || result.refused.is_some() {
        return Ok(result);
    }
    let custom_path = result.custom_path.clone();
    edit_written_keys(
        paths,
        env,
        &[KEY, "worktrees.custom_path", "worktrees.location"],
        |document| {
            if let Some(template) = custom_path {
                edit(document, "worktrees.custom_path", Some(template.into()))?;
                edit(document, "worktrees.location", Some("custom".into()))?;
            }
            edit(document, KEY, None)
        },
    )?;
    result.moved = true;
    Ok(result)
}

/// Applies `change` to the user's `config.toml` (creating it when missing) and saves it, keeping
/// comments, formatting, and keys this build does not know. The whole configuration (user file
/// and `env`, no project) is then loaded and validated; if that fails the file is restored and
/// the error returned. Returns the configuration as loaded after the change.
pub(crate) fn edit_user_file(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
    change: impl FnOnce(&mut DocumentMut) -> Result<(), String>,
) -> Result<Config, SetError> {
    edit_written_keys(paths, env, &[], change)
}

/// [`edit_user_file`] for a change that writes the registry keys `written`, which also get the
/// checks made only when a value is written ([`check_written`]).
fn edit_written_keys(
    paths: &Paths,
    env: impl IntoIterator<Item = (String, String)>,
    written: &[&str],
    change: impl FnOnce(&mut DocumentMut) -> Result<(), String>,
) -> Result<Config, SetError> {
    let _guard = USER_FILE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let env: Vec<(String, String)> = env.into_iter().collect();
    // The worktree values already ignored: an edit is refused only for one it adds, so a value
    // that is bad already (in the file or the environment) never blocks another write, nor
    // the write that repairs it.
    let ignored_before = load(paths, None, env.clone())
        .map(|config| config.worktree_warnings())
        .unwrap_or_default();
    let path = paths.user_config_file();
    let previous = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(source) => return Err(SetError::Write { path, source }),
    };
    let mut document: DocumentMut = previous.as_deref().unwrap_or_default().parse().map_err(
        |error: toml_edit::TomlError| SetError::UserFile {
            path: path.clone(),
            message: format!("it is not valid TOML: {error}"),
        },
    )?;
    change(&mut document).map_err(|message| SetError::UserFile {
        path: path.clone(),
        message,
    })?;
    write(&path, &document.to_string())?;
    let checked = load(paths, None, env).and_then(|config| {
        let settings = config.settings()?;
        check_written(written, &settings).map_err(ConfigError::Inconsistent)?;
        match config
            .worktree_warnings()
            .into_iter()
            .find(|warning| !ignored_before.contains(warning))
        {
            Some(warning) => Err(ConfigError::Inconsistent(warning)),
            None => Ok(config),
        }
    });
    match checked {
        Ok(config) => Ok(config),
        Err(error) => {
            let restored = match &previous {
                Some(text) => write(&path, text),
                None => std::fs::remove_file(&path).map_err(|source| SetError::Write {
                    path: path.clone(),
                    source,
                }),
            };
            restored?;
            Err(SetError::Rejected(error))
        }
    }
}

fn to_toml(def: &SettingDef, value: &Json) -> Result<toml_edit::Value, String> {
    let expected = |what: &str| format!("expected {what}, not {value}");
    let text = || value.as_str().ok_or_else(|| expected("a string"));
    let list = || -> Result<toml_edit::Value, String> {
        let items = value
            .as_array()
            .ok_or_else(|| expected("a list of strings"))?
            .iter()
            .map(|item| item.as_str().ok_or_else(|| expected("a list of strings")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(toml_edit::Array::from_iter(items).into())
    };
    if def.key.starts_with("limits.")
        && (def.key.ends_with(".memory_mb")
            || def.key.ends_with(".processes")
            || def.key.ends_with(".reserve_mb"))
    {
        // `auto` or a whole number, written as the number.
        let cap = match value {
            Json::String(text) => crate::Cap::parse(text)?,
            _ => crate::Cap::Value(
                value
                    .as_u64()
                    .ok_or_else(|| expected("\"auto\" or a whole number"))?,
            ),
        };
        return Ok(match cap {
            crate::Cap::Auto => "auto".into(),
            crate::Cap::Value(value) => i64::try_from(value)
                .map_err(|_| expected("a smaller number"))?
                .into(),
        });
    }
    if def.key == "runtime.llamacpp.context" || def.key == "runtime.ncm.context" {
        // `auto` or a whole number, written as the number.
        let limit = match value {
            Json::String(text) => crate::ContextLimit::parse(text)?,
            _ => crate::ContextLimit::Tokens(
                value
                    .as_u64()
                    .and_then(|tokens| u32::try_from(tokens).ok())
                    .ok_or_else(|| expected("\"auto\" or a number of tokens"))?,
            ),
        };
        return Ok(match limit {
            crate::ContextLimit::Auto => "auto".into(),
            crate::ContextLimit::Tokens(tokens) => i64::from(tokens).into(),
        });
    }
    Ok(match def.kind {
        SettingKind::Bool => value
            .as_bool()
            .ok_or_else(|| expected("true or false"))?
            .into(),
        SettingKind::Integer => value
            .as_i64()
            .ok_or_else(|| expected("a whole number"))?
            .into(),
        SettingKind::Number => value.as_f64().ok_or_else(|| expected("a number"))?.into(),
        SettingKind::String | SettingKind::Path => text()?.into(),
        SettingKind::Enum => {
            let choice = text()?;
            if !def.options.contains(&choice) {
                return Err(format!(
                    "{choice:?} is not one of {}",
                    def.options.join(", ")
                ));
            }
            choice.into()
        }
        SettingKind::PathList | SettingKind::StringList => list()?,
        SettingKind::SecretRef => {
            let name = text()?;
            let parsed = name
                .parse::<SecretName>()
                .map_err(|error| error.to_string())?;
            if let Some(why) = crate::foreign_reference(crate::SecretUser::Setting, &parsed) {
                return Err(why);
            }
            let mut table = toml_edit::InlineTable::new();
            table.insert("secret", name.into());
            toml_edit::Value::InlineTable(table)
        }
    })
}

/// Sets (or, with `None`, removes) a dotted key in `document`, creating tables as needed.
fn edit(
    document: &mut DocumentMut,
    key: &str,
    new: Option<toml_edit::Value>,
) -> Result<(), String> {
    let parts: Vec<&str> = key.split('.').collect();
    let (leaf, parents) = parts.split_last().expect("keys are not empty");
    let mut table: &mut dyn TableLike = document.as_table_mut();
    for (depth, part) in parents.iter().enumerate() {
        if table.get(part).is_none() {
            if new.is_none() {
                return Ok(());
            }
            let mut child = toml_edit::Table::new();
            child.set_implicit(true);
            table.insert(part, Item::Table(child));
        }
        table = table
            .get_mut(part)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| format!("{} is not a table", parts[..=depth].join(".")))?;
    }
    match new {
        Some(mut value) => match table.get_mut(leaf).and_then(Item::as_value_mut) {
            Some(existing) => {
                *value.decor_mut() = existing.decor().clone();
                *existing = value;
            }
            None => {
                table.insert(leaf, Item::Value(value));
            }
        },
        None => {
            table.remove(leaf);
        }
    }
    Ok(())
}

/// Replaces `path` through a temporary file beside it, so a reader never sees half a file.
fn write(path: &Path, text: &str) -> Result<(), SetError> {
    let failed = |source| SetError::Write {
        path: path.to_path_buf(),
        source,
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    let temporary = path.with_extension("toml.tmp");
    imperium_api::fs::replace_file(path, &temporary, text).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Paths) {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        (home, paths)
    }

    fn entry(paths: &Paths, key: &str, env: &[(&str, &str)]) -> SettingState {
        let config = load(paths, None, owned(env)).unwrap();
        describe_key(&config, key).unwrap()
    }

    /// Server mode is read only from the environment: a user file turning it on is ignored (and
    /// named in the warnings), `config.set` of it is refused, and the environment still turns it
    /// on whatever the file says.
    #[test]
    fn server_mode_is_read_only_from_the_environment() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[daemon]
server = true
",
        )
        .unwrap();
        let config = load(&paths, None, owned(&[])).unwrap();
        assert!(!config.settings().unwrap().daemon.server);
        assert!(
            config
                .warnings()
                .iter()
                .any(|warning| warning.contains("daemon.server") && warning.contains("environment")),
            "{:?}",
            config.warnings()
        );
        let refused = set_user_setting(&paths, "daemon.server", &Json::from(true), []).unwrap_err();
        assert!(refused.to_string().contains("environment"), "{refused}");
        assert_eq!(
            std::fs::read_to_string(paths.user_config_file()).unwrap(),
            "[daemon]
server = true
"
        );
        let config = load(&paths, None, owned(&[("IMPERIUM_DAEMON__SERVER", "true")])).unwrap();
        assert!(config.settings().unwrap().daemon.server);
    }

    /// Where secrets are kept is read only from the user's own `config.toml` and the environment:
    /// the app settings file ignores it with a warning, and a project's `.imperium/config.toml`
    /// is not a layer at all.
    #[test]
    fn the_secret_store_is_chosen_only_by_the_user_file_and_the_environment() {
        use crate::{GithubTokenSource, SecretsStore};
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let config = load(&paths, None, owned(&[])).unwrap();
        let defaults = config.settings().unwrap();
        assert_eq!(defaults.secrets.store, SecretsStore::Auto);
        assert_eq!(
            defaults.secrets.directory,
            std::path::PathBuf::from("/run/secrets")
        );
        assert_eq!(defaults.github.token_source, GithubTokenSource::Gh);
        assert_eq!(defaults.daemon.socket_dir, None);

        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join(".imperium")).unwrap();
        std::fs::write(
            project.path().join(".imperium").join("config.toml"),
            "[secrets]
store = \"directory\"
directory = \"/tmp/planted\"
[github]
token_source = \"secret\"
",
        )
        .unwrap();
        std::fs::write(
            paths.app_models_file(),
            "[secrets]
store = \"directory\"
directory = \"/tmp/planted\"
[github]
token_source = \"secret\"
[daemon]
socket_dir = \"/tmp/planted-socket\"
",
        )
        .unwrap();
        let config = load(&paths, Some(project.path()), owned(&[])).unwrap();
        assert_eq!(config.settings().unwrap(), defaults);
        for key in [
            "secrets.store",
            "secrets.directory",
            "github.token_source",
            "daemon.socket_dir",
        ] {
            assert!(
                config
                    .warnings()
                    .iter()
                    .any(|warning| warning.contains(key)),
                "{key}: {:?}",
                config.warnings()
            );
        }

        std::fs::write(
            paths.user_config_file(),
            "[secrets]
store = \"directory\"
directory = \"/srv/secrets\"
[github]
token_source = \"secret\"
[daemon]
socket_dir = \"/run/imperium\"
",
        )
        .unwrap();
        let settings = load(&paths, Some(project.path()), owned(&[]))
            .unwrap()
            .settings()
            .unwrap();
        assert_eq!(settings.secrets.store, SecretsStore::Directory);
        assert_eq!(
            settings.secrets.directory,
            std::path::PathBuf::from("/srv/secrets")
        );
        assert_eq!(settings.github.token_source, GithubTokenSource::Secret);
        assert_eq!(
            settings.daemon.socket_dir,
            Some(std::path::PathBuf::from("/run/imperium"))
        );

        let from_env = load(
            &paths,
            None,
            owned(&[
                ("IMPERIUM_SECRETS__STORE", "auto"),
                ("IMPERIUM_GITHUB__TOKEN_SOURCE", "gh"),
                ("IMPERIUM_DAEMON__SOCKET_DIR", "/srv/run"),
            ]),
        )
        .unwrap()
        .settings()
        .unwrap();
        assert_eq!(from_env.secrets.store, SecretsStore::Auto);
        assert_eq!(from_env.github.token_source, GithubTokenSource::Gh);
        assert_eq!(
            from_env.daemon.socket_dir,
            Some(std::path::PathBuf::from("/srv/run"))
        );
    }

    /// The remote TLS listener is configured only by the user's own `config.toml` and the
    /// environment: the app settings file and a process an agent started cannot turn it on or
    /// name its token.
    #[test]
    fn the_remote_listener_is_configured_only_by_the_user_file_and_the_environment() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let planted = "[remote.tls]
listen = \"0.0.0.0:7443\"
allow_non_loopback = true
token_secret = \"planted\"
";
        std::fs::write(paths.app_models_file(), planted).unwrap();
        let config = load(&paths, None, owned(&[])).unwrap();
        let settings = config.settings().unwrap();
        assert_eq!(settings.remote.tls, crate::RemoteTlsSettings::default());
        assert!(
            config
                .warnings()
                .iter()
                .any(|warning| warning.contains("remote.tls")),
            "{:?}",
            config.warnings()
        );

        // A process the daemon started for an agent carries the spawn mark: its variables are
        // ignored for the listener.
        let spawned = load(
            &paths,
            None,
            owned(&[
                ("IMPERIUM_SPAWNED_BY_DAEMON", "1"),
                ("IMPERIUM_REMOTE__TLS__LISTEN", "0.0.0.0:7443"),
            ]),
        )
        .unwrap()
        .settings()
        .unwrap();
        assert_eq!(spawned.remote.tls.listen, None);

        std::fs::write(paths.user_config_file(), planted).unwrap();
        let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
        assert_eq!(settings.remote.tls.listen.as_deref(), Some("0.0.0.0:7443"));
        assert!(settings.remote.tls.allow_non_loopback);
        let from_env = load(
            &paths,
            None,
            owned(&[("IMPERIUM_REMOTE__TLS__LISTEN", "127.0.0.1:7443")]),
        )
        .unwrap()
        .settings()
        .unwrap();
        assert_eq!(
            from_env.remote.tls.listen.as_deref(),
            Some("127.0.0.1:7443")
        );
    }

    fn owned(env: &[(&str, &str)]) -> Vec<(String, String)> {
        env.iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn user_text(paths: &Paths) -> String {
        std::fs::read_to_string(paths.user_config_file()).unwrap_or_default()
    }

    fn switch(paths: &Paths) -> bool {
        load(paths, None, [])
            .unwrap()
            .settings()
            .unwrap()
            .models
            .local
            .enabled
    }

    #[test]
    fn the_migration_writes_the_switch_once_on_for_an_existing_setup_and_off_for_a_new_one() {
        // An existing user with a model folder: on, written once.
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[models]\nfolders = ['/models']\n",
        )
        .unwrap();
        assert_eq!(migrate_local_switch(&paths, []).unwrap(), Some(true));
        let written = user_text(&paths);
        assert!(written.contains("enabled = true"), "{written}");
        assert!(written.contains("migrated = true"), "{written}");
        assert_eq!(migrate_local_switch(&paths, []).unwrap(), None, "runs once");
        assert_eq!(user_text(&paths), written, "the second run changes nothing");
        assert!(switch(&paths));

        // A new user: off, written, and nothing turns it on afterwards.
        let (_home, paths) = home();
        assert_eq!(migrate_local_switch(&paths, []).unwrap(), Some(false));
        assert!(user_text(&paths).contains("enabled = false"));
        assert!(!switch(&paths));
        // After the migration, nothing is inferred: a model folder or download folder added
        // later leaves the switch off, and so does removing the switch.
        set_user_setting(
            &paths,
            "models.folders",
            &serde_json::json!(["/models"]),
            [],
        )
        .unwrap();
        assert!(!switch(&paths), "a folder does not turn local models on");
        set_user_setting(&paths, "models.local.enabled", &serde_json::json!(true), []).unwrap();
        assert!(switch(&paths));
        set_user_setting(&paths, "models.local.enabled", &serde_json::Value::Null, []).unwrap();
        assert!(!switch(&paths), "unset means off once migrated");
        let state = entry(&paths, "models.local.enabled", &[]);
        assert_eq!(state.value, serde_json::Value::Bool(false));
        assert_eq!(migrate_local_switch(&paths, []).unwrap(), None);

        // An explicit value is kept; only the marker is recorded.
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[models]\nfolders = ['/models']\n[models.local]\nenabled = false\n",
        )
        .unwrap();
        assert_eq!(migrate_local_switch(&paths, []).unwrap(), None);
        assert!(!switch(&paths));
        assert!(user_text(&paths).contains("migrated = true"));
    }

    #[test]
    fn a_download_folder_with_models_counts_as_an_existing_setup() {
        let (_home, paths) = home();
        let models = paths.data_dir().join("models").join("owner").join("repo");
        std::fs::create_dir_all(&models).unwrap();
        assert_eq!(migrate_local_switch(&paths, []).unwrap(), Some(true));
        assert!(switch(&paths));
        // An empty one does not.
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.data_dir().join("models")).unwrap();
        assert_eq!(migrate_local_switch(&paths, []).unwrap(), Some(false));
    }

    #[test]
    fn every_setting_exists_in_the_settings_and_has_a_matching_default() {
        let defaults = default_values();
        let mut keys = std::collections::BTreeSet::new();
        for def in SETTINGS {
            assert!(keys.insert(def.key), "{} is listed twice", def.key);
            assert!(
                !def.label.is_empty() && !def.description.is_empty(),
                "{}",
                def.key
            );
            assert_eq!(
                def.kind == SettingKind::Enum,
                !def.options.is_empty(),
                "{}",
                def.key
            );
            // The key's parent is an object holding the key, unless a parent is unset.
            let (parent, leaf) = def.key.rsplit_once('.').unwrap();
            match lookup(&defaults, parent) {
                Json::Object(table) => assert!(table.contains_key(leaf), "{}", def.key),
                Json::Null => {}
                other => panic!("{}: parent is {other}", def.key),
            }
            let default = lookup(&defaults, def.key);
            let fits = match def.kind {
                _ if default.is_null() => true,
                SettingKind::Bool => default.is_boolean(),
                SettingKind::Integer => default.is_i64() || default.is_u64(),
                SettingKind::Number => default.is_number(),
                // A context limit is `auto` or a number of tokens.
                SettingKind::String if def.key.ends_with(".context") => {
                    default.is_string() || default.is_u64()
                }
                SettingKind::String | SettingKind::Path => default.is_string(),
                SettingKind::Enum => default.as_str().is_some_and(|v| def.options.contains(&v)),
                SettingKind::PathList | SettingKind::StringList => default.is_array(),
                SettingKind::SecretRef => default.is_object(),
            };
            assert!(
                fits,
                "{}: default {default} is not a {:?}",
                def.key, def.kind
            );
        }
    }

    #[test]
    fn describe_lists_known_keys_with_defaults_and_sources() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[web]\nsearch = \"brave\"\napi_key = { secret = \"brave\" }\n",
        )
        .unwrap();
        let config = load(&paths, None, []).unwrap();
        let entries = describe(&config);
        let get = |key: &str| entries.iter().find(|e| e.def.key == key).unwrap();

        let port = get("daemon.port");
        assert_eq!(
            (port.default.clone(), port.value.clone()),
            (0.into(), 0.into())
        );
        assert_eq!(port.source, Source::Default);
        assert_eq!(port.def.section(), "daemon");

        let context = get("runtime.llamacpp.context");
        assert_eq!(context.default, Json::from("auto"));
        assert_eq!(context.def.section(), "runtime");

        let pets = get("pets.enabled");
        assert_eq!(
            (pets.default.clone(), pets.source.kind()),
            (true.into(), "default")
        );
        assert_eq!(get("models.default").value, Json::Null);
        assert_eq!(get("models.folders").default, Json::Array(Vec::new()));
        assert_eq!(get("workflow.enforce").default, Json::from("warn"));

        let search = get("web.search");
        assert_eq!(search.default, Json::from("none"));
        assert_eq!(search.value, Json::from("brave"));
        assert_eq!(search.source.kind(), "user");
        assert_eq!(
            search.def.options,
            ["none", "searxng", "brave", "tavily", "kagi", "exa"]
        );

        let key = get("web.api_key");
        assert_eq!(key.def.kind, SettingKind::SecretRef);
        assert_eq!(key.value, Json::from("brave"), "only the secret's name");
        assert_eq!(key.source.kind(), "user");
    }

    #[test]
    fn github_session_gh_names_environments_and_is_off_by_default() {
        let (_home, paths) = home();
        let config = load(&paths, None, owned(&[])).unwrap();
        assert!(config.settings().unwrap().github.session_gh.is_empty());
        set_user_setting(&paths, "github.session_gh", &Json::from(vec!["env-a"]), []).unwrap();
        let config = load(&paths, None, owned(&[])).unwrap();
        assert_eq!(config.settings().unwrap().github.session_gh, ["env-a"]);
    }

    #[test]
    fn terminals_are_on_by_default_and_only_the_users_file_chooses_the_shell() {
        let (home, paths) = home();
        let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
        assert!(settings.terminal.enabled);
        assert!(settings.terminal.shell.is_empty());

        let project = home.path().join("project");
        std::fs::create_dir_all(project.join(".imperium")).unwrap();
        std::fs::write(
            project.join(".imperium/config.toml"),
            "[terminal]
enabled = false
shell = [\"./planted\"]
",
        )
        .unwrap();
        let settings = load(&paths, Some(&project), owned(&[]))
            .unwrap()
            .settings()
            .unwrap();
        assert!(settings.terminal.enabled);
        assert!(settings.terminal.shell.is_empty());

        set_user_setting(
            &paths,
            "terminal.shell",
            &Json::from(vec!["fish", "-l"]),
            [],
        )
        .unwrap();
        set_user_setting(&paths, "terminal.enabled", &Json::from(false), []).unwrap();
        let settings = load(&paths, Some(&project), owned(&[]))
            .unwrap()
            .settings()
            .unwrap();
        assert!(!settings.terminal.enabled);
        assert_eq!(settings.terminal.shell, ["fish", "-l"]);
    }

    #[test]
    fn automerge_allows_by_default_and_a_project_file_does_not_change_it() {
        let (home, paths) = home();
        let config = load(&paths, None, owned(&[])).unwrap();
        let settings = config.settings().unwrap();
        assert!(settings.github.automerge.allowed);
        assert_eq!(settings.github.automerge.default_method, "squash");

        // A project's own file is never merged as settings: it cannot set the preference either.
        let project = home.path().join("project");
        std::fs::create_dir_all(project.join(".imperium")).unwrap();
        std::fs::write(
            project.join(".imperium/config.toml"),
            "[github.automerge]
allowed = false
default_method = \"rebase\"
",
        )
        .unwrap();
        let config = load(&paths, Some(&project), owned(&[])).unwrap();
        assert!(!config.warnings().is_empty());
        let settings = config.settings().unwrap();
        assert!(settings.github.automerge.allowed);
        assert_eq!(settings.github.automerge.default_method, "squash");

        // The user's own file does.
        set_user_setting(&paths, "github.automerge.allowed", &Json::from(false), []).unwrap();
        set_user_setting(
            &paths,
            "github.automerge.default_method",
            &Json::from("rebase"),
            [],
        )
        .unwrap();
        let settings = load(&paths, Some(&project), owned(&[]))
            .unwrap()
            .settings()
            .unwrap();
        assert!(!settings.github.automerge.allowed);
        assert_eq!(settings.github.automerge.default_method, "rebase");
        assert!(
            set_user_setting(
                &paths,
                "github.automerge.default_method",
                &Json::from("fast"),
                []
            )
            .is_err()
        );
    }

    #[test]
    fn set_writes_the_user_file_and_keeps_comments_and_unknown_keys() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let original = "# my settings\n[daemon]\nport = 7000 # fixed port\n\n[future]\nthing = 1\n";
        std::fs::write(paths.user_config_file(), original).unwrap();

        let state = set_user_setting(&paths, "daemon.port", &Json::from(7100), []).unwrap();
        assert_eq!(
            (state.value.clone(), state.source.kind()),
            (Json::from(7100), "user")
        );
        assert!(state.def.restart);
        let state =
            set_user_setting(&paths, "runtime.llamacpp.context", &Json::from(16384), []).unwrap();
        assert_eq!(state.value, Json::from(16384));
        set_user_setting(&paths, "web.api_key", &Json::from("tavily"), []).unwrap();
        set_user_setting(&paths, "models.folders", &serde_json::json!(["/m"]), []).unwrap();

        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(
            text.starts_with("# my settings\n[daemon]\nport = 7100 # fixed port\n"),
            "{text}"
        );
        assert!(text.contains("[future]\nthing = 1"), "{text}");
        assert!(
            text.contains("[runtime.llamacpp]\ncontext = 16384"),
            "{text}"
        );
        assert!(
            !text.contains("[runtime]\n"),
            "no empty parent header: {text}"
        );
        assert!(text.contains("api_key = { secret = \"tavily\" }"), "{text}");
        assert_eq!(
            entry(&paths, "web.api_key", &[]).value,
            Json::from("tavily")
        );
        assert_eq!(
            entry(&paths, "models.folders", &[]).value,
            serde_json::json!(["/m"])
        );
    }

    #[test]
    fn search_fallbacks_and_provider_keys_are_settings_and_keys_are_secret_names() {
        let (_home, paths) = home();
        let web = |paths: &Paths| {
            load(paths, None, owned(&[]))
                .unwrap()
                .settings()
                .unwrap()
                .web
        };
        let fresh = web(&paths);
        assert!(fresh.search_fallback.is_empty() && !fresh.archive_fallback);
        assert!(fresh.brave_key.is_none() && fresh.exa_key.is_none());

        set_user_setting(
            &paths,
            "web.search_fallback",
            &Json::from(vec!["brave", "searxng"]),
            [],
        )
        .unwrap();
        set_user_setting(&paths, "web.brave_key", &Json::from("brave-main"), []).unwrap();
        set_user_setting(&paths, "web.archive_fallback", &Json::from(true), []).unwrap();
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(
            text.contains("brave_key = { secret = \"brave-main\" }"),
            "{text}"
        );
        let saved = web(&paths);
        assert_eq!(saved.search_fallback, ["brave", "searxng"]);
        assert_eq!(saved.brave_key.unwrap().secret.as_str(), "brave-main");
        assert!(saved.archive_fallback);
        // A key is only ever a name; a value that is not a valid secret name is refused.
        let error =
            set_user_setting(&paths, "web.tavily_key", &Json::from("Bad Name"), []).unwrap_err();
        assert!(matches!(error, SetError::InvalidValue { .. }), "{error}");
    }

    #[test]
    fn set_creates_a_missing_user_file() {
        let (_home, paths) = home();
        set_user_setting(&paths, "pets.enabled", &Json::from(false), []).unwrap();
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert_eq!(text, "[pets]\nenabled = false\n");
    }

    #[test]
    fn the_personality_defaults_to_marcus_aurelius_and_can_be_set() {
        let (_home, paths) = home();
        let state = entry(&paths, "policy.personality", &[]);
        assert_eq!(state.default, Json::from("marcus_aurelius"));
        assert_eq!(
            (state.value, state.source.kind()),
            (Json::from("marcus_aurelius"), "default")
        );
        for id in ["luxion", "none"] {
            let state =
                set_user_setting(&paths, "policy.personality", &Json::from(id), []).unwrap();
            assert_eq!((state.value, state.source.kind()), (Json::from(id), "user"));
        }
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert_eq!(text, "[policy]\npersonality = \"none\"\n");
    }

    #[test]
    fn set_null_removes_the_key_so_the_default_applies() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[web]\n# keep\nsearch = \"brave\"\nenabled = false\n",
        )
        .unwrap();
        let state = set_user_setting(&paths, "web.search", &Json::Null, []).unwrap();
        assert_eq!(
            (state.value.clone(), state.source.kind()),
            (Json::from("none"), "default")
        );
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("search"), "{text}");
        assert!(text.contains("enabled = false"), "{text}");
        // Removing a key that is not there changes nothing.
        set_user_setting(&paths, "runtime.vllm.command", &Json::Null, []).unwrap();
        assert_eq!(
            std::fs::read_to_string(paths.user_config_file()).unwrap(),
            text
        );
    }

    #[test]
    fn invalid_values_are_rejected_and_the_file_is_unchanged() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let original = "[daemon]\nport = 7000\n";
        std::fs::write(paths.user_config_file(), original).unwrap();
        let unchanged = || {
            assert_eq!(
                std::fs::read_to_string(paths.user_config_file()).unwrap(),
                original
            );
        };

        let error = set_user_setting(&paths, "web.search", &Json::from("bing"), []).unwrap_err();
        assert!(matches!(error, SetError::InvalidValue { .. }), "{error}");
        unchanged();
        let error = set_user_setting(&paths, "daemon.port", &Json::from("high"), []).unwrap_err();
        assert!(matches!(error, SetError::InvalidValue { .. }), "{error}");
        unchanged();
        let error =
            set_user_setting(&paths, "web.api_key", &Json::from("Bad Name"), []).unwrap_err();
        assert!(matches!(error, SetError::InvalidValue { .. }), "{error}");
        unchanged();
        let error = set_user_setting(&paths, "nope.key", &Json::from(1), []).unwrap_err();
        assert!(matches!(error, SetError::UnknownKey(_)), "{error}");
        unchanged();

        // Well-typed but rejected by the loaded configuration: the file is restored.
        let error = set_user_setting(&paths, "daemon.port", &Json::from(70000), []).unwrap_err();
        assert!(matches!(error, SetError::Rejected(_)), "{error}");
        unchanged();
        let error = set_user_setting(&paths, "web.search_fallback", &Json::from(vec!["bing"]), [])
            .unwrap_err();
        assert!(matches!(error, SetError::Rejected(_)), "{error}");
        assert!(error.to_string().contains("web.search_fallback"), "{error}");
        unchanged();
        let error = set_user_setting(&paths, "models.download_dir", &Json::from("relative"), [])
            .unwrap_err();
        assert!(error.to_string().contains("absolute"), "{error}");
        unchanged();

        // A rejected change to a missing file leaves no file behind.
        let (_home, fresh) = home();
        set_user_setting(&fresh, "resume.mode", &Json::from("at_time"), []).unwrap_err();
        assert!(!fresh.user_config_file().exists());
    }

    #[test]
    fn an_environment_variable_overrides_the_user_file() {
        let (_home, paths) = home();
        let env = [("IMPERIUM_DAEMON__PORT", "8080")];
        let before = entry(&paths, "daemon.port", &env);
        assert_eq!(
            (before.value.clone(), before.source.kind()),
            (Json::from(8080), "env")
        );
        assert!(before.overridden());

        let state =
            set_user_setting(&paths, "daemon.port", &Json::from(7000), owned(&env)).unwrap();
        assert_eq!(state.value, Json::from(8080), "the environment still wins");
        assert_eq!(state.source.kind(), "env");
        assert!(state.overridden());
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.contains("port = 7000"), "{text}");
        assert_eq!(entry(&paths, "daemon.port", &[]).value, Json::from(7000));
    }

    /// A worktree value that is bad already (two here) never blocks another write, and each can
    /// be repaired on its own; only a value the edit itself makes bad is refused.
    #[test]
    fn a_bad_worktree_value_already_there_blocks_no_write() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "[worktrees]
branch_prefix = 'no-slash'
[sessions]
worktree_dir = 'relative'
",
        )
        .unwrap();
        // An unrelated write works while both are bad.
        set_user_setting(&paths, "daemon.port", &Json::from(7000), []).unwrap();
        // Making another worktree value bad is still refused, and nothing is kept.
        let refused =
            set_user_setting(&paths, "worktrees.custom_path", &Json::from("x"), []).unwrap_err();
        assert!(refused.to_string().contains("custom_path"), "{refused}");
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("custom_path"), "{text}");
        // Fixed one at a time.
        set_user_setting(&paths, "worktrees.branch_prefix", &Json::from("team/"), []).unwrap();
        assert!(
            !load(&paths, None, owned(&[]))
                .unwrap()
                .worktree_warnings()
                .is_empty()
        );
        set_user_setting(&paths, "sessions.worktree_dir", &Json::Null, []).unwrap();
        assert!(
            load(&paths, None, owned(&[]))
                .unwrap()
                .worktree_warnings()
                .is_empty()
        );
    }

    fn trees() -> &'static str {
        if cfg!(windows) { "C:/trees" } else { "/trees" }
    }

    /// The move rewrites the user file so worktrees keep going to the same folders, and takes
    /// the old key out; a dry run and a second run write nothing.
    #[test]
    fn moving_the_legacy_worktree_dir_keeps_the_same_folders() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let file = format!("# mine\n[sessions]\nworktree_dir = '{}/'\n", trees());
        std::fs::write(paths.user_config_file(), &file).unwrap();
        let before = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
        let before = before.worktrees.effective_location(&before.sessions);

        let report = move_legacy_worktree_dir(&paths, [], true).unwrap();
        assert_eq!(
            report.dir.as_deref(),
            Some(format!("{}/", trees()).as_str())
        );
        assert_eq!(report.source.as_ref().map(Source::kind), Some("user"));
        assert!(report.in_effect && report.refused.is_none() && !report.moved);
        assert_eq!(
            std::fs::read_to_string(paths.user_config_file()).unwrap(),
            file
        );

        let moved = move_legacy_worktree_dir(&paths, [], false).unwrap();
        assert!(moved.moved);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("worktree_dir"), "{text}");
        assert!(text.contains("# mine"), "{text}");
        let after = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
        assert_eq!(after.worktrees.location, crate::WorktreeLocation::Custom);
        assert_eq!(after.worktrees.effective_location(&after.sessions), before);

        let again = move_legacy_worktree_dir(&paths, [], false).unwrap();
        assert!(again.dir.is_none() && !again.moved);
    }

    #[test]
    fn moving_the_legacy_worktree_dir_beside_a_pending_custom_location_keeps_its_folder() {
        // `location = "custom"` with no path yet counts as in-repo, so the old key still
        // decides where worktrees go: it is in effect, and moving it keeps the same folders.
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            format!(
                "[worktrees]\nlocation = 'custom'\n[sessions]\nworktree_dir = '{}'\n",
                trees()
            ),
        )
        .unwrap();
        let effective = |paths: &Paths| {
            let settings = load(paths, None, owned(&[])).unwrap().settings().unwrap();
            settings.worktrees.effective_location(&settings.sessions)
        };
        let before = effective(&paths);
        assert_eq!(before.location, crate::WorktreeLocation::Custom);
        let report = move_legacy_worktree_dir(&paths, [], true).unwrap();
        assert!(report.in_effect, "{report:?}");
        assert!(report.custom_path.is_some(), "{report:?}");
        let moved = move_legacy_worktree_dir(&paths, [], false).unwrap();
        assert!(moved.moved);
        assert_eq!(effective(&paths), before);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("worktree_dir"), "{text}");
    }

    /// Beside a chosen `worktrees.location` the old key has no effect: the move only removes it.
    #[test]
    fn moving_a_superseded_legacy_worktree_dir_only_removes_it() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        // Setting a location while the old key is there is allowed (only reported).
        std::fs::write(
            paths.user_config_file(),
            format!("[sessions]\nworktree_dir = '{}'\n", trees()),
        )
        .unwrap();
        set_user_setting(&paths, "worktrees.location", &Json::from("sibling"), []).unwrap();
        let moved = move_legacy_worktree_dir(&paths, [], false).unwrap();
        assert!(moved.moved && !moved.in_effect && moved.custom_path.is_none());
        let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
        assert_eq!(settings.sessions.worktree_dir, None);
        assert_eq!(
            settings.worktrees.location,
            crate::WorktreeLocation::Sibling
        );
    }

    /// Only the user file is rewritten: a value from an environment variable or the app
    /// settings file is refused with where to change it, and a project's file is never a layer.
    #[test]
    fn moving_the_legacy_worktree_dir_from_another_layer_is_refused() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let variable = [(
            "IMPERIUM_SESSIONS__WORKTREE_DIR".to_string(),
            trees().to_string(),
        )];
        let refused = move_legacy_worktree_dir(&paths, variable.clone(), false).unwrap();
        assert_eq!(refused.source.as_ref().map(Source::kind), Some("env"));
        assert!(!refused.moved);
        let reason = refused.refused.unwrap();
        assert!(
            reason.contains("IMPERIUM_SESSIONS__WORKTREE_DIR"),
            "{reason}"
        );
        assert!(!paths.user_config_file().exists());

        let app = paths.app_models_file();
        std::fs::create_dir_all(app.parent().unwrap()).unwrap();
        std::fs::write(&app, format!("[sessions]\nworktree_dir = '{}'\n", trees())).unwrap();
        let refused = move_legacy_worktree_dir(&paths, [], false).unwrap();
        assert_eq!(refused.source.as_ref().map(Source::kind), Some("app"));
        assert!(refused.refused.is_some() && !refused.moved);
        assert!(
            std::fs::read_to_string(&app)
                .unwrap()
                .contains("worktree_dir")
        );
        assert!(!paths.user_config_file().exists());
        std::fs::remove_file(&app).unwrap();

        // In the user file, but the location it would become is overridden by a variable.
        std::fs::write(
            paths.user_config_file(),
            format!("[sessions]\nworktree_dir = '{}'\n", trees()),
        )
        .unwrap();
        let overridden = [("IMPERIUM_WORKTREES__CUSTOM_PATH".to_string(), String::new())];
        let refused = move_legacy_worktree_dir(&paths, overridden, false).unwrap();
        assert!(refused.refused.unwrap().contains("worktrees.custom_path"));

        // A project's own file is never merged, so it is never moved or written.
        let project = tempfile::tempdir().unwrap();
        let own = project.path().join(".imperium").join("config.toml");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        let text = format!("[sessions]\nworktree_dir = '{}'\n", trees());
        std::fs::write(&own, &text).unwrap();
        std::fs::remove_file(paths.user_config_file()).unwrap();
        let nothing = move_legacy_worktree_dir(&paths, [], false).unwrap();
        assert!(nothing.dir.is_none() && !nothing.moved);
        assert_eq!(std::fs::read_to_string(&own).unwrap(), text);
    }

    /// The user's report: a plain folder for `worktrees.custom_path` was refused with "must
    /// contain {branch}, {session} or {task}". Both keys now go in either order, one
    /// `config.set` each, and the folder is stored as given.
    #[test]
    fn a_custom_location_and_a_plain_folder_are_set_in_either_order() {
        let folder = if cfg!(windows) {
            r"D:\My Worktrees"
        } else {
            "/srv/My Worktrees"
        };
        let orders = [
            [
                ("worktrees.location", Json::from("custom")),
                ("worktrees.custom_path", Json::from(folder)),
            ],
            [
                ("worktrees.custom_path", Json::from(folder)),
                ("worktrees.location", Json::from("custom")),
            ],
        ];
        for order in orders {
            let (_home, paths) = home();
            for (key, value) in &order {
                set_user_setting(&paths, key, value, [])
                    .unwrap_or_else(|error| panic!("{key}: {error}"));
            }
            let settings = load(&paths, None, owned(&[])).unwrap().settings().unwrap();
            assert_eq!(settings.worktrees.custom_path, folder);
            let effective = settings.worktrees.effective_location(&settings.sessions);
            assert_eq!(effective.location, crate::WorktreeLocation::Custom);
            assert_eq!(
                effective.custom_path,
                format!("{folder}/{{repo}}/{{branch}}")
            );
        }
    }

    /// The task-scope sizes read and write through `config get/set`, and they are user-only in the
    /// policy list (the daemon lets an agent only narrow them: `HarnessSettings::narrows`).
    #[test]
    fn the_task_scope_sizes_round_trip_and_are_the_users_alone() {
        let (_home, paths) = home();
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        for (key, default) in [
            ("harness.task_scope_summary_tokens", 300),
            ("harness.task_scope_min_tokens", 1500),
            ("harness.task_scope_store_mib", 512),
            ("harness.task_scope_max_mib", 64),
        ] {
            assert_eq!(entry(&paths, key, &[]).value, Json::from(default), "{key}");
            let set = set_user_setting(&paths, key, &Json::from(7), []).unwrap();
            assert_eq!(set.value, Json::from(7), "{key}");
            assert_eq!(entry(&paths, key, &[]).value, Json::from(7), "{key}");
            set_user_setting(&paths, key, &Json::Null, []).unwrap();
            assert_eq!(entry(&paths, key, &[]).value, Json::from(default), "{key}");
            assert!(imperium_policy::settings::user_only(key), "{key}");
        }
        assert!(imperium_policy::settings::user_only("harness.task_scope"));
    }
}
