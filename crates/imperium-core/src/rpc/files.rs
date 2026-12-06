//! `files.*`: the file pane's read-only view of a session's folders.
//!
//! Answered to any full client; a paired phone is refused before a handler runs, because the
//! phone's allowed methods do not name them (`phone.rs`). Nothing here is offered to agents.

use imperium_protocol::methods::{
    FileContent, FilesRead, FilesReadParams, FilesRoots, FilesRootsParams, FilesRootsResult,
};

use super::*;
use crate::files::FilesError;

fn files_error(error: FilesError) -> ErrorObject {
    let code = match &error {
        FilesError::NoSession(_) | FilesError::Archived(_) => codes::SESSION_NOT_FOUND,
        FilesError::Unavailable(_) | FilesError::Join(_) | FilesError::Io(_) => {
            codes::INTERNAL_ERROR
        }
        FilesError::Remote
        | FilesError::NoRoot(_)
        | FilesError::BadPath(_)
        | FilesError::Replaced(_)
        | FilesError::Unidentified(..)
        | FilesError::Missing
        | FilesError::Outside
        | FilesError::NotAFile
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
                self.state
                    .files_roots(&params.session_id)
                    .map(|roots| FilesRootsResult { roots })
                    .map_err(files_error)
            }),
            FilesRead::NAME => {
                call_later::<FilesRead, _>(c.params.take(), c.later, |params: FilesReadParams| {
                    let state = Arc::clone(&self.state);
                    async move {
                        let content: FileContent =
                            state.files_read(params).await.map_err(files_error)?;
                        Ok(content)
                    }
                })
            }
            _ => return None,
        })
    }
}
