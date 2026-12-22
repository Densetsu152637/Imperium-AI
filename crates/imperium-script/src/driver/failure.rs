//! Ending a run: kills, violations, budgets and the framing of requests and events.

use super::run::{ReadFailure, ScriptRun};
use super::types::{DECODE_BUDGET, MAX_EVENT_BYTES, ScriptError, ScriptEvent};
use monty_proto::decode_frame_with_budget;
use monty_proto::encode_framed_into;
use monty_proto::pb;
use monty_types::ExcType;
use monty_types::MontyException;
use monty_types::OOM_EXIT_CODE;
use std::io;
use std::time::Duration;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

impl ScriptRun {
    /// Counts a suspension; true when it is over `script_suspensions`.
    pub(super) fn count_suspension(&mut self) -> bool {
        self.suspensions += 1;
        self.suspensions > self.limits.suspensions
    }

    /// `AbortFeed` instead of an answer: the program ends with "too many requests".
    pub(super) async fn abort_over_budget(&mut self) -> ScriptEvent {
        let exception = MontyException::new(
            ExcType::RuntimeError,
            Some("the program made too many requests".to_owned()),
        );
        let abort = pb::AbortFeed {
            exception: Some((&exception).into()),
        };
        if self
            .send(pb::client_request::Kind::AbortFeed(abort))
            .await
            .is_ok()
        {
            // The worker's reply ends the turn; its content does not matter, the program is over.
            let _ = self.read_event(self.deadline).await;
        }
        self.end(Err(ScriptError::TooManyRequests)).await
    }

    /// A protocol violation: kill the worker, fail the program.
    pub(super) async fn violation(&mut self, what: &str) -> ScriptEvent {
        self.end(Err(ScriptError::Misbehaved(what.to_owned())))
            .await
    }

    /// The program is over: the worker is killed whatever the outcome.
    pub(super) async fn end(&mut self, result: Result<(), ScriptError>) -> ScriptEvent {
        self.pending = None;
        self.kill_and_wait().await;
        ScriptEvent::Done(result)
    }

    /// Turns a failed read into the program's error, classifying a dead worker.
    pub(super) async fn failure(&mut self, failure: ReadFailure) -> ScriptError {
        match failure {
            ReadFailure::Timeout => ScriptError::Unresponsive,
            ReadFailure::Deadline => ScriptError::WallBudget,
            ReadFailure::Frame(what) => ScriptError::Misbehaved(what),
            ReadFailure::Eof | ReadFailure::Io => {
                // Stopped before the wait reaps the worker, so it never signals a reused id.
                #[cfg(target_os = "macos")]
                let watched_out = self
                    .watchdog
                    .take()
                    .is_some_and(|watchdog| watchdog.tripped());
                let status = timeout(Duration::from_secs(2), self.process.wait())
                    .await
                    .ok()
                    .flatten();
                if status.as_ref().and_then(|status| status.code) == Some(OOM_EXIT_CODE) {
                    return ScriptError::OutOfMemory;
                }
                #[cfg(target_os = "macos")]
                if watched_out {
                    return ScriptError::OutOfMemory;
                }
                let stderr = self.stderr_snapshot().await;
                let status =
                    status.map_or_else(|| "no exit status".to_owned(), |status| status.text);
                ScriptError::Crashed(if stderr.is_empty() {
                    status
                } else {
                    format!("{status}: {stderr}")
                })
            }
        }
    }

    /// True when the `next_until` call in progress has passed its wall deadline.
    pub(super) fn past_deadline(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    pub(super) async fn send(&mut self, kind: pb::client_request::Kind) -> io::Result<()> {
        let request = pb::ClientRequest {
            kind: Some(kind),
            trace_parent: None,
        };
        encode_framed_into(&request, &mut self.send_buf)
            .map_err(|err| io::Error::other(err.to_string()))?;
        let wait = match self.deadline {
            Some(deadline) => self
                .request_timeout
                .min(deadline.saturating_duration_since(Instant::now())),
            None => self.request_timeout,
        };
        let (stdin, frame) = (&mut self.stdin, &self.send_buf);
        timeout(wait, async move {
            stdin.write_all(frame).await?;
            stdin.flush().await
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the worker stopped reading"))??;
        Ok(())
    }

    pub(super) async fn read_event(
        &mut self,
        deadline: Option<Instant>,
    ) -> Result<pb::WorkerEvent, ReadFailure> {
        let stdout = &mut self.stdout;
        let (wait, by_deadline) = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                (self.request_timeout.min(left), left < self.request_timeout)
            }
            None => (self.request_timeout, false),
        };
        let body = timeout(wait, async {
            let mut len = [0_u8; 4];
            stdout.read_exact(&mut len).await?;
            let len = u32::from_le_bytes(len);
            if len > MAX_EVENT_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("an event frame of {len} bytes"),
                ));
            }
            let mut body = vec![0_u8; len as usize];
            stdout.read_exact(&mut body).await?;
            Ok::<_, io::Error>(body)
        })
        .await
        .map_err(|_| {
            if by_deadline {
                ReadFailure::Deadline
            } else {
                ReadFailure::Timeout
            }
        })?
        .map_err(|err| match err.kind() {
            io::ErrorKind::UnexpectedEof => ReadFailure::Eof,
            io::ErrorKind::InvalidData => ReadFailure::Frame(err.to_string()),
            _ => ReadFailure::Io,
        })?;
        decode_frame_with_budget::<pb::WorkerEvent>(&body, DECODE_BUDGET)
            .map_err(|err| ReadFailure::Frame(format!("an undecodable event: {err}")))
    }
}
