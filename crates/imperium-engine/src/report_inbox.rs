//! Reading a Doctrine report from a host-assigned results area.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;

/// A bounded read of one named file in a session's report area.
pub type ReportRead<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

/// A session's report area, served through its host's file service.
pub trait ReportInbox: std::fmt::Debug + Send + Sync {
    /// The absolute folder the agent uses for its report files.
    fn path(&self) -> &Path;

    /// Returns the complete file `name` under this inbox, subject to the report size cap.
    fn read<'a>(&'a self, name: &'a str) -> ReportRead<'a>;
}
