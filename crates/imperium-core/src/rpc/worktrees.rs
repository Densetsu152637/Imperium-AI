use super::*;

impl Connection {
    /// The `worktrees` methods: `None` for a method of another group.
    ///
    /// All five are the user's own calls ([`Self::user_only`]): they list the worktrees on this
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
            // Rewrites the user's `config.toml`, so it is the user's own call too, dry run
            // included (it reports where a setting of theirs comes from).
            WorktreesMoveLegacyDir::NAME => call_later::<WorktreesMoveLegacyDir, _>(
                c.params.take(),
                c.later,
                |params: WorktreesMoveLegacyDirParams| {
                    let admitted = self.user_only("move the worktree folder setting");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || move_legacy_dir(&state, params.dry_run)).await
                    }
                },
            ),
            _ => return None,
        })
    }
}

/// `worktrees.move_legacy_dir`: [`imperium_config::move_legacy_worktree_dir`] on the user's file
/// and this process's environment, as the daemon loads its settings.
fn move_legacy_dir(
    state: &DaemonState,
    dry_run: bool,
) -> Result<WorktreesMoveLegacyDirResult, String> {
    let report =
        imperium_config::move_legacy_worktree_dir(state.paths(), std::env::vars(), dry_run)
            .map_err(|error| error.to_string())?;
    if report.moved {
        tracing::info!(
            "the user moved sessions.worktree_dir into [worktrees] in the user config"
        );
    }
    Ok(WorktreesMoveLegacyDirResult {
        dir: report.dir,
        source: report.source.map(|source| source.kind().to_string()),
        in_effect: report.in_effect,
        custom_path: report.custom_path,
        refused: report.refused,
        moved: report.moved,
    })
}
