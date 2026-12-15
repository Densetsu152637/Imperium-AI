//! The project agent: starting it and answering its permission requests.

use super::*;

pub(super) const INSTRUCTIONS: &str = "You are this project's agent: a long-lived coordinator. You are \
woken by events: schedules firing, sessions you started finishing (their report arrives as a \
message), and messages from the user. For each event decide what to do. Answer or act \
directly only for small things; for real work call start_session with a self-contained brief, \
then end your turn: you use no tokens while sessions run. When a report arrives, check it and \
decide whether anything follows. Keep a short backlog in environment memory (memory_remember, scope environment) so you can \
resume after a restart. Start only the sessions that are needed.";

/// Starts an agent for every `[[projects]]` entry with `agent = true`, then sends the briefs that
/// were waiting before a restart.
pub(crate) fn start(daemon: &Arc<DaemonState>) {
    let mut launchers = HashMap::new();
    for project in daemon.settings().projects.clone() {
        if !project.agent {
            continue;
        }
        let (key, folder_key, started) = match &project.environment {
            Some(environment) => match daemon.environments().find(environment) {
                Ok(env) => (
                    environment_key(&env.id),
                    // Briefs that waited across a restart name the session's folder.
                    env.folders
                        .first()
                        .map(|folder| canonical(Path::new(folder))),
                    start_one(daemon, &project, Some(env.id.as_str())),
                ),
                Err(error) => {
                    tracing::warn!(environment = %environment, %error, "project agent did not start");
                    continue;
                }
            },
            None => (
                canonical(&project.path),
                None,
                start_one(daemon, &project, None),
            ),
        };
        match started {
            Ok(launcher) => {
                if let Some(folder) = folder_key {
                    launchers
                        .entry(folder)
                        .or_insert_with(|| Arc::clone(&launcher));
                }
                launchers.insert(key, launcher);
            }
            Err(error) => {
                tracing::warn!(project = %key.display(), %error, "project agent did not start");
            }
        }
    }
    for pending in daemon.take_pending_briefs() {
        let launcher = launchers.get(&canonical(Path::new(&pending.project)));
        if launcher.is_none() {
            tracing::warn!(
                session = %pending.session.id(),
                "the project no longer has an agent; the waiting brief is sent with nobody to report to"
            );
        }
        let wait = Duration::from_millis(pending.until_unix_ms.saturating_sub(unix_ms()));
        dispatch(
            Arc::clone(daemon),
            pending.session,
            pending.events,
            pending.brief,
            launcher
                .map(|launcher| launcher.prefer_quiet)
                .unwrap_or(true),
            wait,
            launcher.map(|launcher| Arc::clone(&launcher.agent)),
            launcher.map(|launcher| launcher.claim()),
        );
    }
}

/// Starts the agent of one `[[projects]]` entry: for its folder, or for the environment
/// (`environment_id`) it is attached to.
pub(super) fn start_one(
    daemon: &Arc<DaemonState>,
    project: &ProjectSettings,
    environment_id: Option<&str>,
) -> Result<Arc<Launcher>, String> {
    let path = match environment_id {
        Some(id) => environment_key(id).display().to_string(),
        None => project.path.display().to_string(),
    };
    let max_defer = match project.max_defer.as_deref().map(parse_duration) {
        Some(Ok(length)) => length,
        Some(Err(error)) => {
            tracing::warn!(project = %path, %error, "max_defer is not a length of time; using 2 h");
            DEFAULT_MAX_DEFER
        }
        None => DEFAULT_MAX_DEFER,
    };
    let launcher = Arc::new(Launcher {
        prefer_quiet: project.prefer_quiet,
        max_defer,
        daemon: Arc::downgrade(daemon),
        target: match environment_id {
            Some(id) => Target::EnvironmentProject(id.to_string()),
            None => Target::Folder(path.clone()),
        },
        agent: Arc::new(AgentSlot::default()),
        active: Arc::new(AtomicUsize::new(0)),
        today: Mutex::new((Local::now().date_naive(), 0)),
        max_sessions: project.max_sessions,
        max_per_day: project.max_sessions_per_day,
        agent_id: None,
    });
    let options = SessionOptions {
        launcher: Some(Arc::clone(&launcher) as Arc<dyn SessionLauncher>),
        instructions: Some(INSTRUCTIONS.into()),
        // Unattended: its approvals go to a queue, so it never starts in the user's
        // `permissions.mode` (plan would stall it, ask would flood the queue); an
        // environment's own file may still make it stricter.
        permission_mode: Some(match environment_id {
            Some(id) => daemon.unattended_mode(&daemon.environment_settings(Some(id)).settings),
            None => imperium_api::PermissionMode::Default,
        }),
        ..SessionOptions::default()
    };
    let model = project.agent_model.as_deref();
    let (session, events) = match environment_id {
        Some(id) => daemon.create_in_environment(id, model, options),
        None => daemon.create_session_with(&path, model, options),
    }
    .map_err(|error| error.to_string())?;
    launcher.agent.set(&session);
    let key = match environment_id {
        Some(id) => environment_key(id),
        None => canonical(&project.path),
    };
    daemon
        .project_agents()
        .lock()
        .insert(key, Arc::clone(&session));
    tokio::spawn(answer_permissions(Arc::downgrade(daemon), session, events));
    tracing::info!(project = %path, "project agent started");
    Ok(launcher)
}

/// The agent's own permission requests go to the approval queue: nobody may be watching.
pub(super) async fn answer_permissions(
    daemon: Weak<DaemonState>,
    session: Arc<Session>,
    mut events: broadcast::Receiver<imperium_protocol::session::AgentEvent>,
) {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if let SessionEvent::PermissionRequested {
            request_id,
            tool,
            summary,
            ..
        } = event.event
        {
            let Some(daemon) = daemon.upgrade() else {
                return;
            };
            daemon.bridge_permission(&session, request_id, &tool, summary);
        } else if let SessionEvent::QuestionsAsked {
            request_id,
            questions,
        } = event.event
        {
            crate::state::answer_with_recommendations(&session, request_id, &questions);
        }
    }
}
