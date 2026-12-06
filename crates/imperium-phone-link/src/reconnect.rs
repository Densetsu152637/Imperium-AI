use std::time::Duration;

use imperium_protocol::methods::Peer;
use ring::rand::{SecureRandom, SystemRandom};

use crate::connection::Connection;
use crate::credential::Credential;
use crate::error::LinkError;
use crate::transport::Transport;

/// Capped exponential backoff with jitter.
#[derive(Debug, Clone)]
pub struct Backoff {
    /// The wait before the first retry.
    pub initial: Duration,
    /// No wait is longer than this.
    pub cap: Duration,
    /// The share of each wait that may be shaved off at random (0 for none, 1 for up to all).
    /// A value outside `[0, 1]` is clamped into it; a NaN or infinite one counts as 0.
    pub jitter: f64,
    /// Give up after this many failed attempts (`None` never gives up).
    pub max_attempts: Option<u32>,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff {
            initial: Duration::from_millis(500),
            cap: Duration::from_secs(30),
            jitter: 0.5,
            max_attempts: None,
        }
    }
}

impl Backoff {
    /// The wait before retry number `retry` (0 for the first), given a random `unit` in `[0, 1]`.
    /// The wait doubles each retry up to the cap; jitter only shortens it, so the cap holds.
    /// Never panics: a negative jitter or unit counts as 0, one above 1 as 1, and a NaN or
    /// infinite one as 0, so the result is always a finite wait no longer than the cap.
    pub fn delay(&self, retry: u32, unit: f64) -> Duration {
        let doubled = self
            .initial
            .saturating_mul(1u32 << retry.min(31))
            .min(self.cap);
        // `clamp` passes a NaN through, and `mul_f64` panics on one: treat a non-finite value
        // as none before clamping.
        let finite = |value: f64| if value.is_finite() { value } else { 0.0 };
        let shaved = finite(self.jitter).clamp(0.0, 1.0) * finite(unit).clamp(0.0, 1.0);
        if shaved <= 0.0 {
            return doubled;
        }
        // Near `Duration::MAX` the round trip through `f64` can overflow; keep the unshaved wait
        // then rather than panic.
        Duration::try_from_secs_f64(doubled.as_secs_f64() * (1.0 - shaved))
            .map_or(doubled, |shortened| shortened.min(doubled))
    }
}

/// A random number in `[0, 1)` from the operating system, for [`connect_with_retry`]'s jitter.
pub fn random_unit() -> f64 {
    let mut bytes = [0u8; 8];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        return 0.5;
    }
    (u64::from_le_bytes(bytes) >> 11) as f64 / (1u64 << 53) as f64
}

/// Opens a [`Connection`] to `computer` with the stored token, retrying what could succeed on a
/// later attempt (a network failure, a timeout) after a backoff wait, and stopping at once on
/// what never will: no stored token, a refused token, a changed key, a bad handshake signature,
/// an HTTP 4xx answer other than 408 and 429 (those two are retried), an incompatible protocol. `random` supplies each jitter unit in `[0, 1]`; pass
/// [`random_unit`] in production.
pub async fn connect_with_retry(
    transport: &dyn Transport,
    credentials: &dyn Credential,
    computer: &str,
    client: &Peer,
    backoff: &Backoff,
    random: &mut dyn FnMut() -> f64,
) -> Result<Connection, LinkError> {
    let token = credentials
        .load(computer)
        .map_err(|error| LinkError::Credential(error.0))?
        .ok_or(LinkError::NotPaired)?;
    let mut failures = 0u32;
    loop {
        match Connection::open(transport, &token, client.clone()).await {
            Ok(connection) => return Ok(connection),
            Err(error) if error.is_retryable() => {
                if backoff
                    .max_attempts
                    .is_some_and(|limit| failures + 1 >= limit)
                {
                    return Err(error);
                }
                tokio::time::sleep(backoff.delay(failures, random())).await;
                failures = failures.saturating_add(1);
            }
            Err(error) => return Err(error),
        }
    }
}
