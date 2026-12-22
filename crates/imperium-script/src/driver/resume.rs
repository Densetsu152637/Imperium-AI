//! Answering a suspension: a value, an error, a missing function or a name.

use super::run::{Pending, ScriptRun};
use super::types::ScriptError;
use monty_proto::ext_result_to_proto;
use monty_proto::pb;
use monty_types::ExcType;
use monty_types::ExtFunctionResult;
use monty_types::MontyException;
use monty_types::MontyObject;
use monty_types::NameLookupResult;

impl ScriptRun {
    /// Answers a call with a value.
    pub async fn resume_value(&mut self, value: MontyObject) -> Result<(), ScriptError> {
        let Some(Pending::Call(call_id)) = self.pending else {
            return Err(ScriptError::Misuse(
                "no call is waiting for an answer".to_owned(),
            ));
        };
        let mut resume = pb::ResumeCall::from(value);
        resume.call_id = call_id;
        self.answer(pb::client_request::Kind::ResumeCall(resume))
            .await
    }

    /// Answers a call by raising `RuntimeError(message)` in the program.
    pub async fn resume_error(&mut self, message: &str) -> Result<(), ScriptError> {
        let Some(Pending::Call(call_id)) = self.pending else {
            return Err(ScriptError::Misuse(
                "no call is waiting for an answer".to_owned(),
            ));
        };
        let exception = MontyException::new(ExcType::RuntimeError, Some(message.to_owned()));
        let (result, values) = ext_result_to_proto(ExtFunctionResult::Error(exception));
        let resume = pb::ResumeCall {
            call_id,
            result: Some(result),
            values,
        };
        self.answer(pb::client_request::Kind::ResumeCall(resume))
            .await
    }

    /// Answers a call to a name that is not a function the program may call: `NameError`.
    /// A program that calls a bare name reaches the host as a call by that name, with no name
    /// lookup before it, so the host decides at call time.
    pub async fn resume_not_found(&mut self) -> Result<(), ScriptError> {
        let Some(Pending::Call(call_id)) = self.pending else {
            return Err(ScriptError::Misuse(
                "no call is waiting for an answer".to_owned(),
            ));
        };
        let (result, values) =
            ext_result_to_proto(ExtFunctionResult::NotFound(self.call_name.clone()));
        let resume = pb::ResumeCall {
            call_id,
            result: Some(result),
            values,
        };
        self.answer(pb::client_request::Kind::ResumeCall(resume))
            .await
    }

    /// Answers a name lookup: a host function of that name, or `None` for `NameError`.
    pub async fn resume_name(&mut self, function: Option<&str>) -> Result<(), ScriptError> {
        let Some(Pending::Name) = self.pending else {
            return Err(ScriptError::Misuse(
                "no name lookup is waiting for an answer".to_owned(),
            ));
        };
        let result = match function {
            Some(name) => NameLookupResult::Value(MontyObject::function(name, None)),
            None => NameLookupResult::Undefined,
        };
        self.answer(pb::client_request::Kind::ResumeNameLookup(result.into()))
            .await
    }

    /// Ends the program from outside (stop, budget): the worker is killed.
    pub async fn abort(mut self) {
        self.kill_and_wait().await;
    }

    pub(super) async fn answer(
        &mut self,
        kind: pb::client_request::Kind,
    ) -> Result<(), ScriptError> {
        self.pending = None;
        // A `next_until` that was cancelled (dropped) leaves its deadline behind; an answer is
        // outside any wall deadline.
        self.deadline = None;
        self.send(kind)
            .await
            .map_err(|err| ScriptError::Crashed(format!("could not answer the interpreter: {err}")))
    }
}
