//! Reading pull request URLs and git remotes, and checking a repository against a session's own
//! `origin`.

use imperium_engine::Session;
use std::path::{Path, PathBuf};

use super::checkouts::{self, Limits};

/// The repository and number in `https://github.com/<owner>/<repo>/pull/<n>`; the page a user
/// copies may continue with `/files`, `/commits` or `/checks`, a query or a fragment.
pub(crate) fn parse_pr_url(url: &str) -> Result<(String, u64), String> {
    let bad = || {
        "a pull request URL looks like https://github.com/<owner>/<repo>/pull/<number>".to_string()
    };
    let rest = url
        .trim()
        .strip_prefix("https://github.com/")
        .ok_or_else(bad)?;
    let rest = rest.split(['#', '?']).next().unwrap_or_default();
    let parts: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
    let (owner, name, number) = match parts.as_slice() {
        [owner, name, "pull", number] => (owner, name, number),
        [owner, name, "pull", number, "files" | "commits" | "checks"] => (owner, name, number),
        _ => return Err(bad()),
    };
    let valid = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let number: u64 = number.parse().map_err(|_| bad())?;
    if !valid(owner) || !valid(name) || number == 0 {
        return Err(bad());
    }
    Ok((format!("{owner}/{name}"), number))
}

/// Where the authority of a URL ends in `rest` (the text after `scheme://`): at the first
/// `/`, `?` or `#`, which is where git and curl end the host, or at a character no URL holds
/// (a backslash, a quote, an angle bracket, white space) when the text is not a clean URL. The
/// one parser every check of a remote's host goes through, so none ends the host later than git
/// does (`https://evil.com?@github.com/o/r` is a host `evil.com`, not `github.com`).
pub(crate) fn authority_end(rest: &str) -> usize {
    rest.find(|c: char| {
        c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | '\\' | '`' | '<' | '>')
    })
    .unwrap_or(rest.len())
}

/// `owner/name` of a git remote URL on github.com (`https://`, `ssh://` or scp-style). A remote
/// with a query, a fragment, a backslash or white space is not one: git does not read it the way
/// a lenient parser does.
pub(crate) fn github_repo(remote: &str) -> Option<String> {
    let remote = remote.trim();
    if remote
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '?' | '#' | '\\'))
    {
        return None;
    }
    let path = ["https://", "http://", "ssh://", "git://"]
        .iter()
        .find_map(|scheme| remote.strip_prefix(scheme))
        .and_then(|rest| {
            let (authority, path) = rest.split_at(authority_end(rest));
            let path = path.strip_prefix('/')?;
            let host = authority.rsplit('@').next()?;
            let host = host.split(':').next()?;
            host.eq_ignore_ascii_case("github.com").then_some(path)
        })
        .or_else(|| {
            let (host, path) = remote.split_once(':')?;
            // A `/` before the first `:` makes git read a local path, not a host.
            if host.contains('/') || host.contains("//") {
                return None;
            }
            let host = host.rsplit('@').next()?;
            host.eq_ignore_ascii_case("github.com").then_some(path)
        })?;
    let path = path.trim_matches('/').trim_end_matches(".git");
    let (owner, name) = path.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .then(|| format!("{owner}/{name}"))
}

/// The GitHub repository a folder's `origin` remote names, read from the folder's git config
/// without running anything its configuration names.
pub(crate) fn origin_repo(folder: &Path) -> Option<String> {
    let mut command = crate::safe_git::command(folder);
    command.args(["config", "--get", "remote.origin.url"]);
    let output = crate::safe_git::run(&mut command).ok()?;
    github_repo(&crate::safe_git::text(&output))
}

/// Refuses a repository that is not one of the session's own `origin` remotes (a linked
/// worktree or a subfolder of a checkout resolves to its checkout's `origin`). A folder that is
/// a parent of repositories (an environment folder holding many checkouts, a worktree root)
/// counts the checkouts found under it ([`super::checkouts`]), bounded and cached. That only
/// says the session can reach the repository: it binds nothing, and another session's binding
/// of a repository does not make it this session's.
pub(crate) fn check_repo(session: &Session, repo: &str) -> Result<(), String> {
    checkout_dir(session, repo).map(|_| ())
}

/// The folder the session works on `repo` in: its own folder when that is a checkout of the
/// repository, else a checkout of it under one of the session's folders.
pub(crate) fn checkout_dir(session: &Session, repo: &str) -> Result<PathBuf, String> {
    let workspace = session.workspace();
    let mut folders = workspace.folders_display();
    folders.push(workspace.root().display().to_string());
    let named = |folder: &String| {
        origin_repo(Path::new(folder)).is_some_and(|origin| origin.eq_ignore_ascii_case(repo))
    };
    if let Some(folder) = folders.iter().find(|folder| named(folder)) {
        return Ok(PathBuf::from(folder));
    }
    let mut truncated = false;
    for folder in &folders {
        let (hit, cut) = checkouts::checkout_of(Path::new(folder), repo, Limits::DEFAULT);
        if let Some(path) = hit {
            return Ok(path);
        }
        truncated |= cut;
    }
    let more = if truncated {
        " (the search under its folders stopped at its limits)"
    } else {
        ""
    };
    Err(format!(
        "{repo} is not this session's origin repository{more}"
    ))
}

/// The folder to work `repo` in, as text: [`checkout_dir`], else the session's own folder.
pub(crate) fn work_folder(session: &Session, repo: &str) -> String {
    checkout_dir(session, repo).map_or_else(
        |_| session.project_dir().to_string(),
        |dir| dir.display().to_string(),
    )
}
