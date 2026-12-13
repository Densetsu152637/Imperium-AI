//! The read-only command set: commands that only read or print (`ls`, `cat`, `grep`, `git
//! status`, `echo $((1 + 2))`, ...) and may run without a rule once the user turns on
//! `permissions.read_only_commands` (see docs/05-tools-and-isolation.md#the-read-only-command-set).
//!
//! The set fails closed. A line is in it only when, read as the shell that runs it reads it
//! (`cmd` on Windows, `sh` elsewhere), every command it holds is one of the set's, with flags
//! the set accepts, and every path those commands name can be read from their words and is
//! neither secret nor under a credential folder. Path arguments are `Read` calls, in both
//! readings: a `Read` deny rule on one refuses the line and a `Read` ask rule asks, whatever
//! the setting says. Interpreters (`python -c`, `node -e`, `perl -e`) are never in the set: they can do
//! anything.
//!
//! What keeps a line out of the set: an unparseable line or one over 10,000 characters; a
//! redirect to or from a file; a substitution, a launcher or wrapper (`sudo`, `env`, `xargs`,
//! `timeout`), a leading assignment (`PATH=...`), or a program named by path; a `$VAR`, a `~user`
//! or a brace list in a path; a Windows network path; a path that cannot be resolved; a path
//! that is a secret file (`.env`, `*.pem`, `id_ed25519*`, the floor's list) or lies in a
//! credential folder (`~/.ssh`, `~/.aws`, ...) after symbolic links, junctions and other reparse
//! points are resolved; a glob whose matches include one; a recursive command (`grep -r`, `find`,
//! `ls -R`, `du`) that starts at or above a credential folder, or whose folder holds a secret
//! file or a link to one within the first [`MAX_WALK`] entries (or more entries than that).

use std::path::{Path, PathBuf};

use crate::permissions::{FLOOR_PATHS, glob, refused_access, resolved_form, user_only_dir};
use crate::rules::reader::{MAX_LINE, program_name, unquote};
use crate::rules::{Dialect, analyse, normalise_path};

/// Folders and files under the home folder that hold credentials. A path in one, or a recursive
/// command that starts above one, is never in the read-only set.
pub const CREDENTIAL_PATHS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".azure",
    ".kube",
    ".docker",
    ".config/gcloud",
    ".config/gh",
    ".config/hub",
    ".config/op",
    ".password-store",
    ".terraform.d",
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    ".pgpass",
    ".my.cnf",
    ".vault-token",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    "AppData/Roaming/gcloud",
    "AppData/Roaming/GitHub CLI",
];

/// How many entries a recursive command's folder is searched for secrets before it is kept out
/// of the set.
pub const MAX_WALK: usize = 5_000;

/// Most entries of one folder a glob is expanded over.
const MAX_GLOB: usize = 2_000;

/// A `Read` rule's verdict on one path: what the line's rules say about reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ReadRule {
    Ask,
    Deny,
}

/// What [`classify`] found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Verdict {
    /// Every command of the line is in the read-only set, in both readings.
    pub read_only: bool,
    /// The strongest `Read` rule a path argument of a recognised command met.
    pub rule: Option<ReadRule>,
}

/// Where a line runs, and how its paths are judged.
pub(crate) struct Checker<'a> {
    /// The working directory, on this machine.
    pub cwd: PathBuf,
    /// The home folder, on this machine; without one nothing is in the set.
    pub home: Option<PathBuf>,
    /// Whether a recursive command's folder is searched for secrets (only membership of the set
    /// needs it).
    pub walk: bool,
    /// The `Read` rules' verdict on a path (normalised with [`normalise_path`]).
    pub read_rule: &'a dyn Fn(&str) -> Option<ReadRule>,
}

/// Judges `line`, run by the shell of `running`: whether it is in the read-only set, and what
/// `Read` rules say of its paths in either reading.
pub(crate) fn classify(line: &str, running: Dialect, checker: &Checker<'_>) -> Verdict {
    let home = checker
        .home
        .as_deref()
        .and_then(|home| home.canonicalize().ok());
    let mut state = State {
        checker,
        credentials: home
            .as_deref()
            .map(|home| {
                CREDENTIAL_PATHS
                    .iter()
                    .map(|rest| fold(&normalise_path(&home.join(rest).to_string_lossy())))
                    .collect()
            })
            .unwrap_or_default(),
        home,
        read_only: true,
        counting: true,
        rule: None,
    };
    if state.home.is_none() || line.chars().count() > MAX_LINE {
        state.read_only = false;
    }
    for dialect in [Dialect::Posix, Dialect::Cmd] {
        state.counting = dialect == running;
        state.reading(line, dialect);
    }
    Verdict {
        read_only: state.read_only,
        rule: state.rule,
    }
}

struct State<'a, 'b> {
    checker: &'a Checker<'b>,
    home: Option<PathBuf>,
    /// The credential paths, normalised and folded.
    credentials: Vec<String>,
    read_only: bool,
    /// Whether this reading is the running shell's, so it decides membership of the set.
    counting: bool,
    rule: Option<ReadRule>,
}

/// One word of a command: as written, and as the program receives it.
#[derive(Debug, Clone)]
struct Word {
    raw: String,
    value: String,
}

/// What a recognised command reads.
#[derive(Debug, Default)]
struct Plan {
    /// Words naming files or folders it reads.
    paths: Vec<Word>,
    /// Whether it reads folders recursively.
    recursive: bool,
    /// For `cd`: the folder later commands run in (`None` is the home folder).
    cd: Option<Option<Word>>,
    /// Paths named inside a revision (`HEAD:.env`): checked by name, relative to the working
    /// directory.
    named: Vec<String>,
}

impl State<'_, '_> {
    fn out(&mut self) {
        if self.counting {
            self.read_only = false;
        }
    }

    fn reading(&mut self, line: &str, dialect: Dialect) {
        let analysis = analyse(line, dialect);
        if !analysis.parseable || analysis.parts.is_empty() || !analysis.redirects.is_empty() {
            self.out();
        }
        let mut cwd = self.checker.cwd.clone();
        for part in &analysis.parts {
            if part.embedded || part.dynamic || !part.assigned.is_empty() || part.core.is_empty() {
                self.out();
                continue;
            }
            // A wrapper or launcher was stripped to reach the command.
            if part.text.split(' ').next() != part.core.first().map(String::as_str) {
                self.out();
                continue;
            }
            let program = &part.core[0];
            if program.contains(['/', '\\']) || unquote(program).contains(['/', '\\']) {
                self.out();
                continue;
            }
            let name = program_name(program);
            let args: Vec<Word> = part.core[1..]
                .iter()
                .map(|raw| Word {
                    raw: raw.clone(),
                    value: unquote_for(raw, dialect),
                })
                .collect();
            let Some(plan) = plan(&name, &args, dialect) else {
                self.out();
                continue;
            };
            if let Some(target) = plan.cd {
                match target {
                    None => match &self.home {
                        Some(home) if dialect == Dialect::Posix => cwd = home.clone(),
                        _ => {}
                    },
                    Some(word) => match self.resolve(&word, &cwd) {
                        Some(Resolved::One(path)) => cwd = path,
                        _ => self.out(),
                    },
                }
                continue;
            }
            for revision in &plan.named {
                let path = cwd.join(revision);
                self.check_rules(&path);
                if secret_name(&path.to_string_lossy()) {
                    self.out();
                }
            }
            let mut paths = plan.paths;
            if paths.is_empty() && plan.recursive {
                paths.push(Word {
                    raw: ".".into(),
                    value: ".".into(),
                });
            }
            for word in &paths {
                if word.value == "-" {
                    continue;
                }
                match self.resolve(word, &cwd) {
                    None => self.out(),
                    Some(Resolved::One(path)) => self.check_path(&path, plan.recursive),
                    Some(Resolved::Many(found)) => {
                        for path in found {
                            self.check_path(&path, plan.recursive);
                        }
                    }
                }
            }
        }
    }

    /// The path a word names, resolved to its real path; several for a glob. `None` when it
    /// cannot be read from the word.
    fn resolve(&mut self, word: &Word, cwd: &Path) -> Option<Resolved> {
        let value = &word.value;
        if value.is_empty()
            || value.starts_with("\\\\")
            || value.starts_with("//")
            || word.raw.contains(['$', '`', '{', '%', '!'])
        {
            return None;
        }
        // `cmd` does not expand `~`, but a program may (and MSYS ones glob): read it as home in
        // both readings.
        let text = if word.raw.starts_with('~') {
            let rest = value.strip_prefix('~')?;
            if !(rest.is_empty() || rest.starts_with('/')) {
                // `~user`.
                return None;
            }
            let home = self.home.as_ref()?;
            format!("{}{rest}", home.to_string_lossy())
        } else {
            value.clone()
        };
        let path = cwd.join(&text);
        if !value.contains(['*', '?', '[']) {
            return resolved_form(&path).map(Resolved::One);
        }
        // A glob: only in its last segment, expanded here over the folder's entries (dot files
        // included, so nothing the shell could match is left out).
        let (folder, pattern) = match text.rfind(['/', '\\']) {
            Some(at) => (cwd.join(&text[..at.max(1)]), &text[at + 1..]),
            None => (cwd.to_path_buf(), text.as_str()),
        };
        if folder.to_string_lossy().contains(['*', '?', '[']) || pattern.is_empty() {
            return None;
        }
        let folder = resolved_form(&folder)?;
        self.check_path(&folder, false);
        let fold = cfg!(any(windows, target_os = "macos"));
        let mut found = Vec::new();
        for (count, entry) in std::fs::read_dir(&folder).ok()?.enumerate() {
            if count >= MAX_GLOB {
                return None;
            }
            let name = entry.ok()?.file_name().to_string_lossy().into_owned();
            if glob(pattern, &name, fold) {
                found.push(resolved_form(&folder.join(&name))?);
            }
        }
        Some(Resolved::Many(found))
    }

    /// Checks one resolved path a command reads.
    fn check_path(&mut self, path: &Path, recursive: bool) {
        self.check_rules(path);
        let normal = normalise_path(&path.to_string_lossy());
        if self.secret(path) {
            self.out();
            return;
        }
        if recursive
            && (self.above_credentials(&normal) || (self.checker.walk && self.holds_secret(path)))
        {
            self.out();
        }
    }

    fn check_rules(&mut self, path: &Path) {
        let normal = normalise_path(&path.to_string_lossy());
        if let Some(rule) = (self.checker.read_rule)(&normal) {
            self.rule = self.rule.max(Some(rule));
        }
    }

    /// A secret file, a path in a credential folder, or a folder the daemon keeps from agents.
    fn secret(&self, path: &Path) -> bool {
        let native = path.to_string_lossy().replace('\\', "/");
        let normal = fold(&normalise_path(&native));
        secret_name(&native)
            || refused_access(&native)
            || user_only_dir(&native)
            || self.credentials.iter().any(|folder| under(&normal, folder))
    }

    /// The path is a credential folder's ancestor (or the folder itself).
    fn above_credentials(&self, normal: &str) -> bool {
        let normal = fold(normal);
        self.credentials.iter().any(|folder| under(folder, &normal))
    }

    /// Whether a folder holds, within [`MAX_WALK`] entries, a secret file or a link that resolves
    /// to a secret or above a credential folder. More entries than that count as holding one.
    fn holds_secret(&self, folder: &Path) -> bool {
        if !folder.is_dir() {
            return false;
        }
        let mut pending = vec![folder.to_path_buf()];
        let mut seen = 0usize;
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                return true;
            };
            for entry in entries {
                seen += 1;
                if seen > MAX_WALK {
                    return true;
                }
                let Ok(entry) = entry else {
                    return true;
                };
                let path = entry.path();
                if secret_name(&path.to_string_lossy()) {
                    return true;
                }
                let Ok(kind) = entry.file_type() else {
                    return true;
                };
                if kind.is_symlink() || is_reparse_point(&path) {
                    let Ok(target) = path.canonicalize() else {
                        continue;
                    };
                    let normal = normalise_path(&target.to_string_lossy());
                    if self.secret(&target) || self.above_credentials(&normal) {
                        return true;
                    }
                } else if kind.is_dir() {
                    pending.push(path);
                }
            }
        }
        false
    }
}

/// A word as the program receives it: `sh` removes quotes and backslashes, `cmd` only double
/// quotes (a backslash is a path separator there).
fn unquote_for(raw: &str, dialect: Dialect) -> String {
    match dialect {
        Dialect::Posix => unquote(raw),
        Dialect::Cmd => raw.replace('"', ""),
    }
}

enum Resolved {
    One(PathBuf),
    Many(Vec<PathBuf>),
}

/// A junction or another reparse point that is not reported as a symbolic link.
#[cfg(windows)]
fn is_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
fn is_reparse_point(_path: &Path) -> bool {
    false
}

/// Whether the file name is one the safety floor guards as a secret.
fn secret_name(path: &str) -> bool {
    let normal = normalise_path(path);
    let name = normal.rsplit('/').next().unwrap_or(&normal);
    let fold = cfg!(any(windows, target_os = "macos"));
    FLOOR_PATHS.iter().any(|pattern| glob(pattern, name, fold))
}

fn fold(path: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        path.to_lowercase()
    } else {
        path.to_string()
    }
}

/// `path` is `folder` or under it.
fn under(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

// ---- the commands ----

/// How a program's arguments are read.
struct Options {
    /// Flags that take the next word as their value.
    valued: &'static [&'static str],
    /// Flags that keep the command out of the set (a long flag also with `=value`; a short one
    /// also inside a cluster such as `-fn`).
    banned: &'static [&'static str],
    /// Short flags (one character) that make the command recursive, alone or in a cluster.
    recursive_short: &'static [char],
    /// Long flags that make it recursive.
    recursive_long: &'static [&'static str],
}

const PLAIN: Options = Options {
    valued: &[],
    banned: &[],
    recursive_short: &[],
    recursive_long: &[],
};

/// The words a POSIX-style command line splits into: flags (with their values) and the rest.
struct Split {
    flags: Vec<String>,
    positional: Vec<Word>,
    /// Values of valued flags, in order with their flag.
    values: Vec<(String, Word)>,
    recursive: bool,
}

fn split(args: &[Word], options: &Options) -> Option<Split> {
    let mut out = Split {
        flags: Vec::new(),
        positional: Vec::new(),
        values: Vec::new(),
        recursive: false,
    };
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let value = word.value.as_str();
        if value == "--" {
            out.positional.extend(words.cloned());
            break;
        }
        if value.len() > 1 && value.starts_with('-') {
            let flag = value.split('=').next().unwrap_or(value);
            if flag.starts_with("--") {
                if options.banned.contains(&flag) {
                    return None;
                }
                out.recursive |= options.recursive_long.contains(&flag);
            } else {
                let cluster = &flag[1..];
                if options
                    .banned
                    .iter()
                    .filter(|banned| banned.len() == 2 && !banned.starts_with("--"))
                    .any(|banned| cluster.contains(&banned[1..]))
                {
                    return None;
                }
                out.recursive |= cluster
                    .chars()
                    .any(|c| options.recursive_short.contains(&c));
            }
            out.flags.push(flag.to_string());
            if !value.contains('=') && options.valued.contains(&flag) {
                let next = words.next()?;
                out.values.push((flag.to_string(), next.clone()));
            }
            continue;
        }
        out.positional.push(word.clone());
    }
    Some(out)
}

/// A `cmd` style flag (`/s`, `/b`, `/a:h`): only for the programs that take them.
fn slash_flag(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('/') else {
        return false;
    };
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let tail: String = chars.collect();
    (first.is_ascii_alphabetic() || first == '?')
        && (tail.is_empty()
            || tail
                .strip_prefix(':')
                .is_some_and(|value| value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')))
}

/// What a command in the set reads, or `None` when it is not in the set as written.
fn plan(name: &str, args: &[Word], dialect: Dialect) -> Option<Plan> {
    match name {
        "cat" | "realpath" => files(args, &PLAIN),
        "wc" => files(
            args,
            &Options {
                banned: &["--files0-from"],
                ..PLAIN
            },
        ),
        "stat" => files(
            args,
            &Options {
                valued: &["-c", "--format", "--printf"],
                ..PLAIN
            },
        ),
        "file" => files(
            args,
            &Options {
                valued: &["-F", "-P", "-e"],
                banned: &[
                    "-f",
                    "--files-from",
                    "-m",
                    "--magic-file",
                    "-C",
                    "--compile",
                ],
                ..PLAIN
            },
        ),
        "head" | "tail" => files(
            args,
            &Options {
                valued: &["-n", "-c"],
                banned: &["-f", "-F", "--follow", "--retry", "--pid"],
                ..PLAIN
            },
        ),
        "cut" => files(
            args,
            &Options {
                valued: &["-d", "-f", "-c", "-b"],
                ..PLAIN
            },
        ),
        // Windows' `sort` and `find` are other programs: `sort /o` writes, `find` reads every
        // file it names.
        "sort" if dialect == Dialect::Cmd => cmd_files(
            args,
            &["/o", "/t", "-o", "--output", "--compress", "-t", "--temp"],
        ),
        "find" if dialect == Dialect::Cmd => recursive(cmd_files(args, &[])),
        "date" if dialect == Dialect::Cmd => args
            .iter()
            .all(|word| word.value.eq_ignore_ascii_case("/t"))
            .then(Plan::default),
        "sort" => files(
            args,
            &Options {
                valued: &["-k", "-t", "-S"],
                banned: &[
                    "-o",
                    "--output",
                    "--compress-program",
                    "-T",
                    "--temporary-directory",
                    "--files0-from",
                ],
                ..PLAIN
            },
        ),
        "ls" => files(
            args,
            &Options {
                valued: &["-I", "-w", "-T", "--hide", "--ignore"],
                recursive_short: &['R'],
                recursive_long: &["--recursive"],
                ..PLAIN
            },
        ),
        "diff" => files(
            args,
            &Options {
                banned: &["-X", "--exclude-from", "--to-file", "--from-file"],
                recursive_short: &['r'],
                recursive_long: &["--recursive"],
                ..PLAIN
            },
        ),
        "du" => recursive(files(
            args,
            &Options {
                valued: &["-d", "-B", "-t"],
                banned: &["--files0-from", "-X", "--exclude-from"],
                ..PLAIN
            },
        )),
        "tree" => recursive(files(
            args,
            &Options {
                valued: &["-L", "-P", "-I", "--charset"],
                banned: &["-o", "-R", "--fromfile", "-H"],
                ..PLAIN
            },
        )),
        "dir" | "type" => {
            // `cmd`'s `dir` and `type`, and POSIX `dir` (like `ls`): `/s` lists recursively.
            let mut plan = Plan::default();
            for word in args {
                if slash_flag(&word.value) {
                    plan.recursive |= word.value.eq_ignore_ascii_case("/s");
                } else if word.value.starts_with('-') && word.value.len() > 1 {
                    plan.recursive |= word.value.contains('R');
                } else {
                    plan.paths.push(word.clone());
                }
            }
            Some(plan)
        }
        "grep" | "egrep" | "fgrep" => grep(args),
        "findstr" => findstr(args),
        "find" => find(args),
        "echo" => echo(args, dialect),
        "pwd" | "true" | "false" | "whoami" | "uname" | "basename" | "dirname" | "tr" => {
            Some(Plan::default())
        }
        "which" => args
            .iter()
            .all(|word| !word.value.starts_with('-') || word.value == "-a")
            .then(Plan::default),
        "where" => args
            .iter()
            .all(|word| !word.value.eq_ignore_ascii_case("/r"))
            .then(Plan::default),
        "date" => date(args),
        "cd" | "chdir" => cd(args, dialect),
        "git" => git(args),
        "awk" | "gawk" | "mawk" | "nawk" => awk(args, dialect),
        _ => None,
    }
}

/// A Windows program with `/x` flags: every other word is checked as a path, and a flag that
/// starts with one of `banned` keeps it out of the set.
fn cmd_files(args: &[Word], banned: &[&str]) -> Option<Plan> {
    let mut plan = Plan::default();
    for word in args {
        let lower = word.value.to_ascii_lowercase();
        if banned.iter().any(|flag| lower.starts_with(flag)) {
            return None;
        }
        if !slash_flag(&word.value) {
            plan.paths.push(word.clone());
        }
    }
    Some(plan)
}

fn recursive(plan: Option<Plan>) -> Option<Plan> {
    plan.map(|plan| Plan {
        recursive: true,
        ..plan
    })
}

/// A command whose arguments other than flags are the files it reads.
fn files(args: &[Word], options: &Options) -> Option<Plan> {
    let split = split(args, options)?;
    Some(Plan {
        paths: split.positional,
        recursive: split.recursive,
        ..Plan::default()
    })
}

fn grep(args: &[Word]) -> Option<Plan> {
    let mut split = split(
        args,
        &Options {
            valued: &[
                "-e", "-f", "-m", "-A", "-B", "-C", "-d", "-D", "--file", "--regexp",
            ],
            recursive_short: &['r', 'R'],
            recursive_long: &["--recursive", "--dereference-recursive"],
            ..PLAIN
        },
    )?;
    let mut paths = Vec::new();
    let mut pattern_given = false;
    for (flag, value) in &split.values {
        match flag.as_str() {
            "-e" | "--regexp" => pattern_given = true,
            "-f" | "--file" => {
                pattern_given = true;
                paths.push(value.clone());
            }
            "-d" => split.recursive |= value.value == "recurse",
            _ => {}
        }
    }
    split.recursive |= args
        .iter()
        .any(|word| word.value == "--directories=recurse");
    pattern_given |= split
        .flags
        .iter()
        .any(|flag| flag == "--regexp" || flag == "--file");
    for word in args {
        if let Some(file) = word.value.strip_prefix("--file=") {
            paths.push(Word {
                raw: file.to_string(),
                value: file.to_string(),
            });
        }
    }
    let mut positional = split.positional.into_iter();
    if !pattern_given {
        positional.next()?;
    }
    paths.extend(positional);
    Some(Plan {
        paths,
        recursive: split.recursive,
        ..Plan::default()
    })
}

fn findstr(args: &[Word]) -> Option<Plan> {
    let mut plan = Plan::default();
    let mut pattern_given = false;
    let mut positional = Vec::new();
    for word in args {
        let lower = word.value.to_ascii_lowercase();
        if lower.starts_with("/f:") {
            // A file listing the files to search: they cannot be read from the line.
            return None;
        }
        if lower.starts_with("/c:") {
            pattern_given = true;
        } else if let Some(file) = word.value.get(3..).filter(|_| lower.starts_with("/g:")) {
            pattern_given = true;
            plan.paths.push(Word {
                raw: file.to_string(),
                value: file.to_string(),
            });
        } else if slash_flag(&word.value) {
            plan.recursive |= lower == "/s";
        } else {
            positional.push(word.clone());
        }
    }
    let mut positional = positional.into_iter();
    if !pattern_given {
        positional.next()?;
    }
    plan.paths.extend(positional);
    Some(plan)
}

fn find(args: &[Word]) -> Option<Plan> {
    const BANNED: &[&str] = &[
        "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprint0", "-fprintf", "-fls",
    ];
    let mut plan = Plan {
        recursive: true,
        ..Plan::default()
    };
    let mut words = args.iter().peekable();
    while words
        .peek()
        .is_some_and(|word| matches!(word.value.as_str(), "-H" | "-L" | "-P"))
    {
        words.next();
    }
    let mut expression = false;
    for word in words {
        let value = word.value.as_str();
        if BANNED.contains(&value) {
            return None;
        }
        if value.starts_with('-') || matches!(value, "(" | ")" | "!" | ",") {
            expression = true;
        }
        if !expression {
            plan.paths.push(word.clone());
        }
    }
    Some(plan)
}

/// `echo`: prints its words. In the POSIX reading a word may not expand anything but plain
/// arithmetic on numbers (`$((270 + 167))`).
fn echo(args: &[Word], dialect: Dialect) -> Option<Plan> {
    if dialect == Dialect::Cmd {
        return Some(Plan::default());
    }
    let mut text: String = args
        .iter()
        .map(|word| word.raw.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    while let Some(start) = text.find("$((") {
        let end = text[start..].find("))").map(|at| start + at)?;
        let inner = &text[start + 3..end];
        if !inner.chars().all(|c| {
            c.is_ascii_digit() || matches!(c, ' ' | '+' | '-' | '*' | '/' | '%' | '(' | ')')
        }) {
            return None;
        }
        text.replace_range(start..end + 2, "0");
    }
    (!text.contains(['$', '`'])).then(Plan::default)
}

fn date(args: &[Word]) -> Option<Plan> {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let value = word.value.as_str();
        match value {
            "-u" | "--utc" | "--universal" | "-R" | "--rfc-email" => {}
            "-d" => {
                words.next()?;
            }
            _ if value.starts_with('+')
                || value.starts_with("--date=")
                || value.starts_with("-I")
                || value.starts_with("--iso-8601")
                || value.starts_with("--rfc-3339") => {}
            _ => return None,
        }
    }
    Some(Plan::default())
}

fn cd(args: &[Word], dialect: Dialect) -> Option<Plan> {
    let positional: Vec<&Word> = args
        .iter()
        .filter(|word| {
            !(matches!(word.value.as_str(), "-P" | "-L")
                || (dialect == Dialect::Cmd && word.value.eq_ignore_ascii_case("/d")))
        })
        .collect();
    match positional.as_slice() {
        [] => Some(Plan {
            cd: Some(None),
            ..Plan::default()
        }),
        [word] if word.value != "-" && !word.value.starts_with('-') => Some(Plan {
            cd: Some(Some((*word).clone())),
            ..Plan::default()
        }),
        _ => None,
    }
}

/// Read-only `git`: the subcommand comes first (no `-c`, `-C` or `--git-dir` before it), and only
/// subcommands and forms that never write. Every other word is checked as a path, and a path
/// named inside a revision (`HEAD:.env`) by its name.
fn git(args: &[Word]) -> Option<Plan> {
    let (sub, rest) = args.split_first()?;
    let flags: Vec<&str> = rest
        .iter()
        .map(|word| word.value.as_str())
        .filter(|value| value.starts_with('-'))
        .collect();
    let positional: Vec<&Word> = rest
        .iter()
        .filter(|word| !word.value.starts_with('-'))
        .collect();
    let only = |allowed: &[&str]| flags.iter().all(|flag| allowed.contains(flag));
    let fine = match sub.value.as_str() {
        "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" | "blame" | "describe" => {
            !flags.iter().any(|flag| {
                flag.starts_with("--output") || flag.starts_with("-O") || *flag == "--ext-diff"
            })
        }
        "branch" => {
            only(&[
                "-a",
                "-r",
                "-v",
                "-vv",
                "-l",
                "--list",
                "--all",
                "--remotes",
                "--verbose",
                "--show-current",
                "--no-color",
            ]) && (positional.is_empty() || flags.iter().any(|f| matches!(*f, "-l" | "--list")))
        }
        "tag" => {
            only(&["-l", "--list", "-n"])
                && (positional.is_empty() || flags.iter().any(|f| matches!(*f, "-l" | "--list")))
        }
        "remote" => only(&["-v", "--verbose"]) && positional.is_empty(),
        "stash" => {
            matches!(
                positional.first().map(|word| word.value.as_str()),
                Some("list" | "show")
            ) && !flags.iter().any(|flag| flag.starts_with("--output"))
        }
        _ => false,
    };
    if !fine {
        return None;
    }
    let mut plan = Plan::default();
    for word in positional {
        if let Some((_, path)) = word.value.rsplit_once(':') {
            if !path.is_empty() {
                plan.named.push(path.to_string());
            }
        } else {
            plan.paths.push(word.clone());
        }
    }
    Some(plan)
}

/// `awk 'BEGIN {print 7305+166}'`: one single-quoted program that only computes and prints.
fn awk(args: &[Word], dialect: Dialect) -> Option<Plan> {
    const BANNED: &[&str] = &[
        "system", "getline", "ENVIRON", "PROCINFO", "close", ">", "|", "@", "\\",
    ];
    if dialect != Dialect::Posix {
        return None;
    }
    let [program] = args else {
        return None;
    };
    let raw = program.raw.as_str();
    let inner = raw.strip_prefix('\'')?.strip_suffix('\'')?;
    if inner.contains('\'') || !inner.trim_start().starts_with("BEGIN") {
        return None;
    }
    (!BANNED.iter().any(|banned| inner.contains(banned))).then(Plan::default)
}
