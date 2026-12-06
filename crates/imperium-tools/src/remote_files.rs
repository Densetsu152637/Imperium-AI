//! File and command tools for a remote workspace: every call is a short `sh -c` script run in
//! the runtime (`cat`, `ls`, `mkdir -p` with `cat >` fed from standard input), so nothing but a
//! POSIX shell is needed there.

use std::cmp::Ordering;
use std::sync::PoisonError;
use std::time::Duration;

use crate::runtime::{RunOutput, sh_quote};
use crate::search::{GrepQuery, MAX_GREP_FILE, MAX_VISITED};
use crate::workspace::RemoteFolders;
use crate::{ToolError, Workspace};

/// How long one file operation may take in the runtime.
const FILE_TIMEOUT: Duration = Duration::from_secs(60);

/// Runs `script` in the runtime. Its client is a command on this machine, capped under the
/// workspace's session and environment.
async fn run(
    workspace: &Workspace,
    remote: &RemoteFolders,
    script: &str,
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<RunOutput, ToolError> {
    let spec = remote.target.command(&remote.folders[0], script);
    crate::caps::with_scope(
        workspace.cap_scope().clone(),
        remote.runner.run(&spec, stdin, timeout),
    )
    .await
}

/// The workspace's runtime, for an operation run through its client (`docker exec`, `wsl.exe`,
/// `ssh`), a process on this machine: refused in a workspace without host processes, before the
/// runner is asked to start anything. Every operation here starts with it.
fn remote(workspace: &Workspace) -> Result<&RemoteFolders, ToolError> {
    workspace.check_host_processes()?;
    workspace
        .remote_folders()
        .ok_or_else(|| ToolError::Io("not a remote workspace".into()))
}

/// A failed operation's message, naming the path the agent gave.
fn failed(shown: &str, output: &RunOutput) -> ToolError {
    let message = output.message();
    ToolError::Io(if message.is_empty() {
        format!("{shown}: failed in the runtime")
    } else {
        format!("{shown}: {message}")
    })
}

pub(crate) async fn read_bytes(workspace: &Workspace, path: &str) -> Result<Vec<u8>, ToolError> {
    let remote = remote(workspace)?;
    let full = workspace.resolve_remote(path, false)?;
    let output = run(
        workspace,
        remote,
        &format!("cat -- {}", sh_quote(&full)),
        None,
        FILE_TIMEOUT,
    )
    .await?;
    if !output.success() {
        if output.message().contains("Is a directory") {
            return Err(ToolError::Invalid(format!(
                "{path} is a directory; use list_dir to see what is in it"
            )));
        }
        return Err(failed(path, &output));
    }
    Ok(output.stdout)
}

pub(crate) async fn read_text(workspace: &Workspace, path: &str) -> Result<String, ToolError> {
    String::from_utf8(read_bytes(workspace, path).await?)
        .map_err(|_| ToolError::Invalid(format!("{path} is not UTF-8 text")))
}

/// Writes `content` to `path` (making its folder), returning the path as shown to the model.
pub(crate) async fn write(
    workspace: &Workspace,
    path: &str,
    content: &[u8],
) -> Result<String, ToolError> {
    let remote = remote(workspace)?;
    let full = workspace.resolve_remote(path, true)?;
    let parent = full.rsplit_once('/').map_or("/", |(parent, _)| parent);
    let parent = if parent.is_empty() { "/" } else { parent };
    let script = format!(
        "mkdir -p -- {} && cat > {}",
        sh_quote(parent),
        sh_quote(&full)
    );
    let output = run(workspace, remote, &script, Some(content), FILE_TIMEOUT).await?;
    if !output.success() {
        return Err(failed(path, &output));
    }
    Ok(workspace.display_remote(&full))
}

pub(crate) async fn list(
    workspace: &Workspace,
    path: &str,
    offset: usize,
) -> Result<String, ToolError> {
    let remote = remote(workspace)?;
    let full = workspace.resolve_remote(path, false)?;
    let output = run(
        workspace,
        remote,
        &format!("ls -1Ap -- {}", sh_quote(&full)),
        None,
        FILE_TIMEOUT,
    )
    .await?;
    if !output.success() {
        return Err(failed(path, &output));
    }
    let mut entries: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim_end_matches('\r').to_string())
        .filter(|line| !line.is_empty())
        .collect();
    entries.sort();
    Ok(crate::files::page_listing(
        &workspace.display_remote(&full),
        &entries,
        offset,
    ))
}

/// Runs a command line in the root folder inside the runtime.
pub(crate) async fn command(
    workspace: &Workspace,
    line: &str,
    timeout: Duration,
) -> Result<RunOutput, ToolError> {
    run(workspace, remote(workspace)?, line, None, timeout).await
}

/// What the runtime has installed, as one probe found it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tools {
    pub rg: bool,
    pub grep: bool,
    pub git: bool,
    pub setsid: bool,
    /// `xargs -0` takes a NUL-separated list on standard input.
    pub xargs0: bool,
    /// `head -z` cuts a NUL-separated list.
    pub head_z: bool,
}

/// The script that finds out what the runtime has: one `has <tool>` line for each.
const PROBE_SCRIPT: &str = r#"for t in rg grep git setsid; do if command -v "$t" >/dev/null 2>&1; then echo "has $t"; fi; done
if printf 'a\0b\0' | xargs -0 printf '%s\n' >/dev/null 2>&1; then echo "has xargs0"; fi
if printf 'a\0b\0' | head -z -n 1 >/dev/null 2>&1; then echo "has head_z"; fi"#;

/// What a probe's output says the runtime has.
fn parse_probe(stdout: &str) -> Tools {
    let mut tools = Tools::default();
    for line in stdout.lines() {
        match line.trim() {
            "has rg" => tools.rg = true,
            "has grep" => tools.grep = true,
            "has git" => tools.git = true,
            "has setsid" => tools.setsid = true,
            "has xargs0" => tools.xargs0 = true,
            "has head_z" => tools.head_z = true,
            _ => {}
        }
    }
    tools
}

/// What the runtime has installed, asked once per workspace (and its copies) and kept.
pub(crate) async fn probe(workspace: &Workspace) -> Result<Tools, ToolError> {
    let remote = remote(workspace)?;
    let known = *remote.probed.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(tools) = known {
        return Ok(tools);
    }
    let output = run(workspace, remote, PROBE_SCRIPT, None, FILE_TIMEOUT).await?;
    if !output.success() {
        return Err(failed("the runtime", &output));
    }
    let tools = parse_probe(&String::from_utf8_lossy(&output.stdout));
    *remote.probed.lock().unwrap_or_else(PoisonError::into_inner) = Some(tools);
    Ok(tools)
}

/// The files under a folder, as the runtime listed them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteListing {
    /// The folder the names are relative to (an absolute path in the runtime).
    pub dir: String,
    /// Names relative to `dir`, sorted the way a directory walk sorts them.
    pub files: Vec<String>,
    /// Whether `.gitignore` and the other ignore files were applied (git listed the files).
    pub ignore_applied: bool,
    /// Whether the list was cut at the limit.
    pub stopped: bool,
}

/// `parent/name`, without a doubled `/` at the root.
pub(crate) fn join_path(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// How a directory walk orders paths: name by name, so `a/b` comes before `a.txt`.
pub(crate) fn path_order(left: &str, right: &str) -> Ordering {
    left.split('/').cmp(right.split('/'))
}

/// The script that lists the files under `dir`, NUL-separated and after a first word saying how
/// (`git`, `find`, or `file` when `dir` is a file, which is then the only name, in full). `dir`
/// is the only text put into it, as one quoted word.
fn list_script(dir: &str, include_ignored: bool, tools: Tools, limit: usize) -> String {
    let dir = sh_quote(dir);
    // One more than the limit, so a longer list can be told from one that fits.
    let cut = if tools.head_z {
        format!(" | head -z -n {}", limit + 1)
    } else {
        String::new()
    };
    let find = format!("find . -name .git -prune -o -type f -print0{cut}");
    let listing = if tools.git && !include_ignored {
        format!(
            "if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then printf 'git\\0'; \
             git ls-files -z -co --exclude-standard{cut}; else printf 'find\\0'; {find}; fi"
        )
    } else {
        format!("printf 'find\\0'; {find}")
    };
    format!(
        "if [ -f {dir} ]; then printf 'file\\0%s\\0' {dir}; exit 0; fi; \
         cd -- {dir} || exit 3; {listing}"
    )
}

/// What a listing script printed, as a listing of `dir`.
fn parse_listing(dir: &str, stdout: &[u8], limit: usize) -> Result<RemoteListing, ToolError> {
    let mut words = stdout
        .split(|byte| *byte == 0)
        .filter(|word| !word.is_empty())
        .map(|word| String::from_utf8_lossy(word).into_owned());
    let how = words.next().unwrap_or_default();
    let mut listing = RemoteListing {
        dir: dir.to_string(),
        files: Vec::new(),
        ignore_applied: how == "git",
        stopped: false,
    };
    match how.as_str() {
        "file" => {
            let full = words.next().unwrap_or_default();
            let (parent, name) = full.rsplit_once('/').unwrap_or(("", full.as_str()));
            listing.dir = if parent.is_empty() {
                "/".into()
            } else {
                parent.into()
            };
            listing.files = vec![name.to_string()];
            // One named file: no ignore file applies to it.
            listing.ignore_applied = true;
            return Ok(listing);
        }
        "git" | "find" => {}
        _ => {
            return Err(ToolError::Io(
                "the runtime did not list the files (it needs a POSIX shell with find)".into(),
            ));
        }
    }
    let mut files: Vec<String> = words
        .map(|word| word.strip_prefix("./").map_or(word.clone(), str::to_string))
        .collect();
    if files.len() > limit {
        files.truncate(limit);
        listing.stopped = true;
    }
    files.sort_by(|left, right| path_order(left, right));
    files.dedup();
    listing.files = files;
    Ok(listing)
}

/// The files under `path` (a folder, or one file) in the runtime: inside a git work tree with
/// `git` present, what git lists (so `.gitignore` is honoured the way git does), else what
/// `find` lists, with `.git` left out; `include_ignored` always uses `find`. At most
/// [`MAX_VISITED`] are kept. Nothing is matched here.
pub(crate) async fn list_files(
    workspace: &Workspace,
    path: &str,
    include_ignored: bool,
) -> Result<RemoteListing, ToolError> {
    let remote = remote(workspace)?;
    let dir = workspace.resolve_remote(path, false)?;
    let tools = probe(workspace).await?;
    let script = list_script(&dir, include_ignored, tools, MAX_VISITED);
    let output = run(workspace, remote, &script, None, FILE_TIMEOUT).await?;
    if output.code == Some(3) {
        return Err(ToolError::Io(format!("{path}: no such folder")));
    }
    if !output.success() && output.stdout.is_empty() {
        return Err(failed(path, &output));
    }
    parse_listing(&dir, &output.stdout, MAX_VISITED)
}

/// The program that searches file contents in the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Engine {
    /// `rg --json`: Rust regex syntax, as the local tool.
    Rg,
    /// `grep -E`: the runtime's own dialect.
    Grep,
}

impl Engine {
    /// The engine the runtime has: `rg` first, else `grep`.
    pub(crate) fn of(tools: Tools) -> Option<Engine> {
        if tools.rg {
            Some(Engine::Rg)
        } else if tools.grep {
            Some(Engine::Grep)
        } else {
            None
        }
    }
}

/// Most bytes of file names one search command carries when the runtime has no `xargs -0`.
const ARGV_BYTES: usize = 100_000;

/// The search program with its options, ending in `--` (the files follow). The pattern is one
/// quoted word after `-e`.
fn engine_command(engine: Engine, query: &GrepQuery, context: usize) -> String {
    let mut command = match engine {
        Engine::Rg => format!("rg --json --no-config --max-filesize {MAX_GREP_FILE}"),
        Engine::Grep => "grep -n -H -I -E".to_string(),
    };
    if query.case_insensitive {
        command.push_str(" -i");
    }
    if context > 0 {
        command.push_str(&format!(" -C {context}"));
    }
    command.push_str(&format!(" -e {} --", sh_quote(&query.pattern)));
    command
}

/// The scripts that search `files` (names relative to `dir`), each with what goes to its
/// standard input: one script fed the NUL-separated names through `xargs -0`, or without it
/// scripts that carry the quoted names, each under [`ARGV_BYTES`].
fn search_scripts(
    dir: &str,
    engine: Engine,
    query: &GrepQuery,
    context: usize,
    files: &[String],
    xargs0: bool,
) -> Vec<(String, Option<Vec<u8>>)> {
    let command = engine_command(engine, query, context);
    let enter = format!("cd -- {} && ", sh_quote(dir));
    if xargs0 {
        let mut names = Vec::new();
        for file in files {
            names.extend_from_slice(file.as_bytes());
            names.push(0);
        }
        return vec![(format!("{enter}xargs -0 {command}"), Some(names))];
    }
    let mut scripts = Vec::new();
    let mut words = String::new();
    for file in files {
        let word = sh_quote(file);
        if !words.is_empty() && words.len() + word.len() + 1 > ARGV_BYTES {
            scripts.push((format!("{enter}{command}{words}"), None));
            words.clear();
        }
        words.push(' ');
        words.push_str(&word);
    }
    if !words.is_empty() {
        scripts.push((format!("{enter}{command}{words}"), None));
    }
    scripts
}

/// What the search programs wrote, over every command that ran.
#[derive(Debug, Default)]
pub(crate) struct SearchOutput {
    pub stdout: String,
    pub stderr: String,
}

/// Searches `files` (names relative to `dir`, none empty) with `engine`.
pub(crate) async fn search_files(
    workspace: &Workspace,
    dir: &str,
    engine: Engine,
    query: &GrepQuery,
    context: usize,
    files: &[String],
) -> Result<SearchOutput, ToolError> {
    let remote = remote(workspace)?;
    let tools = probe(workspace).await?;
    let mut found = SearchOutput::default();
    for (script, stdin) in search_scripts(dir, engine, query, context, files, tools.xargs0) {
        let output = run(workspace, remote, &script, stdin.as_deref(), FILE_TIMEOUT).await?;
        found
            .stdout
            .push_str(&String::from_utf8_lossy(&output.stdout));
        found
            .stderr
            .push_str(&String::from_utf8_lossy(&output.stderr));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Tools {
        Tools {
            rg: true,
            grep: true,
            git: true,
            setsid: true,
            xargs0: true,
            head_z: true,
        }
    }

    #[test]
    fn a_probe_names_what_the_runtime_has() {
        let found = parse_probe("has rg\nhas git\nnoise\nhas xargs0\n");
        assert_eq!(
            found,
            Tools {
                rg: true,
                git: true,
                xargs0: true,
                ..Tools::default()
            }
        );
        assert_eq!(Engine::of(found), Some(Engine::Rg));
        assert_eq!(
            Engine::of(Tools {
                grep: true,
                ..Tools::default()
            }),
            Some(Engine::Grep)
        );
        assert_eq!(Engine::of(Tools::default()), None);
    }

    #[test]
    fn names_with_spaces_and_newlines_survive_the_listing() {
        let listed = b"git\0a b.txt\0new\nline.rs\0src/z.rs\0src/a.rs\0src.txt\0";
        let listing = parse_listing("/app", listed, 100).unwrap();
        assert!(listing.ignore_applied && !listing.stopped);
        // Name by name: everything in `src/` comes before `src.txt`.
        assert_eq!(
            listing.files,
            ["a b.txt", "new\nline.rs", "src/a.rs", "src/z.rs", "src.txt"]
        );
        let found = parse_listing("/app", b"find\0./x/y.rs\0./z.rs\0", 100).unwrap();
        assert!(!found.ignore_applied);
        assert_eq!(found.files, ["x/y.rs", "z.rs"]);
        let cut = parse_listing("/app", b"find\0./a\0./b\0./c\0", 2).unwrap();
        assert!(cut.stopped);
        assert_eq!(cut.files, ["a", "b"]);
        let one = parse_listing("/app", b"file\0/app/src/lib.rs\0", 100).unwrap();
        assert_eq!(
            (one.dir.as_str(), one.files),
            ("/app/src", vec!["lib.rs".to_string()])
        );
        assert!(parse_listing("/app", b"", 100).is_err());
    }

    #[test]
    fn the_listing_script_picks_git_or_find_and_quotes_the_folder() {
        let script = list_script("/srv/it's here", false, tools(), 200_000);
        assert!(script.contains("git ls-files -z -co --exclude-standard | head -z -n 200001"));
        assert!(script.contains("find . -name .git -prune -o -type f -print0 | head -z -n 200001"));
        assert!(
            script.contains("cd -- '/srv/it'\\''s here' || exit 3"),
            "{script}"
        );
        assert!(!script.contains("'/srv/it's"), "{script}");
        let ignored = list_script("/app", true, tools(), 10);
        assert!(!ignored.contains("ls-files"), "{ignored}");
        let plain = list_script(
            "/app",
            false,
            Tools {
                git: false,
                head_z: false,
                ..tools()
            },
            10,
        );
        assert!(
            !plain.contains("ls-files") && !plain.contains("head"),
            "{plain}"
        );
    }

    #[test]
    fn a_hostile_pattern_and_names_stay_one_word_each() {
        let query = GrepQuery {
            pattern: "x'; touch /tmp/pwn; echo '$(id)`id`".into(),
            glob: None,
            case_insensitive: true,
            context: 2,
        };
        let command = engine_command(Engine::Rg, &query, 2);
        assert!(command.starts_with("rg --json --no-config --max-filesize 10485760 -i -C 2 -e '"));
        assert!(
            command.ends_with(r"x'\''; touch /tmp/pwn; echo '\''$(id)`id`' --"),
            "{command}"
        );
        let dash = GrepQuery {
            pattern: "-oProxyCommand=x".into(),
            ..query.clone()
        };
        assert!(engine_command(Engine::Grep, &dash, 0).ends_with(" -e '-oProxyCommand=x' --"));
        let files = vec!["a'b".to_string(), "-rf".to_string(), "c\nd; id".to_string()];
        let argv = search_scripts("/d'ir", Engine::Grep, &query, 0, &files, false);
        assert_eq!(argv.len(), 1);
        assert!(argv[0].1.is_none());
        assert!(
            argv[0].0.starts_with("cd -- '/d'\\''ir' && grep "),
            "{}",
            argv[0].0
        );
        assert!(
            argv[0].0.ends_with(" -- 'a'\\''b' '-rf' 'c\nd; id'"),
            "{}",
            argv[0].0
        );
        let fed = search_scripts("/d", Engine::Rg, &query, 0, &files, true);
        assert_eq!(fed.len(), 1);
        assert!(fed[0].0.contains("&& xargs -0 rg "), "{}", fed[0].0);
        assert!(!fed[0].0.contains("a'b"), "names go on stdin: {}", fed[0].0);
        assert_eq!(fed[0].1.as_deref(), Some(&b"a'b\0-rf\0c\nd; id\0"[..]));
    }

    #[test]
    fn many_names_are_split_into_commands_under_the_byte_limit() {
        let query = GrepQuery {
            pattern: "x".into(),
            glob: None,
            case_insensitive: false,
            context: 0,
        };
        let files: Vec<String> = (0..5000).map(|n| format!("dir/file{n:05}.txt")).collect();
        let scripts = search_scripts("/d", Engine::Grep, &query, 0, &files, false);
        assert!(scripts.len() > 1);
        assert!(
            scripts
                .iter()
                .all(|(script, _)| script.len() < ARGV_BYTES + 200)
        );
        let words: usize = scripts
            .iter()
            .map(|(script, _)| script.matches("'dir/file").count())
            .sum();
        assert_eq!(words, files.len());
    }
}
