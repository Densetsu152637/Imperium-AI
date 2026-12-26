//! Crash recovery for an individual local model.

use std::sync::atomic::AtomicBool;

use imperium_api::LocalFailureReporter;
use tokio::time::Instant;

use super::*;
use crate::residency::device_lost;

const DEVICE_LOSS: &str = "the server reported graphics device loss";
const CRASH_STREAK: Duration = Duration::from_secs(10 * 60);
const GPU_CRASH_WINDOW: Duration = Duration::from_secs(60);
const GPU_CRASH_LIMIT: usize = 3;

#[derive(Debug, Clone, Copy)]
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
             choose Test in Local models or run `imperium models test` with its ID.",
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
}

impl State {
    pub(super) fn recovery_problem(&self, model: &str) -> Option<String> {
        Some(self.crashes.get(model)?.pause?.message(model))
    }

    pub(super) fn record_crash(&mut self, model: &str, entry: &Loaded, exit: &str) {
        let gpu = !entry.cpu_pinned
            && (entry.placement.gpu_layers > 0 || entry.placement.vram_bytes > 0);
        let now = Instant::now();
        let crash = self
            .crashes
            .entry(model.to_owned())
            .or_insert_with(|| Crash {
                at: now,
                streak: 0,
                recent_gpu: VecDeque::new(),
                pause: None,
            });
        crash.streak = if now.duration_since(crash.at) < CRASH_STREAK {
            crash.streak.saturating_add(1)
        } else {
            1
        };
        crash.at = now;
        if !entry.cpu_pinned && device_lost(exit) {
            crash.pause = Some(RecoveryPause::DeviceLost);
        } else if gpu && crash.pause.is_none() {
            crash
                .recent_gpu
                .retain(|at| now.duration_since(*at) < GPU_CRASH_WINDOW);
            crash.recent_gpu.push_back(now);
            if crash.recent_gpu.len() >= GPU_CRASH_LIMIT {
                crash.pause = Some(RecoveryPause::CrashBurst);
            }
        }
    }

    pub(super) fn pause_for_device_loss(&mut self, model: &str) -> String {
        let pause = RecoveryPause::DeviceLost;
        self.crashes.insert(
            model.to_owned(),
            Crash {
                at: Instant::now(),
                streak: 1,
                recent_gpu: VecDeque::new(),
                pause: Some(pause),
            },
        );
        pause.message(model)
    }
}

/// Each server generation owns a distinct signal. A lease on an old one cannot pause its
/// replacement, even if the replacement reuses the same address.
pub(super) struct DeviceFailure {
    reported: Arc<AtomicBool>,
    pub(super) reporter: LocalFailureReporter,
}

impl DeviceFailure {
    pub(super) fn reason(&self) -> Option<&'static str> {
        self.reported.load(Ordering::SeqCst).then_some(DEVICE_LOSS)
    }
}

impl Supervisor {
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
            let pool = &state.loaded.get(&model)?.pool;
            let failure = pool.device_failure.as_ref()?;
            if !Arc::ptr_eq(&current, &failure.reported) {
                return None;
            }
            let pool = Arc::clone(pool);
            let problem = state.pause_for_device_loss(&model);
            current.store(true, Ordering::SeqCst);
            pool.close_admission();
            drop(state);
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
