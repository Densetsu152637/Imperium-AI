//! Compute clock profiles (GPU-CLK; see docs/plans/gpu-clock-profiles.md).
//!
//! Overclocks that are stable in games can crash sustained CUDA work. While at least one GPU job
//! (a local model server, a training run, a media job) is alive, [`GpuProfiles`] has the user's
//! saved *compute* profile selected, and when the last one ends it selects the user's own profile
//! again. It never sets a clock: a [`ProfileBackend`] only selects a profile the user saved in
//! their tuning tool. Everything is off unless `[gpu] enabled` is set with both profiles named.
//!
//! A job holds a [`GpuJob`] for as long as it uses the GPU. The count is shared, so overlapping
//! jobs switch once on the way in and restore once on the way out. A backend or clock-read
//! failure is logged and never fails or delays a job.

use std::fmt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use imperium_config::{GPU_PROFILE_SLOTS, GpuBackend, GpuSettings};

use crate::supervisor::{
    KvTokensFuture, LaunchFuture, LaunchSpec, Launcher, Server, SlotFuture, SpeculatingFuture,
    StopFuture,
};

/// How long a profile switch may take before the backend process is killed.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(10);

/// Selects one of the user's saved clock profiles. Implementations must not change clocks any
/// other way.
pub trait ProfileBackend: Send + Sync + fmt::Debug {
    /// Selects saved profile `profile` (1 to 5).
    fn select(&self, profile: u8) -> Result<(), String>;
}

/// MSI Afterburner: `MSIAfterburner.exe -ProfileN` selects saved profile N in the running
/// instance. The executable is started directly with one argument, never through a shell.
#[derive(Debug, Clone)]
pub struct Afterburner {
    path: PathBuf,
}

impl Afterburner {
    pub fn new(path: PathBuf) -> Self {
        Afterburner { path }
    }

    /// The argument that selects `profile`.
    pub fn argument(profile: u8) -> String {
        format!("-Profile{profile}")
    }
}

impl ProfileBackend for Afterburner {
    fn select(&self, profile: u8) -> Result<(), String> {
        if !GPU_PROFILE_SLOTS.contains(&profile) {
            return Err(format!("profile {profile} is not between 1 and 5"));
        }
        let mut command = Command::new(&self.path);
        command
            .arg(Self::argument(profile))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", self.path.display()))?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => return Err(format!("Afterburner exited with {status}")),
                Ok(None) if started.elapsed() >= SWITCH_TIMEOUT => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Afterburner did not answer in time".into());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(format!("waiting for Afterburner: {e}")),
            }
        }
    }
}

/// The highest graphics clock a GPU reports (MHz).
pub trait ClockReader: Send + Sync + fmt::Debug {
    /// `None` when there is no reading (no `nvidia-smi`, or it failed).
    fn max_graphics_mhz(&self) -> Option<u32>;
}

/// Reads `nvidia-smi --query-gpu=clocks.max.sm`, the highest boost clock the driver will use,
/// which includes a user's offsets.
#[derive(Debug, Clone, Copy, Default)]
pub struct NvidiaSmiClocks;

impl ClockReader for NvidiaSmiClocks {
    fn max_graphics_mhz(&self) -> Option<u32> {
        let out = crate::gpu::run_tool(
            "nvidia-smi",
            &["--query-gpu=clocks.max.sm", "--format=csv,noheader,nounits"],
        )?;
        parse_max_clock(&out)
    }
}

/// The largest number among `nvidia-smi` rows (one per GPU); `[N/A]` rows are skipped.
fn parse_max_clock(csv: &str) -> Option<u32> {
    csv.lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .max()
}

/// Whether `reading` is above `ceiling`.
fn above(reading: Option<u32>, ceiling: Option<u32>) -> Option<u32> {
    match (reading, ceiling) {
        (Some(mhz), Some(max)) if mhz > max => Some(mhz),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct State {
    jobs: usize,
    /// The compute profile is selected and the user's has not been restored yet.
    switched: bool,
    /// The last clock reading above the ceiling, for status.
    last_warning: Option<u32>,
}

/// Counts GPU jobs and switches profiles on the first start and the last stop.
pub struct GpuProfiles {
    settings: GpuSettings,
    backend: Box<dyn ProfileBackend>,
    clocks: Box<dyn ClockReader>,
    state: Mutex<State>,
}

impl fmt::Debug for GpuProfiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GpuProfiles")
            .field("switching", &self.settings.switching())
            .field("state", &*self.state())
            .finish_non_exhaustive()
    }
}

impl GpuProfiles {
    /// Built from `[gpu]` with the real backend and `nvidia-smi`.
    pub fn from_settings(settings: &GpuSettings) -> Arc<Self> {
        let backend: Box<dyn ProfileBackend> = match settings.backend {
            GpuBackend::Afterburner => {
                Box::new(Afterburner::new(settings.afterburner_path.clone()))
            }
        };
        Self::new(settings.clone(), backend, Box::new(NvidiaSmiClocks))
    }

    pub fn new(
        settings: GpuSettings,
        backend: Box<dyn ProfileBackend>,
        clocks: Box<dyn ClockReader>,
    ) -> Arc<Self> {
        if settings.enabled && !settings.switching() {
            tracing::warn!(
                "[gpu] is enabled but compute_profile and restore_profile are not both 1 to 5; \
                 profiles will not be switched"
            );
        }
        Arc::new(GpuProfiles {
            settings,
            backend,
            clocks,
            state: Mutex::new(State::default()),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether profile switching is on.
    pub fn switching(&self) -> bool {
        self.settings.switching()
    }

    /// GPU jobs alive now.
    pub fn jobs(&self) -> usize {
        self.state().jobs
    }

    /// Whether the compute profile is selected now.
    pub fn compute_selected(&self) -> bool {
        self.state().switched
    }

    /// The clock (MHz) that last read above `max_clock_mhz`, if the latest reading did.
    pub fn last_warning(&self) -> Option<u32> {
        self.state().last_warning
    }

    /// Registers a GPU job. On the first one, selects the compute profile (blocking for at most
    /// [`SWITCH_TIMEOUT`]; call from a blocking context). Hold the result while the job runs.
    pub fn acquire(self: &Arc<Self>) -> GpuJob {
        let mut state = self.state();
        state.jobs += 1;
        if self.settings.switching() {
            if state.jobs == 1 && !state.switched {
                self.switch(&mut state);
            }
            self.read_clocks(&mut state);
        }
        GpuJob {
            profiles: Arc::clone(self),
        }
    }

    fn switch(&self, state: &mut State) {
        let profile = self.settings.compute_profile.unwrap_or_default();
        match self.backend.select(profile) {
            Ok(()) => {
                state.switched = true;
                tracing::info!(profile, "selected the GPU compute profile");
            }
            Err(error) => {
                tracing::warn!(profile, %error, "could not select the GPU compute profile");
            }
        }
    }

    /// Reads the clocks before a job and warns when they are above the ceiling.
    fn read_clocks(&self, state: &mut State) {
        let reading = self.clocks.max_graphics_mhz();
        state.last_warning = above(reading, self.settings.max_clock_mhz);
        if let Some(mhz) = state.last_warning {
            tracing::warn!(
                mhz,
                ceiling = ?self.settings.max_clock_mhz,
                "GPU clocks are above the configured ceiling; sustained compute may be unstable"
            );
        }
    }

    fn release(&self) {
        let mut state = self.state();
        state.jobs = state.jobs.saturating_sub(1);
        if state.jobs == 0 && state.switched {
            let profile = self.settings.restore_profile.unwrap_or_default();
            match self.backend.select(profile) {
                Ok(()) => {
                    state.switched = false;
                    tracing::info!(profile, "restored the user's GPU profile");
                }
                Err(error) => {
                    // Keep `switched`, so the next job's start does not hide the failure.
                    tracing::warn!(profile, %error, "could not restore the user's GPU profile");
                }
            }
        }
    }
}

/// A GPU job's hold on the compute profile; dropping it is the job stopping.
#[derive(Debug)]
pub struct GpuJob {
    profiles: Arc<GpuProfiles>,
}

impl Drop for GpuJob {
    fn drop(&mut self) {
        self.profiles.release();
    }
}

/// A [`Launcher`] that counts each GPU-using model server as a [`GpuJob`] for as long as the
/// server lives. Servers that run on the CPU alone ([`LaunchSpec::cpu_only`]) are not counted.
#[derive(Debug)]
pub struct GpuAccountingLauncher {
    inner: Arc<dyn Launcher>,
    profiles: Arc<GpuProfiles>,
}

impl GpuAccountingLauncher {
    pub fn new(inner: Arc<dyn Launcher>, profiles: Arc<GpuProfiles>) -> Self {
        GpuAccountingLauncher { inner, profiles }
    }
}

impl Launcher for GpuAccountingLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(async move {
            if spec.cpu_only || !self.profiles.switching() {
                return self.inner.launch(spec).await;
            }
            // The profile is selected before the model loads, so it never loads on the old one.
            let profiles = Arc::clone(&self.profiles);
            let job = tokio::task::spawn_blocking(move || profiles.acquire())
                .await
                .map_err(|e| format!("GPU profile switch failed: {e}"))?;
            // On a failed launch `job` drops here, restoring the user's profile.
            let inner = self.inner.launch(spec).await?;
            Ok(Box::new(GpuServer { inner, _job: job }) as Box<dyn Server>)
        })
    }

    fn slot_dir(&self) -> Option<PathBuf> {
        self.inner.slot_dir()
    }
}

/// A server that holds its [`GpuJob`] until it is dropped (the server goes first).
struct GpuServer {
    inner: Box<dyn Server>,
    _job: GpuJob,
}

impl Server for GpuServer {
    fn base_url(&self) -> &str {
        self.inner.base_url()
    }

    fn pid(&self) -> Option<u32> {
        self.inner.pid()
    }

    fn exited(&self) -> Option<String> {
        self.inner.exited()
    }

    fn save_slot<'a>(&'a self, slot: u32, file: &'a str) -> SlotFuture<'a> {
        self.inner.save_slot(slot, file)
    }

    fn restore_slot<'a>(&'a self, slot: u32, file: &'a str) -> SlotFuture<'a> {
        self.inner.restore_slot(slot, file)
    }

    fn erase_slot(&self, slot: u32) -> SlotFuture<'_> {
        self.inner.erase_slot(slot)
    }

    fn speculating(&self) -> SpeculatingFuture<'_> {
        self.inner.speculating()
    }

    fn kv_tokens(&self) -> KvTokensFuture<'_> {
        self.inner.kv_tokens()
    }

    fn stop(&self) -> StopFuture<'_> {
        self.inner.stop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct Fake {
        calls: Mutex<Vec<u8>>,
        fail: Mutex<bool>,
    }

    impl ProfileBackend for Arc<Fake> {
        fn select(&self, profile: u8) -> Result<(), String> {
            if *self.fail.lock().unwrap() {
                return Err("down".into());
            }
            self.calls.lock().unwrap().push(profile);
            Ok(())
        }
    }

    #[derive(Debug)]
    struct Clock(Option<u32>);

    impl ClockReader for Clock {
        fn max_graphics_mhz(&self) -> Option<u32> {
            self.0
        }
    }

    fn settings(enabled: bool) -> GpuSettings {
        GpuSettings {
            enabled,
            compute_profile: Some(1),
            restore_profile: Some(3),
            max_clock_mhz: Some(2800),
            ..GpuSettings::default()
        }
    }

    fn profiles(settings: GpuSettings, clock: Option<u32>) -> (Arc<GpuProfiles>, Arc<Fake>) {
        let fake = Arc::new(Fake::default());
        let p = GpuProfiles::new(
            settings,
            Box::new(Arc::clone(&fake)),
            Box::new(Clock(clock)),
        );
        (p, fake)
    }

    fn calls(fake: &Fake) -> Vec<u8> {
        fake.calls.lock().unwrap().clone()
    }

    #[test]
    fn switching_is_off_by_default() {
        assert!(!GpuSettings::default().switching());
        let (p, fake) = profiles(GpuSettings::default(), Some(3000));
        let job = p.acquire();
        assert_eq!(p.jobs(), 1);
        drop(job);
        assert!(calls(&fake).is_empty());
        assert_eq!(p.last_warning(), None);
    }

    #[test]
    fn disabled_settings_never_switch_even_with_profiles_named() {
        let (p, fake) = profiles(settings(false), None);
        drop(p.acquire());
        assert!(calls(&fake).is_empty());
    }

    #[test]
    fn enabled_without_both_profiles_does_not_switch() {
        for (compute, restore) in [(None, Some(2)), (Some(1), None), (Some(1), Some(9))] {
            let s = GpuSettings {
                enabled: true,
                compute_profile: compute,
                restore_profile: restore,
                ..GpuSettings::default()
            };
            let (p, fake) = profiles(s, None);
            drop(p.acquire());
            assert!(calls(&fake).is_empty(), "{compute:?} {restore:?}");
        }
    }

    #[test]
    fn first_job_selects_compute_and_last_job_restores() {
        let (p, fake) = profiles(settings(true), None);
        let a = p.acquire();
        assert_eq!(calls(&fake), [1]);
        assert!(p.compute_selected());
        let b = p.acquire();
        assert_eq!(calls(&fake), [1], "a second job does not switch again");
        drop(a);
        assert_eq!(calls(&fake), [1], "one job still running");
        assert!(p.compute_selected());
        drop(b);
        assert_eq!(calls(&fake), [1, 3]);
        assert!(!p.compute_selected());
        assert_eq!(p.jobs(), 0);
        // A later job switches again.
        drop(p.acquire());
        assert_eq!(calls(&fake), [1, 3, 1, 3]);
    }

    #[test]
    fn a_failed_switch_does_not_fail_the_job_or_restore() {
        let (p, fake) = profiles(settings(true), None);
        *fake.fail.lock().unwrap() = true;
        let job = p.acquire();
        assert_eq!(p.jobs(), 1);
        assert!(!p.compute_selected());
        *fake.fail.lock().unwrap() = false;
        drop(job);
        assert!(
            calls(&fake).is_empty(),
            "nothing was changed, so nothing is restored"
        );
    }

    #[test]
    fn a_failed_restore_is_retried_on_the_next_last_stop() {
        let (p, fake) = profiles(settings(true), None);
        let job = p.acquire();
        *fake.fail.lock().unwrap() = true;
        drop(job);
        assert!(p.compute_selected());
        *fake.fail.lock().unwrap() = false;
        drop(p.acquire());
        assert_eq!(calls(&fake), [1, 3], "the retried stop restores once");
        assert!(!p.compute_selected());
    }

    #[test]
    fn clocks_above_the_ceiling_are_reported_before_the_job() {
        let (p, _) = profiles(settings(true), Some(3100));
        let _job = p.acquire();
        assert_eq!(p.last_warning(), Some(3100));
        let (p, _) = profiles(settings(true), Some(2800));
        let _job = p.acquire();
        assert_eq!(p.last_warning(), None);
        let (p, _) = profiles(settings(true), None);
        let _job = p.acquire();
        assert_eq!(p.last_warning(), None);
    }

    #[test]
    fn nvidia_smi_rows_parse_to_the_highest_clock() {
        assert_eq!(parse_max_clock("3090\n2800\n"), Some(3090));
        assert_eq!(parse_max_clock("[N/A]\n2100\n"), Some(2100));
        assert_eq!(parse_max_clock("[N/A]\n"), None);
        assert_eq!(parse_max_clock(""), None);
    }

    #[test]
    fn afterburner_selects_with_a_single_profile_argument() {
        assert_eq!(Afterburner::argument(2), "-Profile2");
        let backend = Afterburner::new(PathBuf::from("does-not-exist-afterburner"));
        assert!(backend.select(0).is_err());
        assert!(backend.select(6).is_err());
        assert!(backend.select(1).unwrap_err().contains("cannot start"));
    }

    #[derive(Debug)]
    struct FakeLauncher {
        fail: bool,
    }

    struct FakeServer;

    impl Server for FakeServer {
        fn base_url(&self) -> &str {
            "http://fake/v1"
        }
    }

    impl Launcher for FakeLauncher {
        fn launch<'a>(&'a self, _: &'a LaunchSpec) -> LaunchFuture<'a> {
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err("no start".into())
                } else {
                    Ok(Box::new(FakeServer) as Box<dyn Server>)
                }
            })
        }
    }

    fn launch_spec(cpu_only: bool) -> LaunchSpec {
        LaunchSpec {
            backend: Arc::new(crate::backend::LlamaCpp::default()),
            format: crate::scan::Format::Gguf,
            model_id: "m".into(),
            model_path: PathBuf::from("m.gguf"),
            mmproj: None,
            context: 4096,
            pool_tokens: 4096,
            slots: 1,
            gpu_layers: 99,
            cpu_moe_layers: 0,
            cpu_only,
            cache_type_k: "f16".into(),
            cache_type_v: "f16".into(),
            flash_attn: "auto".into(),
            cache_ram_mb: 0,
            slot_save_path: None,
            gpu_memory_utilization: 0.0,
            draft: None,
            extra_args: Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_gpu_model_server_holds_the_compute_profile_while_it_lives() {
        let (p, fake) = profiles(settings(true), None);
        let launcher =
            GpuAccountingLauncher::new(Arc::new(FakeLauncher { fail: false }), Arc::clone(&p));
        let a = launcher.launch(&launch_spec(false)).await.unwrap();
        let b = launcher.launch(&launch_spec(false)).await.unwrap();
        assert_eq!((p.jobs(), calls(&fake)), (2, vec![1]));
        drop(a);
        assert_eq!(calls(&fake), [1]);
        drop(b);
        assert_eq!((p.jobs(), calls(&fake)), (0, vec![1, 3]));
    }

    #[tokio::test]
    async fn cpu_only_servers_and_failed_launches_leave_the_profile_alone() {
        let (p, fake) = profiles(settings(true), None);
        let launcher =
            GpuAccountingLauncher::new(Arc::new(FakeLauncher { fail: false }), Arc::clone(&p));
        let cpu = launcher.launch(&launch_spec(true)).await.unwrap();
        assert!(calls(&fake).is_empty());
        drop(cpu);
        let failing =
            GpuAccountingLauncher::new(Arc::new(FakeLauncher { fail: true }), Arc::clone(&p));
        assert!(failing.launch(&launch_spec(false)).await.is_err());
        assert_eq!(
            (p.jobs(), calls(&fake)),
            (0, vec![1, 3]),
            "restored after the failure"
        );
    }

    #[tokio::test]
    async fn a_disabled_launcher_never_touches_the_backend() {
        let (p, fake) = profiles(settings(false), None);
        let launcher = GpuAccountingLauncher::new(Arc::new(FakeLauncher { fail: false }), p);
        drop(launcher.launch(&launch_spec(false)).await.unwrap());
        assert!(calls(&fake).is_empty());
    }
}
