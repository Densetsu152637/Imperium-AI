//! `files.*`: the file pane's read-only view of a session's folders.
//!
//! Answered only to the user's own process, gated like `session.run_tool`
//! ([`Connection::user_only_widening`]): a paired phone is refused before a handler runs (the
//! phone's allowed methods do not name them, `phone.rs`), and so is a process an agent ran (it
//! carries the spawn mark), a plain token holder on loopback TCP and anyone under `sshd`. The
//! desktop app is the user's own process. On a server, where no caller can be told from a
//! person, the calls stay open to token holders as `session.run_tool` does. Nothing here is
//! offered to agents as a tool.

use imperium_protocol::methods::{
    FileContent, FilesBaseline, FilesBaselineParams, FilesBaselineResult, FilesList,
    FilesListParams, FilesListResult, FilesLocate, FilesLocateParams, FilesLocateResult, FilesRead,
    FilesReadParams, FilesRoots, FilesRootsParams, FilesRootsResult, FilesStat, FilesStatParams,
    FilesStatResult,
};

use super::*;
use crate::files::FilesError;

/// What the gate's refusal finishes: "a paired device cannot ...".
const GATE: &str = "read a session's files";

fn files_error(error: FilesError) -> ErrorObject {
    let code = match &error {
        FilesError::NoSession(_) | FilesError::Archived(_) => codes::SESSION_NOT_FOUND,
        FilesError::Unavailable(_) | FilesError::Join(_) | FilesError::Io(_) => {
            codes::INTERNAL_ERROR
        }
        FilesError::Remote
        | FilesError::Moving
        | FilesError::NoRoot(_)
        | FilesError::BadPath(_)
        | FilesError::Replaced(_)
        | FilesError::Unidentified(..)
        | FilesError::Missing
        | FilesError::Outside
        | FilesError::NotAFile
        | FilesError::TooMany(_)
        | FilesError::Open(_) => codes::INVALID_PARAMS,
    };
    ErrorObject::new(code, error.to_string())
}

impl Connection {
    /// The `files` methods: `None` for a method of another group.
    pub(super) fn dispatch_files(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            FilesRoots::NAME => call::<FilesRoots>(c.params.take(), |params: FilesRootsParams| {
                self.user_only_widening(false, GATE)?;
                self.state
                    .files_roots(&params.session_id)
                    .map(|roots| FilesRootsResult { roots })
                    .map_err(files_error)
            }),
            FilesRead::NAME => {
                call_later::<FilesRead, _>(c.params.take(), c.later, |params: FilesReadParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let content: FileContent =
                            state.files_read(params).await.map_err(files_error)?;
                        Ok(content)
                    }
                })
            }
            FilesList::NAME => {
                call_later::<FilesList, _>(c.params.take(), c.later, |params: FilesListParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let listed: FilesListResult =
                            state.files_list(params).await.map_err(files_error)?;
                        Ok(listed)
                    }
                })
            }
            FilesLocate::NAME => call_later::<FilesLocate, _>(
                c.params.take(),
                c.later,
                |params: FilesLocateParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let located: FilesLocateResult =
                            state.files_locate(params).await.map_err(files_error)?;
                        Ok(located)
                    }
                },
            ),
            FilesStat::NAME => {
                call_later::<FilesStat, _>(c.params.take(), c.later, |params: FilesStatParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let stat: FilesStatResult =
                            state.files_stat(params).await.map_err(files_error)?;
                        Ok(stat)
                    }
                })
            }
            FilesBaseline::NAME => call_later::<FilesBaseline, _>(
                c.params.take(),
                c.later,
                |params: FilesBaselineParams| {
                    let admitted = self.user_only_widening(false, GATE);
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        let found: FilesBaselineResult =
                            state.files_baseline(params).await.map_err(files_error)?;
                        Ok(found)
                    }
                },
            ),
            _ => return None,
        })
    }
}
