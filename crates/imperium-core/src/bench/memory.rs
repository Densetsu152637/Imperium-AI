//! Peak memory sampled while a model runs.

use super::*;

/// The most memory the model's server process held.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Peak {
    pub ram: Option<u64>,
    pub vram: Option<u64>,
}

impl Peak {
    /// Keeps the higher of the peak so far and this sample, for RAM and for VRAM.
    pub(crate) fn add(&mut self, process: &ProcessSample) {
        self.ram = self.ram.max(Some(process.ram_bytes));
        if let Some(vram) = process.vram_bytes {
            self.vram = self.vram.max(Some(vram));
        }
    }
}

/// Reads the model's server process's memory every [`MEMORY_INTERVAL`], from before the model
/// loads until its prompts are done; the process is found by the model's id each time.
pub(super) struct MemoryWatch {
    peak: Arc<Mutex<Peak>>,
    task: JoinHandle<()>,
}

impl MemoryWatch {
    pub(super) fn start(supervisor: Arc<Supervisor>, model: String) -> Self {
        let peak = Arc::new(Mutex::new(Peak::default()));
        let shared = Arc::clone(&peak);
        let task = tokio::spawn(async move {
            let mut probe = SystemProbe::new();
            // A restarted server is a different process: its peak is its own.
            let mut watched: Option<u32> = None;
            loop {
                let pid = supervisor
                    .loaded()
                    .into_iter()
                    .find(|loaded| loaded.model_id == model)
                    .and_then(|loaded| loaded.pid);
                if let Some(pid) = pid {
                    if watched != Some(pid) {
                        *shared.lock().unwrap_or_else(PoisonError::into_inner) = Peak::default();
                        watched = Some(pid);
                    }
                    let Ok((returned, sample)) = tokio::task::spawn_blocking(move || {
                        let sample = probe.sample(&[pid]);
                        (probe, sample)
                    })
                    .await
                    else {
                        return;
                    };
                    probe = returned;
                    if let Some(process) =
                        sample.processes.iter().find(|process| process.pid == pid)
                    {
                        shared
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .add(process);
                    }
                }
                tokio::time::sleep(MEMORY_INTERVAL).await;
            }
        });
        MemoryWatch { peak, task }
    }

    pub(super) fn finish(self) -> Peak {
        *self.peak.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for MemoryWatch {
    fn drop(&mut self) {
        self.task.abort();
    }
}
