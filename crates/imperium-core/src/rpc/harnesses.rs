use super::*;

use imperium_protocol::methods::{
    HarnessesCheck, HarnessesCheckParams, HarnessesList, HarnessesListParams, HarnessesSource,
    HarnessesSourceParams,
};

impl Connection {
    /// The `harnesses` methods (RatioHost stage 4): `None` for a method of another group. All
    /// read-only: none installs, edits, deletes or runs a package. Listing and checking are open
    /// as `agent_files.list` is; a package's source is the user's own files, so reading it is
    /// the user's call ([`Self::user_only`]).
    pub(super) fn dispatch_harnesses(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            HarnessesList::NAME => {
                call::<HarnessesList>(c.params.take(), |_: HarnessesListParams| {
                    Ok(self.state.harnesses_list())
                })
            }
            HarnessesCheck::NAME => {
                call::<HarnessesCheck>(c.params.take(), |p: HarnessesCheckParams| {
                    // A file anywhere on the machine: its diagnostics can quote it.
                    if p.harness.trim().ends_with(".ratio") || p.test {
                        self.user_only("check a harness file or run its tests")?;
                    }
                    Ok(self.state.harnesses_check(&p.harness, p.test))
                })
            }
            HarnessesSource::NAME => {
                call::<HarnessesSource>(c.params.take(), |p: HarnessesSourceParams| {
                    self.user_only("read a harness's source")?;
                    self.state
                        .harnesses_source(&p.harness)
                        .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))
                })
            }
            _ => return None,
        })
    }
}
