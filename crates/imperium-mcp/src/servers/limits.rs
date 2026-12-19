//! The sampler a server's tool call is allowed, bounded per call.

use crate::sampling::MAX_REQUESTS_PER_CALL;
use imperium_api::{Sampler, SamplingFuture, SamplingRequest};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// The sampler for one tool call: a few requests at most, and none after one was declined or
/// failed.
pub(super) struct Limited<'a> {
    pub(super) inner: &'a dyn Sampler,
    pub(super) asked: AtomicUsize,
    pub(super) stopped: AtomicBool,
}

impl Sampler for Limited<'_> {
    fn sample<'a>(&'a self, request: SamplingRequest) -> SamplingFuture<'a> {
        Box::pin(async move {
            if self.stopped.load(Ordering::SeqCst) {
                return Err(
                    "sampling was stopped for this call after an earlier request was \
                            declined or failed"
                        .into(),
                );
            }
            if self.asked.fetch_add(1, Ordering::SeqCst) >= MAX_REQUESTS_PER_CALL {
                self.stopped.store(true, Ordering::SeqCst);
                return Err(format!(
                    "at most {MAX_REQUESTS_PER_CALL} sampling requests are allowed per tool call"
                ));
            }
            let reply = self.inner.sample(request).await;
            if reply.is_err() {
                self.stopped.store(true, Ordering::SeqCst);
            }
            reply
        })
    }
}

/// How often a server a cap stopped is started again, and over what time: the next call after a
/// stop starts it, at most this many times in this window, and then it stays failed until the
/// session starts it again.
pub(super) const RESTARTS: usize = 3;
pub(super) const RESTART_WINDOW: Duration = Duration::from_secs(10 * 60);
