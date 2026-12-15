//! The `GitHub` trait over the HTTP client.

use super::HttpGitHub;
use crate::FailingPr;
use crate::GhFuture;
use crate::GitHub;
use crate::types::AutoMerge;
use crate::types::MergeSettings;
use crate::types::Permission;
use crate::types::PrStatus;
use crate::types::ReviewComment;
use crate::types::ReviewThread;
use crate::types::WorkItem;

impl GitHub for HttpGitHub {
    fn failing_prs<'a>(&'a self, repo: &'a str) -> GhFuture<'a, Vec<FailingPr>> {
        Box::pin(self.failing(repo))
    }

    fn failure_log<'a>(&'a self, repo: &'a str, details_url: &'a str) -> GhFuture<'a, String> {
        Box::pin(self.log(repo, details_url))
    }

    fn pr_state<'a>(&'a self, repo: &'a str, number: u64) -> GhFuture<'a, String> {
        Box::pin(async move { Ok(self.status(repo, number).await?.state) })
    }

    fn pr_status<'a>(&'a self, repo: &'a str, number: u64) -> GhFuture<'a, PrStatus> {
        Box::pin(self.status(repo, number))
    }

    fn review_threads<'a>(&'a self, repo: &'a str, number: u64) -> GhFuture<'a, Vec<ReviewThread>> {
        Box::pin(self.threads(repo, number))
    }

    fn new_comments<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
        since: Option<u64>,
    ) -> GhFuture<'a, Vec<ReviewComment>> {
        Box::pin(self.comments_after(repo, number, since))
    }

    fn new_reviews<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
        since: Option<u64>,
    ) -> GhFuture<'a, Vec<ReviewComment>> {
        Box::pin(self.reviews_after(repo, number, since))
    }

    fn new_issue_comments<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
        since: Option<u64>,
    ) -> GhFuture<'a, Vec<ReviewComment>> {
        Box::pin(self.issue_comments_after(repo, number, since))
    }

    fn is_own_pull_request<'a>(&'a self, repo: &'a str, number: u64) -> GhFuture<'a, bool> {
        Box::pin(self.is_own(repo, number))
    }

    fn pr_head_repo<'a>(&'a self, repo: &'a str, number: u64) -> GhFuture<'a, Option<String>> {
        Box::pin(self.head_repo(repo, number))
    }

    fn open_work<'a>(&'a self, repo: &'a str, limit: u32) -> GhFuture<'a, Vec<WorkItem>> {
        Box::pin(self.work(repo, limit))
    }

    fn login(&self) -> GhFuture<'_, String> {
        Box::pin(self.viewer_login())
    }

    fn collaborator_permission<'a>(
        &'a self,
        repo: &'a str,
        login: &'a str,
    ) -> GhFuture<'a, Permission> {
        Box::pin(self.permission(repo, login))
    }

    fn repo_merge_settings<'a>(&'a self, repo: &'a str) -> GhFuture<'a, MergeSettings> {
        Box::pin(self.merge_settings(repo))
    }

    fn reply_to_thread<'a>(&'a self, thread_id: &'a str, body: &'a str) -> GhFuture<'a, u64> {
        Box::pin(self.reply(thread_id, body))
    }

    fn set_auto_merge<'a>(
        &'a self,
        repo: &'a str,
        number: u64,
        change: &'a AutoMerge,
    ) -> GhFuture<'a, ()> {
        Box::pin(self.auto_merge(repo, number, change))
    }
}
