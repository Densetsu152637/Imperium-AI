//! Reading the worker's events and holding them to the allowlist.

use super::run::{Pending, ScriptRun};
use super::types::{Call, MAX_PINGS, ScriptError, ScriptEvent};
use monty_proto::ext_result_to_proto;
use monty_proto::pb;
use monty_proto::pb::worker_event::Kind;
use monty_types::ExcType;
use monty_types::ExtFunctionResult;
use monty_types::MontyException;
use std::time::Instant;

impl ScriptRun {
    /// The program's next event. After `NameLookup` or `Call`, answer before calling again.
    /// Each wait for the worker is bounded by `request_timeout` but the call as a whole is not
    /// (it answers `OsCall`s and pings inside), so the engine should use
    /// [`next_until`](Self::next_until) with the program's wall deadline.
    pub async fn next(&mut self) -> ScriptEvent {
        self.next_until(None).await
    }

    /// As [`next`](Self::next), but the program ends with [`ScriptError::WallBudget`] and its
    /// worker is killed when `deadline` passes before an event the host must handle arrives. The
    /// engine passes the program's wall-clock deadline; time the host spends answering
    /// calls between `next` calls is its own to account for.
    pub async fn next_until(&mut self, deadline: Option<Instant>) -> ScriptEvent {
        self.deadline = deadline;
        let event = self.next_inner(deadline).await;
        self.deadline = None;
        event
    }

    pub(super) async fn next_inner(&mut self, deadline: Option<Instant>) -> ScriptEvent {
        if self.finished {
            return ScriptEvent::Done(Err(ScriptError::Misuse(
                "the program has already ended".to_owned(),
            )));
        }
        if self.pending.is_some() {
            return self
                .end(Err(ScriptError::Misuse(
                    "the previous suspension was not answered".to_owned(),
                )))
                .await;
        }
        let mut pings = 0_u32;
        loop {
            // Checked before every read: the timeout in `read_event` polls the read first, so a
            // worker that keeps writing frames would otherwise still be read after the deadline.
            if self.past_deadline() {
                return self.end(Err(ScriptError::WallBudget)).await;
            }
            let event = match self.read_event(deadline).await {
                Ok(event) => event,
                Err(failure) => {
                    let error = self.failure(failure).await;
                    return self.end(Err(error)).await;
                }
            };
            let Some(kind) = event.kind else {
                return self.violation("an event of no known kind").await;
            };
            if let Some(event) = self.handle(kind, &mut pings).await {
                return event;
            }
        }
    }

    /// Acts on one worker event: the event the host must handle, or `None` to read the next.
    async fn handle(&mut self, kind: Kind, pings: &mut u32) -> Option<ScriptEvent> {
        Some(match kind {
            Kind::Print(print) => ScriptEvent::Print(
                print
                    .segments
                    .iter()
                    .map(|segment| segment.text.as_str())
                    .collect(),
            ),
            Kind::FunctionCall(call) => self.function_call(call).await,
            Kind::NameLookup(lookup) => {
                if self.count_suspension() {
                    return Some(self.abort_over_budget().await);
                }
                self.pending = Some(Pending::Name);
                ScriptEvent::NameLookup(lookup.name)
            }
            Kind::OsCall(os) => return self.os_call(os.call_id).await,
            Kind::Ping(_) => return self.ping(pings).await,
            Kind::Complete(_) => self.end(Ok(())).await,
            Kind::Error(error) => {
                let result = match error.exception.map(MontyException::try_from) {
                    Some(Ok(exception)) => Err(ScriptError::Program {
                        exc_type: exception.exc_type().to_string(),
                        message: exception.message().unwrap_or_default().to_owned(),
                        rendered: exception.to_string(),
                    }),
                    Some(Err(err)) => Err(ScriptError::Misbehaved(format!(
                        "an undecodable exception: {err}"
                    ))),
                    None => Err(ScriptError::Misbehaved(
                        "an error event without an exception".to_owned(),
                    )),
                };
                self.end(result).await
            }
            Kind::FatalError(fatal) => self.end(Err(ScriptError::Crashed(fatal.message))).await,
            Kind::SessionRefused(refused) => {
                self.end(Err(ScriptError::Unavailable(refused.message)))
                    .await
            }
            Kind::Ok(_) => self.violation("an acknowledgement outside Configure").await,
            Kind::ResolveFutures(_) => self.violation("ResolveFutures").await,
            Kind::StreamedCalls(_) => self.violation("StreamedCalls").await,
            Kind::DumpResult(_) => self.violation("DumpResult").await,
            Kind::TypingError(_) => self.violation("TypingError").await,
            Kind::Shutdown(_) => self.violation("ShutdownDump").await,
        })
    }

    /// A call to a host function: suspends the program until the host answers.
    async fn function_call(&mut self, call: monty_proto::WireFunctionCall) -> ScriptEvent {
        if self.count_suspension() {
            return self.abort_over_budget().await;
        }
        if call.object_id.is_some() {
            return self
                .violation("a call on a host object, which the program was never given")
                .await;
        }
        let call_id = call.call_id;
        let function = call.function_name.clone();
        self.call_name.clone_from(&function);
        let args = match call.into_call_args() {
            Ok(args) => args,
            Err(err) => {
                return self
                    .violation(&format!("undecodable call arguments: {err}"))
                    .await;
            }
        };
        let call = Call {
            function,
            args: args.args().map(|value| value.to_owned()).collect(),
            kwargs: args
                .kwargs()
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect(),
        };
        self.pending = Some(Pending::Call(call_id));
        ScriptEvent::Call(call)
    }

    /// Answers a request, ending the run when the worker cannot be answered.
    async fn answer_or_end(&mut self, kind: pb::client_request::Kind) -> Option<ScriptEvent> {
        match self.send(kind).await {
            Ok(()) => None,
            Err(err) => {
                let error = if self.past_deadline() {
                    ScriptError::WallBudget
                } else {
                    ScriptError::Crashed(format!("could not answer the interpreter: {err}"))
                };
                Some(self.end(Err(error)).await)
            }
        }
    }

    /// An OS call is always an error, never a value: a program has no files, environment or
    /// clock beyond the worker's own.
    async fn os_call(&mut self, call_id: u32) -> Option<ScriptEvent> {
        if self.count_suspension() {
            return Some(self.abort_over_budget().await);
        }
        let exception = MontyException::new(
            ExcType::OSError,
            Some("not available in programs".to_owned()),
        );
        let (result, values) = ext_result_to_proto(ExtFunctionResult::Error(exception));
        let resume = pb::ResumeCall {
            call_id,
            result: Some(result),
            values,
        };
        self.answer_or_end(pb::client_request::Kind::ResumeCall(resume))
            .await
    }

    /// Answers a ping, up to [`MAX_PINGS`] of them.
    async fn ping(&mut self, pings: &mut u32) -> Option<ScriptEvent> {
        *pings += 1;
        if *pings > MAX_PINGS {
            return Some(self.violation("a flood of pings").await);
        }
        self.answer_or_end(pb::client_request::Kind::Pong(pb::Pong {}))
            .await
    }
}
