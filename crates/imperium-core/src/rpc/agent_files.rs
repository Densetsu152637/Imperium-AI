use super::*;

use imperium_protocol::methods::{
    AgentFileRef, AgentFilesDelete, AgentFilesList, AgentFilesListParams, AgentFilesSave,
    AgentFilesSaveParams,
};

impl Connection {
    /// The `agent_files` methods: `None` for a method of another group.
    ///
    /// Saving and deleting are the user's own calls ([`Self::user_only`]): an agent file shapes
    /// what a subagent is told and may use, and a project's files are repository content, so a
    /// token holder that could write them (a mod's page, an agent's command) could steer every
    /// later delegation. Listing stays open, as `mcp.list` does.
    pub(super) fn dispatch_agent_files(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            AgentFilesList::NAME => {
                call::<AgentFilesList>(c.params.take(), |p: AgentFilesListParams| {
                    crate::agent_files::list(&self.state, p)
                })
            }
            AgentFilesSave::NAME => {
                call::<AgentFilesSave>(c.params.take(), |p: AgentFilesSaveParams| {
                    self.user_only("save an agent file")?;
                    crate::agent_files::save(&self.state, p)
                })
            }
            AgentFilesDelete::NAME => {
                call::<AgentFilesDelete>(c.params.take(), |p: AgentFileRef| {
                    self.user_only("delete an agent file")?;
                    crate::agent_files::delete(&self.state, p)
                })
            }
            _ => return None,
        })
    }
}
