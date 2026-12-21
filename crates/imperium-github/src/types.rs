//! What the client reports about a pull request, as plain data. Every string here was written by
//! someone on GitHub and is untrusted; the daemon frames it before a model sees it.

use serde_json::Value;

/// One check run or commit status on a pull request's head commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// The check's name.
    pub name: String,
    /// `QUEUED`, `IN_PROGRESS` or `COMPLETED` (a commit status maps to these).
    pub status: String,
    /// How a completed check ended (`SUCCESS`, `FAILURE`, ...); `None` until it completes.
    pub conclusion: Option<String>,
    /// The page with the check's details, such as an Actions job.
    pub details_url: String,
}

impl Check {
    /// Whether the check ended in a failure, a timeout or an error.
    pub fn is_failed(&self) -> bool {
        matches!(
            self.conclusion.as_deref(),
            Some("FAILURE" | "TIMED_OUT" | "ERROR" | "STARTUP_FAILURE")
        )
    }
}

/// How GitHub merges a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeMethod {
    /// Squash the commits into one.
    Squash,
    /// Keep the commits and add a merge commit.
    Merge,
    /// Rebase the commits onto the base branch.
    Rebase,
}

impl MergeMethod {
    /// The GraphQL `PullRequestMergeMethod` value.
    pub fn graphql(self) -> &'static str {
        match self {
            Self::Squash => "SQUASH",
            Self::Merge => "MERGE",
            Self::Rebase => "REBASE",
        }
    }

    /// The method named by `value` (case-insensitive), or `None` when it names none.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "SQUASH" => Some(Self::Squash),
            "MERGE" => Some(Self::Merge),
            "REBASE" => Some(Self::Rebase),
            _ => None,
        }
    }
}

/// A pull request with the state its merge depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrStatus {
    /// The GraphQL node id, needed by the auto-merge mutations.
    pub node_id: String,
    /// The pull request's number.
    pub number: u64,
    /// The pull request's title.
    pub title: String,
    /// The pull request's web address.
    pub url: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    pub state: String,
    /// Whether the pull request is still a draft.
    pub is_draft: bool,
    /// The head branch.
    pub head_ref: String,
    /// The head commit.
    pub head_sha: String,
    /// The branch the pull request merges into.
    pub base_ref: String,
    /// Waiting in the base branch's merge queue.
    pub is_in_merge_queue: bool,
    /// GitHub's review decision (`APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED`), when reviews are required.
    pub review_decision: Option<String>,
    /// `MERGEABLE`, `CONFLICTING` or `UNKNOWN`.
    pub mergeable: String,
    /// GitHub's merge state status (`CLEAN`, `BLOCKED`, `BEHIND`, ...).
    pub merge_state: String,
    /// The method of a pending auto-merge request.
    pub auto_merge: Option<MergeMethod>,
    /// The checks on the head commit.
    pub checks: Vec<Check>,
}

/// One comment of a review thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    /// The comment's database id.
    pub id: u64,
    /// The author's login.
    pub author: String,
    /// GitHub's `authorAssociation`; not enough alone to trust the author.
    pub association: String,
    /// The comment text.
    pub body: String,
    /// When the comment was created, as GitHub reports it.
    pub created_at: String,
    /// The comment's web address.
    pub url: String,
    /// The database id of the comment this one replies to.
    pub reply_to: Option<u64>,
    /// The file the comment is on, for an inline comment.
    pub path: Option<String>,
}

/// A review thread: inline comments on one place in the diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewThread {
    /// The thread's GraphQL node id.
    pub id: String,
    /// Whether the thread is marked resolved.
    pub is_resolved: bool,
    /// Whether the code the thread is on has since changed.
    pub is_outdated: bool,
    /// The file the thread is on.
    pub path: String,
    /// The thread's comments, oldest first.
    pub comments: Vec<ReviewComment>,
}

/// A user's permission on a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// Full control of the repository.
    Admin,
    /// Manages the repository without the sensitive settings.
    Maintain,
    /// Can push to the repository.
    Write,
    /// Can manage issues and pull requests, but not push.
    Triage,
    /// Can read and comment.
    Read,
    /// No access, or a permission this client does not know.
    None,
}

impl Permission {
    /// The permission GitHub's role name `value` stands for; an unknown name is [`Permission::None`].
    pub fn parse(value: &str) -> Self {
        match value {
            "admin" => Self::Admin,
            "maintain" => Self::Maintain,
            "write" => Self::Write,
            "triage" => Self::Triage,
            "read" => Self::Read,
            _ => Self::None,
        }
    }

    /// Only `write`, `maintain` and `admin` may wake a session.
    pub fn can_write(self) -> bool {
        matches!(self, Self::Admin | Self::Maintain | Self::Write)
    }
}

/// Which merge methods a repository allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeSettings {
    /// Whether a squash merge is allowed.
    pub squash: bool,
    /// Whether a merge commit is allowed.
    pub merge: bool,
    /// Whether a rebase merge is allowed.
    pub rebase: bool,
    /// Whether auto-merge is enabled for the repository.
    pub auto_merge: bool,
}

impl MergeSettings {
    /// The allowed methods in the order `squash`, `merge`, `rebase`.
    pub fn allowed(&self) -> Vec<MergeMethod> {
        [
            (self.squash, MergeMethod::Squash),
            (self.merge, MergeMethod::Merge),
            (self.rebase, MergeMethod::Rebase),
        ]
        .into_iter()
        .filter_map(|(on, method)| on.then_some(method))
        .collect()
    }
}

/// A change to a pull request's auto-merge request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoMerge {
    /// GitHub refuses it if the branch is no longer at `expected_head_oid`.
    Enable {
        /// How to merge once the checks pass.
        method: MergeMethod,
        /// The head commit the request is for.
        expected_head_oid: String,
    },
    /// Cancel a pending auto-merge request.
    Disable,
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

/// A check run or commit status node of `statusCheckRollup.contexts`.
pub(crate) fn parse_check(node: &Value) -> Check {
    if node["__typename"] == "StatusContext" {
        let (status, conclusion) = match node["state"].as_str().unwrap_or_default() {
            "SUCCESS" => ("COMPLETED", Some("SUCCESS")),
            "FAILURE" | "ERROR" => ("COMPLETED", Some("FAILURE")),
            _ => ("IN_PROGRESS", None),
        };
        return Check {
            name: text(node, "context"),
            status: status.to_string(),
            conclusion: conclusion.map(str::to_string),
            details_url: text(node, "targetUrl"),
        };
    }
    Check {
        name: text(node, "name"),
        status: text(node, "status"),
        conclusion: node["conclusion"].as_str().map(str::to_string),
        details_url: text(node, "detailsUrl"),
    }
}

/// The checks of a pull request's last commit.
pub(crate) fn parse_checks(pull_request: &Value) -> Vec<Check> {
    pull_request["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"]
        .as_array()
        .map(|nodes| nodes.iter().map(parse_check).collect())
        .unwrap_or_default()
}

pub(crate) fn parse_status(pr: &Value) -> PrStatus {
    PrStatus {
        node_id: text(pr, "id"),
        number: pr["number"].as_u64().unwrap_or_default(),
        title: text(pr, "title"),
        url: text(pr, "url"),
        state: text(pr, "state"),
        is_draft: pr["isDraft"].as_bool().unwrap_or_default(),
        head_ref: text(pr, "headRefName"),
        head_sha: text(pr, "headRefOid"),
        base_ref: text(pr, "baseRefName"),
        is_in_merge_queue: pr["isInMergeQueue"].as_bool().unwrap_or_default(),
        review_decision: pr["reviewDecision"].as_str().map(str::to_string),
        mergeable: text(pr, "mergeable"),
        merge_state: text(pr, "mergeStateStatus"),
        auto_merge: pr["autoMergeRequest"]["mergeMethod"]
            .as_str()
            .and_then(MergeMethod::parse),
        checks: parse_checks(pr),
    }
}

/// A comment from GraphQL (`databaseId`, `author.login`) or REST (`id`, `user.login`).
pub(crate) fn parse_comment(node: &Value, path: Option<&str>) -> Option<ReviewComment> {
    let id = node["databaseId"]
        .as_u64()
        .or_else(|| node["id"].as_u64())?;
    let author = node["author"]["login"]
        .as_str()
        .or_else(|| node["user"]["login"].as_str())
        .unwrap_or("ghost");
    Some(ReviewComment {
        id,
        author: author.to_string(),
        association: node["authorAssociation"]
            .as_str()
            .or_else(|| node["author_association"].as_str())
            .unwrap_or("NONE")
            .to_string(),
        body: text(node, "body"),
        created_at: node["createdAt"]
            .as_str()
            .or_else(|| node["created_at"].as_str())
            .unwrap_or_default()
            .to_string(),
        url: node["url"]
            .as_str()
            .or_else(|| node["html_url"].as_str())
            .unwrap_or_default()
            .to_string(),
        reply_to: node["replyTo"]["databaseId"]
            .as_u64()
            .or_else(|| node["in_reply_to_id"].as_u64()),
        path: path
            .map(str::to_string)
            .or_else(|| node["path"].as_str().map(str::to_string)),
    })
}

/// Whether an open work item is an issue or a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    /// An issue.
    Issue,
    /// A pull request.
    PullRequest,
}

/// An open issue or pull request as the repository's issue list shows it. Every string here was
/// written by someone on GitHub and is untrusted; the daemon frames it before a model sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkItem {
    /// The item's number.
    pub number: u64,
    /// Whether it is an issue or a pull request.
    pub kind: WorkKind,
    /// The item's title.
    pub title: String,
    /// The item's description text.
    pub body: String,
    /// The author's login.
    pub author: String,
    /// GitHub's `author_association`; not enough alone to trust the author.
    pub association: String,
    /// The names of the item's labels.
    pub labels: Vec<String>,
    /// A pull request still marked as a draft.
    pub draft: bool,
    /// How many comments the item has.
    pub comments: u64,
    /// When the item was created, as GitHub reports it.
    pub created_at: String,
    /// When the item last changed, as GitHub reports it.
    pub updated_at: String,
    /// The item's web address.
    pub url: String,
}

/// The items of a `GET /repos/{owner}/{name}/issues` page (it lists pull requests too, marked by
/// a `pull_request` key). An entry without a number is skipped.
pub(crate) fn parse_work_items(page: &Value) -> Vec<WorkItem> {
    let Some(list) = page.as_array() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|node| {
            let number = node["number"].as_u64()?;
            let labels = node["labels"]
                .as_array()
                .map(|labels| {
                    labels
                        .iter()
                        .filter_map(|label| label["name"].as_str().or_else(|| label.as_str()))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Some(WorkItem {
                number,
                kind: if node.get("pull_request").is_some_and(|v| !v.is_null()) {
                    WorkKind::PullRequest
                } else {
                    WorkKind::Issue
                },
                title: text(node, "title"),
                body: text(node, "body"),
                author: node["user"]["login"]
                    .as_str()
                    .unwrap_or("ghost")
                    .to_string(),
                association: node["author_association"]
                    .as_str()
                    .unwrap_or("NONE")
                    .to_string(),
                labels,
                draft: node["draft"].as_bool().unwrap_or(false),
                comments: node["comments"].as_u64().unwrap_or(0),
                created_at: text(node, "created_at"),
                updated_at: text(node, "updated_at"),
                url: text(node, "html_url"),
            })
        })
        .collect()
}

#[cfg(test)]
mod work_item_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_issue_list_tells_issues_from_pull_requests() {
        let page = json!([
            {"number": 7, "title": "Crash", "body": null, "user": {"login": "ann"},
             "labels": [{"name": "bug"}], "comments": 2, "updated_at": "2026-12-01T00:00:00Z",
             "html_url": "https://github.com/o/r/issues/7"},
            {"number": 8, "title": "Fix it", "body": "text", "user": {"login": "bob"},
             "pull_request": {"url": "x"}, "draft": true, "labels": []},
            {"title": "no number"}
        ]);
        let items = parse_work_items(&page);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, WorkKind::Issue);
        assert_eq!(items[0].labels, vec!["bug".to_string()]);
        assert_eq!(items[0].body, "");
        assert_eq!(items[0].comments, 2);
        assert_eq!(items[1].kind, WorkKind::PullRequest);
        assert!(items[1].draft);
        assert!(parse_work_items(&json!({"message": "x"})).is_empty());
    }
}
