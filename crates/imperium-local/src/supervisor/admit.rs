//! Admission: taking a slot, promotion past queued calls, and stepping a call forward.

use super::*;

impl Supervisor {
    /// Takes a slot on `id` for `holder`'s call, loading the model first if needed; `cause` is
    /// the reason reported for the load and the restore of a saved slot ([`Reason::Call`], or
    /// [`Reason::Resume`] for an agent's context brought back ahead of its next call). Without
    /// `may_load` the call never loads, restarts or swaps a model: it takes a slot on the model
    /// as loaded, or fails with [`AcquireError::NotLoaded`].
    pub(super) async fn acquire_slot(
        &self,
        id: &str,
        holder: &str,
        request: LocalRequest,
        cause: Reason,
        may_load: bool,
    ) -> Result<LocalLease, AcquireError> {
        let priority = request.priority;
        let model = self
            .model(id)
            .ok_or_else(|| format!("no local model {id:?} in models.folders"))?;
        if let Some(problem) = &model.info.load_problem {
            return Err(format!("local model {id} cannot load: {problem}").into());
        }
        let ticket = self.ticket(id, priority);
        let lane = self.cpu_lane(id);
        let max_wait = Duration::from_secs(self.launch(id).max_wait_s);
        let mut deadline = tokio::time::Instant::now() + max_wait;
        let setting = if lane.is_some() {
            "max_wait_s of its model-table row or settings, or runtime.llamacpp.max_wait_s"
        } else {
            "max_wait_s of its settings, or runtime.llamacpp.max_wait_s"
        };
        let too_long = || {
            format!(
                "waited {} s for a slot on local model {id} or for room to load it ({setting})",
                max_wait.as_secs()
            )
        };
        // Time spent waiting for a slot or for room, which the lease reports; loading the
        // model, swapping others out, and restoring a saved slot are not counted.
        let mut waited = Duration::ZERO;
        let waiting = Waiting {
            waits: &self.waits,
            holder,
        };
        loop {
            // Listen before looking, so a change between the two is not missed.
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            // A background call does nothing while the machine is saturated.
            let step = if priority == Priority::Background && self.saturated() {
                Step::Yield
            } else {
                self.step(id, holder, &request, &ticket, may_load)?
            };
            if matches!(step, Step::Leased(..) | Step::Queued(_)) {
                self.yield_waiters(id, holder);
            }
            match step {
                Step::Leased(lease, restore) => {
                    let lease = lease.with_wait(waited);
                    return Ok(self.restore(id, holder, lease, restore, cause).await);
                }
                Step::Queued(mut queued) => {
                    let pool = Arc::clone(&queued.pool);
                    let queued_at = Instant::now();
                    // Tokens first, then the slot, so a call never holds a slot while it waits
                    // for tokens.
                    waiting.set(if queued.tokens.is_none() && pool.tokens.is_some() {
                        LocalWait::KvRoom
                    } else {
                        LocalWait::Slot
                    });
                    let tokens = match (queued.tokens.take(), &pool.tokens) {
                        (Some(tokens), _) => Some(tokens),
                        (None, Some(semaphore)) => Some(
                            tokio::time::timeout_at(
                                deadline,
                                Arc::clone(semaphore).acquire_many_owned(queued.want),
                            )
                            .await
                            .map_err(|_| too_long())?
                            .map_err(|_| "the model was unloaded".to_string())?,
                        ),
                        (None, None) => None,
                    };
                    waiting.set(LocalWait::Slot);
                    let slot = tokio::time::timeout_at(
                        deadline,
                        Arc::clone(&pool.permits).acquire_owned(),
                    )
                    .await
                    .map_err(|_| too_long())?
                    .map_err(|_| "the model was unloaded".to_string())?;
                    let granted = Granted {
                        slot,
                        tokens,
                        max_tokens: queued.max_tokens,
                    };
                    drop(queued);
                    waited += queued_at.elapsed();
                    if let Some((lease, restore)) =
                        self.lease_if_current(id, &pool, granted, holder, priority, ticket.seq)?
                    {
                        let lease = lease.with_wait(waited);
                        return Ok(self.restore(id, holder, lease, restore, cause).await);
                    }
                    // Unloaded meanwhile: wait for it again, keeping the place in line.
                    continue;
                }
                // `step` answers these only to a call that may load.
                Step::Load | Step::Restart if !may_load => {
                    return Err(AcquireError::NotLoaded(id.to_string()));
                }
                Step::Load => {
                    self.note_demand(id, &request);
                    // Behind a load or unload in flight, perhaps of another model.
                    waiting.set(LocalWait::OtherModel);
                    let swapping = Arc::clone(&self.swapping).lock_owned();
                    let swapping = tokio::time::timeout_at(deadline, swapping)
                        .await
                        .map_err(|_| too_long())?;
                    match self.plan(&model, holder, priority, &ticket)? {
                        Plan::Retry => continue,
                        Plan::Load(load) => {
                            waiting.set(if load.victims.is_empty() {
                                LocalWait::Loading
                            } else {
                                LocalWait::SavingContext
                            });
                            return self
                                .swap_in(&model, holder, &request, *load, swapping, cause)
                                .await
                                .map(|lease| lease.with_wait(waited))
                                .map_err(AcquireError::Failed);
                        }
                        Plan::Wait { yielded } => {
                            drop(swapping);
                            waiting.set(LocalWait::MakingRoom);
                            if yielded {
                                deadline = tokio::time::Instant::now() + max_wait;
                            }
                        }
                        Plan::Backoff => {
                            drop(swapping);
                            waiting.set(LocalWait::Loading);
                        }
                    }
                }
                Step::Wait => waiting.set(self.why_waiting(id)),
                Step::Saving => waiting.set(LocalWait::SavingContext),
                Step::Restart => {
                    waiting.set(self.why_waiting(id));
                    let swapping = Arc::clone(&self.swapping).lock_owned();
                    let swapping = tokio::time::timeout_at(deadline, swapping)
                        .await
                        .map_err(|_| too_long())?;
                    self.restart_flagged(id, swapping).await;
                    continue;
                }
                // Giving way to the user is not a failure to get room: the wait starts over.
                Step::Yield => {
                    waiting.set(LocalWait::Slot);
                    deadline = tokio::time::Instant::now() + max_wait;
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(too_long().into());
            }
            let asleep = Instant::now();
            let _ = tokio::time::timeout(RECHECK.min(deadline - now), changed.as_mut()).await;
            waited += asleep.elapsed();
        }
    }

    /// Whether the loaded model `id` runs (partly) on the CPU although nothing generates on any
    /// model and it would get more of its layers on the GPU once everything not generating gave
    /// way. A CPU-lane model is only moved when no other session is working either. The runtime
    /// check of the GPU rule: it corrects the placement by re-planning, never by failing.
    fn promotes(&self, state: &State, id: &str, holder: &str, priority: Priority) -> bool {
        let Some(entry) = state.loaded.get(id) else {
            return false;
        };
        let lane = self.cpu_lane(id).is_some();
        if entry.in_use() > 0
            || entry.growing
            || entry.promoting
            || (entry.placement.all_layers_on_gpu && !entry.cpu_pinned)
            || state.loaded.values().any(|other| other.in_use() > 0)
        {
            return false;
        }
        let Some(model) = self.model(id) else {
            return false;
        };
        let Some(backend) = self.backend(model.format).map(Arc::clone) else {
            return false;
        };
        let users = lock(&self.presence.users);
        let session = holder_session(holder);
        if lane && !critic_may_have_gpu(&users, session) {
            return false;
        }
        let protect = (priority == Priority::Background).then(|| lock(&self.background).hold);
        let (residents, _) = self.residents(state, &users, protect, Some(session));
        let mut others: Vec<Resident> = residents.into_iter().filter(|r| r.id != id).collect();
        if self.settings.max_swaps_per_min == 0 {
            // Nothing may be swapped out for it: only the room left as it is counts.
            for other in &mut others {
                other.generating = true;
            }
        }
        let room = arbiter::room_after_yield(self.budget(), &others);
        let now = entry.placement.gpu_layers;
        self.placer_on(&model, backend, false)(room).is_some_and(|best| best.gpu_layers > now)
    }

    /// Takes a slot and tokens on `id` if it is loaded and takes this call, queues for them, or
    /// says whether the call may load the model or must wait its turn. Without `may_load`, a
    /// model that is not loaded as it is (missing, crashed, or waiting to restart) is
    /// [`AcquireError::NotLoaded`], and the call never makes it grow or move.
    fn step(
        &self,
        id: &str,
        holder: &str,
        request: &LocalRequest,
        ticket: &Ticket<'_>,
        may_load: bool,
    ) -> Result<Step, AcquireError> {
        let priority = request.priority;
        let not_loaded = || Err(AcquireError::NotLoaded(id.to_string()));
        let mut state = lock(&self.state);
        let behind = state.behind_another_model(ticket.seq, id, priority);
        if !state.loaded.contains_key(id) {
            if !may_load {
                return not_loaded();
            }
            state.set_admitted(ticket.seq, false);
            return Ok(if behind { Step::Wait } else { Step::Load });
        }
        // Its own slot is being saved (it yielded its cells while it waited): restoring before
        // the save is done would read an older save, or none.
        if state.saving.contains(&(id.to_string(), holder.to_string())) {
            return Ok(Step::Saving);
        }
        if let Some(entry) = state.loaded.get_mut(id)
            && entry.has_crashed()
        {
            // The residency controller unloads it ([`Reason::Crashed`]); the call then loads
            // it again. Told once, so waiting calls do not wake each other.
            let first = !entry.crashed;
            entry.crashed = true;
            state.set_admitted(ticket.seq, false);
            drop(state);
            if first {
                tracing::warn!(model = %id, "a local model's server has exited; it is loaded again");
                self.changed.notify_waiters();
            }
            return if may_load {
                Ok(Step::Wait)
            } else {
                not_loaded()
            };
        }
        if !may_load
            && state
                .loaded
                .get(id)
                .is_some_and(|entry| entry.growing || entry.promoting)
        {
            return not_loaded();
        }
        // At a request boundary, a model running on the CPU while nothing generates is moved
        // to the GPU: no agent runs on the CPU alone while the GPU is idle.
        let promote = may_load && self.promotes(&state, id, holder, priority);
        let Some(entry) = state.loaded.get_mut(id) else {
            return Ok(Step::Wait);
        };
        // Growing or moving: nothing new starts on it, so the calls running drain, and the
        // first call waiting for it restarts it.
        if entry.growing || entry.promoting {
            return Ok(if entry.busy() {
                Step::Wait
            } else {
                Step::Restart
            });
        }
        if promote {
            tracing::warn!(model = %id, gpu_layers = entry.placement.gpu_layers, "a call would run on the CPU while the GPU is idle; the model is placed on the GPU again");
            entry.stale = true;
            entry.promoting = true;
            let busy = entry.busy();
            state.set_admitted(ticket.seq, false);
            drop(state);
            self.changed.notify_waiters();
            return Ok(if busy { Step::Wait } else { Step::Restart });
        }
        if may_load && let Some(target) = entry.growth(request) {
            tracing::info!(model = %id, from = entry.pool.pool_tokens, to = target, "a call needs a larger KV pool; the model restarts with it once its running calls are done");
            self.grow_to(id, target);
            entry.stale = true;
            entry.growing = true;
            let busy = entry.busy();
            state.set_admitted(ticket.seq, false);
            drop(state);
            self.changed.notify_waiters();
            return Ok(if busy { Step::Wait } else { Step::Restart });
        }
        // An agent already in the model's batch carries on; a newcomer joins only while no
        // earlier call for another model is waiting for the room, and not while the model
        // waits to restart with new settings.
        if (behind || entry.stale) && !entry.batch.contains(holder) {
            return Ok(Step::Wait);
        }
        let pool = Arc::clone(&entry.pool);
        // A background call takes a slot only when none of the user's calls is queued for one
        // and no earlier background call is waiting; otherwise it waits outside the queue.
        if priority == Priority::Background
            && (pool.waiting_interactive.load(Ordering::SeqCst) > 0
                || state.earlier_slot_waiter(ticket.seq, id))
        {
            state.set_slot_wait(ticket.seq);
            return Ok(Step::Yield);
        }
        let Some(entry) = state.loaded.get_mut(id) else {
            return Ok(Step::Wait);
        };
        entry.batch.insert(holder.to_string());
        let restore = entry.restore_handle();
        // The permits are taken (or the call queued) under the lock, so the model cannot be
        // swapped out between finding it and using it. Tokens come first, then the slot.
        let reservation = pool.reservation(request);
        let tokens = pool
            .tokens
            .as_ref()
            .map(|tokens| Arc::clone(tokens).try_acquire_many_owned(reservation.tokens));
        let step = match tokens {
            Some(Err(_)) if priority == Priority::Interactive => {
                Step::Queued(Queued::new(pool, None, &reservation))
            }
            Some(Err(_)) => {
                state.set_slot_wait(ticket.seq);
                return Ok(Step::Yield);
            }
            tokens => {
                let tokens = tokens.and_then(Result::ok);
                match Arc::clone(&pool.permits).try_acquire_owned() {
                    Ok(slot) => {
                        let granted = Granted {
                            slot,
                            tokens,
                            max_tokens: reservation.max_tokens,
                        };
                        let (lease, intact) = pool.lease(granted, holder, priority)?;
                        Step::Leased(lease, Restore { intact, ..restore })
                    }
                    Err(_) if priority == Priority::Interactive => {
                        Step::Queued(Queued::new(pool, tokens, &reservation))
                    }
                    Err(_) => {
                        state.set_slot_wait(ticket.seq);
                        return Ok(Step::Yield);
                    }
                }
            }
        };
        state.set_admitted(ticket.seq, true);
        Ok(step)
    }

    /// A lease from permits granted after queueing, if the model is still the one queued for.
    fn lease_if_current(
        &self,
        id: &str,
        pool: &Arc<SlotPool>,
        granted: Granted,
        holder: &str,
        priority: Priority,
        seq: u64,
    ) -> Result<Option<(LocalLease, Restore)>, String> {
        let mut state = lock(&self.state);
        let current = state
            .loaded
            .get(id)
            .filter(|entry| Arc::ptr_eq(&entry.pool, pool))
            .map(Loaded::restore_handle);
        let Some(restore) = current else {
            state.set_admitted(seq, false);
            return Ok(None);
        };
        let (lease, intact) = pool.lease(granted, holder, priority)?;
        Ok(Some((lease, Restore { intact, ..restore })))
    }
}
