//! Crash recovery for an individual local model.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use imperium_api::LocalFailureReporter;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::*;
use crate::residency::device_lost;

const DEVICE_LOSS: &str = "the server reported graphics device loss";
const STORAGE_UNAVAILABLE: &str = "Automatic local loading is paused because the GPU recovery journal could not be read. Restore the journal (gpu-recovery/paused.json under the data directory) while the daemon is stopped.";
const STORAGE_WRITE_FAILED: &str = "The change to the GPU recovery journal could not be saved. The live pause is still active. Restore access to the journal before relying on a restart.";
const CRASH_STREAK: Duration = Duration::from_secs(10 * 60);
const GPU_CRASH_WINDOW: Duration = Duration::from_secs(60);
const GPU_CRASH_LIMIT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RecoveryPause {
    DeviceLost,
    CrashBurst,
}

impl RecoveryPause {
    fn cause(self) -> &'static str {
        match self {
            Self::DeviceLost => DEVICE_LOSS,
            Self::CrashBurst => "the GPU server crashed three times within one minute",
        }
    }

    fn message(self, model: &str) -> String {
        format!(
            "Automatic loading of {model} is paused because {}. Once the GPU is ready, \
             choose Test in Local models or run `imperium models test` from your own terminal. \
             In server mode, an operator must clear this model's entry in the GPU recovery \
             journal (gpu-recovery/paused.json under the data directory) while the daemon is stopped.",
            self.cause()
        )
    }
}

/// A model's transient backoff, recent GPU crashes and any manual restart requirement.
pub(super) struct Crash {
    pub(super) at: Instant,
    pub(super) streak: u32,
    recent_gpu: VecDeque<Instant>,
    pub(super) pause: Option<RecoveryPause>,
    storage_failed: bool,
}

impl Crash {
    fn new(at: Instant) -> Self {
        Self {
            at,
            streak: 0,
            recent_gpu: VecDeque::new(),
            pause: None,
            storage_failed: false,
        }
    }

    fn note_gpu_exit(&mut self, now: Instant) -> bool {
        if self.pause.is_some() {
            return false;
        }
        self.recent_gpu
            .retain(|at| now.duration_since(*at) < GPU_CRASH_WINDOW);
        self.recent_gpu.push_back(now);
        if self.recent_gpu.len() < GPU_CRASH_LIMIT {
            return false;
        }
        self.pause = Some(RecoveryPause::CrashBurst);
        true
    }
}

impl State {
    pub(super) fn recovery_problem(&self, model: &str) -> Option<String> {
        if self.recovery_storage.unavailable() {
            return Some(STORAGE_UNAVAILABLE.to_owned());
        }
        let crash = self.crashes.get(model)?;
        let mut message = crash.pause?.message(model);
        if crash.storage_failed {
            message.push(' ');
            message.push_str(STORAGE_WRITE_FAILED);
        }
        Some(message)
    }

    pub(super) fn authorize_boot(&self, model: &str, mode: AcquireMode) -> Result<bool, String> {
        match self.recovery_problem(model) {
            Some(_) if mode == AcquireMode::UserTest && !self.recovery_storage.unavailable() => {
                Ok(true)
            }
            Some(problem) => Err(problem),
            None => Ok(false),
        }
    }

    fn save_pause(&mut self, model: &str, pause: Option<RecoveryPause>) -> Result<(), String> {
        // Keep the recovery transition and its durability in order. This runs only when a pause
        // is entered or cleared, never on the healthy inference admission path.
        let saved = self.recovery_storage.save(model, pause);
        if let Some(crash) = self.crashes.get_mut(model) {
            crash.storage_failed = saved.is_err();
        }
        saved.map_err(|error| {
            tracing::warn!(model, kind = ?error.kind(), "could not save the GPU recovery journal");
            STORAGE_WRITE_FAILED.to_owned()
        })
    }

    pub(super) fn record_crash(&mut self, model: &str, entry: &Loaded, exit: &str) {
        let gpu = uses_gpu(entry.cpu_pinned, &entry.placement);
        let now = Instant::now();
        let crash = self
            .crashes
            .entry(model.to_owned())
            .or_insert_with(|| Crash::new(now));
        crash.streak = if now.duration_since(crash.at) < CRASH_STREAK {
            crash.streak.saturating_add(1)
        } else {
            1
        };
        crash.at = now;
        if !entry.cpu_pinned && device_lost(exit) {
            self.pause_for_device_loss(model);
        } else if gpu && crash.note_gpu_exit(now) {
            let _ = self.save_pause(model, Some(RecoveryPause::CrashBurst));
        }
    }

    /// Checks again after evictions, when starting the next generation. A report can have
    /// arrived from the retired generation while the victims were being stopped.
    pub(super) fn begin_boot(&mut self, model: &str, mode: AcquireMode) -> Result<(), String> {
        self.authorize_boot(model, mode)?;
        self.device_generations.remove(model);
        Ok(())
    }

    /// Publishes residency and any successful recovery as one state transition.
    pub(super) fn publish_load(
        &mut self,
        id: &str,
        call: u64,
        mode: AcquireMode,
        loaded: Loaded,
        seconds: f64,
    ) -> Result<(), String> {
        if mode == AcquireMode::UserTest
            && self
                .crashes
                .get(id)
                .is_some_and(|crash| crash.pause.is_some())
        {
            self.save_pause(id, None)?;
            self.crashes.remove(id);
        }
        self.load_seconds.insert(id.to_owned(), seconds);
        self.set_admitted(call, true);
        if let Some(failure) = &loaded.pool.device_failure {
            self.device_generations.insert(
                id.to_owned(),
                DeviceGeneration {
                    reported: Arc::downgrade(&failure.reported),
                    pool: Arc::downgrade(&loaded.pool),
                },
            );
        }
        self.loaded.insert(id.to_owned(), loaded);
        Ok(())
    }

    pub(super) fn record_startup_exit(&mut self, model: &str) {
        let now = Instant::now();
        let should_save = self
            .crashes
            .entry(model.to_owned())
            .or_insert_with(|| Crash::new(now))
            .note_gpu_exit(now);
        if should_save {
            let _ = self.save_pause(model, Some(RecoveryPause::CrashBurst));
        }
    }

    pub(super) fn pause_for_device_loss(&mut self, model: &str) -> String {
        let pause = RecoveryPause::DeviceLost;
        let crash = self
            .crashes
            .entry(model.to_owned())
            .or_insert_with(|| Crash::new(Instant::now()));
        let should_save = crash.pause != Some(pause) || crash.storage_failed;
        crash.pause = Some(pause);
        if should_save {
            let _ = self.save_pause(model, Some(pause));
        }
        self.recovery_problem(model)
            .unwrap_or_else(|| pause.message(model))
    }
}

pub(super) fn uses_gpu(cpu_pinned: bool, placement: &Placement) -> bool {
    !cpu_pinned && (placement.gpu_layers > 0 || placement.vram_bytes > 0)
}

/// Each server generation owns a distinct signal. A lease on an old one cannot pause its
/// replacement, even if the replacement reuses the same address.
pub(super) struct DeviceFailure {
    reported: Arc<AtomicBool>,
    pub(super) reporter: LocalFailureReporter,
}

pub(super) struct DeviceGeneration {
    reported: Weak<AtomicBool>,
    pool: Weak<SlotPool>,
}

impl DeviceFailure {
    pub(super) fn reason(&self) -> Option<&'static str> {
        self.reported.load(Ordering::SeqCst).then_some(DEVICE_LOSS)
    }
}

impl Supervisor {
    /// Loads the daemon's recovery journal before admitting requests. If it cannot be verified,
    /// model starts stay blocked for this supervisor until the operator repairs it.
    pub fn use_recovery_store(&self, data: &Path) {
        let mut state = lock(&self.state);
        if !matches!(state.recovery_storage, RecoveryStorage::Volatile) {
            return;
        }
        match RecoveryStore::open(data) {
            Ok(store) => {
                let now = Instant::now();
                for (model, reason) in store.records() {
                    let mut crash = Crash::new(now);
                    crash.pause = Some(*reason);
                    state.crashes.insert(model.clone(), crash);
                }
                state.recovery_storage = RecoveryStorage::Ready(store);
            }
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), "could not read the GPU recovery journal");
                state.recovery_storage = RecoveryStorage::Unavailable;
            }
        }
    }

    pub(super) fn device_failure(&self, model: &str) -> DeviceFailure {
        let supervisor = self.me.clone();
        let model = model.to_owned();
        let reported = Arc::new(AtomicBool::new(false));
        let current = Arc::clone(&reported);
        let reporter = Arc::new(move |error: &str| {
            if !device_lost(error) {
                return None;
            }
            let supervisor = supervisor.upgrade()?;
            let mut state = lock(&supervisor.state);
            let generation = state.device_generations.get(&model)?;
            if !Weak::ptr_eq(&Arc::downgrade(&current), &generation.reported) {
                return None;
            }
            let pool = generation.pool.upgrade();
            let retired = !state.loaded.contains_key(&model);
            let first = !current.swap(true, Ordering::SeqCst);
            let problem = state.pause_for_device_loss(&model);
            if let Some(pool) = pool {
                pool.close_admission();
            }
            drop(state);
            if retired && first {
                supervisor.record(
                    Move::done(
                        Action::Pause {
                            model: model.clone(),
                        },
                        Reason::Crashed,
                    )
                    .detail(problem.clone()),
                );
            }
            supervisor.changed.notify_waiters();
            Some(problem)
        });
        DeviceFailure { reported, reporter }
    }

    /// Why automatic loading is paused and how the user can retry it, if it is paused.
    pub fn recovery_problem(&self, model: &str) -> Option<String> {
        lock(&self.state).recovery_problem(model)
    }
}
