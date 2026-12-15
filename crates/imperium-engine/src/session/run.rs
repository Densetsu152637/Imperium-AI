//! The session's loop: its commands, the turns they start, and the bridged tool calls.

use super::*;

/// What a session's task starts with besides its configuration.
pub(super) struct Started {
    pub(super) bridge: Arc<BridgeResults>,
    pub(super) emitter: Arc<Emitter>,
    pub(super) inboxes: Arc<Inboxes>,
    pub(super) agents: Arc<AgentStore>,
    pub(super) slot: SharedSlot,
    pub(super) effort: SessionEffort,
    pub(super) replay: Option<Arc<dyn crate::SubagentReplay>>,
    pub(super) root_agent: Option<imperium_extensions::AgentDef>,
    pub(super) tool_edits: imperium_protocol::methods::ToolEdits,
    pub(super) tool_watch: Option<Arc<dyn crate::ToolWatch>>,
    pub(super) ratio_harness: Option<Arc<crate::ratio::Harness>>,
    pub(super) escalation: Option<crate::escalation::EscalationConfig>,
    pub(super) subagent_harnesses: Option<Arc<dyn crate::ratio::SubagentHarnesses>>,
    pub(super) script: Option<Arc<dyn imperium_script::ScriptRunner>>,
    #[cfg(feature = "testing")]
    pub(super) read_gate: Option<Arc<dyn crate::ReadGate>>,
}

/// The root agent's task: one turn at a time, in message order, while
/// permission answers are routed to whichever agent asked.
pub(super) async fn run(
    config: SessionConfig,
    mut commands: mpsc::UnboundedReceiver<Command>,
    started: Started,
    model: Arc<Mutex<Option<String>>>,
) {
    let Started {
        bridge,
        emitter,
        inboxes,
        agents,
        slot,
        effort,
        replay,
        root_agent,
        tool_edits,
        tool_watch,
        ratio_harness,
        escalation,
        subagent_harnesses,
        script,
        #[cfg(feature = "testing")]
        read_gate,
    } = started;
    let checkpoints = config.checkpoints.clone();
    for message in config.notices {
        emitter.emit(ROOT_AGENT, SessionEvent::Notice { message });
    }
    // Providers start before the first turn (MCP servers connect); messages sent meanwhile
    // wait in the command queue.
    for provider in &config.tools {
        for message in provider.start().await {
            emitter.emit(ROOT_AGENT, SessionEvent::Notice { message });
        }
    }
    // Plugins start on first use, except eager ones and those a resumed session had activated.
    let (loaded_skills, activated) = replay_extensions(&emitter.history.lock());
    for message in config.extensions.plugins.start(&activated).await {
        emitter.emit(ROOT_AGENT, SessionEvent::Notice { message });
    }
    // The folder the session made at its start, when large results are saved in it.
    let spill_dir = (config.harness.result_spill && config.workspace.runtime().is_none())
        .then(|| crate::spill::results_dir(&config.journal_path))
        .filter(|dir| !crate::spill::is_link(dir) && dir.is_dir());
    let shared = Arc::new(Shared {
        session_id: config.id.clone(),
        controls: Arc::clone(&emitter.controls),
        emitter,
        broker: PermissionBroker::default(),
        runtime: Arc::new(crate::runtime::ModelRuntime::new(
            config.clients,
            reqwest::Client::new(),
            config.local.clone(),
        )),
        workspace: config.workspace,
        spill_dir,
        scopes_dir: crate::scope_store::scopes_dir(&config.journal_path),
        catalog: config.catalog,
        routing: config.routing,
        local: config.local,
        root_model: Mutex::new(config.model.clone()),
        max_steps: config.max_steps,
        loop_guard: config.loop_guard,
        auto_compact_at: config.auto_compact_at,
        harness: config.harness,
        attachments: config.attachments,
        auto_permissions: config.auto_permissions,
        auto_guard: Mutex::default(),
        user_requests: Mutex::default(),
        descriptions: Mutex::new(std::collections::HashMap::new()),
        labels: Mutex::default(),
        attended: config.attended,
        // A pre-approved `run_command` is honoured through `pre_approved` (never for a floored
        // call); it is not a session allowance, which covers one exact command line only.
        allowed_tools: Mutex::new(
            config
                .pre_approved
                .iter()
                .filter(|tool| tool.as_str() != imperium_policy::permissions::COMMAND_TOOL)
                .cloned()
                .collect(),
        ),
        ignored_command_allowance: AtomicBool::new(false),
        pre_approved: config.pre_approved.into_iter().collect(),
        tools: config.tools,
        extensions: config.extensions,
        loaded_skills: Mutex::new(loaded_skills),
        skill_limits: Default::default(),
        memory: config.memory,
        lesson_proposals: Default::default(),
        context: config.context,
        enforce: config.enforce,
        launcher: config.launcher,
        budget_gate: config.budget_gate,
        budget_ask: tokio::sync::Mutex::new(()),
        instructions: config.instructions,
        personality: config.personality,
        background: config.background,
        tokens: TokenCounter::default(),
        artefacts: Artefacts::default(),
        questions: QuestionBroker::default(),
        chunk_gate: Arc::new(Semaphore::new(MAX_PARALLEL_CHUNKS)),
        chunk_agents: AtomicUsize::new(0),
        snapshot_ready: tokio::sync::watch::channel(true).0,
        checkpoints: checkpoints.clone(),
        activity: crate::turn_changes::TurnActivity::default(),
        effort,
        knowledge: crate::knowledge::Knowledge::new(config.knowledge),
        replay,
        ratio_harness: Mutex::new(ratio_harness),
        escalation: crate::escalation::Escalation::new(escalation),
        subagent_harnesses,
        subagent_ratio: Mutex::new(HashMap::new()),
        ratio_cancels: Mutex::new(HashMap::new()),
        script,
        #[cfg(feature = "testing")]
        read_gate,
        tool_edits: (tool_watch.is_some()
            || tool_edits != imperium_protocol::methods::ToolEdits::default())
        .then(|| crate::tool_edits::ToolEditing::new(tool_edits, tool_watch)),
        inboxes,
        // Task ids continue after those of earlier runs, whose state is kept.
        next_task: AtomicU32::new(agents.last_task_number()),
        agents,
    });
    let _ = slot.0.set(Arc::clone(&shared));
    shared
        .hook(
            HookEvent::SessionStart,
            None,
            json!({"session_id": config.id, "project_dir": shared.workspace.root_display(), "harness": harness_name(&shared)}),
        )
        .await;
    let mut root = match config.model {
        Some(first) => Agent::new(
            ROOT_AGENT.into(),
            Arc::clone(&shared),
            first,
            true,
            "root".into(),
        ),
        None => match wait_for_model(&shared, &mut commands, &model, &bridge).await {
            Some(root) => root,
            None => return session_ended(&shared, &config.id, "closed"),
        },
    };
    if let Some(def) = &root_agent {
        let (named, notes) = root.into_named_root(def);
        root = named;
        for message in notes {
            shared
                .emitter
                .emit(ROOT_AGENT, SessionEvent::Notice { message });
        }
    }
    let messages_path = crate::journal::messages_path(&config.journal_path);
    if config.resume {
        if let Some(messages) = std::fs::read_to_string(&messages_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
        {
            root.restore(messages);
        }
        shared
            .emitter
            .with_history(|history| root.rebuild_loaded(history, root.messages()));
        shared
            .emitter
            .with_history(|history| root.restore_labels(history));
        // A switch the restart came between and no turn followed is fitted by the next turn.
        if shared.emitter.switched_since_last_turn() {
            root.mark_unfitted();
        }
        // A turn the restart cut off never finished; say so, so clients stop waiting for it.
        if shared.emitter.turn_was_running() {
            shared.emitter.emit(
                ROOT_AGENT,
                SessionEvent::TurnFailed {
                    message: "the daemon stopped during this turn".into(),
                },
            );
        }
        // Subagents the restart cut off end their task, and can be resumed from where they
        // last saved their conversation.
        let interrupted = shared.agents.running_subagents();
        for id in &interrupted {
            shared.emitter.emit(
                id,
                SessionEvent::TaskFinished {
                    task_id: id.clone(),
                    ok: false,
                    report: "The daemon stopped while this subagent was working. Resume it with \
                             a follow-up to continue from where it was."
                        .into(),
                    usage: Default::default(),
                    cost_usd: None,
                    result: None,
                    at_ms: Some(imperium_api::time::unix_ms()),
                },
            );
        }
        shared.agents.mark_interrupted(&interrupted);
    }
    let queue = shared.inboxes.open(ROOT_AGENT);
    let auto_compact = config.auto_compact;
    let mut stop = shared.controls.stop_signal();
    loop {
        // Messages that waited for the last turn run first, in order; while the user has the
        // session stopped they keep waiting, and new ones join them.
        let stopped = *stop.borrow_and_update();
        let next = if stopped { None } else { queue.pop() };
        let (message_id, text, attachments, user_typed) = match next {
            Some(message) => (
                message.id,
                message.text,
                message.attachments,
                message.user_typed,
            ),
            None => match tokio::select! {
                // Stopped or resumed while waiting here: look again, so a message that arrives
                // after a stop waits for the resume instead of starting a turn.
                _ = stop.changed() => continue,
                command = commands.recv() => command,
            } {
                // `stopped` was read before the wait: a stop that came in during it (and
                // raced this message in the select) counts too.
                Some(Command::Message(message)) if stopped || *stop.borrow() => {
                    shared.inboxes.queue_for_root(message);
                    continue;
                }
                Some(Command::Message(message)) => (
                    message.id,
                    message.text,
                    message.attachments,
                    message.user_typed,
                ),
                // Subagents still running after their parent's turn may be waiting for this.
                Some(Command::Respond {
                    request_id,
                    decision,
                }) => {
                    respond(&shared, request_id, decision);
                    continue;
                }
                // Between turns: the switch applies from the next one, which loads the model
                // and fits the conversation to it; nothing is loaded now.
                Some(Command::SetHarness { harness, reply }) => {
                    *lock(&shared.ratio_harness) = harness;
                    let _ = reply.send(Ok(()));
                    continue;
                }
                Some(Command::SetModel {
                    model: target,
                    reply,
                }) => {
                    let fit = root.select_model(*target);
                    *lock(&model) = Some(root.model().spec.clone());
                    *lock(&shared.root_model) = Some(root.model().clone());
                    let _ = reply.send(Ok(fit));
                    continue;
                }
                Some(Command::Compact { reply }) => {
                    // Commands that arrive meanwhile are answered (a switch is refused as
                    // busy); Stop ends a summary that never comes.
                    let mut compacting_open = true;
                    let Ok(result) = busy_wait(
                        root.compact_now(),
                        &shared,
                        &bridge,
                        &mut commands,
                        &mut compacting_open,
                    )
                    .await
                    else {
                        return session_ended(&shared, &config.id, "stopped");
                    };
                    if result.is_ok() {
                        save_messages(
                            &shared,
                            &config.journal_path,
                            &messages_path,
                            root.messages(),
                            true,
                        );
                    }
                    let _ = reply.send(result);
                    continue;
                }
                Some(Command::Answer {
                    request_id,
                    answers,
                }) => {
                    shared.questions.resolve(request_id, answers);
                    continue;
                }
                // A tool call from the MCP bridge: it runs here, between turns.
                Some(Command::RunTool(run)) => {
                    if !run_bridged_calls(&mut root, &shared, &bridge, &mut commands, run).await {
                        return session_ended(&shared, &config.id, "closed");
                    }
                    continue;
                }
                None => return session_ended(&shared, &config.id, "closed"),
            },
        };
        // From here until the message's turn ends (or is given up on), the message it answers can
        // be told: a message taken off the queue is never out of sight.
        shared.controls.set_turn_message(Some(message_id));
        // Until the turn itself runs, the session is just as busy: whatever the steps before it
        // await (hooks, loading the model, compacting for it) must not leave commands unanswered.
        let mut handles_open = true;
        let Ok(prepared) = busy_wait(
            shared.prepare_prompt(text, user_typed),
            &shared,
            &bridge,
            &mut commands,
            &mut handles_open,
        )
        .await
        else {
            return session_ended(&shared, &config.id, "stopped");
        };
        let Some(text) = prepared else {
            shared.controls.set_turn_message(None);
            continue;
        };
        // A task's rejections are counted within one root turn (escalation).
        shared.escalation.begin_turn();
        shared.observe_in(
            &shared.workspace,
            HookEvent::TurnStart,
            None,
            json!({"session_id": config.id, "prompt": text, "harness": harness_name(&shared)}),
        );
        if root.fit_pending() {
            // The first turn on a model switched to: measure the conversation with it (loading
            // a local model) and compact it if it does not fit, before the message is added.
            let Ok(settled) = busy_wait(
                root.settle_model(),
                &shared,
                &bridge,
                &mut commands,
                &mut handles_open,
            )
            .await
            else {
                return session_ended(&shared, &config.id, "stopped");
            };
            match settled {
                Ok(Some(fit)) if fit.compaction.is_some() => {
                    save_messages(
                        &shared,
                        &config.journal_path,
                        &messages_path,
                        root.messages(),
                        true,
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    let spec = root.model().spec.clone();
                    shared
                        .emitter
                        .emit(ROOT_AGENT, SessionEvent::TurnStarted { text, attachments });
                    shared.emitter.emit(
                        ROOT_AGENT,
                        SessionEvent::TurnFailed {
                            message: format!(
                                "{spec} could not take this message: {error}. Send it again, \
                                 or pick another model."
                            ),
                        },
                    );
                    shared.controls.set_turn_message(None);
                    continue;
                }
            }
        } else if auto_compact {
            // Over the budget, older turns are summarised before the new message is added.
            let Ok(fitted) = busy_wait(
                root.fit_current(),
                &shared,
                &bridge,
                &mut commands,
                &mut handles_open,
            )
            .await
            else {
                return session_ended(&shared, &config.id, "stopped");
            };
            match fitted {
                Ok(fit) if fit.compaction.is_some() => {
                    save_messages(
                        &shared,
                        &config.journal_path,
                        &messages_path,
                        root.messages(),
                        true,
                    );
                }
                Ok(_) => {}
                Err(error) => shared.emitter.emit(
                    ROOT_AGENT,
                    SessionEvent::Notice {
                        message: format!("The conversation could not be compacted: {error}"),
                    },
                ),
            }
        }
        shared.activity.reset();
        let snapshot = checkpoints
            .clone()
            .map(|checkpoints| shared.snapshot_in_background(checkpoints, text.clone()));
        let recalled = shared.recall(&text);
        {
            let turn = root.run_turn_with(text, attachments, recalled);
            tokio::pin!(turn);
            loop {
                tokio::select! {
                    _ = &mut turn => break,
                    command = commands.recv(), if handles_open => {
                        if serve_busy(command, &shared, &bridge, &mut handles_open) {
                            return session_ended(&shared, &config.id, "stopped");
                        }
                    }
                }
            }
        }
        shared.controls.set_turn_message(None);
        save_messages(
            &shared,
            &config.journal_path,
            &messages_path,
            root.messages(),
            false,
        );
        if let Some(checkpoints) = checkpoints.clone() {
            // What the turn changed is found against the files as they were: after they are
            // recorded, even for a turn that ended before the checkpoint was done.
            if let Some(snapshot) = snapshot {
                let _ = snapshot.await;
            }
            let _ = tokio::task::spawn_blocking(move || checkpoints.after_turn()).await;
        }
        shared.observe_in(
            &shared.workspace,
            HookEvent::TurnEnd,
            None,
            json!({"session_id": config.id, "harness": harness_name(&shared)}),
        );
        if !handles_open {
            return session_ended(&shared, &config.id, "closed");
        }
    }
}

/// Passes the user's answer to a permission request on. An answer to a request that was taken
/// back (a program waited too long for it) is ignored, and a notice says so: the call was
/// already denied.
pub(super) fn respond(shared: &Shared, request_id: u64, decision: PermissionDecision) {
    if shared.broker.resolve(request_id, decision) == Resolved::Late {
        shared.emitter.emit(
            ROOT_AGENT,
            SessionEvent::Notice {
                message: format!(
                    "Permission request {request_id} was answered after it was withdrawn; the \
                     answer was ignored and the call stays denied."
                ),
            },
        );
    }
}

/// Answers one command that arrives while the session is busy (before a turn or during one).
/// Returns whether the session must end (every handle is gone and it is stopped).
pub(super) fn serve_busy(
    command: Option<Command>,
    shared: &Shared,
    bridge: &BridgeResults,
    handles_open: &mut bool,
) -> bool {
    match command {
        Some(Command::Respond {
            request_id,
            decision,
        }) => respond(shared, request_id, decision),
        Some(Command::Answer {
            request_id,
            answers,
        }) => shared.questions.resolve(request_id, answers),
        // Busy: the message waits, or (steering) joins the turn at its next safe point.
        Some(Command::Message(message)) => shared.inboxes.queue_for_root(message),
        // Never while busy: the conversation is in use. Answered at once, so a picker never
        // waits on a turn (or the model call before it) that is stuck.
        Some(Command::SetModel { reply, .. } | Command::Compact { reply }) => {
            let _ = reply.send(Err(SwitchError::Busy));
        }
        Some(Command::SetHarness { reply, .. }) => {
            let _ = reply.send(Err(SwitchError::Busy));
        }
        Some(Command::RunTool(run)) => bridge.finish(
            &run.id,
            false,
            "error: the session is running a turn; call the tool again when it ends".into(),
        ),
        // Every handle is gone and the session is stopped: its agents would wait forever, so
        // the turn is dropped (a restart reports it as cut off).
        None if shared.controls.is_stopped() => return true,
        // Every handle is gone: nobody can answer, so deny what is pending.
        None => {
            *handles_open = false;
            shared.broker.deny_all();
            shared.questions.close();
        }
    }
    false
}

/// Runs `work` while answering the session's commands as [`serve_busy`] does. `Err` when the
/// session must end.
pub(super) async fn busy_wait<T>(
    work: impl std::future::Future<Output = T>,
    shared: &Shared,
    bridge: &BridgeResults,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    handles_open: &mut bool,
) -> Result<T, ()> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            output = &mut work => return Ok(output),
            command = commands.recv(), if *handles_open => {
                if serve_busy(command, shared, bridge, handles_open) {
                    return Err(());
                }
            }
        }
    }
}

/// Runs bridged tool calls one after another, starting with `first`, answering the commands
/// that arrive meanwhile (a permission answer reaches the call that asked). Returns whether a
/// handle to the session is still open.
pub(super) async fn run_bridged_calls(
    root: &mut Agent,
    shared: &Arc<Shared>,
    bridge: &BridgeResults,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    first: BridgedRun,
) -> bool {
    let mut waiting = std::collections::VecDeque::from([first]);
    let mut open = true;
    let mut stop = shared.controls.stop_signal();
    while let Some(run) = waiting.pop_front() {
        if shared.controls.is_stopped() {
            bridge.finish(
                &run.id,
                false,
                "error: the session is stopped; resume it before calling tools".into(),
            );
            continue;
        }
        let (ok, output) = {
            let work = root.run_bridged(&run.id, &run.name, &run.arguments);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    done = &mut work => break done,
                    // The user stopped the session: a call waiting for an answer is refused and
                    // the call ends here.
                    _ = stop.changed() => {
                        if *stop.borrow_and_update() {
                            shared.broker.deny_all();
                            break (
                                false,
                                "error: the session was stopped while this call ran".to_string(),
                            );
                        }
                    }
                    command = commands.recv(), if open => match command {
                        Some(Command::Respond { request_id, decision }) => {
                            respond(shared, request_id, decision);
                        }
                        Some(Command::Answer { request_id, answers }) => {
                            shared.questions.resolve(request_id, answers);
                        }
                        Some(Command::Message(message)) => shared.inboxes.queue_for_root(message),
                        Some(Command::RunTool(next)) => {
                            if waiting.len() < crate::bridge::MAX_PENDING {
                                waiting.push_back(next);
                            } else {
                                bridge.finish(
                                    &next.id,
                                    false,
                                    "error: too many bridged calls are waiting".into(),
                                );
                            }
                        }
                        Some(Command::SetModel { reply, .. } | Command::Compact { reply }) => {
                            let _ = reply.send(Err(SwitchError::Busy));
                        }
                        Some(Command::SetHarness { reply, .. }) => {
                            let _ = reply.send(Err(SwitchError::Busy));
                        }
                        // Every handle is gone: nobody can answer, so deny what is pending.
                        None => {
                            open = false;
                            shared.broker.deny_all();
                            shared.questions.close();
                        }
                    },
                }
            }
        };
        root.end_bridged();
        bridge.finish(&run.id, ok, output);
    }
    open
}

/// What the root agent runs, for hooks' `harness` field: `native` or the pinned package's
/// qualified name.
pub(super) fn harness_name(shared: &Shared) -> String {
    lock(&shared.ratio_harness)
        .as_ref()
        .map_or_else(|| "native".to_owned(), |h| h.program.name.clone())
}

/// Starts the `session.end` hooks as the session's task finishes: `reason` is `closed` (every
/// handle was dropped) or `stopped`. They run detached, so ending never waits for them.
pub(super) fn session_ended(shared: &Shared, session_id: &str, reason: &str) {
    crate::knowledge::session_closed(shared);
    shared.observe_in(
        &shared.workspace,
        HookEvent::SessionEnd,
        None,
        json!({"session_id": session_id, "reason": reason, "harness": harness_name(shared)}),
    );
}

/// The longest observer-only hooks (see [`Shared::observe_in`]) may run in all.
pub(super) const OBSERVER_CAP: std::time::Duration = std::time::Duration::from_secs(5);

/// Holds a session that has no model until one is set: messages wait in the root's queue and
/// the status says a model is needed. Returns the root agent on the model it was given, or
/// `None` when every handle is gone.
pub(super) async fn wait_for_model(
    shared: &Arc<Shared>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    model: &Mutex<Option<String>>,
    bridge: &BridgeResults,
) -> Option<Agent> {
    let needs_model = |needs: bool| {
        if let Some(event) = shared.controls.set_needs_model(needs) {
            shared.emitter.emit_raw(ROOT_AGENT, event);
        }
    };
    // Messages a resumed session queued before the daemon stopped still wait.
    if !shared.inboxes.open(ROOT_AGENT).list().is_empty() {
        needs_model(true);
    }
    loop {
        match commands.recv().await? {
            Command::Message(message) => {
                shared.inboxes.queue_for_root(message);
                needs_model(true);
            }
            Command::Respond {
                request_id,
                decision,
            } => respond(shared, request_id, decision),
            Command::Answer {
                request_id,
                answers,
            } => shared.questions.resolve(request_id, answers),
            Command::SetHarness { harness, reply } => {
                *lock(&shared.ratio_harness) = harness;
                let _ = reply.send(Ok(()));
            }
            Command::SetModel {
                model: target,
                reply,
            } => {
                // Nothing is loaded now: the first turn loads the model and fits the
                // conversation to it.
                let spec = target.spec.clone();
                *lock(&shared.root_model) = Some((*target).clone());
                let mut root = Agent::new(
                    ROOT_AGENT.into(),
                    Arc::clone(shared),
                    *target,
                    true,
                    "root".into(),
                );
                let fit = root.adopt_first_model();
                *lock(model) = Some(spec);
                needs_model(false);
                let _ = reply.send(Ok(fit));
                return Some(root);
            }
            Command::Compact { reply } => {
                let _ = reply.send(Err(SwitchError::NoModel));
            }
            Command::RunTool(run) => bridge.finish(
                &run.id,
                false,
                "error: this session has no model yet, so it cannot run tools".into(),
            ),
        }
    }
}
