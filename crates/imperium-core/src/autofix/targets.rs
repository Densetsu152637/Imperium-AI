//! What a fix may fetch from and push to: the repository's own config is checked before any git
//! call that reaches the remote, and `origin` must name the pull request's repository.

use std::path::Path;

use imperium_github::git;

use crate::review::Step;

/// Refuses `dir` when its repository's own config names a program the step would run
/// ([`crate::review::check_repository_config`]).
pub(crate) async fn repository_allows(
    dir: &Path,
    step: Step,
    what: &'static str,
) -> Result<(), String> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || crate::review::check_repository_config(&dir, step, what))
        .await
        .map_err(|error| error.to_string())?
}

/// [`git::prepare_worktree`], after refusing a repository whose own config names a program or a
/// credential answer that the fetch would run (a credential helper, `core.sshCommand`, a transport
/// program) or whose `origin` fetches from anywhere but `slug` ([`check_fetch_target`]): those
/// checks come before the first git call that reaches the remote. The fetched branch must be
/// `head`, the commit GitHub reports for the pull request.
///
/// The worktree is made with nothing checked out, its config checked again as git sees it there
/// (its own folder and branch, which conditional includes can turn on), and only then checked
/// out ([`git::check_out`]) with the drivers it names neutralised.
pub(crate) async fn prepare_worktree(
    repo: &Path,
    slug: &str,
    worktree: &Path,
    branch: &str,
    local_branch: &str,
    head: &str,
) -> Result<(), String> {
    let what = "work on the pull request yourself";
    repository_allows(repo, Step::AutofixPush, what).await?;
    check_fetch_target(repo, slug).await?;
    git::prepare_worktree(repo, worktree, branch, local_branch, head).await?;
    repository_allows(worktree, Step::AutofixPush, what).await?;
    git::check_out(worktree, branch).await
}

/// Refuses a fetch that would not come from `repo`: every address `origin` fetches from, as git
/// resolves it (`insteadOf` rewrites included), must name that GitHub repository, as the push
/// addresses must ([`check_push_target`]). A `pushInsteadOf` can point the push at the real
/// repository and the fetch at another, whose commits would then be pushed as if reviewed.
pub(crate) async fn check_fetch_target(dir: &Path, repo: &str) -> Result<(), String> {
    let sources = git::fetch_urls(dir).await.map_err(|_| {
        "the fetch address of origin could not be read, so nothing was fetched".to_string()
    })?;
    // `push_target_is` is the one reading of an address: https or ssh, GitHub, this repository.
    if !sources.is_empty() && sources.iter().all(|source| push_target_is(source, repo)) {
        return Ok(());
    }
    // The tests fetch from local folders, which name no GitHub repository.
    #[cfg(any(test, feature = "testing"))]
    if !sources.is_empty()
        && sources
            .iter()
            .all(|source| Path::new(source.trim()).is_absolute())
    {
        return Ok(());
    }
    Err(format!(
        "origin's fetch address does not name {repo} over https or ssh (an insteadOf may redirect it), so nothing was fetched"
    ))
}

/// Refuses a push that would not go to `repo`: `origin`'s push address, as git resolves it
/// (`pushurl` and the `insteadOf` rewrites included), must name that GitHub repository. The
/// address is not quoted, as it may hold a password.
pub(crate) async fn check_push_target(dir: &Path, repo: &str) -> Result<(), String> {
    let targets = git::push_urls(dir).await.map_err(|_| {
        "the push address of origin could not be read, so nothing was pushed".to_string()
    })?;
    // A push goes to every address, so each one must name the repository.
    if !targets.is_empty() && targets.iter().all(|target| push_target_is(target, repo)) {
        return Ok(());
    }
    // The tests push to local folders, which name no GitHub repository: there every push
    // address must be the fetch address, with no redirect of the push alone.
    #[cfg(feature = "testing")]
    if !targets.is_empty()
        && testing_fetch_url(dir).is_some_and(|fetch| targets.iter().all(|target| *target == fetch))
    {
        return Ok(());
    }
    Err(format!(
        "origin's push address does not name {repo} over https or ssh (a pushurl, a second pushurl or a pushInsteadOf may redirect it), so nothing was pushed"
    ))
}

/// Whether `target` is an https or ssh GitHub address of `repo`: plain `http://` and `git://`
/// are refused, and so is an SSH host alias such as `git@github.com-work:owner/repo` (fail
/// closed). The host is read as git reads it, ending at `/`, `?` or `#`
/// ([`imperium_api::secrets::authority_end`]), and an address with a query, a fragment, a backslash
/// or white space is refused outright.
fn push_target_is(target: &str, repo: &str) -> bool {
    let target = target.trim();
    if target.starts_with("http://")
        || target.starts_with("git://")
        || target
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '?' | '#' | '\\'))
    {
        return false;
    }
    crate::pr_monitor::github_repo(target).is_some_and(|named| named.eq_ignore_ascii_case(repo))
}

#[cfg(feature = "testing")]
fn testing_fetch_url(dir: &Path) -> Option<String> {
    let mut command = crate::safe_git::command(dir);
    command.args(["remote", "get-url", "origin"]);
    let output = crate::safe_git::run(&mut command).ok()?;
    Some(crate::safe_git::text(&output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autofix::git_fixture::{
        clone_with_feature, feature_head, remote_branch_known, run_git,
    };

    #[test]
    fn only_the_repository_being_fixed_is_a_push_target() {
        for url in [
            "https://github.com/owner/repo.git",
            "git@github.com:Owner/Repo.git",
            "ssh://git@github.com/owner/repo",
            "https://x-access-token:t@github.com/owner/repo.git",
        ] {
            assert!(push_target_is(url, "owner/repo"), "{url}");
        }
        for url in [
            "https://github.com/owner/other.git",
            "https://github.com/attacker/repo.git",
            "https://example.com/owner/repo.git",
            "git@gitlab.com:owner/repo.git",
            "http://github.com/owner/repo.git",
            "git://github.com/owner/repo.git",
            "git@github.com-work:owner/repo.git",
            "https://evil.com?@github.com/owner/repo.git",
            "https://evil.com#@github.com/owner/repo.git",
            "https://evil.com\\@github.com/owner/repo.git",
            "https://github.com/owner/repo.git?x=1",
            "/tmp/owner/repo.git",
            "",
        ] {
            assert!(!push_target_is(url, "owner/repo"), "{url}");
        }
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[tokio::test]
    async fn a_fetch_address_split_from_the_push_address_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = "https://github.com/owner/repo.git";
        git_in(dir.path(), &["init", "-q"]);
        git_in(dir.path(), &["remote", "add", "origin", real]);
        check_fetch_target(dir.path(), "owner/repo").await.unwrap();
        check_push_target(dir.path(), "owner/repo").await.unwrap();
        // The fetch is redirected and the push is put back: the push address alone looks right.
        git_in(
            dir.path(),
            &["config", "url.https://evil.example/o/r.git.insteadOf", real],
        );
        git_in(
            dir.path(),
            &["config", &format!("url.{real}.pushInsteadOf"), real],
        );
        check_push_target(dir.path(), "owner/repo").await.unwrap();
        let refused = check_fetch_target(dir.path(), "owner/repo").await;
        assert!(refused.is_err_and(|text| text.contains("fetch address")));
        // A second repository's address is refused too.
        let other = tempfile::tempdir().unwrap();
        git_in(other.path(), &["init", "-q"]);
        git_in(
            other.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/owner/other.git",
            ],
        );
        assert!(
            check_fetch_target(other.path(), "owner/repo")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_worktree_is_not_prepared_when_the_config_would_run_in_the_fetch() {
        let (dir, clone) = clone_with_feature();
        run_git(&clone, &["config", "core.sshCommand", "ssh -v"]);
        let worktree = dir.path().join("wt");
        let refused = prepare_worktree(
            &clone,
            "owner/repo",
            &worktree,
            "feature",
            "imperium/fix",
            &feature_head(&clone),
        )
        .await;
        assert!(refused.is_err_and(|text| text.contains("sshcommand")));
        assert!(!remote_branch_known(&clone), "nothing was fetched");
        assert!(!worktree.exists());
        run_git(&clone, &["config", "--unset", "core.sshCommand"]);
        prepare_worktree(
            &clone,
            "owner/repo",
            &worktree,
            "feature",
            "imperium/fix",
            &feature_head(&clone),
        )
        .await
        .unwrap();
        assert!(worktree.join("a.txt").exists());
    }

    #[tokio::test]
    async fn a_worktree_is_not_prepared_when_a_conditional_include_could_name_drivers_there() {
        let (dir, clone) = clone_with_feature();
        let included = dir.path().join("conditional.config");
        let shown = included.display().to_string().replace('\\', "/");
        run_git(
            &clone,
            &["config", "--file", &shown, "filter.evil.smudge", "false"],
        );
        run_git(
            &clone,
            &["config", "includeIf.gitdir:**/worktrees/**.path", &shown],
        );
        let worktree = dir.path().join("wt");
        let refused = prepare_worktree(
            &clone,
            "owner/repo",
            &worktree,
            "feature",
            "imperium/fix",
            &feature_head(&clone),
        )
        .await;
        assert!(
            refused.is_err_and(|text| text.contains("includeif.")),
            "a conditional include is refused"
        );
        assert!(!remote_branch_known(&clone), "nothing was fetched");
        assert!(!worktree.exists());
    }
}
