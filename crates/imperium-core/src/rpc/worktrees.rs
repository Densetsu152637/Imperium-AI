use super::*;

impl Connection {
    /// The `worktrees` methods: `None` for a method of another group.
    ///
    /// All four are the user's own calls ([`Self::user_only`]): they list the worktrees on this
    /// machine and write or delete the user's files, so a token holder, a paired phone, an
    /// agent's command and anyone on a server get `-32005`.
    pub(super) fn dispatch_worktrees(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            WorktreesList::NAME => call_later::<WorktreesList, _>(
                c.params.take(),
                c.later,
                |params: WorktreesListParams| {
                    let admitted = self.user_only("list the worktrees");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || state.list_worktrees(&params)).await
                    }
                },
            ),
            WorktreesRemove::NAME => call_later::<WorktreesRemove, _>(
                c.params.take(),
                c.later,
                |params: WorktreesRemoveParams| {
                    let admitted = self.user_only("remove a worktree");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || state.remove_worktree(&params)).await
                    }
                },
            ),
            WorktreesMerge::NAME => call_later::<WorktreesMerge, _>(
                c.params.take(),
                c.later,
                |params: WorktreesMergeParams| {
                    let admitted = self.user_only("merge a worktree");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || state.merge_worktree(&params)).await
                    }
                },
            ),
            WorktreesSync::NAME => call_later::<WorktreesSync, _>(
                c.params.take(),
                c.later,
                |params: WorktreesSyncParams| {
                    let admitted = self.user_only("bring a worktree up to date");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || state.sync_worktree(&params)).await
                    }
                },
            ),
            _ => return None,
        })
    }
}
