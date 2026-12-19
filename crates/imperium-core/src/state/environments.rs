use super::*;

impl DaemonState {
    /// Records an agent's changed profile with the sessions it binds, so a session of an agent
    /// deleted later is not looser than the agent was.
    pub(crate) fn agent_permissions_changed(
        &self,
        agent_id: &str,
        permissions: &imperium_protocol::agents::AgentPermissions,
    ) {
        let bound: Vec<String> = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, placement)| placement.agent_id.as_deref() == Some(agent_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in bound {
            self.update_meta(&id, |meta| {
                meta.insert(
                    "agent_permissions".into(),
                    serde_json::to_value(permissions).unwrap_or_default(),
                );
            });
        }
    }

    pub fn project_agents(&self) -> &ProjectAgents {
        &self.project_agents
    }

    /// Whether a session of the user's own (not background, not a persistent agent) in the
    /// environment has a turn running, waits on the user, or had activity within `idle`.
    pub(crate) fn environment_user_active(&self, environment_id: &str, idle: Duration) -> bool {
        for session in self.sessions() {
            let placement = self
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(session.id())
                .cloned()
                .unwrap_or_default();
            if placement.environment_id.as_deref() != Some(environment_id) {
                continue;
            }
            // Talking to one of the environment's persistent agents is being active in it.
            if placement.persistent {
                let talked = self
                    .project_agents
                    .environment_agents()
                    .into_iter()
                    .find(|(_, _, session_id)| session_id == session.id())
                    .is_some_and(|(_, agent_id, _)| {
                        self.initiative.chatted_within(&agent_id, idle_ms(idle))
                    });
                if talked {
                    return true;
                }
                continue;
            }
            if session.is_background() {
                continue;
            }
            if matches!(
                session.status().0,
                SessionStatus::Working | SessionStatus::NeedsAttention
            ) {
                return true;
            }
            let recent = self
                .session_activity_ms(session.id())
                .is_some_and(|at| imperium_api::time::unix_ms().saturating_sub(at) < idle_ms(idle));
            if recent {
                return true;
            }
        }
        false
    }

    /// Whether a session that is not archived or deleted is in environment `environment_id`: a
    /// running one, or one saved on disk that was not resumed (it still resumes when used).
    /// [`Liveness::Unknown`] when a record (or the folder of records) could not be read: it is
    /// not known to be free, so it is kept, and looked at again later.
    fn environment_liveness(&self, environment_id: &str) -> Liveness {
        let running = self.sessions().into_iter().any(|session| {
            self.placement(session.id()).environment_id.as_deref() == Some(environment_id)
        });
        if running {
            return Liveness::Live;
        }
        let Ok(entries) = std::fs::read_dir(self.paths.data_dir().join("sessions")) else {
            return Liveness::Unknown;
        };
        let mut liveness = Liveness::Free;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".meta.json"))
            {
                continue;
            }
            // A record that cannot be read or parsed may name this environment: it counts as
            // live, so an environment is never deleted under a session that may exist.
            match std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            {
                None => liveness = Liveness::Unknown,
                Some(meta)
                    if meta["environment_id"].as_str() == Some(environment_id)
                        && meta["archived"] != true =>
                {
                    return Liveness::Live;
                }
                Some(_) => {}
            }
        }
        liveness
    }

    /// Deletes environment `environment_id` when it is temporary and no live session is in it
    /// any more, after its last session was archived or deleted. Only the environment's record
    /// goes: the folders and files it names, any worktree and any scratch folder are kept. True
    /// when it was deleted. The check and the delete run under `temporary_lock`, which a session
    /// started in a temporary environment holds from its environment lookup until it is
    /// registered, so a session cannot start in an environment this deletes.
    ///
    /// When it cannot tell now (a session record it could not read) or the delete fails (on
    /// Windows a scanner holding the environments file makes saving it fail for a moment), the
    /// environment is kept and the sweep runs again a few times shortly after
    /// ([`SWEEP_RETRY_PAUSES`]), each time with the same checks, so a moment's failure does not
    /// leave it behind until the next start.
    pub fn sweep_temporary_environment(&self, environment_id: &str) -> bool {
        match self.sweep_temporary_environment_once(environment_id) {
            Sweep::Deleted => true,
            Sweep::Kept => false,
            Sweep::Retry => {
                self.sweep_temporary_environment_later(environment_id);
                false
            }
        }
    }

    fn sweep_temporary_environment_later(&self, environment_id: &str) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let daemon = self.me.clone();
        let environment_id = environment_id.to_string();
        runtime.spawn(async move {
            for pause in SWEEP_RETRY_PAUSES {
                tokio::time::sleep(pause).await;
                let Some(state) = daemon.upgrade() else {
                    return;
                };
                let id = environment_id.clone();
                // The sweep reads session records and saves the environments file.
                let sweep =
                    tokio::task::spawn_blocking(move || state.sweep_temporary_environment_once(&id))
                        .await;
                if !matches!(sweep, Ok(Sweep::Retry)) {
                    return;
                }
            }
            tracing::warn!(environment = %environment_id, "kept a temporary environment that could not be removed; the next start removes it");
        });
    }

    fn sweep_temporary_environment_once(&self, environment_id: &str) -> Sweep {
        // Most environments are the user's: they are left without taking the lock a session
        // start holds.
        let is_temporary = || {
            self.environments
                .get(environment_id)
                .is_some_and(|env| env.temporary)
        };
        if !is_temporary() {
            return Sweep::Kept;
        }
        let _guard = self
            .temporary_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Again under the lock: it may have been kept, or deleted, since.
        if !is_temporary() {
            return Sweep::Kept;
        }
        match self.environment_liveness(environment_id) {
            Liveness::Live => return Sweep::Kept,
            Liveness::Unknown => return Sweep::Retry,
            Liveness::Free => {}
        }
        match self.environments.delete_temporary(environment_id) {
            Ok(true) => {
                tracing::info!(environment = %environment_id, "removed a temporary environment whose sessions ended");
                self.announce_environments();
                Sweep::Deleted
            }
            Ok(false) => Sweep::Kept,
            Err(error) => {
                tracing::warn!(environment = %environment_id, %error, "could not remove a temporary environment");
                Sweep::Retry
            }
        }
    }

    /// At start: deletes the temporary environments no live session is in, which a daemon that
    /// ended before its sessions did left behind. Returns how many went.
    pub fn sweep_temporary_environments(&self) -> usize {
        self.environments
            .temporary_ids()
            .into_iter()
            .filter(|id| self.sweep_temporary_environment(id))
            .count()
    }

    /// Starts the agents of projects with `agent = true`, and the persistent agents of
    /// environments that have been given any.
    pub fn start_project_agents(self: &Arc<Self>) {
        crate::project_agent::start(self);
        crate::project_agent::start_environment_agents(self);
    }

    /// Starts an environment's persistent agents that are not running and stops the ones that
    /// were deleted.
    pub fn sync_environment_agent(self: &Arc<Self>, environment_id: &str) {
        crate::project_agent::sync_environment_agent(self, environment_id);
    }

    /// Wakes a project's agent with a message; false when the project has no agent.
    pub fn tell_project_agent(&self, project: &Path, text: String) -> bool {
        self.project_agents
            .get(project)
            .is_some_and(|agent| agent.send(text).is_ok())
    }

    /// Wakes the agents of environment `environment_id` with a message: the one persistent agent
    /// `to_agent` names (by name or id, ignoring case), else all of them and the project agent
    /// attached to the environment (`[[projects]]` `environment`). Returns how many got it.
    pub fn tell_environment_agents(
        &self,
        environment_id: &str,
        to_agent: Option<&str>,
        text: &str,
    ) -> usize {
        let Some(env) = self.environments.get(environment_id) else {
            return 0;
        };
        let wanted: Vec<String> = env
            .agents
            .iter()
            .filter(|agent| {
                to_agent.is_none_or(|name| {
                    agent.id == name
                        || agent.name.trim().to_lowercase() == name.trim().to_lowercase()
                })
            })
            .map(|agent| agent.id.clone())
            .collect();
        let mut delivered = 0;
        for (agent_id, session) in self.project_agents.agents_of(environment_id) {
            if wanted.contains(&agent_id) && session.send(text.to_string()).is_ok() {
                delivered += 1;
            }
        }
        if to_agent.is_none()
            && self
                .project_agents
                .get(&crate::project_agent::environment_key(environment_id))
                .is_some_and(|agent| agent.send(text.to_string()).is_ok())
        {
            delivered += 1;
        }
        delivered
    }

    /// What environment `environment_id`'s own configuration files change, for
    /// `environments.config`.
    pub fn environment_config(&self, environment_id: &str) -> EnvironmentConfigResult {
        let folder = self
            .environments
            .get(environment_id)
            .filter(|env| !env.runtime.is_remote())
            .and_then(|env| env.folders.first().cloned());
        let trusted = folder
            .as_deref()
            .is_some_and(|folder| self.settings().mcp.trusts(Path::new(folder)));
        let settings = self.environment_settings(Some(environment_id));
        EnvironmentConfigResult {
            folder,
            files: settings
                .files
                .iter()
                .map(|file| file.display().to_string())
                .collect(),
            trusted,
            applied: settings.applied,
            refused: settings.refused,
        }
    }

    /// The settings a new session in `environment_id` starts with: the user's, narrowed by the
    /// environment's own `.imperium/config.toml` in its first folder, which can only narrow
    /// them ([`EnvironmentConfig`]). Sessions outside an environment, on a remote runtime, or
    /// in an environment without a folder have no such files.
    pub fn environment_settings(&self, environment_id: Option<&str>) -> EnvironmentSettings {
        let base = self.settings();
        let folder = environment_id
            .and_then(|id| self.environments.get(id))
            .filter(|env| !env.runtime.is_remote())
            .and_then(|env| env.folders.first().cloned().map(|folder| (env.id, folder)));
        match folder {
            Some((id, folder)) => EnvironmentConfig::load(Path::new(&folder), &id).apply(&base),
            None => EnvironmentSettings::unchanged((*base).clone()),
        }
    }

    pub fn environments(&self) -> &Environments {
        &self.environments
    }

    /// The environments, with which of them can start sessions on git worktrees.
    pub fn environment_list(&self) -> imperium_protocol::methods::EnvironmentListResult {
        let environments = self.environments.list();
        let git = environments
            .iter()
            .filter(|env| env.runtime == imperium_protocol::methods::EnvironmentRuntime::Local)
            .filter(|env| {
                env.folders
                    .iter()
                    .any(|folder| crate::worktrees::in_repository(Path::new(folder)))
            })
            .map(|env| env.id.clone())
            .collect();
        imperium_protocol::methods::EnvironmentListResult { environments, git }
    }

    /// Applies environment `id`'s saved rules to its running sessions (its grants apply to
    /// sessions started from now on) and tells every client.
    pub fn environment_permissions_changed(&self, id: &str) {
        if let Some(env) = self.environments.get(id) {
            self.permissions.set_environment(id, &env.permissions.rules);
        }
        self.announce_environments();
    }

    /// Refuses file-tool writes into the plugin folders every known environment's merged settings
    /// list (a trusted project's `.imperium/config.toml` can add folders, which skip the load-time
    /// gate). Run when the daemon starts, whenever the environments change and whenever the
    /// settings are replaced, so a folder is
    /// guarded before any session in it loads; a session's own load adds its folders too.
    pub(crate) fn guard_environment_plugin_folders(&self) {
        for env in self.environments.list() {
            let merged = self.environment_settings(Some(&env.id));
            for dir in &merged.settings.extensions.plugin_dirs {
                imperium_policy::permissions::protect_dir(dir);
                imperium_policy::permissions::refuse_writes_under(dir);
            }
        }
    }

    /// Tells every client the summaries of environment `id`'s running sessions again
    /// (`session.updated`), after its own permissions changed: whether a session reaches
    /// further than a plain one (`SessionSummary.reaches_further`) follows them, and a client
    /// picks the connection for a turn by it.
    pub fn announce_environment_sessions(&self, id: &str) {
        for session in self.sessions() {
            if self.placement(session.id()).environment_id.as_deref() == Some(id) {
                self.announce(
                    imperium_protocol::methods::SESSION_UPDATED,
                    self.summary(&session),
                );
            }
        }
    }

    /// Tells every client the environments changed.
    pub fn announce_environments(&self) {
        self.guard_environment_plugin_folders();
        self.announce(
            imperium_protocol::methods::ENVIRONMENTS_CHANGED,
            self.environment_list(),
        );
    }
}

/// The pauses before each further try of a temporary environment's sweep that could not decide
/// or failed: about three seconds in all.
const SWEEP_RETRY_PAUSES: [Duration; 5] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
    Duration::from_millis(1600),
];

/// Whether a live session is in an environment, as far as the daemon can tell.
enum Liveness {
    Free,
    Live,
    /// A session record could not be read: it may be live.
    Unknown,
}

/// What one sweep of a temporary environment did.
enum Sweep {
    Deleted,
    Kept,
    /// Kept for now: undecided, or the delete failed. Worth another try.
    Retry,
}
