use super::*;

mod report;

impl Agent {
    pub(super) async fn spawn_agent(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            brief: String,
            #[serde(default)]
            tier: Option<String>,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            location: Option<String>,
            #[serde(default)]
            tags: Vec<String>,
            #[serde(default)]
            role: Option<String>,
            #[serde(default)]
            single_call: bool,
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            effort: Option<String>,
            #[serde(default)]
            access: Option<String>,
            #[serde(default)]
            knowledge: Option<String>,
            #[serde(default)]
            agent: Option<String>,
            #[serde(default)]
            deadline_s: Option<u64>,
            #[serde(default)]
            critiques: Option<String>,
            harness: Option<String>,
            #[serde(default)]
            budget: Option<SpawnBudget>,
            #[serde(default)]
            report_schema: Option<serde_json::Value>,
            #[serde(default)]
            repairs: Option<u32>,
        }
        let mut args: Args = parse(arguments)?;
        // The structured report the task must end with, checked before anything starts.
        let report = crate::agents::ReportTask::asked(args.report_schema.take(), args.repairs)?;
        if args.brief.trim().is_empty() {
            return Err("brief must not be empty".into());
        }
        let deadline_s = args
            .deadline_s
            .map(|seconds| {
                u32::try_from(seconds)
                    .ok()
                    .filter(|seconds| (10..=86_400).contains(seconds))
                    .ok_or_else(|| {
                        format!("deadline_s must be between 10 and 86400 seconds, not {seconds}")
                    })
            })
            .transpose()?;
        // The root role is the top-level agent's own: a subagent given it would be served the
        // workflow's instructions for the root agent only. Refused before anything starts.
        let role = match args
            .role
            .as_deref()
            .map(str::trim)
            .filter(|role| !role.is_empty())
        {
            Some(role) if role.eq_ignore_ascii_case(imperium_workflow::ROOT) => {
                return Err(
                    "role \"root\" is the top-level agent's own; give the subagent another role, \
                     such as leaf, or a profile name such as critic"
                        .into(),
                );
            }
            Some(role) => role.to_string(),
            None => "leaf".to_string(),
        };
        // A critic of another task (escalation counts its verdict against that task): the task
        // must exist and the role must be `critic`; refused before anything starts.
        let critiques = match args
            .critiques
            .as_deref()
            .map(str::trim)
            .filter(|target| !target.is_empty())
        {
            None => None,
            Some(target) => {
                if !role.eq_ignore_ascii_case("critic") {
                    return Err(
                        "critiques names the task a critic reviews, so it needs role \"critic\""
                            .into(),
                    );
                }
                if target == ROOT_AGENT || self.shared.agents.summary(target).is_none() {
                    return Err(format!(
                        "critiques names {target:?}, which is not a subagent task of this session"
                    ));
                }
                Some(target.to_string())
            }
        };
        // A named agent (an agent file): found before anything starts, so a wrong name costs
        // nothing. Its file may narrow the tools and pick the model; it never widens either.
        let named_def = match args
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(name) => {
                if args.single_call {
                    return Err(
                        "agent cannot be combined with single_call: a single_call subagent gets \
                         no tools and one reply, so there is nothing for a named agent to narrow"
                            .into(),
                    );
                }
                let extensions = &self.shared.extensions;
                match extensions.agent(name) {
                    Some(def) => Some(def.clone()),
                    None if extensions.agents.is_empty() => {
                        return Err(format!(
                            "there is no named agent {name:?}: no agent files are defined"
                        ));
                    }
                    None => {
                        let known: Vec<&str> = extensions
                            .agents
                            .iter()
                            .map(|agent| agent.name.as_str())
                            .collect();
                        return Err(format!(
                            "there is no named agent {name:?}; the named agents are: {}",
                            known.join(", ")
                        ));
                    }
                }
            }
            None => None,
        };
        let (named, named_notes) = match &named_def {
            Some(def) => {
                // The tools the delegator has now: a file narrows these, so it can never give a
                // subagent one that the delegator lacks.
                // A variant's drops are the root's alone, so they do not narrow what a subagent's
                // file may list.
                let parent: Vec<String> = self
                    .universe_before_edits(!self.reactive())
                    .0
                    .into_iter()
                    .map(|tool| tool.name)
                    .collect();
                let (named, notes) = named_agent(def, &parent);
                (Some(named), notes)
            }
            None => (None, Vec::new()),
        };
        // A subagent kept as knowledge when its first turn succeeds, and routed to Emperor
        // (or `routing.knowledge_model`) by the `knowledge` tag.
        let knowledge = args
            .knowledge
            .as_deref()
            .map(str::trim)
            .filter(|topic| !topic.is_empty());
        if let Some(topic) = knowledge {
            if !self.shared.knowledge.enabled() {
                return Err("knowledge agents are turned off (knowledge.enabled)".into());
            }
            if topic.chars().count() > crate::knowledge::MAX_TOPIC_CHARS {
                return Err(format!(
                    "knowledge must be a topic of at most {} characters",
                    crate::knowledge::MAX_TOPIC_CHARS
                ));
            }
            if args.single_call || args.access.as_deref() == Some("write") {
                return Err(
                    "knowledge needs a read-only subagent with tools: a writer's worktree outlives \
                     a question and a single_call subagent's context is one reply"
                        .into(),
                );
            }
        }
        // The Ratio harness the subagent runs instead of the native loop (RatioHost stage 6),
        // named by the call or by the agent file, resolved before anything starts, with the
        // authority it may never exceed.
        let sub_harness = self.subagent_harness(
            args.harness.as_deref(),
            named_def.as_ref(),
            args.single_call,
            knowledge.is_some(),
            args.budget.as_ref(),
        )?;
        if report.is_some() && (args.single_call || knowledge.is_some() || sub_harness.is_some()) {
            return Err(
                "report_schema needs an ordinary subagent: a single_call one has no tools to \
                 submit a report with, a knowledge agent answers questions, and a harness \
                 subagent's harness decides its report"
                    .into(),
            );
        }
        let mut tags = args.tags.clone();
        if knowledge.is_some() && !tags.iter().any(|tag| tag == "knowledge") {
            tags.push("knowledge".into());
        }
        let writes = match args.access.as_deref() {
            None | Some("read") => false,
            Some("write") => true,
            Some(other) => {
                return Err(format!(
                    "access must be \"read\" or \"write\", not {other:?}"
                ));
            }
        };
        if writes && self.workspace.permissions().mode() == PermissionMode::Plan {
            return Err(
                "the session is in plan mode, which only reads: a writer subagent edits files, \
                 so none was started. Start a read-only subagent, or ask the user to leave plan \
                 mode"
                    .into(),
            );
        }
        if writes && self.workspace.is_read_only() {
            return Err(
                "this session's folders are a read-only mount: a writer subagent edits files, \
                 so none was started. Start a read-only subagent instead"
                    .into(),
            );
        }
        let effort = args
            .effort
            .as_deref()
            .map(str::parse::<Effort>)
            .transpose()
            .map_err(|error| error.to_string())?;
        let tier = match args.tier.as_deref() {
            Some(tier) => tier.parse::<Tier>()?,
            None => Tier::default(),
        };
        let location = args
            .location
            .as_deref()
            .map(str::parse::<Location>)
            .transpose()?;
        // The model the file asks for, unless the call names one: `inherit` is the delegating
        // agent's own; anything else goes through the same routing as `model`.
        let file_model = match (
            &args.model,
            named_def.as_ref().and_then(|def| def.model.as_deref()),
        ) {
            (None, Some(model)) => Some(model),
            _ => None,
        };
        // The file's `tier` (economy, specialist, frontier) wins over its `model`; a call's model
        // overrides both. A tier this build does not know is told, and the model is used.
        let mut file_notes = Vec::new();
        let file_tier = match (
            &args.model,
            named_def.as_ref().and_then(|def| def.tier.as_deref()),
        ) {
            (None, Some(text)) => match parse_file_tier(text) {
                Some(tier) => Some(tier),
                None => {
                    file_notes.push(format!(
                        "the agent {} has the tier {text:?}, which is not economy, specialist or \
                         frontier, so its model (if any) was used",
                        named_def.as_ref().map_or("", |def| def.name.as_str())
                    ));
                    None
                }
            },
            _ => None,
        };
        let file_model = file_model.filter(|_| file_tier.is_none());
        let inherit_model = file_model == Some("inherit");
        let file_model = file_model.filter(|_| !inherit_model);
        // A Claude tier alias (`haiku`, `sonnet`, `opus`, or a `claude-` id of one) in a file with
        // no `tier` names a tier of Imperium's own, not a model, unless the model table has a row
        // of exactly that name.
        let alias_tier = file_tier.or_else(|| {
            file_model
                .filter(|wanted| {
                    !self
                        .shared
                        .catalog
                        .iter()
                        .any(|row| row.id == *wanted || row.model.spec == *wanted)
                })
                .and_then(claude_alias_tier)
        });
        let file_model = file_model.filter(|_| alias_tier.is_none());
        let session_id = self.shared.session_id.clone();
        let request_by = |named, deadline_s| {
            task_request(
                named,
                tier,
                location,
                &tags,
                &session_id,
                args.single_call,
                deadline_s,
            )
        };
        let request = |named| request_by(named, deadline_s);
        // A model somebody named (the call, else the agent file) is used as named or refused.
        // Only the root delegates, so `self.model` is the session's current model.
        let named_rule = crate::model::NamedRule {
            catalog: &self.shared.catalog,
            routing: &self.shared.routing,
            session: &self.model,
            local: self.shared.local.as_deref(),
            users_choice: None,
        };
        let agent_name = named_def.as_ref().map_or("", |def| def.name.as_str());
        let from_file = |why: crate::model::NamedUnavailable| {
            format!("the agent {agent_name} asks for a model in its file: {why}")
        };
        // Only a model named in the call is exempt from the deadline. The agent file's model
        // is routed to without the deadline, then warned about when it would miss it (below).
        let mut routed = match (args.model.as_deref(), file_model) {
            (None, Some(file)) => crate::model::NamedRule {
                users_choice: Some(file),
                ..named_rule
            }
            .route(request_by(Some(file), None))
            .map_err(from_file)?,
            (call, _) => named_rule
                .route(request(call))
                .map_err(|why| why.to_string())?,
        };
        // The file's model never overrides what the call or the user's routing rules require of
        // the model: its tier, its location, and the capabilities the task needs (tools, vision,
        // long context). The location in force is the call's, else a rule's. On a miss a named
        // model is refused; `inherit` routes normally, never from a local model to a hosted one.
        let confined = crate::model::effective_location(
            &self.shared.catalog,
            &self.shared.routing,
            request(None),
        );
        let location_ok = |model: &ResolvedModel| {
            confined.is_none_or(|wanted| crate::model::is_in(&self.shared.catalog, model, wanted))
        };
        // The tier is a floor only when the call (or a rule) sets one: the default is not a
        // requirement the file's model must meet, though rules written for it still match.
        let floor = if args.tier.is_some() {
            tier
        } else {
            Tier::Basic
        };
        // The agent file's model (or the session's, for `inherit`) is kept when it would miss
        // the deadline, since the user chose it; the delegator is told.
        let deadline_note = |spec: &str, agent: &str, notes: &mut Vec<String>| {
            let Some(limit) = deadline_s else { return };
            if !self.shared.catalog.iter().any(|row| row.model.spec == spec) {
                notes.push(format!(
                    "the model of the agent {agent} is not in the model table, so the task's \
                     deadline could not be checked against it"
                ));
                return;
            }
            if let Some(why) = crate::model::deadline_miss(
                &self.shared.catalog,
                &self.shared.routing,
                spec,
                limit,
                Some(&session_id),
                self.shared.local.as_deref(),
            ) {
                notes.push(format!(
                    "the model of the agent {agent} would miss the task's deadline ({why}); it \
                     was kept because the agent file chose it"
                ));
            }
        };
        if let Some(def) = &named_def {
            if inherit_model {
                let fits = location_ok(&self.model)
                    && self
                        .row_fits(&self.model.spec, request_by(None, None), floor)
                        .unwrap_or(true);
                if fits {
                    routed.model = self.model.clone();
                    deadline_note(&routed.model.spec, &def.name, &mut file_notes);
                } else if self.model.local && !routed.model.local {
                    return Err(from_file(named_rule.refusal(
                        &self.model.spec,
                        "it is the session's local model, which the file inherits and which does \
                         not meet what this task requires (its tier, location or capabilities); \
                         a hosted model is not taken in its place unasked"
                            .into(),
                        request(None),
                    )));
                } else {
                    file_notes.push(format!(
                        "the agent {} inherits the session's model, which does not meet what \
                         this task requires (its tier, location or capabilities), so the task \
                         was routed normally",
                        def.name
                    ));
                }
            } else if let Some(alias) = alias_tier {
                // The alias is a preference for a tier: the best model of at least that tier that
                // the task's call and rules allow, else normal routing (already in `routed`).
                let tiered = crate::model::route_noted_floor(
                    &self.shared.catalog,
                    &self.shared.routing,
                    &self.model,
                    request(None),
                    floor.max(alias),
                    self.shared.local.as_deref(),
                );
                if !tiered.fell_back && location_ok(&tiered.model) {
                    routed = tiered;
                } else {
                    file_notes.push(format!(
                        "the agent {} asks for the {} tier, and no model of it is available that meets what \
                         this task requires, so the task was routed normally",
                        def.name,
                        alias.as_str()
                    ));
                }
            } else if let Some(wanted) = file_model {
                if location_ok(&routed.model)
                    && self
                        .row_fits(&routed.model.spec, request_by(None, None), floor)
                        .unwrap_or(true)
                {
                    deadline_note(&routed.model.spec, &def.name, &mut file_notes);
                } else {
                    return Err(from_file(
                        named_rule.refusal(
                            wanted,
                            "it does not meet what this task requires (its tier, location or \
                             capabilities)"
                                .into(),
                            request(None),
                        ),
                    ));
                }
            }
        }
        // A task confined to a location never runs outside it: routing's last resort is the
        // session's model, wherever that is.
        if let Some(why) = named_rule.left_location(&routed, confined, request(None)) {
            return Err(why.to_string());
        }
        // In a local session nothing hosted was open to routing. When the session's own model,
        // its last resort, cannot take the task either, say so instead of running it there.
        if routed.fell_back
            && self.shared.local_session()
            && self.row_fits(&routed.model.spec, request_by(None, None), floor) == Some(false)
        {
            return Err(named_rule
                .refusal(
                    &routed.model.spec,
                    "no local model meets what this task requires (its tier, capabilities or \
                     queue), and this session is local"
                        .into(),
                    request(None),
                )
                .to_string());
        }
        let mut route_notes = routed.notes;
        let model = routed.model;
        route_notes.extend(file_notes);
        route_notes.extend(named_notes);
        self.refuse_hosted_if_labelled(&model)?;
        // A model whose budget is used up and blocks is not started; one that asks is
        // approved at the subagent's first call.
        if let Some(gate) = &self.shared.budget_gate
            && let crate::BudgetVerdict::Blocked(message) = gate.check(&model.spec)
        {
            return Err(message);
        }
        // Kept with the subagent: whether the user chose this model for this task, which is
        // what lets it go on with it after the session turns local.
        let file_choice = file_model.filter(|_| args.model.is_none());
        let chosen = crate::model::chosen_by_user(
            &self.shared.catalog,
            &self.shared.routing,
            &self.model,
            request(None),
            file_choice,
            &model.spec,
        )
        .then(|| model.spec.clone());
        let task_id = self.shared.next_task_id();
        // A writer gets worktrees of its own, so writers running together never edit the same
        // files; a read-only subagent (and a writer outside a repository) shares this agent's
        // folders.
        let mut workspace = self.workspace.clone();
        let mut writer_note = None;
        let mut notice = None;
        if writes && !args.single_call {
            match self.workspace.writer_trees() {
                Some(trees) => {
                    let folders: Vec<PathBuf> = self
                        .workspace
                        .roots()
                        .into_iter()
                        .map(Path::to_path_buf)
                        .collect();
                    // Making the worktrees runs git: off the async threads.
                    let task = task_id.clone();
                    let started = tokio::task::spawn_blocking(move || trees.start(&task, &folders))
                        .await
                        .map_err(|error| {
                            format!("could not make the writer's worktree: {error}")
                        })?;
                    match started {
                        Ok(Some(start)) => {
                            workspace = self
                                .workspace
                                .with_writer_folders(&start)
                                .map_err(|error| format!("the writer's worktree: {error}"))?;
                            writer_note = Some(writer_prompt(&start));
                            if !start.notice.is_empty() {
                                notice = Some(start.notice);
                            }
                        }
                        Ok(None) => {
                            notice = Some(
                                "none of the project's folders can have a worktree (not in a \
                                 repository, or no commit yet), so the writer shares them; \
                                 writers running together can overwrite each other"
                                    .into(),
                            );
                        }
                        Err(error) => {
                            return Err(format!("could not give the writer a worktree: {error}"));
                        }
                    }
                }
                None => {
                    notice = Some(
                        "this session cannot make worktrees, so the writer shares the \
                         project's folders"
                            .into(),
                    );
                }
            }
        }
        let isolated = writer_note.is_some();
        self.emit(SessionEvent::TaskSpawned {
            task_id: task_id.clone(),
            brief: args.brief.clone(),
            model: model.spec.clone(),
            title: crate::title::task_title(args.title.as_deref(), &args.brief),
            at_ms: Some(imperium_api::time::unix_ms()),
        });
        // Why routing chose as it did, or passed models over: shown where the task starts.
        for note in route_notes {
            self.emit(SessionEvent::Notice {
                message: format!("{task_id}: {note}"),
            });
        }
        // A failed task is retried on a stronger route, except a writer: its half-finished
        // edits stay in its worktree, and a second model would start over on top of them.
        // A harness subagent is not either: its harness decides how it retries.
        let retry = (!isolated && !writes && sub_harness.is_none()).then(|| Retry {
            tier,
            // Where the task was confined (the call's location, else a rule's) stays so.
            location,
            tags: tags.clone(),
            role: role.clone(),
            workspace: workspace.clone(),
            effort,
            single_call: args.single_call,
            deadline_s,
            named: named.clone(),
            file_model: file_choice.map(str::to_string),
            labelled: self.labelled,
        });
        let mut agent = Agent::new_in(
            task_id.clone(),
            Arc::clone(&self.shared),
            model,
            false,
            role,
            workspace,
            writer_note.as_deref(),
        )
        .with_effort(effort);
        // A brief written from a labelled conversation is labelled too.
        agent.labelled = self.labelled;
        if let Some(named) = &named {
            // Kept with the subagent's record, so a resumed one is the same agent.
            self.shared.agents.set_named(&task_id, named.clone());
            agent = agent.with_named(named.clone());
        }
        if let Some(spec) = &chosen {
            self.shared.agents.set_chosen(&task_id, spec);
        }
        if let Some(report) = report {
            // Kept with the subagent's record, as its named agent is.
            self.shared.agents.set_report(&task_id, report);
        }
        if isolated {
            agent = agent.writing();
        }
        if writes && !args.single_call {
            agent.kind = AgentKind::Writer;
        }
        if args.single_call {
            agent = agent.single_call();
        }
        // The tools this agent's delegator has looked up count as looked up for it too, where
        // it has them (it only decides what a later compaction lists).
        agent.inherit_loaded(&self.loaded_names());
        if let Some(topic) = knowledge {
            agent.leave_task_scopes();
            self.shared.knowledge.expect(&task_id, topic.to_string());
        }
        let harness_name = sub_harness
            .as_ref()
            .map(|sub| sub.resolved.harness.program.name.clone());
        if let Some(SubHarness {
            resolved,
            parent,
            carve,
            frame,
        }) = sub_harness
        {
            for message in resolved.notices {
                self.emit(SessionEvent::Notice {
                    message: format!("{task_id}: {message}"),
                });
            }
            let sub = super::SubagentRatio {
                harness: Arc::new(resolved.harness),
                parent: Arc::new(parent),
                profile: named.as_ref().map(|named| named.name.clone()),
                title: crate::title::task_title(args.title.as_deref(), &args.brief),
                carve: Arc::new(carve),
            };
            // Kept for its follow-ups, and named in its summary.
            lock(&self.shared.subagent_ratio).insert(task_id.clone(), sub.clone());
            self.shared
                .agents
                .set_harness(&task_id, &sub.harness.program.name);
            agent.ratio = Some(sub);
            agent.run_frame = frame;
        }
        if let Some(target) = &critiques {
            // The engine's own record of which task a critic reviews; its verdict is read from
            // its structured result when it finishes.
            self.shared.escalation.register_critic(&task_id, target);
        }
        self.launch_subagent(agent.pausable(), args.brief, &task_id, retry);
        let mut started = format!("started {task_id}; call await_tasks to collect its report");
        if let Some(named) = &named {
            started.push_str(&format!("; it runs as the agent {}", named.name));
        }
        if let Some(name) = &harness_name {
            started.push_str(&format!("; it runs the Ratio harness {name}"));
        }
        if knowledge.is_some() {
            started.push_str("; it is kept as a knowledge agent when it finishes");
        }
        if let Some(notice) = notice {
            self.emit(SessionEvent::Notice {
                message: format!("{task_id}: {notice}"),
            });
            started.push_str(&format!("\nNote: {notice}."));
        }
        Ok(started)
    }

    /// The Ratio harness a new subagent runs, if any: `called` (the call's `harness`), else the
    /// agent file's `harness`, resolved by the daemon's registry under the rules for whoever
    /// named it, with the authority the subagent may never exceed ([`Self::delegation_scope`])
    /// and, when a harness frame starts it, its budget carved from what that frame has left.
    /// `Ok(None)` for the native loop.
    ///
    /// A run may choose for its subagents (`--subagent-harness`): then the package is its choice,
    /// for every subagent that a harness can run (a single_call or knowledge one keeps the native
    /// loop).
    fn subagent_harness(
        &self,
        called: Option<&str>,
        file: Option<&imperium_extensions::AgentDef>,
        single_call: bool,
        knowledge: bool,
        budget: Option<&SpawnBudget>,
    ) -> Result<Option<SubHarness>, String> {
        let asked = called;
        let called = called
            .map(str::trim)
            .filter(|name| !name.is_empty() && *name != "native");
        let from_file = file.and_then(|def| {
            def.harness
                .as_deref()
                .map(str::trim)
                .filter(|harness| *harness != "native")
                .map(|harness| (def, harness))
        });
        match self.run_choice(asked, file)? {
            crate::ratio::RunChoice::Harness(chosen) if !single_call && !knowledge => {
                let name = chosen.harness.program.name.clone();
                return self.sub_harness(&name, budget, || Ok(*chosen)).map(Some);
            }
            crate::ratio::RunChoice::Native => return no_harness(budget),
            crate::ratio::RunChoice::Harness(_) | crate::ratio::RunChoice::AsNamed => {}
        }
        let (name, by) = match (called, from_file) {
            (None, None) => return no_harness(budget),
            (Some(_), Some((def, _))) => {
                return Err(format!(
                    "harness cannot be given for the agent {}: its file names the harness it runs",
                    def.name
                ));
            }
            (Some(name), None) => (name, crate::ratio::HarnessNamer::Model),
            (None, Some((def, harness))) => (
                harness,
                crate::ratio::HarnessNamer::AgentFile {
                    origin: &def.origin,
                    settings: &def.harness_settings,
                },
            ),
        };
        let name = name.strip_prefix("ratio:").unwrap_or(name);
        if single_call {
            return Err(
                "a harness cannot be combined with single_call: a single_call subagent answers in \
                 one model call, which no harness runs"
                    .into(),
            );
        }
        if knowledge {
            return Err(
                "a harness subagent cannot be kept as a knowledge agent: a knowledge agent's \
                 questions run the native loop"
                    .into(),
            );
        }
        let Some(registry) = &self.shared.subagent_harnesses else {
            return Err(format!(
                "the harness {name} was refused: this session runs no Ratio harness for a subagent"
            ));
        };
        self.sub_harness(name, budget, || registry.resolve(name, by))
            .map(Some)
    }

    /// What the run chose for a new subagent; `asked` and `file` are the call's `harness` and the
    /// subagent's agent file.
    fn run_choice(
        &self,
        asked: Option<&str>,
        file: Option<&imperium_extensions::AgentDef>,
    ) -> Result<crate::ratio::RunChoice, String> {
        let Some(registry) = &self.shared.subagent_harnesses else {
            return Ok(crate::ratio::RunChoice::AsNamed);
        };
        let named = asked.is_some_and(|name| !name.trim().is_empty())
            || file.is_some_and(|def| def.harness.is_some());
        registry
            .of_run(named)
            .map_err(|message| format!("the run's subagent harness was refused: {message}"))
    }

    /// The harness `name`, as `resolve` gives it, as a new subagent's loop: within the authority
    /// of whoever starts it, with its budget carved from what a harness frame has left.
    fn sub_harness(
        &self,
        name: &str,
        budget: Option<&SpawnBudget>,
        resolve: impl FnOnce() -> Result<crate::ratio::SubagentHarness, String>,
    ) -> Result<SubHarness, String> {
        let parent = self.delegation_scope();
        // Refused now, not at its first turn, when it could not open within the parent.
        crate::ratio::subagent_scope(&parent, &::ratio::frame::Scope::session())
            .map_err(|message| format!("the harness {name} was refused: {message}"))?;
        let resolved =
            resolve().map_err(|message| format!("the harness {name} was refused: {message}"))?;
        // Its run is charged to the frame of this call; nothing is held until a turn runs.
        let frame = self
            .dispatch_ledger
            .clone()
            .map(crate::ratio::RunFrame::new);
        let carve =
            crate::ratio::Carve::new(budget.map_or(::ratio::frame::Caps::NONE, SpawnBudget::caps));
        carve
            .check(frame.as_ref())
            .map_err(|message| format!("the harness {name} was refused: {message}"))?;
        Ok(SubHarness {
            resolved,
            parent,
            carve,
            frame,
        })
    }

    /// The authority a subagent this agent starts may not exceed: the scope of the harness
    /// frame whose call is starting it (Imperium's own record of that frame, never what the
    /// program supplied), else this agent's own: its tools, whether anyone
    /// attends, and the caps of the session's harness when this is its root agent.
    fn delegation_scope(&self) -> ::ratio::frame::Scope {
        if let Some(scope) = &self.dispatch_scope {
            return (**scope).clone();
        }
        let caps = (self.id == ROOT_AGENT)
            .then(|| lock(&self.shared.ratio_harness).clone())
            .flatten()
            .map_or((None, None), |harness| {
                (harness.cost_cap, harness.token_cap)
            });
        let tools = self.tool_universe().0;
        crate::ratio::authority(
            Some(tools.iter().map(|tool| tool.name.as_str())),
            true,
            self.shared.attended,
            caps.0,
            caps.1,
        )
    }

    /// Whether routing would take the model-table row `which` (a table id or a spec) for
    /// `request`, as a ranking of that row alone decides: its tier, location and capabilities
    /// (tools, vision, long context) must suit, and its queue must not be backed up. `None` when
    /// no such row exists, so nothing is known about the model.
    fn row_fits(&self, which: &str, request: TaskRequest<'_>, floor: Tier) -> Option<bool> {
        let row = self
            .shared
            .catalog
            .iter()
            .find(|row| row.model.spec == which || row.id == which)?;
        // Asked for by name, so the row's being reached only by a rule or a name does not count
        // against it.
        let mut alone = row.clone();
        alone.named_only = false;
        alone.cpu_lane = false;
        // The rules match at the task's own tier (the default one included), and the row must
        // meet the floor: the call's tier, or the lowest, and a matching rule's.
        // Only whether it fits: who may choose it is judged elsewhere.
        let picked = crate::model::route_fits(
            alone,
            &self.shared.routing,
            &self.model,
            request,
            floor,
            self.shared.local.as_deref(),
        );
        Some(!picked.fell_back && picked.model.spec == row.model.spec)
    }

    /// Starts `agent` on `brief` as its own task. (A plain function, so the async tool functions
    /// that call it do not contain the subagent's own future.)
    pub(super) fn launch_subagent(
        &mut self,
        agent: Agent,
        brief: String,
        task_id: &str,
        retry: Option<Retry>,
    ) {
        let spawned = json!({"task_id": task_id, "brief": brief, "model": agent.model.spec});
        // Each subagent is its own task, so subagents run in parallel across the runtime's threads.
        let end = Abandonment::of(&agent);
        let handle = tokio::spawn(end.or(run_escalating(agent, brief, spawned, retry)));
        self.tasks.insert(task_id.to_string(), handle);
        self.pausable_tasks.insert(task_id.to_string());
    }

    /// Starts a chunk or reduce subagent as its own task. `brief` resolves to the text it
    /// works from (a reduce step waits for its chunk reports first); `shown` is what events and
    /// hooks say instead. With a `gate`, the subagent waits for a permit before it starts.
    pub(super) fn start_task(
        &self,
        brief: impl Future<Output = String> + Send + 'static,
        shown: String,
        model: ResolvedModel,
        gate: Option<Arc<Semaphore>>,
        replay_key: (String, crate::ReplayRole),
    ) -> (String, JoinHandle<TaskReport>) {
        let task_id = self.shared.next_task_id();
        self.emit(SessionEvent::TaskSpawned {
            task_id: task_id.clone(),
            brief: shown.clone(),
            model: model.spec.clone(),
            title: crate::title::task_title(None, &shown),
            at_ms: Some(imperium_api::time::unix_ms()),
        });
        let mut agent = Agent::new(
            task_id.clone(),
            Arc::clone(&self.shared),
            model,
            false,
            "leaf".into(),
        );
        agent.labelled = self.labelled;
        let spawned = json!({"task_id": task_id, "brief": &shown, "model": agent.model.spec});
        agent.shown = Some(shown);
        agent.replay_key = Some(replay_key);
        agent.can_ask = false;
        agent.kind = AgentKind::Chunk;
        let end = Abandonment::of(&agent);
        let handle = tokio::spawn(end.or(async move {
            let _permit = match gate {
                Some(gate) => gate.acquire_owned().await.ok(),
                None => None,
            };
            let brief = brief.await;
            run_subagent(agent, brief, Some(spawned), false).await
        }));
        (task_id, handle)
    }

    /// Refuses a hosted model for a task delegated from a conversation that holds labelled
    /// (secret) data: its brief is written from that conversation.
    fn refuse_hosted_if_labelled(&self, model: &ResolvedModel) -> Result<(), String> {
        if self.labelled != 0 && !model.local {
            return Err(format!(
                "this conversation holds labelled (secret) data, so no task delegated from it \
                 runs on the hosted model {}; route it to a local model",
                model.spec
            ));
        }
        Ok(())
    }

    /// `model`'s context window without loading it: a hosted model's table value; for a local
    /// model the one it is served or planned with, or the table's when that is smaller (a table
    /// value larger than what the server holds would put compaction past the real limit).
    pub(super) fn known_window(&self, model: &ResolvedModel) -> Option<u64> {
        let planned = self.planned_for(model);
        let planned = match (planned, self.learned_for(model)) {
            (Some(planned), Some(learned)) => Some(planned.min(learned)),
            (planned, learned) => learned.or(planned),
        };
        crate::runtime::local_first_window(model.context_window, planned)
    }

    /// The window the local runtime plans `model` with, if it says.
    pub(super) fn planned_for(&self, model: &ResolvedModel) -> Option<u64> {
        self.shared
            .local
            .as_deref()
            .filter(|_| model.local)
            .and_then(|local| local.planned_context(&model.model))
    }

    /// The window a local server's own refusal reported for `model`, if this agent has had one
    /// and the runtime still plans the window it did then (a restart with a new pool starts
    /// afresh).
    pub(super) fn learned_for(&self, model: &ResolvedModel) -> Option<u64> {
        let planned = self.planned_for(model);
        self.learned_window
            .as_ref()
            .filter(|(id, _, then)| model.local && *id == model.model && *then == planned)
            .map(|(_, window, _)| *window)
    }

    /// Tokens of reply a mid-turn compaction leaves free on this agent's model: a local model's
    /// reply reserve (its configurable reply cap), or [`compact::REPLY_HEADROOM_TOKENS`] when the
    /// runtime cannot tell; none for a hosted model, whose window is the provider's to manage
    /// (its trigger stays the configured share).
    pub(super) fn reply_headroom(&self) -> u64 {
        if !self.model.local {
            return 0;
        }
        self.shared
            .local
            .as_deref()
            .and_then(|local| local.reply_reserve(&self.model.model))
            .unwrap_or(compact::REPLY_HEADROOM_TOKENS)
    }

    /// The window of this agent's current model to guard against: the table's for a hosted
    /// model; for a local one the window its launch settings plan (no slot is taken and nothing
    /// is loaded); a hosted model without a table value is asked; else a conservative default.
    pub(super) async fn window(&self) -> u64 {
        let runtime = &self.shared.runtime;
        // A hosted endpoint holds no lease, so asking it takes nothing from a call.
        let hosted = if !self.model.local && self.model.context_window.is_none() {
            match runtime.endpoint_client(&self.model) {
                Ok(client) => self.shared.tokens.server_window(client.as_ref()).await,
                Err(_) => None,
            }
        } else {
            None
        };
        runtime.window(&self.model, hosted)
    }

    /// Keeps an input that would fill the window out of the conversation: past the threshold
    /// the agent gets an artefact handle and an outline instead of the text. Only the root,
    /// which can chunk, is guarded.
    pub(super) fn guard_input(&self, text: String, window: u64) -> String {
        if !self.fills_window(&text, window) {
            return text;
        }
        let id = self.shared.artefacts.store(&text);
        handle_message(&id, &text)
    }

    /// Whether `text` is past the share of the window that makes it an artefact: only the root
    /// can chunk, so only its inputs are.
    fn fills_window(&self, text: &str, window: u64) -> bool {
        self.can_delegate
            && artefacts::estimate_tokens(text)
                > window.saturating_mul(ARTEFACT_THRESHOLD_PERCENT) / 100
    }

    /// A tool's result as the conversation holds it. One that would fill the root's window is
    /// an artefact (`guard_input`, for `delegate_chunks`). Any other past a sixteenth of the
    /// agent's window is saved in the session's results folder, and the conversation keeps its
    /// first and last lines and the path (`harness.result_spill`). Every agent is covered; the
    /// exempt tools and a failed save leave the result as it is.
    pub(super) fn guard_result(&self, call: &ToolCall, output: String, window: u64) -> String {
        if self.fills_window(&output, window) {
            return self.guard_input(output, window);
        }
        let Some(dir) = &self.shared.spill_dir else {
            return output;
        };
        let name = effective_call(call).function.name.clone();
        if !spill::applies_to(&name, self.scopes.enabled()) {
            return output;
        }
        let threshold = spill::threshold_chars(
            self.expected_window(),
            self.shared.harness.result_spill_min_chars as usize,
        );
        if output.len() <= threshold || output.chars().count() <= threshold {
            return output;
        }
        if !spill::worth_saving(dir, &output, threshold) {
            return output;
        }
        match spill::save(dir, &name, &output) {
            Ok(path) => spill::notice(&path, &output, threshold),
            Err(error) => {
                tracing::warn!(%error, tool = %name, "could not save a large tool result");
                output
            }
        }
    }

    /// Splits an artefact and gives each chunk to its own subagent, within the session's limit
    /// on parallel chunk agents. With `reduce`, one more subagent merges their reports and is
    /// the only task the caller collects.
    pub(super) fn delegate_chunks(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            artefact_id: String,
            chunk_tokens: u64,
            brief: String,
            #[serde(default)]
            reduce: Option<String>,
        }
        let args: Args = parse(arguments)?;
        if args.brief.trim().is_empty() {
            return Err("brief must not be empty".into());
        }
        if args.chunk_tokens == 0 {
            return Err("chunk_tokens must be at least 1".into());
        }
        let Some(text) = self.shared.artefacts.get(&args.artefact_id) else {
            return Err(format!(
                "artefact {:?} does not exist (artefacts are lost when the daemon restarts)",
                args.artefact_id
            ));
        };
        let named_rule = crate::model::NamedRule {
            catalog: &self.shared.catalog,
            routing: &self.shared.routing,
            // Only the root delegates, so this is the session's current model.
            session: &self.model,
            local: self.shared.local.as_deref(),
            users_choice: None,
        };
        let request = TaskRequest {
            named: None,
            tier: Tier::default(),
            location: None,
            tags: &[],
            session: Some(&self.shared.session_id),
            needs_tools: false,
            deadline_s: None,
        };
        let routed = named_rule.route(request).map_err(|why| why.to_string())?;
        let confined =
            crate::model::effective_location(&self.shared.catalog, &self.shared.routing, request);
        if let Some(why) = named_rule.left_location(&routed, confined, request) {
            return Err(why.to_string());
        }
        let model = routed.model;
        self.refuse_hosted_if_labelled(&model)?;
        let window = self.known_window(&model);
        // A chunk must leave the chunk agent room for its brief and its answer.
        let chunk_tokens = window.map_or(args.chunk_tokens, |window| {
            args.chunk_tokens
                .min((window * CHUNK_WINDOW_PERCENT / 100).max(1))
        });
        let note = if chunk_tokens < args.chunk_tokens {
            format!(" (chunk_tokens lowered to {chunk_tokens} to fit the chunk model's window)")
        } else {
            String::new()
        };
        let chunks = artefacts::split(&text, chunk_tokens);
        if chunks.len() > MAX_CHUNKS {
            return Err(format!(
                "that would make {} chunks and one call allows {MAX_CHUNKS}; raise chunk_tokens",
                chunks.len()
            ));
        }
        let used = self.shared.chunk_agents.load(Ordering::Relaxed);
        if used + chunks.len() > MAX_CHUNK_AGENTS {
            return Err(format!(
                "this session has started {used} chunk agents and may start {MAX_CHUNK_AGENTS} in \
                 all; this call would add {}",
                chunks.len()
            ));
        }
        self.shared
            .chunk_agents
            .fetch_add(chunks.len(), Ordering::Relaxed);
        let total = chunks.len();
        let artefact = args.artefact_id;
        let mut started = Vec::new();
        for (index, chunk) in chunks.into_iter().enumerate() {
            let number = index + 1;
            let shown = format!("{} (chunk {number} of {total} of {artefact})", args.brief);
            let brief = format!(
                "{}\n\nYou have chunk {number} of {total} of artefact {artefact}; report on this \
                 chunk only.\n\n--- chunk {number} of {total} ---\n{chunk}\n--- end of chunk ---",
                args.brief
            );
            started.push(self.start_task(
                std::future::ready(brief),
                shown,
                model.clone(),
                Some(Arc::clone(&self.shared.chunk_gate)),
                (
                    args.brief.clone(),
                    crate::ReplayRole::Chunk { number, total },
                ),
            ));
        }
        let list = started
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let Some(reduce) = args.reduce.filter(|reduce| !reduce.trim().is_empty()) else {
            self.tasks.extend(started);
            return Ok(format!(
                "started {list}, one per chunk of {artefact} ({total} chunks){note}; call \
                 await_tasks to collect the reports"
            ));
        };
        let shown = format!("{reduce} (merge the reports on {artefact})");
        let intro = format!(
            "{reduce}\n\nThe reports below come from {total} subagents that each read one chunk \
             of artefact {artefact}."
        );
        // The merge agent reads every report, so each gets an equal share of sixty percent of
        // its window (four characters a token).
        let share = window.unwrap_or(DEFAULT_WINDOW_TOKENS) * 12 / 5;
        let cap = usize::try_from(share / u64::try_from(total).unwrap_or(1))
            .unwrap_or(usize::MAX)
            .max(200);
        let brief = async move {
            let mut reports = vec![intro];
            for (id, handle) in started {
                reports.push(match handle.await {
                    Ok(task) => format!(
                        "## {} ({})\n{}",
                        task.task_id,
                        if task.ok { "finished" } else { "failed" },
                        clip(&task.report, cap)
                    ),
                    Err(error) => format!("## {id}\nthe subagent crashed: {error}"),
                });
            }
            reports.join("\n\n")
        };
        let (reduce_id, handle) = self.start_task(
            brief,
            shown,
            model,
            None,
            (reduce.clone(), crate::ReplayRole::Reduce { chunks: total }),
        );
        self.tasks.insert(reduce_id.clone(), handle);
        Ok(format!(
            "started {list}, one per chunk of {artefact} ({total} chunks), and {reduce_id}, which \
             merges their reports{note}; call await_tasks with task_ids [\"{reduce_id}\"]"
        ))
    }

    /// `run_board`: gives one task to several peer agents on this agent's model, each with a slot
    /// of its own, that share a board; waits for all of them and returns their answers. This agent
    /// starts and collects them and has no place on the board.
    pub(super) async fn run_board(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            task: String,
            #[serde(default)]
            agents: Option<u32>,
        }
        let args: Args = parse(arguments)?;
        let task = args.task.trim();
        if task.is_empty() {
            return Err("task must not be empty".into());
        }
        let slots = self
            .shared
            .local
            .as_deref()
            .filter(|_| self.model.local)
            .and_then(|local| local.slots(&self.model.model));
        let count = crate::board::admit(
            args.agents,
            self.shared.harness.peer_board,
            slots,
            &self.model.spec,
        )?;
        if let Some(gate) = &self.shared.budget_gate
            && let crate::BudgetVerdict::Blocked(message) = gate.check(&self.model.spec)
        {
            return Err(message);
        }
        let ids: Vec<String> = (0..count).map(|_| self.shared.next_task_id()).collect();
        let board = Arc::new(crate::board::Board::new(&ids));
        self.emit(SessionEvent::Notice {
            message: format!(
                "{}: {count} agents start on {} ({})",
                board.id(),
                self.model.spec,
                ids.join(", ")
            ),
        });
        // Every agent has its place before the first one runs.
        for id in &ids {
            self.shared.agents.set_board(id, Arc::clone(&board));
        }
        for (index, id) in ids.iter().enumerate() {
            let brief = crate::board::brief(index + 1, ids.len(), task);
            self.start_peer(id, brief, task);
        }
        // Asleep until they finish, so this agent's own slot is free for one of them.
        let _waiting = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        let mut reports = Vec::new();
        for id in &ids {
            // Kept in `tasks` while it runs: if this call is dropped, `await_tasks` still finds it.
            // A steering message from the user pauses the agents, which ends the wait.
            let Some(handle) = self.tasks.get_mut(id) else {
                continue;
            };
            let joined = handle.await;
            self.tasks.remove(id);
            self.pausable_tasks.remove(id);
            reports.push(match joined {
                Ok(report) => report.render(REPORT_CHARS),
                Err(error) => format!("## {id}\nthe subagent crashed: {error}"),
            });
        }
        let summary = board.summary();
        self.emit(SessionEvent::Notice {
            message: summary.clone(),
        });
        Ok(format!("{summary}\n\n{}", reports.join("\n\n")))
    }

    /// Starts one agent of a board run on this agent's model, in this agent's folders and under
    /// its permissions: an ordinary subagent that is not retried on another model.
    fn start_peer(&mut self, id: &str, brief: String, task: &str) {
        self.emit(SessionEvent::TaskSpawned {
            task_id: id.to_string(),
            brief: brief.clone(),
            model: self.model.spec.clone(),
            title: crate::title::task_title(None, task),
            at_ms: Some(imperium_api::time::unix_ms()),
        });
        let mut agent = Agent::new_in(
            id.to_string(),
            Arc::clone(&self.shared),
            self.model.clone(),
            false,
            "leaf".into(),
            self.workspace.clone(),
            None,
        );
        agent.labelled = self.labelled;
        agent.inherit_loaded(&self.loaded_names());
        self.launch_subagent(agent.pausable(), brief, id, None);
    }

    /// `board_post`: a note for the other agents of this agent's board.
    pub(super) fn board_post(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            text: String,
        }
        let args: Args = parse(arguments)?;
        let labels = self.labelled | self.shared.labels_of(&self.id);
        self.own_board()?.post(&self.id, &args.text, labels)
    }

    /// `board_read`: what the other agents posted. A reader takes on the labels of what it read,
    /// as it does those of a message from a labelled conversation.
    pub(super) fn board_read(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default)]
            from: Option<usize>,
        }
        let args: Args = parse(arguments)?;
        let page = self.own_board()?.read(&self.id, args.from)?;
        self.shared
            .label_agent(&self.id, page.labels & !self.labelled);
        Ok(page.text)
    }

    fn own_board(&self) -> Result<Arc<crate::board::Board>, String> {
        self.shared
            .agents
            .board(&self.id)
            .ok_or_else(|| "you have no place on a shared board".into())
    }

    /// Pauses the agent, with no model calls, until the user answers the batch from any client.
    pub(super) async fn ask_user(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            questions: Vec<Question>,
        }
        let args: Args = parse(arguments)?;
        if args.questions.is_empty() {
            return Err("ask at least one question".into());
        }
        let (answers, timed_out) = self.pause_for_answers(&args.questions).await?;
        let mut lines = Vec::new();
        for (index, question) in args.questions.iter().enumerate() {
            let number = index + 1;
            let given = answers.get(index).map_or("", |answer| answer.trim());
            let answer = if given.is_empty() {
                format!(
                    "no answer; go with your recommendation: {}",
                    question.recommended
                )
            } else {
                given.to_string()
            };
            lines.push(format!(
                "Q{number}: {}\nA{number}: {answer}",
                question.question
            ));
        }
        let lines = lines.join("\n\n");
        Ok(if timed_out {
            format!(
                "Nobody answered within {} minutes, so your recommended answers were used.\n\n{lines}",
                ASK_TIMEOUT.as_secs() / 60
            )
        } else {
            lines
        })
    }

    /// Pauses the agent, with no model calls, until `questions` are answered from any client
    /// or [`ASK_TIMEOUT`] passes. The answers are one per question in order (blank for none);
    /// the flag says nobody answered in time.
    pub(super) async fn pause_for_answers(
        &self,
        questions: &[Question],
    ) -> Result<(Vec<String>, bool), String> {
        // Asleep until answered: the local runtime may swap this agent's model out meanwhile.
        let _waiting = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        let (request_id, answer) = self.shared.questions.request();
        self.emit(SessionEvent::QuestionsAsked {
            request_id,
            questions: questions.to_vec(),
        });
        let (answers, timed_out) = match tokio::time::timeout(ASK_TIMEOUT, answer).await {
            Ok(Ok(answers)) => (answers, false),
            Ok(Err(_)) => return Err("nobody can answer: the session is closing".into()),
            Err(_) => {
                self.shared.questions.cancel(request_id);
                (Vec::new(), true)
            }
        };
        self.emit(SessionEvent::QuestionsAnswered { request_id });
        Ok((answers, timed_out))
    }

    /// `request_clarification`: pauses for the user's answer about one missing parameter. The
    /// question goes through the same prompt as `ask_user`; unlike there, an empty answer or a
    /// timeout is not a recommendation to take, so the agent is told not to guess.
    pub(super) async fn request_clarification(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            missing_parameter: String,
            #[serde(default)]
            options: Vec<String>,
            #[serde(default)]
            question: Option<String>,
            #[serde(default)]
            confidence: Option<f64>,
        }
        let args: Args = parse(arguments)?;
        let missing = args.missing_parameter.trim().to_string();
        if missing.is_empty() {
            return Err("name the missing parameter".into());
        }
        let options: Vec<String> = args
            .options
            .iter()
            .map(|option| option.trim().to_string())
            .filter(|option| !option.is_empty())
            .take(MAX_CLARIFICATION_OPTIONS)
            .collect();
        let question = args
            .question
            .map(|question| question.trim().to_string())
            .filter(|question| !question.is_empty())
            .unwrap_or_else(|| format!("I need one more detail before I go on: {missing}?"));
        let confidence = args
            .confidence
            .filter(|confidence| confidence.is_finite())
            .map(|confidence| confidence.clamp(0.0, 1.0));
        let prompt = Question {
            question,
            // Nothing is recommended: an answer taken from the options would be a guess, and a
            // runner that answers with recommendations (none is attended here) gets a blank.
            recommended: String::new(),
            options,
        };
        let (answers, timed_out) = self
            .pause_for_answers(std::slice::from_ref(&prompt))
            .await?;
        let given = answers.first().map_or("", |answer| answer.trim());
        let confidence_note = confidence
            .map(|confidence| format!(" (your confidence was {confidence:.2})"))
            .unwrap_or_default();
        Ok(if given.is_empty() {
            let why = if timed_out {
                format!(
                    "Nobody answered within {} minutes",
                    ASK_TIMEOUT.as_secs() / 60
                )
            } else {
                "The user gave no answer".to_string()
            };
            format!(
                "{why}, so {missing} is still unknown{confidence_note}. Do not guess it: finish \
                 what does not depend on it, then tell the user plainly what is waiting for it."
            )
        } else {
            format!(
                "Clarified{confidence_note}: {missing} = {given}\nTreat this as the user's answer; \
                 record it with update_state when later messages may refer to it."
            )
        })
    }

    /// `list_agents`: the session's subagents with their status and latest report.
    pub(super) fn list_agents(&self) -> String {
        let agents: Vec<_> = self
            .shared
            .agents
            .list()
            .into_iter()
            .filter(|agent| agent.agent_id != ROOT_AGENT)
            .collect();
        if agents.is_empty() {
            return "No subagents yet.".into();
        }
        agents
            .iter()
            .map(|agent| {
                let status = match agent.status {
                    AgentStatus::Running => "running",
                    AgentStatus::Idle => "idle",
                    AgentStatus::Failed => "failed",
                    AgentStatus::Interrupted => "interrupted",
                    AgentStatus::Paused => "paused",
                };
                let resumable = if agent.resumable && agent.status != AgentStatus::Running {
                    ", resumable"
                } else {
                    ""
                };
                let mut line = format!(
                    "- {} ({status}{resumable}; {}; {} turns, {} messages): {}",
                    agent.agent_id, agent.model, agent.turns, agent.messages, agent.title
                );
                if let Some(report) = &agent.last_report {
                    let report = truncate(report.lines().next().unwrap_or_default(), 200);
                    line.push_str(&format!("\n  last report: {report}"));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `resume_agent`: a follow-up for a finished or paused subagent, which continues with its
    /// earlier conversation. Collected with `await_tasks` like a new task. With `cancel`, ends
    /// a paused subagent instead.
    pub(super) fn resume_agent(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            agent_id: String,
            #[serde(default)]
            text: String,
            #[serde(default)]
            cancel: bool,
        }
        let args: Args = parse(arguments)?;
        if self.tasks.contains_key(&args.agent_id) {
            return Err(format!(
                "{} has not been collected yet; call await_tasks first, or steer_agent / \
                 queue_agent while it works",
                args.agent_id
            ));
        }
        if args.cancel {
            cancel_subagent(&self.shared, &args.agent_id)?;
            return Ok(format!(
                "cancelled {}; its conversation is kept, so it can still be resumed later",
                args.agent_id
            ));
        }
        // A harness subagent's resumed run is charged to the frame of this call.
        let frame = self
            .dispatch_ledger
            .clone()
            .map(crate::ratio::RunFrame::new);
        // And it runs within this caller's authority as well as the authority it was started
        // with: a frame narrower than its starter never resumes it wider than itself.
        let scope = self.delegation_scope();
        let (handle, model) =
            resume_subagent(&self.shared, &args.agent_id, args.text, frame, Some(&scope))?;
        self.tasks.insert(args.agent_id.clone(), handle);
        self.pausable_tasks.insert(args.agent_id.clone());
        Ok(format!(
            "resumed {} on {model} with its earlier conversation; call await_tasks to collect \
             its report",
            args.agent_id
        ))
    }

    /// `steer_agent` and `queue_agent`: a message for one of this agent's running subagents.
    pub(super) fn message_agent(&self, arguments: &str, steer: bool) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            agent_id: String,
            text: String,
        }
        let args: Args = parse(arguments)?;
        if !self.tasks.contains_key(&args.agent_id) {
            return Err(format!(
                "{:?} is not a subagent you started and have not collected",
                args.agent_id
            ));
        }
        // Judged now: the session may have turned local since the subagent started.
        if let Some(model) = self.shared.agents.model(&args.agent_id)
            && self.shared.keeps_agent_off(&args.agent_id, &model.spec)
        {
            let id = &args.agent_id;
            self.emit(SessionEvent::Notice {
                message: format!(
                    "{id} is still running on the hosted model {}, though this session is local \
                     now. Nothing new is sent to it; stopping the turn that awaits it stops it.",
                    model.spec
                ),
            });
            return Err(format!(
                "{id} runs on the hosted model {}, and this session is local now, so the message \
                 was not sent; it is still running, and your user was told",
                model.spec
            ));
        }
        if let Some(refused) = steer_refusal(
            self.labelled,
            self.shared.agents.model(&args.agent_id).as_ref(),
            &args.agent_id,
        ) {
            return Err(refused);
        }
        // A harness frame sends nothing into a running harness subagent whose run is wider
        // than the frame: the message would run with the subagent's authority.
        if let Some(scope) = &self.dispatch_scope {
            let running = lock(&self.shared.ratio_cancels)
                .get(&args.agent_id)
                .map(|run| Arc::clone(&run.parent));
            let parent = running.or_else(|| {
                lock(&self.shared.subagent_ratio)
                    .get(&args.agent_id)
                    .map(|sub| Arc::clone(&sub.parent))
            });
            if let Some(parent) = parent
                && let Err(why) = crate::ratio::within_caller(scope, &parent)
            {
                return Err(format!(
                    "{} runs a Ratio harness with more authority than this harness frame \
                     ({why}), so nothing was sent; resume it from this frame once it has \
                     finished instead",
                    args.agent_id
                ));
            }
        }
        // What it reads now came from a labelled conversation: it is labelled too (it takes
        // the label in at its next safe point, and a retry of its task keeps it).
        self.shared.label_agent(&args.agent_id, self.labelled);
        let id = self.shared.inboxes.next_id();
        let message = self
            .shared
            .inboxes
            .send(&args.agent_id, id, args.text, steer, Vec::new())
            .map_err(|error| match error {
                QueueError::Empty => error.to_string(),
                _ => format!(
                    "{} has finished; collect its report with await_tasks",
                    args.agent_id
                ),
            })?;
        Ok(if steer {
            format!(
                "{} reaches {} after its current step, in the same turn",
                message.id, args.agent_id
            )
        } else {
            format!(
                "{} is queued for {}; it runs as a new turn after the current one, and the \
                 report covers it",
                message.id, args.agent_id
            )
        })
    }

    /// Waits for subagents without calling the model, then returns their reports.
    pub(super) async fn await_tasks(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize, Default)]
        struct Args {
            #[serde(default)]
            task_ids: Option<Vec<String>>,
        }
        let args: Args = parse(arguments)?;
        // Asleep until the reports arrive: the local runtime may swap this agent's model out
        // for its subagents' and restore it afterwards.
        let _waiting = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        let mut ids = args
            .task_ids
            .unwrap_or_else(|| self.tasks.keys().cloned().collect());
        ids.sort();
        if ids.is_empty() {
            return Ok("no tasks are running".into());
        }
        let mut reports = Vec::new();
        // A steering message from the user ends the wait: the root reads it next, with the
        // status of the subagents that paused for it.
        let mut steering = self.inbox.steering_signal();
        let mut not_collected = Vec::new();
        for id in ids {
            if !not_collected.is_empty() || self.inbox.has_steering() {
                if self.tasks.contains_key(&id) {
                    not_collected.push(id);
                }
                continue;
            }
            let Some(mut handle) = self.tasks.remove(&id) else {
                reports.push(format!("## {id}\nunknown or already collected"));
                continue;
            };
            let joined = tokio::select! {
                joined = &mut handle => Some(joined),
                () = signalled(&mut steering) => None,
            };
            let Some(joined) = joined else {
                self.tasks.insert(id.clone(), handle);
                not_collected.push(id);
                continue;
            };
            if let Ok(task) = &joined
                && task.paused
            {
                self.pausable_tasks.remove(&id);
            }
            reports.push(match joined {
                Ok(task) => {
                    if !task.paused {
                        self.finished_tasks.push(task.task_id.clone());
                    }
                    let mut text = self.with_reports(task.render(usize::MAX), [&task]);
                    // A subagent that read a lot may be worth keeping for the tasks after it.
                    if task.ok
                        && !task.paused
                        && let Some(nudge) =
                            crate::knowledge::nudge(&self.shared, &task.task_id, task.report.len())
                    {
                        text.push_str(&format!("\n\n{nudge}"));
                    }
                    text
                }
                Err(error) => format!("## {id}\nthe subagent crashed: {error}"),
            });
        }
        if !not_collected.is_empty() {
            reports.push(format!(
                "Stopped waiting: the user sent a message, which follows. Not collected yet: {}.",
                not_collected.join(", ")
            ));
        }
        Ok(reports.join("\n\n"))
    }
}

/// What a writer subagent is told about its worktrees.
pub(super) fn writer_prompt(start: &imperium_tools::WriterStart) -> String {
    let mut text = format!(
        "You are a writer with worktrees of your own on branch {}: your folders are copies of \
         the project made from its last commit, other agents' edits do not reach them, and \
         yours do not reach the project's checkout. Edit freely there; do not switch branches \
         or touch other worktrees. When you stop, your changes are committed on the branch \
         for the delegator to merge, so you need not commit them.",
        start.branch
    );
    if !start.notice.is_empty() {
        text.push(' ');
        text.push_str(&start.notice);
        text.push('.');
    }
    text
}

/// `text` cut to `max` characters, with a marker when anything was dropped.
pub(super) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n[report truncated to fit the merge window]")
}

/// Runs a subagent's turn on `text`, then any messages queued for it, and reports. A new task
/// runs `agent.spawn` hooks first (`spawned` is their payload); a resumed one is fitted to its
/// model's context window first, compacting a long conversation.
/// Whether a report calls for a stronger route: the task failed, or the subagent said it is not
/// confident (its report's first line is exactly `CONFIDENCE: LOW`). A paused task is neither.
pub(super) fn needs_escalation(report: &TaskReport) -> bool {
    // A used-up wallet ends paid work: it is never a reason to try a stronger paid route.
    if report.paused || report.budget_stopped {
        return false;
    }
    !report.ok
        || report
            .report
            .lines()
            .next()
            .is_some_and(|line| line.trim() == LOW_CONFIDENCE)
}

/// The first line of a report whose subagent is not confident in it.
const LOW_CONFIDENCE: &str = "CONFIDENCE: LOW";

/// `report` with the engine's fact at its head, after the line [`needs_escalation`] reads there.
fn with_no_file_changed(report: &str) -> String {
    match report.split_once('\n') {
        Some((first, rest)) if first.trim() == LOW_CONFIDENCE => {
            format!("{first}\n{NO_FILE_CHANGED_IN_TASK}\n\n{rest}")
        }
        None if report.trim() == LOW_CONFIDENCE => format!("{report}\n{NO_FILE_CHANGED_IN_TASK}"),
        _ => format!("{NO_FILE_CHANGED_IN_TASK}\n\n{report}"),
    }
}

/// Why a message to subagent `id` (on `model`, `None` when unknown) is refused: one written
/// from a labelled conversation (`labelled`) never reaches a hosted model.
fn steer_refusal(labelled: u32, model: Option<&ResolvedModel>, id: &str) -> Option<String> {
    (labelled != 0 && model.is_none_or(|model| !model.local)).then(|| {
        format!(
            "this conversation holds labelled (secret) data and {id} runs on a hosted model, so the message was not sent"
        )
    })
}

/// How many times an unfinished subagent is continued before its parent is told.
const MAX_CONTINUATIONS: u32 = 3;
/// The follow-up an unfinished subagent is continued with.
const CONTINUE_TEXT: &str = "You stopped before the task was done. Your conversation is kept: carry on from where you left off and finish it. If you were repeating the same step, take a different approach.";
/// The most characters of a transcript digest.
const TRANSCRIPT_CHARS: usize = 3_000;

/// What an agent did, for a fresh agent that takes its task over after a hard failure: each
/// tool call (name and the start of its arguments) and its latest words, newest last, clipped
/// to the end that matters.
fn transcript_digest(messages: &[ChatMessage]) -> String {
    let mut lines = Vec::new();
    for message in messages {
        if let ChatMessage::Assistant {
            content,
            tool_calls,
        } = message
        {
            for call in tool_calls {
                let ran = effective_call(call);
                lines.push(format!(
                    "- called {} {}",
                    ran.function.name,
                    truncate(&ran.function.arguments, 120)
                ));
            }
            if let Some(text) = content.as_deref().filter(|text| !text.trim().is_empty()) {
                lines.push(format!("- said: {}", truncate(text.trim(), 300)));
            }
        }
    }
    let text = lines.join("\n");
    let skip = text.chars().count().saturating_sub(TRANSCRIPT_CHARS);
    text.chars().skip(skip).collect()
}

/// What a subagent needs to be retried on a stronger route when it fails.
pub(super) struct Retry {
    pub(super) tier: Tier,
    pub(super) location: Option<Location>,
    pub(super) tags: Vec<String>,
    pub(super) role: String,
    pub(super) workspace: Workspace,
    pub(super) effort: Option<Effort>,
    pub(super) single_call: bool,
    /// The task's deadline, which a retry's route must also meet.
    pub(super) deadline_s: Option<u32>,
    /// The agent file the task runs as, which the retry runs as too.
    pub(super) named: Option<crate::agents::NamedAgent>,
    /// The model the agent file named, which is the user's choice for this task.
    pub(super) file_model: Option<String>,
    /// The labels the task's conversation holds (its delegator's): a retry never goes to a
    /// hosted model while it holds any.
    pub(super) labelled: u32,
}

/// The tier a file's `tier` field names: `economy`, `specialist` or `frontier` (any case).
fn parse_file_tier(text: &str) -> Option<Tier> {
    match text.trim().to_ascii_lowercase().as_str() {
        "economy" => Some(Tier::Basic),
        "specialist" => Some(Tier::Standard),
        "frontier" => Some(Tier::Frontier),
        _ => None,
    }
}

/// The tier of Imperium's own that a Claude model alias stands for: `haiku`, `sonnet` and `opus`
/// or a `claude-` id with one of them in its name, current or legacy (any case). `None` for any
/// other name.
fn claude_alias_tier(name: &str) -> Option<Tier> {
    let lower = name.trim().to_ascii_lowercase();
    let family = |word: &str| match word {
        "haiku" => Some(Tier::Basic),
        "sonnet" => Some(Tier::Standard),
        "opus" => Some(Tier::Frontier),
        _ => None,
    };
    match lower.strip_prefix("claude-") {
        None => family(&lower),
        // `claude-sonnet-4-5`, and the older `claude-3-5-sonnet-20241022`: the first segment
        // that names a family decides.
        Some(rest) => rest.split(['-', '@', '[']).find_map(family),
    }
}

/// What a delegating call asks routing for.
fn task_request<'a>(
    named: Option<&'a str>,
    tier: Tier,
    location: Option<Location>,
    tags: &'a [String],
    session: &'a str,
    single_call: bool,
    deadline_s: Option<u32>,
) -> TaskRequest<'a> {
    TaskRequest {
        named,
        tier,
        location,
        tags,
        session: Some(session),
        needs_tools: !single_call,
        deadline_s,
    }
}

/// What a named agent runs with: its instructions, and its tools: those its file lists that
/// `parent` (the delegator's tools) also has. Claude Code's tool names are mapped to Imperium's.
/// Names that match nothing are left out, with a note for the user.
pub(super) fn named_agent(
    def: &imperium_extensions::AgentDef,
    parent: &[String],
) -> (crate::agents::NamedAgent, Vec<String>) {
    let mut notes = Vec::new();
    let tools = def.tools.as_ref().map(|listed| {
        let mut allowed: Vec<String> = Vec::new();
        for item in listed {
            let found = imperium_extensions::agents::resolve_tool(item, parent);
            if found.is_empty() {
                notes.push(format!(
                    "the agent {}: the tool {item} is not one of the tools available here, so it \
                     was left out",
                    def.name
                ));
            }
            for name in found {
                if !allowed.iter().any(|tool| tool == name) {
                    allowed.push(name.to_string());
                }
            }
        }
        allowed
    });
    if tools.as_ref().is_some_and(Vec::is_empty) {
        notes.push(format!(
            "the agent {} has none of the tools its file lists, so it runs with no tools",
            def.name
        ));
    }
    let named = crate::agents::NamedAgent {
        name: def.name.clone(),
        prompt: def.prompt.clone(),
        tools,
    };
    (named, notes)
}

/// Where a failed or unsure subagent is retried, and the labels its fresh agent carries; the
/// refusal (empty when there is nothing to say) when it must not be retried: the daemon chooses
/// the models, a budget waits for approval or is used up, no stronger route exists, or the task
/// holds secrets a hosted route must not see.
#[allow(clippy::too_many_arguments)]
fn route_retry(
    shared: &Arc<Shared>,
    id: &str,
    retry: &Retry,
    session_model: &ResolvedModel,
    failed_spec: &str,
    failed_local: bool,
    unsure: bool,
    attempt: u32,
) -> Result<(crate::model::Routed, u32), String> {
    // On an initiative turn the daemon chooses the models, not the agent: no escalation.
    if shared
        .launcher
        .as_ref()
        .is_some_and(|launcher| launcher.model_choice_ignored())
    {
        return Err(String::new());
    }
    // A budget the user has not approved, or declined, at the model that just ran: stop
    // rather than spend on a stronger one.
    if let Some(gate) = &shared.budget_gate
        && let crate::BudgetVerdict::Ask { .. } = gate.check(failed_spec)
    {
        return Err(format!(
            "{id} on {failed_spec} needs a stronger route but its budget is waiting for approval, so it is not retried"
        ));
    }
    let request = TaskRequest {
        named: None,
        tier: retry.tier,
        location: retry.location,
        tags: &retry.tags,
        session: Some(&shared.session_id),
        needs_tools: !retry.single_call,
        deadline_s: retry.deadline_s,
    };
    let Some(routed) = escalate(
        &shared.catalog,
        &shared.routing,
        session_model,
        request,
        failed_spec,
        attempt,
        shared.local.as_deref(),
    ) else {
        return Err(format!(
            "{id} on {failed_spec} needs a stronger route and none is available, so it is not retried"
        ));
    };
    let spec = routed.model.spec.clone();
    // Labelled at spawn, or since (a steered message from a labelled conversation).
    let labelled = retry.labelled | shared.labels_of(id);
    if labelled != 0 && !routed.model.local {
        return Err(format!(
            "{id} on {failed_spec} needs a stronger route, but {spec} is hosted and the task \
             holds labelled (secret) data, so it is not retried"
        ));
    }
    // Work that ran on a local model, failed or unsure, never leaves the machine unless the
    // user's own `escalate` list names that hosted model for this attempt.
    let listed =
        crate::model::listed_escalation(&shared.routing, request, attempt).is_some_and(|wanted| {
            shared
                .catalog
                .iter()
                .any(|row| row.id == wanted && row.model.spec == spec)
        });
    if failed_local && !routed.model.local && !listed {
        let how = if unsure { "was unsure" } else { "failed" };
        return Err(format!(
            "{id} on {failed_spec} {how}, but the stronger route {spec} is hosted, so it is not retried (a rule's `escalate` list can name it)"
        ));
    }
    if let Some(gate) = &shared.budget_gate
        && let crate::BudgetVerdict::Blocked(message) = gate.check(&spec)
    {
        return Err(format!(
            "{id} on {failed_spec} needs a stronger route but was not retried on {spec}: {message}"
        ));
    }
    // The record follows the attempt: whether the user chose its model for this task.
    let listed_spec = crate::model::listed_escalation(&shared.routing, request, attempt);
    if crate::model::chosen_by_user(
        &shared.catalog,
        &shared.routing,
        session_model,
        request,
        listed_spec.or(retry.file_model.as_deref()),
        &routed.model.spec,
    ) {
        shared.agents.set_chosen(id, &routed.model.spec);
    }
    Ok((routed, labelled))
}

/// Continues a native subagent that stopped before it was done (a step cap the user set, the
/// loop guard), in its own conversation, never as a fresh agent that starts over. The loop
/// guard still ends a turn that goes round in circles, and the rounds are bounded
/// ([`MAX_CONTINUATIONS`]) so a stop that keeps coming back reaches its parent, who can steer
/// the subagent with `resume_agent`. Returns the last report.
async fn continue_unfinished(shared: &Arc<Shared>, id: &str, mut report: TaskReport) -> TaskReport {
    let mut round = 0;
    while report.unfinished && round < MAX_CONTINUATIONS {
        round += 1;
        shared.emitter.emit(
            id,
            SessionEvent::Notice {
                message: format!(
                    "{id} stopped before it finished; continuing it in the same conversation ({round} of {MAX_CONTINUATIONS})"
                ),
            },
        );
        let Ok((handle, _)) = resume_subagent(shared, id, CONTINUE_TEXT.to_string(), None, None)
        else {
            break;
        };
        match handle.await {
            Ok(next) => report = next,
            Err(error) => {
                // The claim made for the follow-up is let go, or the subagent would stay
                // "running" and could not be resumed.
                shared.agents.release(id, AgentStatus::Failed);
                report.report = format!(
                    "{}

its continuation crashed: {error}",
                    report.report
                );
                break;
            }
        }
    }
    report
}

/// What a fresh agent that takes a hard-failed task over is told: the brief, the first agent's
/// report, and what it had done before it stopped.
fn takeover_brief(brief: &str, failed_spec: &str, report: &TaskReport) -> String {
    let done = if report.transcript.is_empty() {
        String::new()
    } else {
        format!(
            "

What it had done before it stopped (do not repeat what it found):
{}",
            report.transcript
        )
    };
    format!(
        "{brief}

An earlier attempt at this task, by {failed_spec}, did not succeed or was not confident. Its report:
{}{done}",
        truncate(&report.report, REPORT_CHARS)
    )
}

/// The fresh agent for a retry on `model` and the text it starts from.
#[allow(clippy::too_many_arguments)]
fn fresh_attempt(
    shared: &Arc<Shared>,
    id: &str,
    retry: &Retry,
    model: ResolvedModel,
    labelled: u32,
    brief: &str,
    failed_spec: &str,
    report: &TaskReport,
) -> (Agent, String) {
    let mut next = Agent::new_in(
        id.to_string(),
        Arc::clone(shared),
        model,
        false,
        retry.role.clone(),
        retry.workspace.clone(),
        None,
    )
    .with_effort(retry.effort);
    next.labelled = labelled;
    if let Some(named) = &retry.named {
        next = next.with_named(named.clone());
    }
    if retry.single_call {
        next = next.single_call();
    }
    (next, takeover_brief(brief, failed_spec, report))
}

/// Runs a subagent and, when it fails, runs the task again on a stronger route: up to
/// `routing.escalation_attempts` times, each on the model [`escalate`] picks (a rule's
/// `escalate` list, else the tier above the failed model's), never the model that just failed.
/// The retry's brief carries the failed attempt's report. A model whose budget blocks it is not
/// tried; one whose budget asks is approved at its first call, like any subagent's. A paused
/// task is not a failure and is not retried.
pub(super) async fn run_escalating(
    agent: Agent,
    brief: String,
    spawned: serde_json::Value,
    retry: Option<Retry>,
) -> TaskReport {
    let shared = Arc::clone(&agent.shared);
    let id = agent.id.clone();
    // What routing falls back to when nothing fits. It is an escalation target only when it is
    // also a real table row; the fallback itself is never accepted as a route.
    let mut failed_spec = agent.model.spec.clone();
    let mut failed_local = agent.model.local;
    let own_model = agent.model.clone();
    // Only a native subagent is continued here: a harness one needs its frame.
    let native = agent.ratio.is_none();
    let mut report = run_subagent(agent, brief.clone(), Some(spawned), false).await;
    // A subagent that stopped before it was done (a step cap the user set, the loop guard) is
    // continued in its own conversation, never replaced by a fresh agent that starts over. The
    // loop guard still ends a turn that goes round in circles, and the rounds are bounded so a
    // stop that keeps coming back reaches its parent, who can steer it with `resume_agent`.
    if native {
        report = continue_unfinished(&shared, &id, report).await;
    }
    let Some(retry) = retry else {
        return report;
    };
    // An unfinished subagent is the parent's to continue, never replaced by a fresh one.
    if report.unfinished {
        return report;
    }
    let max = shared.routing.escalation_attempts;
    let mut attempt = 0;
    // A report that never matched its schema is final: repairs, not routes, are its retries.
    while needs_escalation(&report) && !report::mismatched(&shared, &id) && attempt < max {
        attempt += 1;
        let notice = |message: String| {
            shared.emitter.emit(&id, SessionEvent::Notice { message });
        };
        // Read at each retry: the session may have been switched while the subagent ran.
        let session_model = shared
            .agents
            .model(ROOT_AGENT)
            .unwrap_or_else(|| own_model.clone());
        let (routed, labelled) = match route_retry(
            &shared,
            &id,
            &retry,
            &session_model,
            &failed_spec,
            failed_local,
            report.ok,
            attempt,
        ) {
            Ok(found) => found,
            Err(refusal) => {
                if !refusal.is_empty() {
                    notice(refusal);
                }
                break;
            }
        };
        let spec = routed.model.spec.clone();
        notice(format!(
            "{id} did not succeed on {failed_spec}; retrying on {spec} (escalation {attempt} of {max})"
        ));
        for note in routed.notes {
            notice(format!("{id}: {note}"));
        }
        let (next, text) = fresh_attempt(
            &shared,
            &id,
            &retry,
            routed.model,
            labelled,
            &brief,
            &failed_spec,
            &report,
        );
        failed_spec = spec;
        failed_local = next.model.local;
        report = run_subagent(next.pausable(), text, None, false).await;
    }
    report
}

/// The engine's fact at the head of a report whose task ran nothing that could write a file.
const NO_FILE_CHANGED_IN_TASK: &str = "[engine: nothing that could write a file ran in this task]";

/// Ends a subagent's task that waits for the resume of a stopped session that is over: nobody can
/// resume it, and the wait would keep the session's state until the daemon stops.
struct Abandonment {
    shared: Arc<Shared>,
    id: String,
    model: String,
}

impl Abandonment {
    fn of(agent: &Agent) -> Self {
        Abandonment {
            shared: Arc::clone(&agent.shared),
            id: agent.id.clone(),
            model: agent.model.spec.clone(),
        }
    }

    /// Runs `work`, or drops it once the subagent is abandoned. Nothing is emitted then: the
    /// journal shows the subagent as working, so it can be resumed when the session is.
    async fn or(self, work: impl Future<Output = TaskReport>) -> TaskReport {
        tokio::select! {
            biased;
            () = self.shared.controls.abandoned(&self.id) => TaskReport {
                task_id: self.id.clone(),
                model: self.model.clone(),
                ok: false,
                paused: true,
                report: "The session ended while this subagent was stopped.".into(),
                unfinished: false,
                transcript: String::new(),
                budget_stopped: false,
            },
            report = work => report,
        }
    }
}

pub(super) async fn run_subagent(
    mut agent: Agent,
    text: String,
    spawned: Option<serde_json::Value>,
    resumed: bool,
) -> TaskReport {
    let shared = Arc::clone(&agent.shared);
    let id = agent.id.clone();
    let spec = agent.model.spec.clone();
    // An evaluation harness answers subagents from recordings: no model call, no tools.
    if let Some(replay) = shared.replay.clone() {
        let (brief, role) = agent
            .replay_key
            .clone()
            .unwrap_or_else(|| (text.clone(), crate::ReplayRole::Task));
        let answer = replay.answer(&crate::ReplayRequest {
            task_id: &id,
            brief: &brief,
            role,
        });
        shared.inboxes.close(&id);
        shared.emitter.emit(
            &id,
            SessionEvent::TaskFinished {
                task_id: id.clone(),
                ok: answer.ok,
                report: truncate(&answer.report, EVENT_OUTPUT_CHARS),
                usage: TokenUsage::default(),
                cost_usd: None,
                result: super::result::parsed(&answer.report).map(Box::new),
                at_ms: Some(imperium_api::time::unix_ms()),
            },
        );
        return TaskReport {
            task_id: id,
            model: spec,
            ok: answer.ok,
            paused: false,
            report: truncate(&answer.report, REPORT_CHARS),
            unfinished: false,
            transcript: String::new(),
            budget_stopped: false,
        };
    }
    // What had been written when the task began, to tell the parent when nothing was.
    let noted = shared.activity.noted();
    // A harness subagent can be cancelled from now until it reports: before its first turn,
    // during any, and between its queued turns. The entry goes when the run does, however.
    let cancel = agent.ratio.is_some().then(::ratio::CancelToken::new);
    let _cancel_entry = agent
        .ratio
        .as_ref()
        .zip(cancel.clone())
        .map(|(sub, token)| {
            crate::ratio::CancelEntry::register(
                &shared.ratio_cancels,
                &id,
                token,
                Arc::clone(&sub.parent),
            )
        });
    agent.ratio_cancel = cancel;
    if let Some(payload) = spawned {
        shared
            .hook_in(
                &agent.workspace,
                HookEvent::AgentSpawn,
                None,
                agent.hook_payload(payload),
            )
            .await;
    }
    if resumed {
        match agent.fit_current().await {
            Ok(fit) if fit.compaction.is_some() => agent.checkpoint(),
            Ok(_) => {}
            Err(error) => agent.emit(SessionEvent::Notice {
                message: format!("{id}'s conversation could not be compacted: {error}"),
            }),
        }
    }
    let wants_result = super::result::requested(&text);
    let mut text = text;
    if wants_result && let Some(guidance) = super::result::inbox_guidance(&agent) {
        text.push_str("\n\n");
        text.push_str(&guidance);
    }
    if let Some(guidance) = report::begin(&agent) {
        text.push_str("\n\n");
        text.push_str(&guidance);
    }
    let mut outcome = agent.run_turn(text, None).await;
    // Messages queued for the subagent run as further turns before it reports; the
    // report is the last turn's reply, with every turn's usage.
    while !outcome.paused
        && !agent.cancelled
        && !agent
            .ratio_cancel
            .as_ref()
            .is_some_and(::ratio::CancelToken::is_cancelled)
        && let Some(message) = agent.inbox().pop_or_close()
    {
        let next = agent
            .run_turn_with(message.text, message.attachments, None)
            .await;
        outcome = TurnOutcome {
            text: next.text,
            ok: next.ok,
            paused: next.paused,
            unfinished: next.unfinished,
            usage: add_usage(&outcome.usage, &next.usage),
            cost_usd: add_cost(outcome.cost_usd, next.cost_usd),
        };
    }
    // A takeover (escalation) queued for this task continues it as the next turn, under the
    // profile the user bound: same conversation, model, mode and budget, tools never widened.
    while !outcome.paused
        && let Some((takeover, profile)) = shared.escalation.take_pending(&id)
    {
        agent.apply_takeover(&profile);
        let next = agent
            .run_turn(super::rejections::takeover_text(&takeover, &profile), None)
            .await;
        outcome = TurnOutcome {
            text: next.text,
            ok: next.ok,
            paused: next.paused,
            unfinished: next.unfinished,
            usage: add_usage(&outcome.usage, &next.usage),
            cost_usd: add_cost(outcome.cost_usd, next.cost_usd),
        };
    }
    // A harness subagent cancelled with messages still queued reports the cancellation, not
    // the reply of the last turn it took.
    let cancelled = agent
        .ratio_cancel
        .as_ref()
        .is_some_and(::ratio::CancelToken::is_cancelled);
    let queued = cancelled && !agent.inbox().list().is_empty();
    let harness = agent
        .ratio
        .as_ref()
        .map(|sub| sub.harness.program.name.clone());
    outcome = stopped_on_cancel(outcome, harness.as_deref(), cancelled, queued);
    // A report the task owes is asked for until it is accepted or its repairs are used up.
    report::collect(&mut agent, &mut outcome).await;
    // A structured result the final message ends with is read, and asked for again while broken.
    let result = super::result::settle(&mut agent, &mut outcome, wants_result).await;
    report::conclude(&agent, &mut outcome);
    if outcome.paused {
        // Paused for the user's steering message to the root: what still waited for it goes
        // back to the root in its status, and its state is kept to resume from.
        let waiting = agent.inbox().close_and_drain();
        if !waiting.is_empty() {
            outcome
                .text
                .push_str("\nMessages for it that were not delivered:");
            for message in waiting {
                outcome
                    .text
                    .push_str(&format!("\n- {}", truncate(&message.text, 300)));
            }
        }
        shared.inboxes.close(&id);
        agent.checkpoint();
        shared.emitter.emit(
            &id,
            SessionEvent::TaskPaused {
                task_id: id.clone(),
                progress: truncate(&outcome.text, EVENT_OUTPUT_CHARS),
                at_ms: Some(imperium_api::time::unix_ms()),
            },
        );
        return TaskReport {
            task_id: id,
            model: spec,
            ok: false,
            paused: true,
            report: truncate(&outcome.text, REPORT_CHARS),
            unfinished: false,
            transcript: String::new(),
            budget_stopped: false,
        };
    }
    shared.inboxes.close(&id);
    agent.checkpoint();
    if agent.writer
        && let Some(trees) = shared.workspace.writer_trees()
    {
        // Whatever the writer changed is committed on its branch, and the report says how it
        // integrates; this runs git, so off the async threads.
        // A rule denying `git_commit`, or plan mode, keeps the changes in the worktree.
        let permissions = agent.workspace.permissions();
        let commit = permissions.mode() != PermissionMode::Plan
            && permissions.evaluate("git_commit", &Target::Other) != Some(RuleAction::Deny);
        let task = id.clone();
        let note = tokio::task::spawn_blocking(move || trees.finish(&task, commit))
            .await
            .unwrap_or_default();
        if !note.is_empty() {
            let room = REPORT_CHARS.saturating_sub(note.chars().count() + 2);
            outcome.text = format!("{note}\n\n{}", truncate(&outcome.text, room));
        }
    }
    // A local model can report an edit it never made. Another agent reads this report, so it
    // gets the engine's fact beside it (a helper with no tools has nothing to say it about).
    if agent.model.local && !agent.single_call && shared.activity.noted() == noted {
        outcome.text = with_no_file_changed(&outcome.text);
    }
    // A finished subagent can no longer read or stop its background commands, so the ones still
    // running are stopped and all its entries leave the session's table.
    agent.workspace.processes().release_owner(&id);
    shared
        .hook_in(
            &agent.workspace,
            HookEvent::AgentComplete,
            None,
            agent.subagent_stop_payload(outcome.ok, &truncate(&outcome.text, REPORT_CHARS)),
        )
        .await;
    // Finishing makes the subagent idle (or failed): its state stays, so it can be resumed.
    shared.emitter.emit(
        &id,
        SessionEvent::TaskFinished {
            task_id: id.clone(),
            ok: outcome.ok,
            report: truncate(&outcome.text, EVENT_OUTPUT_CHARS),
            usage: token_usage(&outcome.usage),
            cost_usd: outcome.cost_usd,
            result: result.clone().map(Box::new),
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    // A critic the engine started for another task: its verdict counts against that task.
    agent.note_critic_result(result.as_ref());
    // Lessons the result reports are proposed for memory in a task of their own (the report
    // does not wait for the user), saved only if the user approves.
    if let Some(result) = &result {
        agent.propose_lessons(&result.lessons);
    }
    // A knowledge agent resumed for more work takes its new prefix, or is retired; a subagent
    // spawned with `knowledge` is kept now that its first turn succeeded.
    crate::knowledge::finished(&shared, &id, outcome.ok);
    if outcome.ok {
        crate::knowledge::promote_pending(&shared, &id);
    }
    TaskReport {
        task_id: id,
        model: spec,
        ok: outcome.ok,
        paused: false,
        report: super::result::with_result(truncate(&outcome.text, REPORT_CHARS), result.as_ref()),
        unfinished: outcome.unfinished && !outcome.ok,
        transcript: transcript_digest(agent.messages()),
        budget_stopped: agent.budget_stopped,
    }
}

/// How a harness subagent's run ends when its loop stopped: a cancellation that left messages
/// queued for it is the report (`Cancelled before the harness <name> ran.`), not the last
/// turn's reply; otherwise the outcome stands.
fn stopped_on_cancel(
    outcome: TurnOutcome,
    harness: Option<&str>,
    cancelled: bool,
    queued: bool,
) -> TurnOutcome {
    match harness {
        Some(harness) if cancelled && queued => TurnOutcome {
            text: format!("Cancelled before the harness {harness} ran."),
            ok: false,
            paused: false,
            ..outcome
        },
        _ => outcome,
    }
}

/// `spawn_agent`'s `budget`: the most a harness subagent may spend in its life, carved from
/// the frame that starts it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpawnBudget {
    #[serde(default)]
    tokens: Option<u64>,
    /// In US dollars.
    #[serde(default)]
    cost_usd: Option<f64>,
    #[serde(default)]
    model_calls: Option<u64>,
}

impl SpawnBudget {
    /// As Ratio caps (cost in micro-units).
    fn caps(&self) -> ::ratio::frame::Caps {
        ::ratio::frame::Caps {
            tokens: self.tokens,
            // Saturating, and never negative: a budget never widens.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            cost: self
                .cost_usd
                .map(|usd| (usd.max(0.0) * 1_000_000.0).round() as u64),
            model_calls: self.model_calls,
            ..::ratio::frame::Caps::NONE
        }
    }
}

/// A subagent on the native loop, which takes no harness budget.
fn no_harness(budget: Option<&SpawnBudget>) -> Result<Option<SubHarness>, String> {
    if budget.is_some() {
        return Err("budget is for a subagent that runs a Ratio harness; give harness too".into());
    }
    Ok(None)
}

/// A new subagent's harness: the package, the authority it may not exceed, its budget and the
/// frame its first run is charged to.
struct SubHarness {
    resolved: crate::ratio::SubagentHarness,
    parent: ::ratio::frame::Scope,
    carve: crate::ratio::Carve,
    frame: Option<crate::ratio::RunFrame>,
}

/// Ends a paused (or otherwise finished) subagent without resuming it: it reports as cancelled
/// and is no longer listed as paused. Its conversation stays, so it can still be resumed (by the
/// rules of [`AgentStore::claim`](crate::agents::AgentStore::claim)).
///
/// A harness subagent whose turn runs now is cancelled where it is: its evaluation stops (a
/// tool call in flight finishes first), it takes no further turn, and it reports as cancelled
/// when it ends.
pub(crate) fn cancel_subagent(shared: &Arc<Shared>, agent_id: &str) -> Result<(), String> {
    if let Some(running) = lock(&shared.ratio_cancels).get(agent_id) {
        running.token.cancel();
        return Ok(());
    }
    shared.agents.cancel(agent_id)?;
    shared.emitter.emit(
        agent_id,
        SessionEvent::TaskFinished {
            task_id: agent_id.to_string(),
            ok: false,
            report: "Cancelled before it finished.".into(),
            usage: TokenUsage::default(),
            cost_usd: None,
            result: None,
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    Ok(())
}

impl Shared {
    /// Whether the session's own model is local: its work then stays on this machine until the
    /// user switches it, or chooses a hosted model themselves.
    pub(crate) fn local_session(&self) -> bool {
        self.agents
            .model(ROOT_AGENT)
            .is_some_and(|model| crate::model::is_in(&self.catalog, &model, Location::Local))
    }

    /// Whether a local session keeps work off `model` (a table id or spec): it is hosted. A
    /// choice of the user counts only for the task it was written for, so nothing that starts
    /// no task of theirs asks for an exception; a subagent's own is in its record
    /// ([`Shared::keeps_agent_off`]).
    pub(crate) fn keeps_off(&self, model: &str) -> bool {
        if !self.local_session() {
            return false;
        }
        match self
            .catalog
            .iter()
            .find(|row| row.id == model || row.model.spec == model)
        {
            Some(row) => row.location == Location::Cloud,
            // Not a row of the table: local only when its endpoint is this machine's.
            None => !model
                .split_once(':')
                .is_some_and(|(endpoint, _)| imperium_config::is_local_endpoint(endpoint)),
        }
    }

    /// Whether nothing new may go to subagent `id`, which runs on `model`, as of now.
    pub(crate) fn keeps_agent_off(&self, id: &str, model: &str) -> bool {
        self.keeps_off(model) && !self.agents.chose(id, model)
    }
}

/// Resumes a finished subagent with `text` as a new turn after its kept conversation, on the
/// model it last ran on (found by spec after a restart; the session's model when it is gone).
/// A harness subagent's run is charged to `frame`, the harness frame of the call resuming it
/// (none for a native caller or the user), and runs within `caller`'s authority (the resuming
/// agent's or frame's) as well as the authority it was started with. Returns its task and the
/// model's spec.
pub(crate) fn resume_subagent(
    shared: &Arc<Shared>,
    agent_id: &str,
    text: String,
    frame: Option<crate::ratio::RunFrame>,
    caller: Option<&::ratio::frame::Scope>,
) -> Result<(JoinHandle<TaskReport>, String), String> {
    resume_subagent_as(shared, agent_id, text, frame, caller, None)
}

/// [`resume_subagent`], as an escalation takeover when `takeover` names the profile that takes
/// the task over: its tools are narrowed to the profile's list (never widened) first.
pub(crate) fn resume_subagent_as(
    shared: &Arc<Shared>,
    agent_id: &str,
    text: String,
    frame: Option<crate::ratio::RunFrame>,
    caller: Option<&::ratio::frame::Scope>,
    takeover: Option<&imperium_extensions::AgentDef>,
) -> Result<(JoinHandle<TaskReport>, String), String> {
    if text.trim().is_empty() {
        return Err("the follow-up must not be empty".into());
    }
    // One that worked under a review wake's permission limit is not continued without it.
    let capped = shared.workspace.permissions().is_capped();
    let before = shared.agents.claim(agent_id, capped)?;
    // A writer goes back to its worktrees (kept for the session, and recorded for a restart);
    // one whose worktrees are gone is not resumed in the delegator's folders instead.
    let mut tree = None;
    if let Some(trees) = shared.workspace.writer_trees()
        && trees.is_writer(agent_id)
    {
        let found = trees.resume(agent_id).ok_or_else(|| {
            format!(
                "{agent_id} is a writer whose worktrees are gone, so it cannot be resumed (its \
                 branch keeps its committed work); start a new writer instead"
            )
        });
        let made = found.and_then(|start| {
            shared
                .workspace
                .with_writer_folders(&start)
                .map(|workspace| (workspace, start))
                .map_err(|error| format!("{agent_id}'s worktree: {error}"))
        });
        match made {
            Ok(made) => tree = Some(made),
            Err(error) => {
                shared.agents.release(agent_id, before.status);
                return Err(error);
            }
        }
    }
    let model = shared
        .agents
        .model(agent_id)
        .or_else(|| {
            shared
                .catalog
                .iter()
                .find(|entry| entry.model.spec == before.model)
                .map(|entry| entry.model.clone())
        })
        .or_else(|| shared.agents.model(ROOT_AGENT));
    let Some(model) = model else {
        shared.agents.release(agent_id, before.status);
        return Err("the session has no model to run the subagent on".into());
    };
    // A harness subagent resumes on its harness, kept for the session; after a restart it is
    // gone, and the subagent is not resumed on the native loop instead.
    let ratio = lock(&shared.subagent_ratio).get(agent_id).cloned();
    if ratio.is_none()
        && let Some(harness) = shared.agents.harness(agent_id)
    {
        shared.agents.release(agent_id, before.status);
        return Err(format!(
            "{agent_id} ran the Ratio harness {harness}, which is not kept across a restart, so \
             it cannot be resumed; start a new subagent instead"
        ));
    }
    // A subagent on a hosted model is not continued once the session is local, unless the
    // user chose that model for its task.
    if shared.keeps_agent_off(agent_id, &model.spec) {
        shared.agents.release(agent_id, before.status);
        return Err(format!(
            "{agent_id} ran on the hosted model {}, and this session is local now, so it is not \
             continued: start a new subagent, or ask the user to switch the session's model",
            model.spec
        ));
    }
    let spec = model.spec.clone();
    let note = tree.as_ref().map(|(_, start)| writer_prompt(start));
    let mut agent = Agent::new_in(
        agent_id.to_string(),
        Arc::clone(shared),
        model,
        false,
        before.role.clone(),
        tree.as_ref().map_or_else(
            || shared.workspace.clone(),
            |(workspace, _)| workspace.clone(),
        ),
        note.as_deref(),
    );
    // A named agent resumes as itself: its instructions and its narrowed tools.
    if let Some(named) = shared.agents.named(agent_id) {
        agent = agent.with_named(named);
    }
    if tree.is_some() {
        agent = agent.writing();
    }
    if let Some(profile) = takeover {
        agent.apply_takeover(profile);
    }
    agent.ratio = ratio.map(|mut sub| {
        if let Some(caller) = caller {
            sub.parent = Arc::new(crate::ratio::scope_meet(&sub.parent, caller));
        }
        sub
    });
    agent.run_frame = frame;
    agent.restore(shared.agents.conversation(agent_id));
    // Labelled as its own journalled events and its delegator's say.
    agent.labelled = shared
        .emitter
        .with_history(|history| super::journalled_labels(history, &[agent_id, ROOT_AGENT]));
    shared
        .emitter
        .with_history(|history| agent.rebuild_loaded(history, agent.messages()));
    shared
        .emitter
        .with_history(|history| agent.restore_scope_fingerprints(history));
    agent.kind = shared.agents.kind(agent_id);
    if before.knowledge.is_some() {
        agent.can_ask = false;
        agent.leave_task_scopes();
        crate::knowledge::resumed(shared, agent_id);
    }
    let agent = agent.pausable();
    shared.emitter.emit(
        ROOT_AGENT,
        SessionEvent::TaskResumed {
            task_id: agent_id.to_string(),
            text: text.clone(),
            model: spec.clone(),
            at_ms: Some(imperium_api::time::unix_ms()),
        },
    );
    let text = match before.status {
        AgentStatus::Interrupted => format!(
            "<note>The daemon stopped while you were working on the previous message, so that \
             turn did not finish. Check what was already done, finish it, and then handle this \
             message.</note>\n\n{text}"
        ),
        AgentStatus::Paused => format!(
            "<note>You were paused while working on the previous message because the user \
             redirected the work. Check what was already done, then carry on as this message \
             says.</note>\n\n{text}"
        ),
        _ => text,
    };
    let end = Abandonment::of(&agent);
    let work = end.or(run_subagent(agent, text, None, true));
    Ok((tokio::spawn(work), spec))
}

#[cfg(test)]
mod label_tests {
    use super::*;

    fn model(local: bool) -> ResolvedModel {
        ResolvedModel {
            spec: "x:m".into(),
            endpoint: imperium_models::Endpoint {
                base_url: String::new(),
                api_key: None,
            },
            model: "m".into(),
            local,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
            pricing: None,
        }
    }

    /// A fresh agent that takes a hard-failed task over is told what the first one did.
    #[test]
    fn the_transcript_digest_lists_calls_and_latest_words() {
        let messages = vec![
            ChatMessage::Assistant {
                content: Some("looking at the parser".into()),
                tool_calls: vec![imperium_api::ToolCall {
                    id: "c1".into(),
                    kind: "function".into(),
                    function: imperium_api::FunctionCall {
                        name: "read_file".into(),
                        arguments: r#"{"path":"a.rs"}"#.into(),
                    },
                }],
            },
            ChatMessage::Tool {
                tool_call_id: "c1".into(),
                content: "fn main() {}".into(),
            },
        ];
        let digest = transcript_digest(&messages);
        assert!(digest.contains("called read_file"), "{digest}");
        assert!(digest.contains("a.rs"), "{digest}");
        assert!(digest.contains("said: looking at the parser"), "{digest}");
        assert!(transcript_digest(&[]).is_empty());
    }

    /// A message from a labelled conversation reaches a local subagent only: never a hosted
    /// one, nor one whose model is unknown; an unlabelled one goes anywhere.
    #[test]
    fn a_labelled_message_reaches_only_a_local_subagent() {
        let refused = steer_refusal(1, Some(&model(false)), "t1").expect("refused");
        assert!(
            refused.contains("labelled") && refused.contains("t1"),
            "{refused}"
        );
        assert!(steer_refusal(1, None, "t1").is_some());
        assert!(steer_refusal(1, Some(&model(true)), "t1").is_none());
        assert!(steer_refusal(0, Some(&model(false)), "t1").is_none());
        assert!(steer_refusal(0, None, "t1").is_none());
    }

    /// A harness subagent cancelled between queued turns reports the cancellation, not the
    /// last turn's reply; one cancelled after its last turn, or a native one, keeps it.
    #[test]
    fn a_cancel_between_queued_turns_is_the_report() {
        let done = || TurnOutcome {
            text: "done".into(),
            ok: true,
            paused: false,
            unfinished: false,
            usage: Usage::default(),
            cost_usd: Some(0.5),
        };
        let stopped = stopped_on_cancel(done(), Some("user:worker"), true, true);
        assert!(!stopped.ok);
        assert_eq!(
            stopped.text,
            "Cancelled before the harness user:worker ran."
        );
        assert_eq!(stopped.cost_usd, Some(0.5));
        assert!(stopped_on_cancel(done(), Some("user:worker"), true, false).ok);
        assert!(stopped_on_cancel(done(), None, true, true).ok);
        assert!(stopped_on_cancel(done(), Some("user:worker"), false, false).ok);
    }

    #[test]
    fn a_local_window_is_never_larger_than_what_the_server_holds() {
        use crate::runtime::local_first_window;
        // A table value larger than the planned context is not believed for a local model.
        assert_eq!(
            local_first_window(Some(262_144), Some(188_370)),
            Some(188_370)
        );
        // A smaller table value is the user's own limit and stays.
        assert_eq!(
            local_first_window(Some(32_768), Some(188_370)),
            Some(32_768)
        );
        assert_eq!(local_first_window(None, Some(65_536)), Some(65_536));
        // A hosted model (nothing planned) keeps its table value.
        assert_eq!(local_first_window(Some(200_000), None), Some(200_000));
        assert_eq!(local_first_window(None, None), None);
    }
}

#[cfg(test)]
mod alias_tests {
    use super::*;

    #[test]
    fn claude_aliases_map_to_tiers_in_any_case() {
        assert_eq!(claude_alias_tier("haiku"), Some(Tier::Basic));
        assert_eq!(claude_alias_tier("Sonnet"), Some(Tier::Standard));
        assert_eq!(claude_alias_tier("OPUS"), Some(Tier::Frontier));
        assert_eq!(claude_alias_tier("claude-haiku-4-5"), Some(Tier::Basic));
        assert_eq!(claude_alias_tier("Claude-Sonnet-4-5"), Some(Tier::Standard));
        assert_eq!(claude_alias_tier("claude-opus"), Some(Tier::Frontier));
        assert_eq!(
            claude_alias_tier("claude-3-haiku-20240307"),
            Some(Tier::Basic)
        );
        assert_eq!(
            claude_alias_tier("Claude-3-5-Sonnet-20241022"),
            Some(Tier::Standard)
        );
        assert_eq!(
            claude_alias_tier("claude-3-opus-latest"),
            Some(Tier::Frontier)
        );
        assert_eq!(claude_alias_tier("claude-3-sonnetish"), None);
        assert_eq!(claude_alias_tier("claude-instant-1"), None);
        assert_eq!(claude_alias_tier("sonnet-4-5"), None);
        assert_eq!(claude_alias_tier("sonnetish"), None);
        assert_eq!(claude_alias_tier("inherit"), None);
        assert_eq!(claude_alias_tier("qwen:7b"), None);
    }
}
