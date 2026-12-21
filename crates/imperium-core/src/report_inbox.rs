//! Adapts the session's registered scratch folder to the engine's report inbox.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use imperium_engine::{ReportInbox, ReportRead};
use imperium_protocol::methods::FileRootKind;

use crate::files::RootSpec;
use crate::state::DaemonState;

#[derive(Debug)]
pub(crate) struct ScratchInbox {
    daemon: Weak<DaemonState>,
    session: String,
    path: PathBuf,
}

impl ScratchInbox {
    pub(crate) fn registered(
        daemon: Weak<DaemonState>,
        session: &str,
        roots: &[RootSpec],
    ) -> Option<Arc<dyn ReportInbox>> {
        let scratch = roots
            .iter()
            .find(|root| root.kind == FileRootKind::Scratch)?;
        Some(Arc::new(Self {
            daemon,
            session: session.into(),
            path: scratch.path.clone(),
        }))
    }
}

impl ReportInbox for ScratchInbox {
    fn path(&self) -> &Path {
        &self.path
    }

    fn read<'a>(&'a self, name: &'a str) -> ReportRead<'a> {
        Box::pin(async move {
            let daemon = self.daemon.upgrade().ok_or("the daemon is stopping")?;
            let shown = imperium_tools::plain_path(&self.path);
            let root = daemon
                .files_roots(&self.session)
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|root| root.kind == FileRootKind::Scratch && root.path == shown)
                .ok_or("the session scratch folder is no longer registered")?;
            daemon
                .read_scratch_report(&self.session, root.index, name)
                .await
        })
    }
}
