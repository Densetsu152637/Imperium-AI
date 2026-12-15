//! The launcher an agent's subagent and session spawns go through.

use imperium_protocol::methods::EnvironmentInfo;

use super::*;

/// Where a launcher's sessions work.
#[derive(Debug)]
pub(super) enum Target {
    /// A project folder (a `[[projects]]` agent).
    Folder(String),
    /// A persistent agent of an environment.
    Environment { environment: String, agent: String },
    /// A project agent attached to an environment (`[[projects]]` `environment`).
    EnvironmentProject(String),
}

/// Starts sessions for one project's (or environment's) agent and reports back to it.
#[derive(Debug)]
pub(super) struct Launcher {
    pub(super) daemon: Weak<DaemonState>,
    pub(super) target: Target,
    pub(super) agent: Arc<AgentSlot>,
    pub(super) active: Arc<AtomicUsize>,
    /// Sessions started today.
    pub(super) today: Mutex<(NaiveDate, u32)>,
    pub(super) max_sessions: usize,
    pub(super) max_per_day: u32,
    /// For an environment agent: the agent whose permission profile the sessions it starts keep.
    pub(super) agent_id: Option<String>,
    /// Hold a session back until the machine is quiet, for at most `max_defer`.
    pub(super) prefer_quiet: bool,
    pub(super) max_defer: Duration,
}

impl Launcher {
    pub(super) fn reserve(&self) -> Result<(), String> {
        if self.active.load(Ordering::SeqCst) >= self.max_sessions {
            return Err(format!(
                "{} sessions are already running (max_sessions); wait for a report",
                self.max_sessions
            ));
        }
        let mut today = self.today.lock().unwrap_or_else(PoisonError::into_inner);
        let date = Local::now().date_naive();
        if today.0 != date {
            *today = (date, 0);
        }
        if today.1 >= self.max_per_day {
            return Err(format!(
                "the daily limit of {} sessions is reached (max_sessions_per_day)",
                self.max_per_day
            ));
        }
        today.1 += 1;
        self.active.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    /// Counts a session restored after a restart as running, whatever the limits: it was
    /// already allowed to start.
    pub(super) fn claim(&self) -> Release {
        self.active.fetch_add(1, Ordering::SeqCst);
        Release {
            active: Arc::clone(&self.active),
            initiative: None,
        }
    }
}

impl SessionLauncher for Launcher {
    fn launch<'a>(&'a self, brief: &'a str, model: Option<&'a str>) -> LaunchFuture<'a> {
        self.start(LaunchRequest {
            brief,
            model,
            reason: None,
            source: None,
        })
    }

    fn launch_request<'a>(&'a self, request: LaunchRequest<'a>) -> LaunchFuture<'a> {
        self.start(request)
    }

    fn restricted(&self, tool: &str) -> Option<String> {
        let Target::Environment { agent, .. } = &self.target else {
            return None;
        };
        let daemon = self.daemon.upgrade()?;
        crate::initiative::review_restriction(&daemon, agent, tool)
    }

    fn model_choice_ignored(&self) -> bool {
        let Target::Environment { agent, .. } = &self.target else {
            return false;
        };
        self.daemon
            .upgrade()
            .is_some_and(|daemon| crate::initiative::initiative_turn(&daemon, agent))
    }

    fn allows_start_in_plan_mode(&self) -> bool {
        let Target::Environment { agent, .. } = &self.target else {
            return false;
        };
        self.daemon.upgrade().is_some_and(|daemon| {
            daemon.initiative().review_mode(agent)
                == Some(imperium_protocol::initiative::Initiative::Act)
        })
    }
}

impl Launcher {
    /// Starts the session. A persistent agent's sessions are tagged with who started them and
    /// why; during an initiative turn (a review, or the follow-up to a session it started on its
    /// own) they must also be allowed by the agent's initiative and its limits.
    pub(super) fn start<'a>(&'a self, request: LaunchRequest<'a>) -> LaunchFuture<'a> {
        Box::pin(async move {
            let daemon = self.daemon.upgrade().ok_or("the daemon is stopping")?;
            let mut start = Start {
                brief: request.brief.to_string(),
                model: request.model,
                ticket: None,
                started_by: None,
                announce: None,
            };
            if let Target::Environment { environment, agent } = &self.target {
                start.for_environment_agent(&daemon, environment, agent, &request)?;
            }
            self.reserve()?;
            let mut release = Release {
                active: Arc::clone(&self.active),
                initiative: None,
            };
            let options = self.session_options(&daemon, start.started_by);
            let created = match &self.target {
                Target::Folder(project) => {
                    daemon.create_session_with(project, start.model, options)
                }
                Target::Environment { environment, .. }
                | Target::EnvironmentProject(environment) => {
                    daemon.create_in_environment(environment, start.model, options)
                }
            };
            let (session, events) = created.map_err(|error| error.to_string())?;
            let id = session.id().to_string();
            release.initiative = start.ticket.map(|ticket| ticket.commit(&id));
            if let Some((env, agent)) = &start.announce {
                crate::initiative::announce_started(
                    &daemon,
                    env,
                    agent,
                    &id,
                    request.reason.unwrap_or_default().trim(),
                );
            }
            dispatch(
                daemon,
                session,
                events,
                start.brief,
                self.prefer_quiet,
                self.max_defer,
                Some(Arc::clone(&self.agent)),
                Some(release),
            );
            Ok(id)
        })
    }

    /// What the session starts with. It is background work: it ranks below the user's
    /// sessions, and runs in the default permission mode (the safety floor applies; nobody is
    /// there to answer more, so what asks goes to the approval queue). An environment's own
    /// file may still make it stricter.
    fn session_options(
        &self,
        daemon: &Arc<DaemonState>,
        started_by: Option<StartedBy>,
    ) -> SessionOptions {
        let environment_id = match &self.target {
            Target::Folder(_) => None,
            Target::Environment { environment, .. } | Target::EnvironmentProject(environment) => {
                Some(environment.as_str())
            }
        };
        SessionOptions {
            background: true,
            permission_mode: Some(match environment_id {
                Some(id) => daemon.unattended_mode(&daemon.environment_settings(Some(id)).settings),
                None => imperium_api::PermissionMode::Default,
            }),
            started_by,
            agent_id: self.agent_id.clone(),
            ..SessionOptions::default()
        }
    }
}

/// What a start works out before the session exists: its brief and model (an initiative turn
/// rewrites both), the initiative ticket it holds, who started it and whom to tell.
struct Start<'a> {
    brief: String,
    model: Option<&'a str>,
    ticket: Option<crate::initiative::Ticket>,
    started_by: Option<StartedBy>,
    announce: Option<(EnvironmentInfo, EnvironmentAgent)>,
}

impl<'a> Start<'a> {
    /// Fills in a persistent agent's start. During an initiative turn the agent's initiative
    /// and limits must allow it, the brief names its source, and the agent does not choose the
    /// model of work it starts on its own.
    fn for_environment_agent(
        &mut self,
        daemon: &Arc<DaemonState>,
        environment: &str,
        agent: &str,
        request: &LaunchRequest<'_>,
    ) -> Result<(), String> {
        let env = daemon
            .environments()
            .get(environment)
            .ok_or("the environment is gone")?;
        let definition = env
            .agents
            .iter()
            .find(|candidate| candidate.id == *agent)
            .cloned()
            .ok_or("the agent is gone")?;
        let initiative = crate::initiative::initiative_turn(daemon, agent);
        let reason = request
            .reason
            .map(str::trim)
            .filter(|reason| !reason.is_empty());
        if initiative {
            self.ticket = Some(crate::initiative::permit_start(
                daemon,
                &env,
                &definition,
                request.reason,
                request.source,
            )?);
            self.brief = crate::initiative::with_source(&self.brief, request.source);
            self.model = None;
        }
        self.started_by = Some(StartedBy {
            environment_id: env.id.clone(),
            environment_name: env.name.clone(),
            agent_id: definition.id.clone(),
            agent_name: definition.name.clone(),
            kind: if initiative { "initiative" } else { "agent" }.into(),
            reason: reason.map_or_else(
                || "started while working for you".to_string(),
                str::to_string,
            ),
            source: request.source.map(str::to_string),
        });
        if initiative {
            self.announce = Some((env, definition));
        }
        Ok(())
    }
}

/// Gives a dispatched session its brief, once the machine is quiet if `prefer_quiet` (for at
/// most `max_defer`), and reports the outcome to the agent, if there is one. The agent is not
/// waiting: the report arrives as a message when the session ends.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch(
    daemon: Arc<DaemonState>,
    session: Arc<Session>,
    events: broadcast::Receiver<AgentEvent>,
    brief: String,
    prefer_quiet: bool,
    max_defer: Duration,
    agent: Option<Arc<AgentSlot>>,
    release: Option<Release>,
) {
    let id = session.id().to_string();
    // The session exists at once, but while the machine is busy it waits to start.
    let view: Arc<dyn LoadView> = daemon.load_view();
    let waiting = prefer_quiet && view.level() != Load::Quiet && !session.run_now().released();
    if waiting {
        session.defer(format!(
            "waiting for a quiet machine (it is {}; starts anyway after {} min)",
            view.level().label(),
            max_defer.as_secs().div_ceil(60)
        ));
        let until =
            unix_ms().saturating_add(u64::try_from(max_defer.as_millis()).unwrap_or(u64::MAX));
        daemon.set_deferred_brief(&id, Some((&brief, until)));
    }
    tokio::spawn(async move {
        if waiting {
            // After `max_defer`, or when a person runs it now, it runs whatever the load, and
            // does not give way again.
            if wait_for_quiet(&*view, session.run_now(), Some(max_defer)).await != Waited::Quiet {
                daemon.release_run_now(&session);
            }
            session.undefer();
        }
        let result = if let Err(stop) = crate::budgets::check(&daemon, &id, false) {
            Err(stop.message)
        } else if session.send(brief).is_ok() {
            daemon.set_deferred_brief(&id, None);
            daemon
                .wait_for_turn(&session, events, SESSION_TIMEOUT)
                .await
        } else {
            Err("the session closed before it started".to_string())
        };
        // A session that was given up on is stopped whatever it is doing (working, waiting on an
        // approval, held), so it does not run on, or wait, unaccounted for.
        if result.is_err() && session.status().0 != SessionStatus::Idle {
            session.stop();
        }
        drop(release);
        let message = match result {
            Ok(report) => format!(
                "Session {id} finished. Its report:

{report}"
            ),
            Err(error) => format!("Session {id} did not finish: {error}"),
        };
        if let Some(slot) = agent
            && let Some(agent) = slot.get()
        {
            // The agent's turn on this report follows the initiative limits when the session
            // was started on its own initiative. The restriction is tied to the report itself:
            // its message id is noted before it is sent, and the turn that answers that id is
            // the restricted one, however long the report waits behind the agent's other work
            // and whatever else is queued before it.
            match &slot.agent_id {
                Some(agent_id) if daemon.initiative().is_initiative_session(&id) => {
                    let message_id = agent.reserve_message_id();
                    daemon.initiative().register_report(agent_id, &message_id);
                    let _ = agent.send_as(message_id, message);
                }
                _ => {
                    let _ = agent.send(message);
                }
            }
        }
    });
}

/// Frees a running-session slot when dropped, however the session ends (and the initiative
/// slot too, for a session started on the agent's own initiative).
pub(super) struct Release {
    pub(super) active: Arc<AtomicUsize>,
    pub(super) initiative: Option<crate::initiative::RunningGuard>,
}

impl Drop for Release {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
    }
}
