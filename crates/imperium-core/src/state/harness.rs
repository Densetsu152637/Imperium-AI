//! A session's Ratio harness (RatioHost stage 4): selecting one (`session.create`'s `harness`,
//! `session.control` `set_harness`, `harness.select`), pinning it, and the read-only
//! `harnesses.*` methods. A selection is compiled once and that program runs until the user
//! selects again, whatever happens to the files meanwhile.

use imperium_engine::ratio::{
    Harness, MainSystemText, MemoryJournal, Program, ROOT_MODEL, StoreJournal,
};
use imperium_protocol::methods::{
    HarnessConstant, HarnessInfo, HarnessPackage, HarnessProfile, HarnessPromptPreview,
    HarnessSourceFile, HarnessesCheckResult, HarnessesListResult, HarnessesSourceResult,
};

use std::collections::BTreeMap;

use super::*;
use crate::harnesses::{Choice, Selection};

/// The meta key a session's selection is recorded under.
const META_KEY: &str = "harness";

/// The notice for a session whose Ratio state is kept in memory because the secret store is
/// unavailable.
pub(crate) const MEMORY_ONLY_NOTICE: &str = "This session's Ratio state is kept in memory only \
    (no secret store is available), so it cannot be resumed after Imperium restarts.";

/// The notice for a session whose tapes use a key of their own because the secret store is
/// unavailable.
pub(crate) const TAPE_KEY_NOTICE: &str = "This session's Ratio tapes use a key kept in memory only \
    (no secret store is available), so they can be replayed only in this session.";

/// The meta key of the profile a session started with, kept apart from [`META_KEY`] so a later
/// `set_harness` cannot remove its narrowing.
pub(crate) const ROOT_PROFILE_KEY: &str = "root_profile";

/// What a session's root took from the profile it started with: its tools and instructions,
/// recorded so a resumed session keeps them whatever harness it runs then, and whether or not
/// the profile still selects (a narrowing never fails open).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct RootProfile {
    pub name: String,
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub no_tools: bool,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub origin: String,
}

impl RootProfile {
    pub(crate) fn of(agent: &imperium_extensions::AgentDef) -> RootProfile {
        RootProfile {
            name: agent.name.clone(),
            tools: agent.tools.clone(),
            no_tools: agent.no_tools,
            prompt: agent.prompt.clone(),
            origin: agent.origin.clone(),
        }
    }

    /// Whether the profile narrows the root's tools or gives it instructions.
    pub(crate) fn applies(&self) -> bool {
        self.tools.is_some() || self.no_tools || !self.prompt.trim().is_empty()
    }

    /// The profile as the root agent it makes, when it [`applies`](Self::applies).
    pub(crate) fn agent(&self) -> Option<imperium_extensions::AgentDef> {
        self.applies().then(|| imperium_extensions::AgentDef {
            name: self.name.clone(),
            description: String::new(),
            tools: self.tools.clone(),
            no_tools: self.no_tools,
            skills: Vec::new(),
            namespace: None,
            model: None,
            prompt: self.prompt.clone(),
            harness: None,
            harness_settings: BTreeMap::new(),
            origin: self.origin.clone(),
            path: std::path::PathBuf::new(),
        })
    }

    /// What a session's meta recorded as its start profile. `Err`: a record that does not
    /// read (the resume is refused rather than run unnarrowed).
    pub(crate) fn recorded(
        meta: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<Option<RootProfile>, String> {
        match meta.get(ROOT_PROFILE_KEY) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => serde_json::from_value(value.clone())
                .map(Some)
                .map_err(|e| format!("the session's recorded start profile does not read: {e}")),
        }
    }
}

/// What a selection's pinned package is, as clients see it.
pub(crate) fn info(selection: &Selection) -> HarnessInfo {
    let program = &selection.resolved.program;
    HarnessInfo {
        name: program.name.clone(),
        version: program.version.clone(),
        hash: Some(program.hash.clone()),
        closure_hash: Some(program.closure_hash.clone()),
        source: Some(selection.resolved.source.clone()),
        profile: selection.profile.clone(),
    }
}

/// The harness code mode runs when `harness.select` names none.
pub(crate) const DEFAULT_WORK_HARNESS: &str = "std:default";

impl DaemonState {
    /// The harness code mode runs: the user's own `harness.select` when it names a Ratio
    /// harness, else [`DEFAULT_WORK_HARNESS`].
    pub(crate) fn code_harness_spec(&self) -> String {
        match &self.settings().harness.select {
            Some(spec) if !spec.trim().is_empty() && spec.trim() != "native" => spec.clone(),
            _ => DEFAULT_WORK_HARNESS.to_owned(),
        }
    }

    /// The mode a new session starts in when nothing names one (D-mode, decided by the owner):
    /// chat in the Home environment; in a custom environment, code. No environment (a headless
    /// `imperium run` names none) counts as Home: chat. Code needs Ratio, so while
    /// `ratio.enabled` is off (in the user's configuration or the environment's) the default
    /// stays chat: a proposal beyond the decision, for root to confirm.
    pub(crate) fn default_mode(
        environment_id: Option<&str>,
        ratio_enabled: bool,
    ) -> imperium_protocol::methods::SessionMode {
        use imperium_protocol::methods::SessionMode;
        let custom = environment_id.is_some_and(|id| id != crate::environments::HOME_ID);
        if !custom || !ratio_enabled {
            SessionMode::Chat
        } else {
            SessionMode::Code
        }
    }

    /// `session.control` `set_mode`: chat selects `native`, code the code harness
    /// ([`Self::code_harness_spec`]). A session already in the mode keeps its harness.
    ///
    /// # Errors
    ///
    /// As [`Self::set_harness`]; code mode with `ratio.enabled` off names that.
    pub(crate) async fn set_mode(
        &self,
        session: &Session,
        mode: imperium_protocol::methods::SessionMode,
    ) -> Result<(HarnessInfo, HarnessInfo, Vec<String>), (i32, String)> {
        use imperium_protocol::methods::SessionMode;
        let current = self
            .session_harness_info(session.id())
            .unwrap_or_else(HarnessInfo::native);
        if current.mode() == mode {
            return Ok((current.clone(), current, Vec::new()));
        }
        let spec = match mode {
            SessionMode::Chat => "native".to_owned(),
            SessionMode::Code => self.code_harness_spec(),
        };
        self.set_harness(session, &spec)
            .await
            .map_err(|(code, message)| (code, format!("{} mode: {message}", mode.as_str())))
    }

    /// The harness profiles a bare name can be: the user's own, then the built-in ones.
    /// Plugins' and projects' profiles are not offered as a session's harness yet.
    pub(crate) fn harness_profiles(&self) -> Vec<imperium_extensions::AgentDef> {
        let (profiles, notices) = crate::harnesses::profiles(self.paths.config_dir(), &[]);
        for notice in notices {
            tracing::warn!("{notice}");
        }
        profiles
    }

    /// Resolves a selection against `settings` (the user's, narrowed by the environment's):
    /// `native` always; anything else only with `ratio.enabled`.
    ///
    /// # Errors
    ///
    /// `ratio.enabled` off, or what [`crate::harnesses::select`] refuses.
    pub(crate) fn select_harness(
        &self,
        spec: &str,
        settings: &imperium_config::Settings,
    ) -> Result<Choice, String> {
        let choice = crate::harnesses::select(
            spec,
            &self.harness_profiles(),
            &self.settings().harness.settings,
            self.paths.config_dir(),
        )?;
        if matches!(choice, Choice::Ratio(_)) && !settings.ratio.enabled {
            let why = if self.settings().ratio.enabled {
                "the environment's .imperium/config.toml turns `ratio.enabled` off"
            } else {
                "`ratio.enabled` is off: set `[ratio] enabled = true` in your own config.toml to \
                 run a Ratio harness"
            };
            return Err(format!("the harness {spec} was refused: {why}"));
        }
        Ok(choice)
    }

    /// Keys for Ratio state that is kept in memory: fresh, with tapes under the user's tape key
    /// when the secret store holds it, else under a key of their own (the tape then replays
    /// only in this session), so an unavailable store never fails a start.
    /// Without the store a notice says so, unless `noted` (the caller already said it).
    fn ephemeral_ratio_keys(
        &self,
        notices: &mut Vec<String>,
        noted: bool,
    ) -> Result<imperium_engine::ratio::Keys, String> {
        let keys = imperium_engine::ratio::Keys::fresh()?.1;
        match crate::ratio_state::user_tape_key(self.secrets().as_ref()) {
            Ok(user) => Ok(keys.with_user_tape(&user)),
            Err(error) if error.is_store_unavailable() => {
                tracing::warn!(%error, "the session's tape uses a key of its own");
                if !noted {
                    notices.push(TAPE_KEY_NOTICE.to_owned());
                }
                Ok(keys)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The engine's harness for an interactive session: its key and store journal in the
    /// secret store and beside its journal (`crate::ratio_state`), the root model under the
    /// names a package uses for it, no caps beyond the session's budgets.
    ///
    /// # Errors
    ///
    /// When the session's Ratio key cannot be read or made.
    ///
    /// With no secret store the state is kept in memory and one notice is added to `notices`.
    pub(crate) fn session_harness(
        &self,
        notices: &mut Vec<String>,
        id: &str,
        journal: Option<&Path>,
        selection: &Selection,
        settings: &imperium_config::Settings,
        local: bool,
    ) -> Result<Harness, String> {
        let mut noted = false;
        let remembered = match journal {
            Some(journal) => match crate::ratio_state::session_keys(self.secrets().as_ref(), id) {
                Ok(keys) => Some((
                    keys,
                    Arc::new(crate::ratio_state::SessionJournal::new(
                        id,
                        journal,
                        Arc::clone(self.secrets()),
                    )) as Arc<dyn StoreJournal>,
                )),
                // No usable secret store (no Secret Service on a headless Linux host): the
                // session keeps its Ratio state in memory, as an unremembered one does, and
                // cannot resume it after a restart. Any other failure still refuses the start.
                Err(error) if error.is_store_unavailable() => {
                    tracing::warn!(%error, session = id, "the session's Ratio state is kept in memory");
                    notices.push(MEMORY_ONLY_NOTICE.to_owned());
                    noted = true;
                    None
                }
                Err(error) => return Err(error.into()),
            },
            // A session that is not remembered keeps its Ratio state in memory.
            None => None,
        };
        let (keys, store_journal): (_, Arc<dyn StoreJournal>) = match remembered {
            Some(pair) => pair,
            None => (
                self.ephemeral_ratio_keys(notices, noted)?,
                Arc::new(MemoryJournal::default()),
            ),
        };
        let mut aliases = BTreeMap::new();
        // The model the shipped packages name: the session's own.
        aliases.insert("princeps".to_owned(), None);
        aliases.insert(ROOT_MODEL.to_owned(), None);
        Ok(Harness {
            program: selection.resolved.program.clone(),
            source: selection.resolved.source.clone(),
            aliases,
            settings: selection.settings.clone(),
            headless: false,
            cost_cap: None,
            token_cap: None,
            card: imperium_engine::ratio::lang::frame::Card {
                max_output: None,
                window: None,
                prices: None,
                local,
                structured: imperium_engine::ratio::lang::frame::Structured::None,
                logprobs: false,
            },
            watch: None,
            keys,
            journal: store_journal,
            tape: None,
            store: Arc::default(),
            limits: crate::harnesses::limits(&settings.ratio.limits),
        })
    }

    /// Records a session's selection with it, so a restart resumes the pinned version.
    pub(crate) fn record_harness(&self, id: &str, harness: &HarnessInfo, spec: &str) {
        let value = serde_json::json!({
            "spec": spec,
            "name": harness.name,
            "hash": harness.hash,
            "profile": harness.profile,
            // The session's mode when this was recorded: the journal of its changes.
            "mode": harness.mode(),
        });
        self.update_meta(id, |meta| {
            meta.insert(META_KEY.into(), value);
        });
    }

    /// The start profile a resumed session keeps: the one its meta recorded. A session recorded
    /// with a profile but without that record (written before it existed) whose profile no
    /// longer selects is refused, since what it narrowed cannot be known (fails closed).
    ///
    /// # Errors
    ///
    /// The refusal above, or a record that does not read.
    pub(crate) fn resumed_root_profile(
        &self,
        id: &str,
        selection: Option<&Result<Choice, String>>,
    ) -> Result<Option<RootProfile>, String> {
        let Some(meta) = std::fs::read_to_string(self.meta_path(id))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        else {
            return Ok(None);
        };
        let Some(meta) = meta.as_object() else {
            return Ok(None);
        };
        let recorded = RootProfile::recorded(meta)?;
        if recorded.is_none()
            && let Some(profile) = meta
                .get(META_KEY)
                .and_then(|entry| entry.get("profile"))
                .and_then(|profile| profile.as_str())
            && let Some(Err(error)) = selection
        {
            return Err(format!(
                "the session started with the profile {profile}, which no longer selects \
                 ({error}); it is not resumed without that profile's tools and instructions"
            ));
        }
        Ok(recorded)
    }

    /// What a session's meta recorded as its selection: the spec and the pinned hash.
    pub(crate) fn recorded_harness(
        meta: &serde_json::Map<String, serde_json::Value>,
    ) -> Option<(String, Option<String>)> {
        let entry = meta.get(META_KEY)?;
        let spec = entry.get("spec")?.as_str()?.to_owned();
        let hash = entry
            .get("hash")
            .and_then(|h| h.as_str())
            .map(str::to_owned);
        Some((spec, hash))
    }

    /// What session `id` runs, as clients see it.
    pub(crate) fn session_harness_info(&self, id: &str) -> Option<HarnessInfo> {
        self.harness_infos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    pub(crate) fn set_session_harness_info(&self, id: &str, info: Option<HarnessInfo>) {
        let mut infos = self
            .harness_infos
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match info {
            Some(info) => {
                infos.insert(id.to_owned(), info);
            }
            None => {
                infos.remove(id);
            }
        }
    }

    /// `session.control` `set_harness`: the root agent's next turns run `spec`. The program is
    /// compiled now and pinned; refused while a turn runs.
    ///
    /// # Errors
    ///
    /// `Err((code, message))`: a refused or unknown selection (`INVALID_PARAMS`), a turn running
    /// (`TURN_IN_PROGRESS`).
    pub(crate) async fn set_harness(
        &self,
        session: &Session,
        spec: &str,
    ) -> Result<(HarnessInfo, HarnessInfo, Vec<String>), (i32, String)> {
        use imperium_protocol::jsonrpc::codes;
        let id = session.id().to_owned();
        let settings = self.session_settings(&id);
        let choice = self
            .select_harness(spec, &settings)
            .map_err(|e| (codes::INVALID_PARAMS, e))?;
        // A running session's tools, model and instructions are fixed when it starts: a profile
        // that carries any of them is selected by starting the session with it, never applied
        // in part (a tools narrowing must not fail open).
        if let Some(agent) = choice.agent()
            && let Some(what) = crate::harnesses::start_only(agent)
        {
            return Err((
                codes::INVALID_PARAMS,
                format!(
                    "the profile {} sets {what}, which apply only when a session starts: start \
                     the session with `harness: {}` (or in code mode, with `harness.select` \
                     naming it) instead of switching a running one",
                    agent.name, agent.name
                ),
            ));
        }
        let previous = self
            .session_harness_info(&id)
            .unwrap_or_else(HarnessInfo::native);
        let journal = self.remembered_journal(&id);
        let local = session.model().is_some_and(|model| {
            imperium_config::is_local_endpoint(model.split(':').next().unwrap_or(""))
        });
        let (harness, now, notices) = match choice {
            Choice::Native { profile, .. } => (
                None,
                HarnessInfo {
                    profile,
                    ..HarnessInfo::native()
                },
                Vec::new(),
            ),
            Choice::Ratio(selection) => {
                let mut notices = selection.notices.clone();
                let built = self
                    .session_harness(
                        &mut notices,
                        &id,
                        journal.as_deref(),
                        &selection,
                        &settings,
                        local,
                    )
                    .map_err(|e| (codes::INTERNAL_ERROR, e))?;
                (Some(Arc::new(built)), info(&selection), notices)
            }
        };
        session
            .set_harness(harness)
            .await
            .map_err(|error| match error {
                imperium_engine::SwitchError::Busy => (
                    codes::SESSION_BUSY,
                    "a turn is running: the harness can change at the next turn boundary"
                        .to_owned(),
                ),
                other => (codes::INTERNAL_ERROR, other.to_string()),
            })?;
        self.record_harness(&id, &now, spec);
        self.set_session_harness_info(&id, Some(now.clone()));
        self.announce(
            imperium_protocol::methods::SESSION_UPDATED,
            self.summary(session),
        );
        Ok((now, previous, notices))
    }

    /// The settings session `id` runs with: the user's, narrowed by its environment's own.
    pub(crate) fn session_settings(&self, id: &str) -> imperium_config::Settings {
        let environment = self
            .placements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .and_then(|p| p.environment_id.clone());
        self.environment_settings(environment.as_deref()).settings
    }

    /// The journal of a remembered session (one with a journal file), for its Ratio state.
    pub(crate) fn remembered_journal(&self, id: &str) -> Option<std::path::PathBuf> {
        let path = self.journal_path(id);
        path.exists().then_some(path)
    }

    /// `harnesses.list`.
    pub(crate) fn harnesses_list(&self) -> HarnessesListResult {
        let settings = self.settings();
        let packages = crate::harnesses::list(self.paths.config_dir(), &settings.harness.offered)
            .into_iter()
            .map(|l| HarnessPackage {
                name: l.name,
                version: l.version,
                source: l.source,
                path: l.path.map(|p| p.display().to_string()),
                hash: l.hash,
                closure_hash: l.closure_hash,
                has_turn: l.has_turn,
                diagnostics: l.diagnostics,
                offered: l.offered,
                active: l.active,
            })
            .collect();
        let profiles = self
            .harness_profiles()
            .into_iter()
            .filter(|p| p.harness.is_some())
            .map(|p| HarnessProfile {
                harness: p.harness.clone().unwrap_or_default(),
                settings: p.harness_settings.keys().cloned().collect(),
                name: p.name,
                description: p.description,
                origin: p.origin,
            })
            .collect();
        HarnessesListResult {
            packages,
            profiles,
            enabled: settings.ratio.enabled,
            select: settings
                .harness
                .select
                .clone()
                .unwrap_or_else(|| "native".into()),
        }
    }

    /// `harnesses.check`: whatever `ratio.enabled` says, a package can be checked; with
    /// `test`, its `test` blocks run against Ratio's testing host.
    pub(crate) fn harnesses_check(&self, spec: &str, test: bool) -> HarnessesCheckResult {
        let mut result = self.harnesses_check_only(spec);
        // A package that compiles but cannot be selected (its entry cannot run) still has
        // tests: they run against the package `spec` names.
        let selected = result.harness.as_ref().map(|h| h.name.clone());
        if test && selected.as_deref() != Some("native") {
            let target = match selected {
                Some(name) if !spec.trim().ends_with(".ratio") => name,
                _ => spec.trim().to_owned(),
            };
            match crate::harnesses::test(&target, self.paths.config_dir()) {
                Ok(report) => {
                    result.tests = Some(imperium_protocol::methods::HarnessTestReport {
                        build_hash: report.build_hash.clone(),
                        passed: u32::try_from(report.passed).unwrap_or(u32::MAX),
                        failed: u32::try_from(report.failed).unwrap_or(u32::MAX),
                        tests: report
                            .tests
                            .iter()
                            .map(|t| imperium_protocol::methods::HarnessTestResult {
                                name: t.name.clone(),
                                outcome: t.outcome.name().to_owned(),
                                kind: t.kind.clone(),
                                message: t.message.clone(),
                            })
                            .collect(),
                    });
                }
                Err(error) => result.tests_error = Some(error),
            }
        }
        result
    }

    fn harnesses_check_only(&self, spec: &str) -> HarnessesCheckResult {
        match crate::harnesses::select(
            spec,
            &self.harness_profiles(),
            &self.settings().harness.settings,
            self.paths.config_dir(),
        ) {
            Ok(Choice::Native { profile, .. }) => HarnessesCheckResult {
                ok: true,
                harness: Some(HarnessInfo {
                    profile,
                    ..HarnessInfo::native()
                }),
                has_turn: true,
                ..HarnessesCheckResult::default()
            },
            Ok(Choice::Ratio(selection)) => HarnessesCheckResult {
                ok: true,
                has_turn: selection.resolved.program.turn_entry().is_some(),
                effects: selection.resolved.program.effects.iter().cloned().collect(),
                harness: Some(info(&selection)),
                notices: selection.notices.clone(),
                diagnostics: None,
                tests: None,
                tests_error: None,
            },
            Err(error) => HarnessesCheckResult {
                ok: false,
                diagnostics: Some(error),
                ..HarnessesCheckResult::default()
            },
        }
    }

    /// `harnesses.source`.
    ///
    /// # Errors
    ///
    /// What [`crate::harnesses::source`] refuses.
    pub(crate) fn harnesses_source(&self, spec: &str) -> Result<HarnessesSourceResult, String> {
        let (resolved, files) = crate::harnesses::source(spec, self.paths.config_dir())?;
        let program = &resolved.program;
        Ok(HarnessesSourceResult {
            harness: HarnessInfo {
                name: program.name.clone(),
                version: program.version.clone(),
                hash: Some(program.hash.clone()),
                closure_hash: Some(program.closure_hash.clone()),
                source: Some(resolved.source.clone()),
                profile: None,
            },
            files: files
                .into_iter()
                .map(|f| HarnessSourceFile {
                    path: f.path,
                    text: f.text,
                })
                .collect(),
        })
    }

    /// `--print-prompt --harness`: the harness's entry applied to the engine's assembled
    /// prompt `template`. No model is called.
    ///
    /// # Errors
    ///
    /// `ratio.enabled` off, or a selection that does not resolve to a package.
    pub(crate) fn harness_preview(
        &self,
        spec: &str,
        template: &str,
    ) -> Result<(String, HarnessPromptPreview), String> {
        let settings = self.settings();
        let selection = match self.select_harness(spec, &settings)? {
            Choice::Ratio(selection) => selection,
            Choice::Native { .. } => {
                return Err(format!(
                    "{spec} runs the native loop: print it without --harness"
                ));
            }
        };
        // The profile's body is already in `template`: the preview's session composed it the
        // way a harness session does (`context.system_default`), so the bytes match.
        let program: &Program = &selection.resolved.program;
        let (kind, text, system) = match program.main_system() {
            Some(MainSystemText::Append(text)) => (
                "append",
                Some(text.clone()),
                imperium_api::framing::ratio::join_sections(&[template, &text]),
            ),
            Some(MainSystemText::Replace(text)) => {
                // Only `std` and `user` packages may replace the engine's prompt (D9).
                let may_replace = matches!(
                    selection.resolved.source.as_str(),
                    "std" | "user" | "user (shipped)"
                );
                if may_replace {
                    ("replace", Some(text.clone()), text)
                } else {
                    (
                        "append",
                        Some(text.clone()),
                        imperium_api::framing::ratio::join_sections(&[template, &text]),
                    )
                }
            }
            None => ("none", None, template.to_owned()),
        };
        Ok((
            system,
            HarnessPromptPreview {
                harness: info(&selection),
                main_system: kind.to_owned(),
                main_system_text: text,
                prompts: program.prompts.clone(),
                constants: program
                    .constants
                    .iter()
                    .map(|(name, text)| HarnessConstant {
                        name: name.clone(),
                        text: text.clone(),
                    })
                    .collect(),
            },
        ))
    }
}

#[cfg(test)]
mod mode_tests {
    use super::*;
    use imperium_protocol::methods::SessionMode::{Chat, Code};

    #[test]
    fn the_default_mode_is_chat_in_home_and_code_elsewhere_while_ratio_is_on() {
        let on = true;
        assert_eq!(DaemonState::default_mode(Some("home"), on), Chat);
        assert_eq!(DaemonState::default_mode(Some("proj"), on), Code);
        assert_eq!(DaemonState::default_mode(None, on), Chat);
        let off = false;
        assert_eq!(DaemonState::default_mode(Some("proj"), off), Chat);
        assert_eq!(DaemonState::default_mode(Some("home"), off), Chat);
    }
}
