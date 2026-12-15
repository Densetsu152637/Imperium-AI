//! The Hub-independent queries and mutations the client makes over REST and GraphQL.

use super::{HttpGitHub, MAX_COMMENT_PAGES, MAX_LOG_BYTES, split_repo};
use crate::FailingPr;
use crate::job_id;
use crate::queries;
use crate::types::AutoMerge;
use crate::types::MergeSettings;
use crate::types::Permission;
use crate::types::PrStatus;
use crate::types::ReviewComment;
use crate::types::ReviewThread;
use crate::types::WorkItem;
use crate::types::parse_checks;
use crate::types::parse_comment;
use crate::types::parse_status;
use crate::types::parse_work_items;
use reqwest::Method;
use serde_json::Value;
use serde_json::json;

impl HttpGitHub {
    pub(super) async fn status(&self, repo: &str, number: u64) -> Result<PrStatus, String> {
        let (owner, name) = split_repo(repo)?;
        let data = self
            .graphql(
                queries::PR_STATUS,
                &queries::pr_status(),
                json!({"owner": owner, "name": name, "number": number}),
            )
            .await?;
        let pr = &data["repository"]["pullRequest"];
        if pr.is_null() {
            return Err(format!("pull request {repo}#{number} not found"));
        }
        Ok(parse_status(pr))
    }

    /// The signed-in user's login, asked once and kept until the token is refreshed.
    pub(super) async fn viewer_login(&self) -> Result<String, String> {
        if let Some(login) = self.login.lock().expect("login lock").clone() {
            return Ok(login);
        }
        let data = self
            .graphql(queries::VIEWER, &queries::viewer(), json!({}))
            .await?;
        let login = data["viewer"]["login"].as_str().unwrap_or_default();
        if login.ends_with("[bot]") {
            // An installation token's viewer is the app; its pull requests are searched by
            // `app/<name>`, which is not what auto-fix means by "the user's".
            return Err(
                "the token is an app installation token, not a user's: failing_prs needs a                  user token (gh auth login)"
                    .to_string(),
            );
        }
        let valid =
            !login.is_empty() && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if !valid {
            return Err("GitHub did not return a usable login for this token".to_string());
        }
        *self.login.lock().expect("login lock") = Some(login.to_string());
        Ok(login.to_string())
    }

    /// Open pull requests by the signed-in user with a failed check, found by a search on
    /// GitHub (`repo:o/r is:pr is:open author:<login>`), so a repository with many open pull
    /// requests by others does not hide them. The login is resolved explicitly: `@me` does not
    /// work with every kind of token.
    pub(super) async fn failing(&self, repo: &str) -> Result<Vec<FailingPr>, String> {
        split_repo(repo)?;
        let login = self.viewer_login().await?;
        let query = format!("repo:{repo} is:pr is:open author:{login}");
        let data = self
            .graphql(
                queries::SEARCH_PRS,
                &queries::search_prs(),
                json!({"q": query}),
            )
            .await?;
        Ok(data["search"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|pr| {
                let failed: Vec<_> = parse_checks(pr)
                    .into_iter()
                    .filter(|c| c.is_failed())
                    .collect();
                let first = failed.first()?;
                Some(FailingPr {
                    number: pr["number"].as_u64()?,
                    branch: pr["headRefName"].as_str()?.to_string(),
                    head_sha: pr["headRefOid"].as_str()?.to_string(),
                    details_url: first.details_url.clone(),
                    checks: failed.iter().map(|c| c.name.clone()).collect(),
                })
            })
            .collect())
    }

    pub(super) async fn threads(
        &self,
        repo: &str,
        number: u64,
    ) -> Result<Vec<ReviewThread>, String> {
        let (owner, name) = split_repo(repo)?;
        let data = self
            .graphql(
                queries::REVIEW_THREADS,
                &queries::review_threads(),
                json!({"owner": owner, "name": name, "number": number}),
            )
            .await?;
        let nodes = data["repository"]["pullRequest"]["reviewThreads"]["nodes"].as_array();
        Ok(nodes
            .into_iter()
            .flatten()
            .map(|thread| {
                let path = thread["path"].as_str().unwrap_or_default();
                ReviewThread {
                    id: thread["id"].as_str().unwrap_or_default().to_string(),
                    is_resolved: thread["isResolved"].as_bool().unwrap_or_default(),
                    is_outdated: thread["isOutdated"].as_bool().unwrap_or_default(),
                    path: path.to_string(),
                    comments: thread["comments"]["nodes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| parse_comment(c, Some(path)))
                        .collect(),
                }
            })
            .collect())
    }

    /// The items of a paged REST list whose id is above `since`, oldest first, from the first
    /// [`MAX_COMMENT_PAGES`] pages. `keep` drops items that are not comments to act on.
    pub(super) async fn paged_after(
        &self,
        path: &str,
        since: Option<u64>,
        keep: impl Fn(&Value) -> bool,
    ) -> Result<Vec<ReviewComment>, String> {
        let mut found = Vec::new();
        for page in 1..=MAX_COMMENT_PAGES {
            let path = format!("{path}?per_page=100&page={page}");
            let Some(Value::Array(items)) = self.rest(&path, false).await? else {
                break;
            };
            let count = items.len();
            found.extend(
                items
                    .iter()
                    .filter(|item| keep(item))
                    .filter_map(|c| parse_comment(c, None))
                    .filter(|c| since.is_none_or(|id| c.id > id)),
            );
            if count < 100 {
                break;
            }
        }
        found.sort_by_key(|c| c.id);
        Ok(found)
    }

    pub(super) async fn comments_after(
        &self,
        repo: &str,
        number: u64,
        since: Option<u64>,
    ) -> Result<Vec<ReviewComment>, String> {
        let (owner, name) = split_repo(repo)?;
        self.paged_after(
            &format!("/repos/{owner}/{name}/pulls/{number}/comments"),
            since,
            |_| true,
        )
        .await
    }

    pub(super) async fn reviews_after(
        &self,
        repo: &str,
        number: u64,
        since: Option<u64>,
    ) -> Result<Vec<ReviewComment>, String> {
        let (owner, name) = split_repo(repo)?;
        self.paged_after(
            &format!("/repos/{owner}/{name}/pulls/{number}/reviews"),
            since,
            // A review without text is its inline comments; a pending one is its author's draft.
            |review| {
                review["state"] != "PENDING"
                    && review["body"]
                        .as_str()
                        .is_some_and(|b| !b.trim().is_empty())
            },
        )
        .await
    }

    pub(super) async fn issue_comments_after(
        &self,
        repo: &str,
        number: u64,
        since: Option<u64>,
    ) -> Result<Vec<ReviewComment>, String> {
        let (owner, name) = split_repo(repo)?;
        self.paged_after(
            &format!("/repos/{owner}/{name}/issues/{number}/comments"),
            since,
            |_| true,
        )
        .await
    }

    pub(super) async fn work(&self, repo: &str, limit: u32) -> Result<Vec<WorkItem>, String> {
        let (owner, name) = split_repo(repo)?;
        let per_page = limit.clamp(1, 100);
        let page = self
            .rest(
                &format!(
                    "/repos/{owner}/{name}/issues?state=open&sort=updated&direction=desc&per_page={per_page}"
                ),
                false,
            )
            .await?
            .unwrap_or(Value::Null);
        let mut items = parse_work_items(&page);
        items.truncate(per_page as usize);
        Ok(items)
    }

    pub(super) async fn head_repo(
        &self,
        repo: &str,
        number: u64,
    ) -> Result<Option<String>, String> {
        let (owner, name) = split_repo(repo)?;
        let pull = self
            .rest(&format!("/repos/{owner}/{name}/pulls/{number}"), false)
            .await?
            .unwrap_or(Value::Null);
        Ok(pull["head"]["repo"]["full_name"]
            .as_str()
            .map(str::to_string))
    }

    pub(super) async fn is_own(&self, repo: &str, number: u64) -> Result<bool, String> {
        let (owner, name) = split_repo(repo)?;
        let pull = self
            .rest(&format!("/repos/{owner}/{name}/pulls/{number}"), false)
            .await?
            .unwrap_or(Value::Null);
        let author = pull["user"]["login"].as_str().unwrap_or_default();
        let viewer = self.viewer_login().await?;
        Ok(!author.is_empty() && author.eq_ignore_ascii_case(&viewer))
    }

    pub(super) async fn permission(&self, repo: &str, login: &str) -> Result<Permission, String> {
        let (owner, name) = split_repo(repo)?;
        let valid = !login.is_empty()
            && login
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid {
            return Ok(Permission::None);
        }
        let path = format!("/repos/{owner}/{name}/collaborators/{login}/permission");
        let value = self.rest(&path, true).await?;
        Ok(value.map_or(Permission::None, |v| {
            Permission::parse(
                v["role_name"]
                    .as_str()
                    .or(v["permission"].as_str())
                    .unwrap_or_default(),
            )
        }))
    }

    pub(super) async fn merge_settings(&self, repo: &str) -> Result<MergeSettings, String> {
        let (owner, name) = split_repo(repo)?;
        let value = self
            .rest(&format!("/repos/{owner}/{name}"), false)
            .await?
            .unwrap_or(Value::Null);
        // GitHub leaves these fields out for a token without push access; reading that as "all
        // methods off" would be wrong, so it is an error.
        if value["allow_squash_merge"].is_null() {
            return Err(
                "GitHub did not report the merge settings (the token needs push access)"
                    .to_string(),
            );
        }
        let flag = |key: &str| value[key].as_bool().unwrap_or_default();
        Ok(MergeSettings {
            squash: flag("allow_squash_merge"),
            merge: flag("allow_merge_commit"),
            rebase: flag("allow_rebase_merge"),
            auto_merge: flag("allow_auto_merge"),
        })
    }

    pub(super) async fn reply(&self, thread_id: &str, body: &str) -> Result<u64, String> {
        let data = self
            .graphql(
                queries::REPLY,
                queries::REPLY_TO_THREAD,
                json!({"thread": thread_id, "body": body}),
            )
            .await?;
        data["addPullRequestReviewThreadReply"]["comment"]["databaseId"]
            .as_u64()
            .ok_or_else(|| "GitHub did not return the new comment".to_string())
    }

    pub(super) async fn auto_merge(
        &self,
        repo: &str,
        number: u64,
        change: &AutoMerge,
    ) -> Result<(), String> {
        let node = self.status(repo, number).await?.node_id;
        self.auto_merge_node(&node, change).await
    }

    pub(super) async fn auto_merge_node(
        &self,
        node: &str,
        change: &AutoMerge,
    ) -> Result<(), String> {
        match change {
            AutoMerge::Enable {
                method,
                expected_head_oid,
            } => {
                let vars =
                    json!({"pr": node, "method": method.graphql(), "oid": expected_head_oid});
                self.graphql(queries::ENABLE_AUTO_MERGE, queries::ENABLE, vars)
                    .await?;
            }
            AutoMerge::Disable => {
                self.graphql(
                    queries::DISABLE_AUTO_MERGE,
                    queries::DISABLE,
                    json!({"pr": node}),
                )
                .await?;
            }
        }
        Ok(())
    }

    /// The auto-merge mutation for a pull request's GraphQL node id, for the live check that
    /// sends bogus ids to validate the documents against GitHub's schema.
    #[cfg(feature = "test-host")]
    pub async fn set_auto_merge_by_node(
        &self,
        node: &str,
        change: &AutoMerge,
    ) -> Result<(), String> {
        self.auto_merge_node(node, change).await
    }

    /// The last GraphQL query's cost and the points remaining, as parsed from `rateLimit`.
    #[cfg(feature = "test-host")]
    pub fn graphql_budget(&self) -> (u32, Option<u32>) {
        let limits = self.limits.lock().expect("limits lock");
        (limits.last_cost, limits.graphql_remaining)
    }

    /// The tail of a job's log. GitHub answers with a redirect to storage; that second request
    /// carries no token.
    pub(super) async fn log(&self, repo: &str, details_url: &str) -> Result<String, String> {
        let Some(job) = job_id(details_url) else {
            return Ok(format!("(no Actions log; see {details_url})"));
        };
        let (owner, name) = split_repo(repo)?;
        let url = format!("{}/repos/{owner}/{name}/actions/jobs/{job}/logs", self.base);
        let (status, headers, bytes) = self.send(Method::GET, &url, None, false).await?;
        self.check(status, &bytes)?;
        let bytes = if status.is_redirection() {
            let location = headers
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or("GitHub sent a redirect without a location")?;
            let target = if location.starts_with('/') {
                format!("{}{location}", self.base)
            } else if location.starts_with("https://") {
                location.to_string()
            } else {
                return Err("refusing a log location that is not https".to_string());
            };
            let response = self
                .client
                .get(&target)
                .send()
                .await
                .map_err(|error| self.scrub(&error.without_url().to_string()))?;
            if !response.status().is_success() {
                return Err(format!("log download returned {}", response.status()));
            }
            response
                .bytes()
                .await
                .map_err(|error| self.scrub(&error.without_url().to_string()))?
                .to_vec()
        } else {
            bytes
        };
        let text = String::from_utf8_lossy(&bytes);
        let start = text.len().saturating_sub(MAX_LOG_BYTES);
        let start = (start..=text.len())
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(text.len());
        Ok(self.scrub(&text[start..]))
    }
}
