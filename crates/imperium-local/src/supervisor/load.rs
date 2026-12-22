//! Planning and carrying out a load, including the swaps it needs.

use super::*;
use crate::preflight::{self, Need};
use imperium_api::UNUSABLE_MODEL_MARKER;

impl Supervisor {
    /// Decides, with loads held for this call, whether to load `model` now and what to swap
    /// out for it.
    pub(super) fn plan(
        &self,
        model: &LocalModel,
        holder: &str,
        priority: Priority,
        ticket: &Ticket<'_>,
    ) -> Result<Plan, String> {
        let launch = self.launch(&model.id);
        let drafting = self.drafting(model, &launch, launch.pool_tokens);
        let cpu = self.cpu_slots(&model.id).is_some();
        let footprint = drafted_footprint(
            model,
            &launch,
            drafting.draft(),
            cpu,
            self.memory_factor(&model.id, cpu),
        );
        let no_room = || {
            format!(
                "not enough memory for {} (needs {} MiB)",
                model.id,
                footprint.required_bytes() / MIB
            )
        };
        let backend = Arc::clone(self.backend(model.format).ok_or_else(no_room)?);
        let mut state = lock(&self.state);
        // Held until the victims have left the loaded set: a claim either counts, or arrives
        // after the model is gone (its holder then reloads it on its next call).
        let users = lock(&self.presence.users);
        if let Some(plan) = self.settled_plan(&state, model, priority, ticket) {
            return Ok(plan);
        }
        let call = PlanCall {
            model,
            holder,
            priority,
            ticket,
            no_room: &no_room,
        };
        let chosen = match self.choose(&call, &backend, &mut state, &users)? {
            Verdict::Done(plan) => return Ok(plan),
            Verdict::Load(chosen) => chosen,
        };
        let Chosen {
            evict,
            placement,
            why,
            cache_room,
            on_cpu,
        } = chosen;
        // Out of the loaded set at once, so nobody takes a slot on them while they are saved.
        let victims: Vec<_> = evict
            .iter()
            .filter_map(|id| state.loaded.remove_entry(id))
            .collect();
        drop(users);
        for (id, _) in &victims {
            self.shrink(id);
        }
        if !victims.is_empty() {
            state.swaps.push_back(tokio::time::Instant::now());
        }
        Ok(Plan::Load(Box::new(Load {
            backend,
            placement,
            cache_room,
            victims,
            call: ticket.seq,
            priority,
            served_pool: self.placed_pool(model, &launch, drafting.draft(), &placement),
            launch,
            cpu_pinned: on_cpu,
            drafting,
            why,
        })))
    }

    /// The plan when the call has nothing to decide: the model is loaded already (it waits for
    /// a restart when stale), the call is not first in line, or the model's server keeps
    /// crashing and stays down a while.
    fn settled_plan(
        &self,
        state: &State,
        model: &LocalModel,
        priority: Priority,
        ticket: &Ticket<'_>,
    ) -> Option<Plan> {
        if let Some(entry) = state.loaded.get(&model.id) {
            // Stale: it restarts once free, and this call waits for the new shape.
            return Some(if entry.stale {
                Plan::Wait { yielded: false }
            } else {
                Plan::Retry
            });
        }
        if state.behind_another_model(ticket.seq, &model.id, priority) {
            return Some(Plan::Retry);
        }
        // A server that keeps crashing stays down a while before it is loaded again.
        let crash = state.crashes.get(&model.id)?;
        let decider = Arc::clone(&*lock(&self.policy));
        (crash.at.elapsed() < decider.crash_backoff(&model.id, crash.streak))
            .then_some(Plan::Backoff)
    }

    /// Asks the residency policy where `call`'s model goes and what it evicts, or why it does
    /// not load now: waits for room, yields to the user, asks a side holder for its memory, or
    /// does not fit at all.
    fn choose(
        &self,
        call: &PlanCall<'_>,
        backend: &Arc<dyn RuntimeBackend>,
        state: &mut State,
        users: &HashMap<String, User>,
    ) -> Result<Verdict, String> {
        let PlanCall {
            model,
            holder,
            priority,
            ticket,
            no_room,
        } = *call;
        // A background call lets the user's calls load their models first, and does not
        // swap out a model the user used lately.
        let protect = (priority == Priority::Background).then(|| lock(&self.background).hold);
        if protect.is_some() && state.interactive_load_pending() {
            return Ok(Verdict::Done(Plan::Wait { yielded: true }));
        }
        let requester = Some(holder_session(holder));
        let (residents, protected) = self.residents(state, users, protect, requester);
        let policy = self.policy(state);
        let lane = self.cpu_lane(&model.id).is_some();
        let on_cpu = lane && runs_on_cpu(&residents, users, holder);
        let budget = self.budget();
        let decider = Arc::clone(&*lock(&self.policy));
        let place = self.placer_on(model, Arc::clone(backend), on_cpu);
        let ask = |residents: &[Resident]| {
            decider.decide(&LoadAsk {
                model: &model.id,
                holder,
                priority,
                place: &place,
                budget,
                residents,
                waited: ticket.since.elapsed(),
                limits: policy,
            })
        };
        let decision = ask(&residents);
        // A model that does not fit only because of what is held beside the models (the local
        // whisper) neither waits for room nor swaps another model out: the holder is asked to
        // give the memory back, and the call plans again once it has.
        if !matches!(decision, Decision::Load { .. }) {
            let again = LoadAsk {
                model: &model.id,
                holder,
                priority,
                place: &place,
                budget,
                residents: &residents,
                waited: ticket.since.elapsed(),
                limits: policy,
            };
            if let Some(yielder) = self.side_yielder_for(&*decider, &again) {
                yielder.yield_now();
                return Ok(Verdict::Done(Plan::Wait { yielded: false }));
            }
        }
        let (evict, placement, why) = match decision {
            Decision::TooBig => return Err(no_room()),
            Decision::SwapsOff => {
                return Err(format!(
                    "{}: it does not fit beside the loaded models, and swapping is off \
                     (runtime.llamacpp.max_swaps_per_min = 0)",
                    no_room()
                ));
            }
            Decision::Wait => {
                // The wait is giving way to the user only if the model the user used lately is
                // what holds this load up; any other wait keeps the `max_wait_s` cap.
                let yielded = protected && {
                    let (unprotected, _) = self.residents(state, users, None, requester);
                    !matches!(ask(&unprotected), Decision::Wait)
                };
                return Ok(Verdict::Done(Plan::Wait { yielded }));
            }
            Decision::Load {
                evict,
                placement,
                why,
            } => (evict, placement, why),
        };
        // The critic taking the GPU from the agents it reviews says so.
        let why = if lane && !on_cpu && !evict.is_empty() {
            Reason::Critic
        } else {
            why
        };
        let cache_room = arbiter::cache_room(budget, &residents, &evict, &placement);
        Ok(Verdict::Load(Chosen {
            evict,
            placement,
            why,
            cache_room,
            on_cpu,
        }))
    }

    /// Swaps out the plan's victims, loads `model`, and gives `holder` its first slot.
    pub(super) async fn swap_in(
        &self,
        model: &LocalModel,
        holder: &str,
        request: &LocalRequest,
        load: Load,
        swapping: OwnedMutexGuard<()>,
        cause: Reason,
    ) -> Result<LocalLease, String> {
        let Load {
            backend,
            placement,
            cache_room,
            victims,
            call,
            priority,
            mut launch,
            cpu_pinned,
            served_pool,
            drafting,
            why,
        } = load;
        let (served, squeezed) = squeezed_launch(model, &launch, served_pool);
        let replaced = !victims.is_empty();
        let swapping = self
            .swap_out_detached(victims, why, Some(&model.id), swapping)
            .await?;
        let wait = self.restart_wait(&model.id).unwrap_or(LocalWait::Loading);
        lock(&self.waits).insert(holder.to_string(), wait);
        let boot = Boot {
            model,
            backend: &backend,
            served: &served,
            drafting: &drafting,
            cpu_pinned,
            squeezed,
            cause,
        };
        let booted = match self
            .boot_server(&boot, &launch, placement, cache_room)
            .await
        {
            Ok(booted) => booted,
            Err(failure) => return Err(self.fail_load(swapping, &boot, failure)),
        };
        lock(&self.load_failures).remove(&model.id);
        let key = self
            .slot_files
            .as_ref()
            .filter(|_| backend.slot_aware())
            .map(|_| slot_files::model_key(model, &launch));
        let pool = SlotPool::new(
            booted.server.base_url().to_string(),
            &served,
            backend.slot_aware(),
            backend.requires_max_tokens(),
            Arc::clone(&self.changed),
        );
        let restorable = key.map_or(0, |key| self.reserve_saved_slots(&pool, key));
        let lease = first_lease(&pool, request, holder, priority)?;
        // Settings changed while it loaded: it serves this call, then restarts once free.
        let now = self.launch(&model.id);
        let stale = launch.restarts_for(&now);
        launch.max_output_tokens = now.max_output_tokens;
        pool.max_output_tokens
            .store(now.max_output_tokens, Ordering::SeqCst);
        let server = Arc::clone(&booted.server);
        let seconds = booted.seconds;
        let bytes = booted.placement.vram_bytes + booted.placement.ram_bytes;
        let loaded = loaded_entry(&boot, holder, booted, pool, key, launch, stale);
        {
            let mut state = lock(&self.state);
            state.load_seconds.insert(model.id.clone(), seconds);
            state.set_admitted(call, true);
            state.loaded.insert(model.id.clone(), loaded);
        }
        lock(&self.memory).load_ended(&model.id, true);
        drop(swapping);
        self.changed.notify_waiters();
        if replaced || restorable > 0 {
            self.emit(SwapEvent {
                direction: SwapDirection::In,
                model_id: model.id.clone(),
                seconds,
                bytes,
                slots: restorable,
                reason: if replaced { "swap" } else { "restore" },
            });
        }
        let restore = Restore {
            server,
            key,
            intact: false,
        };
        Ok(self.restore(&model.id, holder, lease, restore, cause).await)
    }

    /// Lets go of the swap, wakes the waiters and records the failed load; returns the error.
    fn fail_load(
        &self,
        swapping: OwnedMutexGuard<()>,
        boot: &Boot<'_>,
        failure: BootFailure,
    ) -> String {
        drop(swapping);
        lock(&self.memory).load_ended(&boot.model.id, false);
        self.changed.notify_waiters();
        self.record(
            Move::failed(
                boot.load_action(),
                boot.cause,
                failure.error.message.clone(),
            )
            .took(failure.seconds, 0),
        );
        self.note_load_failure(boot.model, failure.error)
    }

    /// Records a server that exited while loading `model` and returns what the caller is told:
    /// once the same cause has ended two loads running, or at once when the runtime does not
    /// know the model's kind, that the model is unusable and which one to use instead.
    fn note_load_failure(&self, model: &LocalModel, error: LaunchError) -> String {
        let LaunchError {
            message,
            exit_cause,
            ..
        } = error;
        let Some(cause) = exit_cause else {
            return message;
        };
        if model.format == Format::Gguf
            && let Some(need) = preflight::need_in_failure(&cause)
        {
            return self.note_unsupported(model, &need, cause, &message);
        }
        {
            let mut failures = lock(&self.load_failures);
            let times = match failures.get(&model.id) {
                Some(last) if last.cause == cause => last.times.saturating_add(1),
                _ => 1,
            };
            failures.insert(
                model.id.clone(),
                LoadFailure {
                    cause,
                    times,
                    unsupported: None,
                    path: model.path.clone(),
                    size_bytes: model.size_bytes,
                },
            );
            if times < UNUSABLE_AFTER {
                return message;
            }
        }
        let next = self.what_instead(model);
        format!(
            "{message}. The model `{}` {UNUSABLE_MODEL_MARKER}: it failed to load twice with \
             this error. {next}",
            model.id
        )
    }

    /// Records that the runtime refused `model` for lacking `need`: from now on the model has the
    /// problem its header would have given it, and is not tried again until the runtime changes.
    fn note_unsupported(
        &self,
        model: &LocalModel,
        need: &Need,
        cause: String,
        message: &str,
    ) -> String {
        let problem = need.problem();
        lock(&self.load_failures).insert(
            model.id.clone(),
            LoadFailure {
                cause,
                times: 1,
                unsupported: Some(problem.clone()),
                path: model.path.clone(),
                size_bytes: model.size_bytes,
            },
        );
        if let Some(listed) = lock(&self.models)
            .iter_mut()
            .find(|listed| listed.id == model.id)
        {
            listed.info.load_problem = Some(problem.clone());
        }
        format!(
            "{message}. The model `{}` {UNUSABLE_MODEL_MARKER}: it {problem}. {}",
            model.id,
            self.what_instead(model)
        )
    }

    /// What to use instead of `model`, in a sentence.
    fn what_instead(&self, model: &LocalModel) -> String {
        match self.replacement_for(model) {
            Some(other) => format!("Switch to the local model `{other}` instead."),
            None => "No other local model here can take its place; pick a cloud model or \
                     download another."
                .to_string(),
        }
    }

    /// Gives each GGUF model the problem that llama.cpp build `build` cannot run it
    /// ([`preflight::missing`]), or that the runtime refused it when it loaded, and takes the
    /// problem off the others. A model with one is not loaded, nor named as a replacement. One
    /// that is loaded runs, whatever server is used from now on, and gets none.
    pub fn mark_support(&self, build: Option<u64>) {
        let loaded: HashSet<String> = self.loaded().into_iter().map(|m| m.model_id).collect();
        let refused: HashMap<String, String> = lock(&self.load_failures)
            .iter()
            .filter_map(|(id, failure)| Some((id.clone(), failure.unsupported.clone()?)))
            .collect();
        for model in lock(&self.models)
            .iter_mut()
            .filter(|model| model.format == Format::Gguf)
        {
            model.info.load_problem = if loaded.contains(&model.id) {
                None
            } else {
                preflight::missing(&model.info, build)
                    .map(|need| need.problem())
                    .or_else(|| refused.get(&model.id).cloned())
            };
        }
    }

    /// Forgets which models the runtime refused: another runtime is in use, so they are tried
    /// afresh.
    pub fn forget_unsupported(&self) {
        lock(&self.load_failures).retain(|_, failure| failure.unsupported.is_none());
    }

    /// The models llama.cpp is too old for, each with its problem.
    pub fn unsupported(&self) -> Vec<(String, String)> {
        // Nothing else gives a GGUF model a load problem.
        lock(&self.models)
            .iter()
            .filter(|model| model.format == Format::Gguf)
            .filter_map(|model| Some((model.id.clone(), model.info.load_problem.clone()?)))
            .collect()
    }

    /// Why `id` is flagged unusable: the cause that ended its last two loads or more.
    pub fn unusable_cause(&self, id: &str) -> Option<String> {
        lock(&self.load_failures)
            .get(id)
            .filter(|failure| failure.times >= UNUSABLE_AFTER)
            .map(|failure| failure.cause.clone())
    }

    /// The models the user switched off, which are never named as a replacement.
    pub fn set_not_offered(&self, ids: HashSet<String>) {
        *lock(&self.not_offered) = ids;
    }

    /// Another model to use instead of `failed`: a loaded one first, then the one closest to
    /// it in size. Models that are switched off, have failed to load, cannot be served or
    /// placed here, or only embed are left out.
    fn replacement_for(&self, failed: &LocalModel) -> Option<String> {
        let off = lock(&self.not_offered).clone();
        let broken: HashSet<String> = lock(&self.load_failures).keys().cloned().collect();
        let loaded: HashSet<String> = self.loaded().into_iter().map(|m| m.model_id).collect();
        self.models()
            .into_iter()
            .filter(|model| {
                let architecture = model.info.architecture.as_deref().unwrap_or_default();
                model.id != failed.id
                    && !off.contains(&model.id)
                    && !broken.contains(&model.id)
                    && model.info.load_problem.is_none()
                    && !architecture.contains("bert")
                    && !model.id.to_ascii_lowercase().contains("embed")
                    && self
                        .backends
                        .iter()
                        .any(|backend| backend.accepts(model.format))
                    && (loaded.contains(&model.id) || self.placement_when_idle(model).is_some())
            })
            .min_by_key(|model| {
                (
                    !loaded.contains(&model.id),
                    model.size_bytes.abs_diff(failed.size_bytes),
                    model.id.clone(),
                )
            })
            .map(|model| model.id)
    }

    /// Starts the server for `boot` with the placement the plan chose and the prompt cache sized
    /// from `cache_room`, and records the load as done; on failure says how long it took.
    async fn boot_server(
        &self,
        boot: &Boot<'_>,
        launch: &ModelLaunch,
        mut placement: Placement,
        cache_room: Budget,
    ) -> Result<Booted, BootFailure> {
        let Boot {
            model,
            backend,
            drafting,
            served,
            cpu_pinned,
            cause,
            ..
        } = *boot;
        // The prompt cache takes what the setting asks of the RAM left after the model, and
        // counts against the budget like the model does.
        let cache_ram_mb = if backend.slot_aware() {
            prompt_cache_mb(self.settings.cache_ram_mb, &placement, cache_room)
        } else {
            0
        };
        let cache_bytes = cache_ram_mb * MIB;
        placement.ram_bytes += cache_bytes;
        let mut draft_notice = drafting.notice().map(str::to_string);
        if let Some(notice) = &draft_notice {
            tracing::warn!(model = %model.id, notice, "the configured draft model is not used");
        }
        let mut spec = self.launch_spec(boot, launch, &placement, cache_ram_mb);
        self.announce_load(boot, launch, &placement, &spec);
        let started = Instant::now();
        let (launched, mut draft_dropped) = self
            .start_server(
                boot,
                &mut spec,
                &mut placement,
                cache_bytes,
                &mut draft_notice,
            )
            .await;
        let mut draft_used = spec
            .draft
            .as_ref()
            .and(drafting.draft())
            .map(|draft| draft.model.id.clone());
        let server: Arc<dyn Server> = match launched {
            Ok(server) => Arc::from(server),
            Err(error) => {
                return Err(BootFailure {
                    error,
                    seconds: started.elapsed().as_secs_f64(),
                });
            }
        };
        if draft_used.is_some()
            && let Some(reason) = self.draft_unused(model, drafting, &*server).await
        {
            draft_notice = Some(reason);
            draft_used = None;
            draft_dropped = true;
        }
        // A draft that is not loaded holds no memory: release what the plan reserved for it.
        if draft_dropped && let Some(draft) = drafting.draft() {
            release_draft(&mut placement, draft.memory(served.pool_tokens, cpu_pinned));
        }
        let seconds = started.elapsed().as_secs_f64();
        let restart = lock(&self.memory).restart_of(&model.id);
        self.record(
            Move::done(boot.load_action(), cause)
                .took(seconds, placement.vram_bytes + placement.ram_bytes)
                .detail(load_detail(
                    model,
                    &placement,
                    served.pool_tokens,
                    &draft_used,
                    &draft_notice,
                    restart,
                )),
        );
        Ok(Booted {
            server,
            placement,
            cache_bytes,
            draft_used,
            draft_notice,
            seconds,
        })
    }

    /// What `boot.model` is started with.
    fn launch_spec(
        &self,
        boot: &Boot<'_>,
        launch: &ModelLaunch,
        placement: &Placement,
        cache_ram_mb: u64,
    ) -> LaunchSpec {
        let Boot {
            model,
            backend,
            served,
            drafting,
            cpu_pinned,
            ..
        } = *boot;
        let files = self.slot_files.as_ref().filter(|_| backend.slot_aware());
        // The runtime's own arguments, then the model's, as the plan captured them: a settings
        // change while this loads marks the new server stale instead of half-applying.
        let mut extra_args = backend.extra_args();
        extra_args.extend(
            launch
                .extra_args
                .strip_prefix(self.settings.extra_args.as_slice())
                .unwrap_or(&launch.extra_args)
                .iter()
                .cloned(),
        );
        LaunchSpec {
            backend: Arc::clone(backend),
            format: model.format,
            gpu_memory_utilization: backend.gpu_memory_utilization(placement, self.budget()),
            draft: drafting.draft().map(|draft| DraftSpec {
                path: draft.model.path.clone(),
                max: draft.max,
                min: draft.min,
                gpu_layers: draft.gpu_layers,
            }),
            model_id: model.id.clone(),
            model_path: model.path.clone(),
            mmproj: model.mmproj.clone(),
            context: served.context,
            pool_tokens: served.pool_tokens,
            slots: launch.slots,
            gpu_layers: placement.gpu_layers,
            cpu_moe_layers: if cpu_pinned {
                0
            } else {
                placement.cpu_moe_layers
            },
            cpu_only: cpu_pinned,
            cache_type_k: launch.cache_type_k.clone(),
            cache_type_v: launch.cache_type_v.clone(),
            flash_attn: launch.flash_attn.clone(),
            cache_ram_mb,
            slot_save_path: files.map(|files| lock(files).dir().to_path_buf()),
            estimate_bytes: placement.required_bytes + cache_ram_mb * MIB,
            extra_args,
        }
    }

    /// Records whether the model's experts are split between the GPU and the CPU, and logs the
    /// load about to start.
    fn announce_load(
        &self,
        boot: &Boot<'_>,
        launch: &ModelLaunch,
        placement: &Placement,
        spec: &LaunchSpec,
    ) {
        let Boot {
            model,
            served,
            cpu_pinned,
            squeezed,
            ..
        } = *boot;
        {
            let mut split = lock(&self.experts_split);
            if spec.cpu_moe_layers > 0 {
                split.insert(model.id.clone());
            } else {
                split.remove(&model.id);
            }
        }
        tracing::info!(model = %model.id, gpu_layers = placement.gpu_layers, cpu_moe_layers = spec.cpu_moe_layers, cpu_pinned, slots = launch.slots, pool_tokens = served.pool_tokens, context = served.context, squeezed, cache_ram_mb = spec.cache_ram_mb, "loading local model");
        if launch.pool_clamped {
            tracing::warn!(model = %model.id, pool_tokens = launch.pool_tokens, "the model's fixed KV pool does not fit beside its weights on the GPU; it is cut to what fits so the layers stay on the GPU");
        }
        if !cpu_pinned && !placement.all_layers_on_gpu && self.budget().vram_bytes > 0 {
            tracing::warn!(model = %model.id, gpu_layers = placement.gpu_layers, "the model's weights do not fit on the GPU beside what is loaded; some layers run on the CPU");
        }
    }

    /// Starts the server for `spec`. A quick failure, such as the process exiting while it
    /// starts, is tried once more; one that ran out the launcher's time is not. With a draft, a
    /// second quick failure is tried once without it (the draft may be what the server
    /// refused); only if that start works is the draft held to blame and left out until the
    /// settings or models change (`draft_notice` says so, and the flag returned is set).
    async fn start_server(
        &self,
        boot: &Boot<'_>,
        spec: &mut LaunchSpec,
        placement: &mut Placement,
        cache_bytes: u64,
        draft_notice: &mut Option<String>,
    ) -> (Result<Box<dyn Server>, LaunchError>, bool) {
        let Boot {
            model,
            drafting,
            cpu_pinned,
            ..
        } = *boot;
        let mut launched = self.launcher.launch(spec).await;
        // A runtime that does not know the model's kind refuses it the same way again. With a
        // draft it may be the draft it does not know, which the start without it below tells.
        let refused = |error: &LaunchError| {
            error
                .exit_cause
                .as_deref()
                .is_some_and(|cause| preflight::need_in_failure(cause).is_some())
        };
        if let Err(error) = &launched
            && !error.timed_out
            && !refused(error)
        {
            tracing::warn!(model = %model.id, %error, "could not start the model; trying once more");
            launched = self.launcher.launch(spec).await;
        }
        let mut draft_dropped = false;
        if let Err(error) = &launched
            && !error.timed_out
            && let Some(draft) = drafting.draft()
            && spec.draft.is_some()
        {
            let message = error.message.clone();
            tracing::warn!(model = %model.id, error = %message, draft = %draft.model.id, "could not start the model with its draft; trying without it");
            spec.draft = None;
            launched = self.launcher.launch(spec).await;
            if launched.is_ok() {
                let reason = speculative::skipped(
                    &draft.model.id,
                    &format!("the server did not start with it ({message})"),
                );
                lock(&self.draft_failed)
                    .insert(model.id.clone(), (draft.model.id.clone(), reason.clone()));
                *draft_notice = Some(reason);
                draft_dropped = true;
            }
        }
        // A restart that moved layers onto the GPU ([`Supervisor::rebalance_gpu`]) and that the
        // server refused (out of memory, say) goes back to the layers it ran with.
        let prior = lock(&self.rebalance).fallback.remove(&model.id);
        if let Err(error) = &launched
            && !error.timed_out
            && let Some(prior) = prior
            && !prior.all_layers_on_gpu
            && (placement.all_layers_on_gpu || prior.gpu_layers < placement.gpu_layers)
        {
            tracing::warn!(model = %model.id, error = %error, from_layers = layers_on_gpu(model, placement), to_layers = layers_on_gpu(model, &prior), "could not start the model with more layers on the GPU; it starts as it ran before");
            spec.gpu_layers = prior.gpu_layers;
            spec.cpu_moe_layers = if cpu_pinned { 0 } else { prior.cpu_moe_layers };
            *placement = Placement {
                ram_bytes: prior.ram_bytes + cache_bytes,
                ..prior
            };
            launched = self.launcher.launch(spec).await;
        }
        (launched, draft_dropped)
    }

    /// llama-server survives a draft it cannot use (a vocabulary that does not match, a model
    /// that cannot roll its cache back): it logs the failure and runs without speculation. Asks
    /// the running server, and holds the draft to blame when it is not in use; returns why.
    async fn draft_unused(
        &self,
        model: &LocalModel,
        drafting: &Drafting,
        server: &dyn Server,
    ) -> Option<String> {
        let draft = drafting.draft()?;
        if server.speculating().await != Some(false) {
            return None;
        }
        let reason = speculative::skipped(
            &draft.model.id,
            "llama-server started without speculative decoding (the draft's vocabulary does \
             not match the model's, or the model cannot roll its cache back; see its log)",
        );
        tracing::warn!(model = %model.id, notice = %reason, "the draft model is not in use");
        lock(&self.draft_failed).insert(model.id.clone(), (draft.model.id.clone(), reason.clone()));
        Some(reason)
    }
}

/// Whether a CPU-lane model (the critic) stays on the CPU beside the agents generating on the
/// GPU. When the agent it reviews waits on it, nothing generates and no other session is
/// working, it gets the GPU too: the models in the way give way like any (their agents' slots
/// saved, restored when they resume).
fn runs_on_cpu(residents: &[Resident], users: &HashMap<String, User>, holder: &str) -> bool {
    residents.iter().any(|r| r.generating) || !critic_may_have_gpu(users, holder_session(holder))
}

/// The call a plan is made for.
#[derive(Clone, Copy)]
struct PlanCall<'a> {
    model: &'a LocalModel,
    holder: &'a str,
    priority: Priority,
    ticket: &'a Ticket<'a>,
    /// The error for a model that does not fit.
    no_room: &'a dyn Fn() -> String,
}

/// How the policy answered a call that needs a model not loaded.
enum Verdict {
    /// The call does not load now.
    Done(Plan),
    Load(Chosen),
}

/// A load the policy allowed: what it swaps out and where the model goes.
struct Chosen {
    evict: Vec<String>,
    placement: Placement,
    why: Reason,
    /// What the prompt cache is sized from.
    cache_room: Budget,
    /// The model runs on the CPU lane.
    on_cpu: bool,
}

/// What a load starts its server from.
#[derive(Clone, Copy)]
struct Boot<'a> {
    model: &'a LocalModel,
    backend: &'a Arc<dyn RuntimeBackend>,
    /// What the server is started with: `launch`, its pool cut when `squeezed`.
    served: &'a ModelLaunch,
    drafting: &'a Drafting,
    cpu_pinned: bool,
    squeezed: bool,
    cause: Reason,
}

impl Boot<'_> {
    fn load_action(&self) -> Action {
        Action::Load {
            model: self.model.id.clone(),
        }
    }
}

/// A server that started, with the placement and draft it ended up with.
struct Booted {
    server: Arc<dyn Server>,
    placement: Placement,
    cache_bytes: u64,
    draft_used: Option<String>,
    draft_notice: Option<String>,
    seconds: f64,
}

/// How many loads running must end the same way for a model to be flagged unusable.
const UNUSABLE_AFTER: u32 = 2;

/// How the last loads of a model ended when its server exited.
pub(super) struct LoadFailure {
    cause: String,
    /// Loads running that ended with this cause.
    times: u32,
    /// The model's problem when the runtime refused it for being too old for it.
    unsupported: Option<String>,
    /// The file that failed, so a replaced one is tried afresh.
    pub(super) path: PathBuf,
    pub(super) size_bytes: u64,
}

/// A server that did not start, and how long the attempts took.
struct BootFailure {
    error: LaunchError,
    seconds: f64,
}

/// A pool cut to keep the layers on the GPU beside the loaded models: one agent may use at most
/// all of it. `launch` stays what the settings ask, so the model is not taken for stale.
/// Returns what the server is started with and whether the pool was cut.
fn squeezed_launch(
    model: &LocalModel,
    launch: &ModelLaunch,
    served_pool: u32,
) -> (ModelLaunch, bool) {
    let squeezed = served_pool < launch.pool_tokens;
    let served = ModelLaunch {
        pool_tokens: served_pool,
        context: if squeezed {
            launch.context.min(served_pool.max(1))
        } else {
            launch.context
        },
        ..launch.clone()
    };
    if squeezed {
        tracing::info!(model = %model.id, pool_tokens = served_pool, wanted = launch.pool_tokens, "the KV pool is cut to keep every layer on the GPU beside the loaded models");
    }
    (served, squeezed)
}

/// The loaded-set entry of a server that started for `holder`.
fn loaded_entry(
    boot: &Boot<'_>,
    holder: &str,
    booted: Booted,
    pool: Arc<SlotPool>,
    key: Option<u64>,
    launch: ModelLaunch,
    stale: bool,
) -> Loaded {
    Loaded {
        server: booted.server,
        runtime: boot.backend.id().to_string(),
        pool,
        placement: booted.placement,
        cache_bytes: booted.cache_bytes,
        cpu_pinned: boot.cpu_pinned,
        key,
        loaded_at: Instant::now(),
        batch: HashSet::from([holder.to_string()]),
        launch,
        stale,
        growing: false,
        growing_since: None,
        no_growth_until: None,
        squeezed: boot.squeezed,
        promoting: false,
        crashed: false,
        draft: booted.draft_used,
        draft_notice: booted.draft_notice,
    }
}

/// The detail line of a finished load.
fn load_detail(
    model: &LocalModel,
    placement: &Placement,
    pool_tokens: u32,
    draft_used: &Option<String>,
    draft_notice: &Option<String>,
    restart: Option<Restart>,
) -> String {
    let why = match restart {
        Some(Restart::Growing) => "restarted to grow its KV pool: ",
        Some(Restart::Promoting) => "restarted to move it to the GPU: ",
        None => "",
    };
    format!(
        "{why}{} of {} layers on the GPU, KV pool {} tokens{}",
        placement.gpu_layers,
        model
            .info
            .block_count
            .map_or_else(|| "?".to_string(), |n| n.to_string()),
        pool_tokens,
        match (draft_used, draft_notice) {
            (Some(draft), _) => format!(", draft model {draft}"),
            (None, Some(notice)) => format!(". {notice}"),
            (None, None) => String::new(),
        }
    )
}

/// The first slot (and tokens) of a new server, leased to `holder`.
fn first_lease(
    pool: &Arc<SlotPool>,
    request: &LocalRequest,
    holder: &str,
    priority: Priority,
) -> Result<LocalLease, String> {
    let reservation = pool.reservation(request);
    let tokens = match &pool.tokens {
        Some(tokens) => Some(
            Arc::clone(tokens)
                .try_acquire_many_owned(reservation.tokens)
                .map_err(|_| "a new server has no free tokens".to_string())?,
        ),
        None => None,
    };
    let slot = Arc::clone(&pool.permits)
        .try_acquire_owned()
        .map_err(|_| "a new server has no free slot".to_string())?;
    let granted = Granted {
        slot,
        tokens,
        max_tokens: reservation.max_tokens,
    };
    let (lease, _) = pool.lease(granted, holder, priority)?;
    Ok(lease)
}
