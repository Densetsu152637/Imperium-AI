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
            // Reports where the user's own settings send worktrees and can rewrite their
            // `config.toml`, so it is the user's own call too.
            WorktreesLocation::NAME => call_later::<WorktreesLocation, _>(
                c.params.take(),
                c.later,
                |params: WorktreesLocationParams| {
                    let admitted = self.user_only("read or move the worktree location");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || worktree_location(&state, params.move_legacy)).await
                    }
                },
            ),
            _ => return None,
        })
    }
}

/// `worktrees.location`: the place the user's settings give (read afresh, as new worktrees
/// are, with this process's environment) and [`imperium_config::move_legacy_worktree_dir`].
fn worktree_location(
    state: &DaemonState,
    move_legacy: bool,
) -> Result<WorktreesLocationResult, String> {
    let report =
        imperium_config::move_legacy_worktree_dir(state.paths(), std::env::vars(), !move_legacy)
            .map_err(|error| error.to_string())?;
    if report.moved {
        tracing::info!("the user moved sessions.worktree_dir into [worktrees] in the user config");
    }
    let settings = state.worktree_settings();
    let effective = settings.worktrees.effective_location(&settings.sessions);
    let legacy = match (report.moved, report.dir, report.source) {
        (false, Some(dir), Some(source)) => Some(LegacyWorktreeDir {
            dir,
            source: source.kind().to_string(),
            in_effect: report.in_effect,
            custom_path: report.custom_path,
            refused: report.refused,
        }),
        _ => None,
    };
    Ok(WorktreesLocationResult {
        location: effective.location.as_str().to_string(),
        path: effective.display_path(state.paths().data_dir()),
        legacy,
        moved: report.moved,
    })
}
