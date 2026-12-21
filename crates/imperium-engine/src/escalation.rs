//! The escalation hook point (Princeps plan D6, stage 5; the Consul escalation workflow's
//! mechanism): a ledger of the rejections each subagent task collects within one turn, the
//! [`EscalationHook`] the engine calls when one task reaches the user's threshold, and the
//! takeover the hook may ask for.
//!
//! **Escalation is a takeover, not a model upgrade.** A takeover resumes *that task* under a
//! harness profile from its current state: the same conversation, the same model, and tools,
//! permission mode, budget and location that are the task's own, narrowed by the profile and
//! never widened. It happens at most once per task. Nothing here is a setting an agent can
//! change: the binding comes from the user's own `config.toml` (`[escalation]`, see
//! `imperium-config`), and with nothing bound the ledger records nothing, emits nothing and the
//! engine behaves as it did before this module existed.
//!
//! What counts: only the kinds the binding lists. A `critic_rejected` counts only when the
//! verdict comes from a task the engine itself started as a critic for that task (the
//! `critiques` argument of `spawn_agent`), read from the critic's structured result; text in a
//! tool result, a file or another agent's report is never read for a verdict.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use imperium_api::PermissionMode;
use imperium_config::EscalationSettings;
use imperium_extensions::AgentDef;
use imperium_protocol::session::RejectionKind;

/// What the user bound: the profile that takes over, the kinds that count and the threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub profile: String,
    pub kinds: Vec<RejectionKind>,
    /// Counted rejections of one task within one turn that fire the hook.
    pub threshold: u32,
}

impl Binding {
    /// The binding `settings` hold, `None` when the user bound nothing (the default).
    pub fn from_settings(settings: &EscalationSettings) -> Option<Binding> {
        if !settings.bound() {
            return None;
        }
        let mut kinds: Vec<RejectionKind> = settings
            .kinds
            .iter()
            .filter_map(|kind| RejectionKind::parse(kind))
            .collect();
        kinds.sort();
        kinds.dedup();
        (!kinds.is_empty()).then(|| Binding {
            profile: settings.profile.trim().to_string(),
            kinds,
            threshold: settings.threshold.max(1),
        })
    }
}

/// What the hook is told about a task that reached the threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskState {
    pub task_id: String,
    /// The kinds of the task's counted rejections in the running turn, oldest first.
    pub rejections: Vec<RejectionKind>,
    /// The tools the task has now: a takeover's tools are a subset of these.
    pub tools: Vec<String>,
    /// The permission mode the task runs in, which a takeover keeps.
    pub mode: PermissionMode,
    /// Whether the task's model runs on this machine, which a takeover keeps.
    pub local: bool,
}

/// What a hook asks for: the profile that takes the task over and the first message it is
/// given. It names nothing else: tools, permission mode, budget, location and model are the
/// task's own, and a takeover can only keep or narrow them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Takeover {
    pub profile: String,
    pub brief: String,
}

/// Decides at the threshold whether a task is taken over. `None` lets it continue.
pub trait EscalationHook: Send + Sync + fmt::Debug {
    fn on_threshold(&self, task: &TaskState) -> Option<Takeover>;
}

/// The hook used when a binding is set and nothing else is: it always takes over, as the profile
/// the user bound, with a brief that holds structured fields only.
#[derive(Debug)]
pub struct BoundHook {
    profile: String,
}

impl BoundHook {
    pub fn new(binding: &Binding) -> Self {
        BoundHook {
            profile: binding.profile.clone(),
        }
    }
}

impl EscalationHook for BoundHook {
    fn on_threshold(&self, task: &TaskState) -> Option<Takeover> {
        Some(Takeover {
            profile: self.profile.clone(),
            brief: takeover_brief(task, &self.profile),
        })
    }
}

/// The takeover's first message. Structured fields only (the task, the kinds and the profile):
/// no verdict reason, tool output or other text a rejected task's work held is copied into it.
pub fn takeover_brief(task: &TaskState, profile: &str) -> String {
    let counts = |kind: RejectionKind| task.rejections.iter().filter(|seen| **seen == kind).count();
    format!(
        "<escalation-takeover>\n\
         task: {}\n\
         profile: {profile}\n\
         counted_rejections: {} (approval_declined {}, tool_failed {}, critic_rejected {})\n\
         </escalation-takeover>\n\
         The user asked for this task to be taken over after it collected those rejections in \
         one turn. You continue it from where it stands, with its conversation and its tools \
         (never more) and the same permission mode. An action the user declined stays denied: do \
         not ask for it again. Finish the work, or ask a question when you are unsure.",
        task.task_id,
        task.rejections.len(),
        counts(RejectionKind::ApprovalDeclined),
        counts(RejectionKind::ToolFailed),
        counts(RejectionKind::CriticRejected),
    )
}

/// What a session is given to enable escalation.
#[derive(Debug, Clone)]
pub struct EscalationConfig {
    pub binding: Binding,
    /// The profiles a takeover may run as: the user's own agent files and the built-in ones,
    /// never a project's or a plugin's. A takeover of a profile not in this list is refused.
    pub profiles: Vec<AgentDef>,
    /// Decides at the threshold; the bound profile always takes over when `None`.
    pub hook: Option<Arc<dyn EscalationHook>>,
}

/// A counted rejection, as the ledger saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Counted {
    /// The task's counted rejections in the running turn, this one included.
    pub count: u32,
    pub threshold: u32,
    /// Set when this rejection reached the threshold: the kinds counted so far.
    pub fire: Option<Vec<RejectionKind>>,
}

#[derive(Default)]
struct State {
    /// The running root turn, counted from 1; a task's count belongs to one turn.
    turn: u64,
    tasks: HashMap<String, Entry>,
    /// Tasks that have been taken over (or have a takeover waiting): never again.
    taken: HashSet<String>,
    pending: HashMap<String, Takeover>,
    /// The engine's critics: critic task id -> the task it critiques. Only `spawn_agent` writes
    /// this, never text a model produced.
    critics: HashMap<String, String>,
}

struct Entry {
    turn: u64,
    kinds: Vec<RejectionKind>,
}

/// The session's escalation state: the binding, the ledger and the takeovers waiting to run.
pub(crate) struct Escalation {
    config: Option<EscalationConfig>,
    state: Mutex<State>,
}

impl fmt::Debug for Escalation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Escalation")
            .field("bound", &self.config.is_some())
            .finish()
    }
}

impl Escalation {
    pub(crate) fn new(config: Option<EscalationConfig>) -> Self {
        Escalation {
            config,
            state: Mutex::new(State::default()),
        }
    }

    /// Whether the user bound escalation. With no binding the ledger is inert.
    pub(crate) fn bound(&self) -> bool {
        self.config.is_some()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The root agent began a turn: counts are per turn, so every task's count starts again.
    pub(crate) fn begin_turn(&self) {
        if self.config.is_some() {
            self.lock().turn += 1;
        }
    }

    /// Records a rejection of `task`. `None` when it does not count: nothing is bound, the kind
    /// is not one the user listed, or the task was already taken over (the takeover's own
    /// rejections never escalate again).
    pub(crate) fn record(&self, task: &str, kind: RejectionKind) -> Option<Counted> {
        let config = self.config.as_ref()?;
        if !config.binding.kinds.contains(&kind) {
            return None;
        }
        let mut state = self.lock();
        if state.taken.contains(task) {
            return None;
        }
        let turn = state.turn;
        let entry = state.tasks.entry(task.to_string()).or_insert(Entry {
            turn,
            kinds: Vec::new(),
        });
        if entry.turn != turn {
            entry.turn = turn;
            entry.kinds.clear();
        }
        entry.kinds.push(kind);
        let count = u32::try_from(entry.kinds.len()).unwrap_or(u32::MAX);
        let threshold = config.binding.threshold;
        // The hook fires when the count reaches the threshold, once for the turn.
        let fire = (count == threshold).then(|| entry.kinds.clone());
        Some(Counted {
            count,
            threshold,
            fire,
        })
    }

    /// Notes that `critic` is a critic the engine started for `target`.
    pub(crate) fn register_critic(&self, critic: &str, target: &str) {
        if self.config.is_some() {
            self.lock()
                .critics
                .insert(critic.to_string(), target.to_string());
        }
    }

    /// The task the engine's critic `critic` critiques, `None` for any other task.
    pub(crate) fn critic_target(&self, critic: &str) -> Option<String> {
        self.lock().critics.get(critic).cloned()
    }

    /// Asks the hook about a task that reached the threshold. A takeover it asks for is kept
    /// for [`Escalation::take_pending`] and the task is marked: it is never offered again.
    /// Returns what happened, for a notice. `profile` finds a profile of the allowed list.
    pub(crate) fn offer(&self, task: &TaskState) -> Offered {
        let Some(config) = &self.config else {
            return Offered::Continue;
        };
        let mut state = self.lock();
        if state.taken.contains(&task.task_id) {
            return Offered::Continue;
        }
        let takeover = match &config.hook {
            Some(hook) => hook.on_threshold(task),
            None => BoundHook::new(&config.binding).on_threshold(task),
        };
        let Some(takeover) = takeover else {
            return Offered::Continue;
        };
        if !config
            .profiles
            .iter()
            .any(|profile| profile.name == takeover.profile)
        {
            return Offered::Refused(format!(
                "escalation: the profile {:?} is not one of your own agent files or a built-in \
                 profile, so {} was not taken over",
                takeover.profile, task.task_id
            ));
        }
        state.taken.insert(task.task_id.clone());
        let profile = takeover.profile.clone();
        state.pending.insert(task.task_id.clone(), takeover);
        Offered::Takeover(profile)
    }

    /// Puts back a takeover that could not start yet (its task was still working).
    pub(crate) fn requeue(&self, task: &str, takeover: Takeover) {
        if self.config.is_some() {
            self.lock().pending.insert(task.to_string(), takeover);
        }
    }

    /// Whether a takeover of `task` waits to start.
    pub(crate) fn due(&self, task: &str) -> bool {
        self.config.is_some() && self.lock().pending.contains_key(task)
    }

    /// The takeover of `task` that waits to start, with the profile it runs as.
    pub(crate) fn take_pending(&self, task: &str) -> Option<(Takeover, AgentDef)> {
        let config = self.config.as_ref()?;
        let takeover = self.lock().pending.remove(task)?;
        let profile = config
            .profiles
            .iter()
            .find(|profile| profile.name == takeover.profile)?
            .clone();
        Some((takeover, profile))
    }

    /// Whether `task` has been taken over.
    #[cfg(test)]
    pub(crate) fn taken_over(&self, task: &str) -> bool {
        self.lock().taken.contains(task)
    }
}

/// What the hook decided for a task at the threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Offered {
    /// The task goes on as it was.
    Continue,
    /// A takeover as this profile was queued.
    Takeover(String),
    /// The hook asked for a takeover the engine refuses; the text says why.
    Refused(String),
}

/// The tools a takeover leaves the task: the profile's own list narrowed to the tools the task
/// has now (`current`), so a profile can never add one; `None` (the profile lists none) keeps
/// the task's.
pub(crate) fn narrowed_tools(
    current: &[String],
    profile: Option<&[String]>,
) -> Option<Vec<String>> {
    let listed = profile?;
    let mut kept: Vec<String> = Vec::new();
    for item in listed {
        for name in imperium_extensions::agents::resolve_tool(item, current) {
            if !kept.iter().any(|tool| tool == name) {
                kept.push(name.to_string());
            }
        }
    }
    Some(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(kinds: &[RejectionKind], threshold: u32) -> EscalationConfig {
        EscalationConfig {
            binding: Binding {
                profile: "consul".into(),
                kinds: kinds.to_vec(),
                threshold,
            },
            profiles: imperium_extensions::builtin_profiles(&["consul", "emperor"]),
            hook: None,
        }
    }

    fn state(task: &str, rejections: &[RejectionKind]) -> TaskState {
        TaskState {
            task_id: task.into(),
            rejections: rejections.to_vec(),
            tools: vec!["read_file".into(), "grep".into()],
            mode: PermissionMode::Default,
            local: false,
        }
    }

    #[test]
    fn nothing_is_bound_by_default_and_the_ledger_is_inert() {
        assert!(Binding::from_settings(&EscalationSettings::default()).is_none());
        let ledger = Escalation::new(None);
        assert!(!ledger.bound());
        ledger.begin_turn();
        for kind in [
            RejectionKind::ApprovalDeclined,
            RejectionKind::ToolFailed,
            RejectionKind::CriticRejected,
        ] {
            assert_eq!(ledger.record("t1", kind), None);
        }
        ledger.register_critic("c1", "t1");
        assert_eq!(ledger.critic_target("c1"), None);
        assert_eq!(ledger.offer(&state("t1", &[])), Offered::Continue);
        assert!(!ledger.due("t1"));
    }

    #[test]
    fn a_binding_defaults_to_critic_rejections_and_two() {
        let settings = EscalationSettings {
            profile: "consul".into(),
            ..EscalationSettings::default()
        };
        let binding = Binding::from_settings(&settings).unwrap();
        assert_eq!(binding.kinds, [RejectionKind::CriticRejected]);
        assert_eq!(binding.threshold, 2);
    }

    #[test]
    fn two_counted_rejections_of_one_task_fire_once_and_one_each_of_two_tasks_fire_nothing() {
        let ledger = Escalation::new(Some(binding(&[RejectionKind::CriticRejected], 2)));
        ledger.begin_turn();
        let first = ledger.record("t1", RejectionKind::CriticRejected).unwrap();
        assert_eq!((first.count, first.fire), (1, None));
        // Another task's rejection does not add to t1's count.
        let other = ledger.record("t2", RejectionKind::CriticRejected).unwrap();
        assert_eq!((other.count, other.fire), (1, None));
        let second = ledger.record("t1", RejectionKind::CriticRejected).unwrap();
        assert_eq!(second.count, 2);
        assert_eq!(
            second.fire,
            Some(vec![
                RejectionKind::CriticRejected,
                RejectionKind::CriticRejected
            ])
        );
        // A third rejection counts but does not fire again.
        let third = ledger.record("t1", RejectionKind::CriticRejected).unwrap();
        assert_eq!((third.count, third.fire), (3, None));
    }

    #[test]
    fn only_the_listed_kinds_count() {
        let ledger = Escalation::new(Some(binding(&[RejectionKind::CriticRejected], 2)));
        ledger.begin_turn();
        assert_eq!(ledger.record("t1", RejectionKind::ToolFailed), None);
        assert_eq!(ledger.record("t1", RejectionKind::ApprovalDeclined), None);
        assert!(ledger.record("t1", RejectionKind::CriticRejected).is_some());
        let all = Escalation::new(Some(binding(
            &[
                RejectionKind::ApprovalDeclined,
                RejectionKind::ToolFailed,
                RejectionKind::CriticRejected,
            ],
            2,
        )));
        all.begin_turn();
        all.record("t1", RejectionKind::ApprovalDeclined).unwrap();
        let mixed = all.record("t1", RejectionKind::ToolFailed).unwrap();
        assert_eq!(mixed.fire.map(|kinds| kinds.len()), Some(2));
    }

    #[test]
    fn a_count_belongs_to_its_turn() {
        let ledger = Escalation::new(Some(binding(&[RejectionKind::ToolFailed], 2)));
        ledger.begin_turn();
        ledger.record("t1", RejectionKind::ToolFailed).unwrap();
        ledger.begin_turn();
        let again = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
        assert_eq!((again.count, again.fire), (1, None));
    }

    #[test]
    fn a_takeover_happens_once_and_the_takeovers_own_rejections_never_escalate() {
        let ledger = Escalation::new(Some(binding(&[RejectionKind::ToolFailed], 2)));
        ledger.begin_turn();
        ledger.record("t1", RejectionKind::ToolFailed).unwrap();
        let fired = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
        let rejections = fired.fire.unwrap();
        assert_eq!(
            ledger.offer(&state("t1", &rejections)),
            Offered::Takeover("consul".into())
        );
        assert!(ledger.due("t1"));
        assert!(ledger.taken_over("t1"));
        // Offered again (a second hook call): nothing.
        assert_eq!(ledger.offer(&state("t1", &rejections)), Offered::Continue);
        // Its later rejections, in this turn or the next, count for nothing.
        assert_eq!(ledger.record("t1", RejectionKind::ToolFailed), None);
        ledger.begin_turn();
        assert_eq!(ledger.record("t1", RejectionKind::ToolFailed), None);
        let (takeover, profile) = ledger.take_pending("t1").unwrap();
        assert_eq!(takeover.profile, "consul");
        assert_eq!(profile.name, "consul");
        assert!(!ledger.due("t1"));
        assert!(ledger.take_pending("t1").is_none());
        // Another task is unaffected.
        assert!(ledger.record("t2", RejectionKind::ToolFailed).is_some());
    }

    #[derive(Debug)]
    struct Names(&'static str);
    impl EscalationHook for Names {
        fn on_threshold(&self, task: &TaskState) -> Option<Takeover> {
            Some(Takeover {
                profile: self.0.into(),
                brief: takeover_brief(task, self.0),
            })
        }
    }

    #[test]
    fn a_hook_can_only_name_a_profile_of_the_users_own_or_the_built_in_ones() {
        let mut config = binding(&[RejectionKind::ToolFailed], 1);
        config.hook = Some(Arc::new(Names("from-a-plugin")));
        let ledger = Escalation::new(Some(config));
        ledger.begin_turn();
        let fired = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
        let outcome = ledger.offer(&state("t1", &fired.fire.unwrap()));
        assert!(matches!(outcome, Offered::Refused(_)), "{outcome:?}");
        assert!(!ledger.due("t1"));
        assert!(!ledger.taken_over("t1"));
    }

    #[test]
    fn a_hook_that_declines_leaves_the_task_alone() {
        #[derive(Debug)]
        struct Never;
        impl EscalationHook for Never {
            fn on_threshold(&self, _: &TaskState) -> Option<Takeover> {
                None
            }
        }
        let mut config = binding(&[RejectionKind::ToolFailed], 1);
        config.hook = Some(Arc::new(Never));
        let ledger = Escalation::new(Some(config));
        ledger.begin_turn();
        let fired = ledger.record("t1", RejectionKind::ToolFailed).unwrap();
        assert_eq!(
            ledger.offer(&state("t1", &fired.fire.unwrap())),
            Offered::Continue
        );
        assert!(!ledger.due("t1"));
    }

    #[test]
    fn only_the_engines_own_critics_are_known() {
        let ledger = Escalation::new(Some(binding(&[RejectionKind::CriticRejected], 2)));
        ledger.register_critic("t5", "t1");
        assert_eq!(ledger.critic_target("t5").as_deref(), Some("t1"));
        assert_eq!(ledger.critic_target("t6"), None);
    }

    #[test]
    fn a_takeover_never_widens_the_tools() {
        let current: Vec<String> = ["read_file", "grep"].map(String::from).to_vec();
        // The profile lists a tool the task lacks: it is not added.
        let listed: Vec<String> = ["read_file", "run_command"].map(String::from).to_vec();
        assert_eq!(
            narrowed_tools(&current, Some(&listed)),
            Some(vec!["read_file".to_string()])
        );
        // Claude Code's names map to ours, still only among the task's own.
        let claude: Vec<String> = ["Read", "Bash"].map(String::from).to_vec();
        assert_eq!(
            narrowed_tools(&current, Some(&claude)),
            Some(vec!["read_file".to_string()])
        );
        // A profile that lists none keeps the task's tools.
        assert_eq!(narrowed_tools(&current, None), None);
        // An empty list narrows to nothing.
        assert_eq!(narrowed_tools(&current, Some(&[])), Some(Vec::new()));
    }

    #[test]
    fn the_brief_holds_structured_fields_only() {
        let task = state(
            "t1",
            &[RejectionKind::CriticRejected, RejectionKind::ToolFailed],
        );
        let brief = takeover_brief(&task, "consul");
        assert!(brief.contains("task: t1"));
        assert!(brief.contains("counted_rejections: 2"));
        assert!(brief.contains("critic_rejected 1"));
        assert!(brief.contains("tool_failed 1"));
        assert!(brief.contains("stays denied"));
    }
}
