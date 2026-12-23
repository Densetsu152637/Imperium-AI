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
//! `timeout`), a leading assignment (`PATH=...`), or a program named by path; a flag not on the
//! command's list, matched exactly (so no abbreviation such as `--recur`, and no flag that
//! writes, runs a program or names a file the plan does not check), and a flag whose value some
//! build takes from the next word written without one (`grep -C 0`); a word that may expand
//! (`$VAR`, a backquote, and in `cmd`'s reading `%VAR%` or `!VAR!`) anywhere in the command; in
//! `cmd`'s reading a single quote (MSYS programs strip it) or a `where` word with a `:`; a
//! `~user` or a brace list in a path; a Windows network path; a path that cannot be resolved
//! (a dangling link among them); a path that is a secret file (`.env`, `*.pem`, `id_ed25519*`,
//! the floor's list) or lies in a credential folder (`~/.ssh`, `~/.aws`, ...) after symbolic
//! links, junctions and other reparse points are resolved; a glob whose matches include one; a
//! recursive command (`grep -r`, `find`, `ls -R`, `du`, `findstr /s`) that starts at or above a
//! credential folder, or whose folder holds a secret file or a link to one within the first
//! [`MAX_WALK`] entries (or more entries than that). The working directory a command reads when
//! it names no path (`ls`, `grep -r x`) and the folder a `/s` file spec is matched below
//! (`findstr /s key *.pem`) are checked like named ones.

use std::path::{Path, PathBuf};

use imperium_api::glob::exact;

use crate::permissions::{FLOOR_PATHS, refused_access, resolved_form, user_only_dir};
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

/// Whether `line`, run from `cwd`, is one plain command of the read-only set, so that stopping it
/// at any moment leaves nothing half done (a Ratio harness's cancellation class).
///
/// Narrower than the set itself, which takes `ls && cat a`: a line with a second command, a pipe,
/// a redirect, a grouping, an escape of the shell or a line break is not one, even where the
/// character is quoted. What the line reads is not judged here: the permission rules do that.
#[must_use]
pub fn is_single_read(line: &str, cwd: &Path) -> bool {
    const COMPOUND: [char; 9] = ['|', '&', ';', '<', '>', '(', ')', '`', '^'];
    if line.contains(COMPOUND) || line.chars().any(char::is_control) {
        return false;
    }
    let running = if cfg!(windows) {
        Dialect::Cmd
    } else {
        Dialect::Posix
    };
    let analysis = analyse(line, running);
    if !analysis.parseable || analysis.parts.len() != 1 || !analysis.redirects.is_empty() {
        return false;
    }
    let no_rule = |_: &str| None;
    let checker = Checker {
        cwd: cwd.to_path_buf(),
        home: crate::permissions::home_dir().map(PathBuf::from),
        walk: false,
        read_rule: &no_rule,
    };
    classify(line, running, &checker).read_only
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

/// Where a command matches the file specs it is given.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Spec {
    /// In the folder the spec names.
    #[default]
    Here,
    /// In that folder and every folder below it (`findstr /s`).
    Below,
    /// Likewise, unless the word names a folder, which is then read itself (`dir /s`).
    BelowUnlessFolder,
}

/// What a recognised command reads.
#[derive(Debug, Default)]
struct Plan {
    /// Words naming files or folders it reads: its operands.
    paths: Vec<Word>,
    /// Files a flag's value names (`grep -f`, `findstr /g:`): read as named, and not operands,
    /// so they never stand in for the working directory a command reads when it names none.
    files: Vec<Word>,
    /// Whether it reads folders recursively.
    recursive: bool,
    /// Whether, naming no path, it reads the working directory (`ls`, `dir`); a recursive
    /// command always does.
    reads_cwd: bool,
    /// How a file spec is matched: `findstr /s` and `dir /s` match it in every folder below the
    /// one it names.
    spec: Spec,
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
            // Git for Windows' POSIX programs (MSYS) strip single quotes `cmd` leaves in a
            // word, so `cat '.env'` opens `.env`: in `cmd`'s reading a `'` keeps the line out.
            if dialect == Dialect::Cmd && part.core.iter().any(|raw| raw.contains('\'')) {
                self.out();
            }
            let name = program_name(program);
            // A word that may expand to what its text does not show (`"$GITHUB_TOKEN"`, a
            // `date` format, `%PATH%`) keeps the line out wherever it stands; only `echo`'s own
            // arithmetic check, in the POSIX reading, reads one. Its paths are still checked.
            if !(dialect == Dialect::Posix && name == "echo")
                && part.core.iter().any(|raw| expands(raw, dialect))
            {
                self.out();
            }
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
                    Some(word) => match self.resolve(&word, &cwd, Spec::Here) {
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
            for word in &plan.files {
                match self.resolve(word, &cwd, Spec::Here) {
                    Some(Resolved::One(path)) => self.check_path(&path, false),
                    _ => self.out(),
                }
            }
            let spec = plan.spec;
            let recursive = plan.recursive;
            for word in &with_default(plan).paths {
                if word.value == "-" {
                    continue;
                }
                match self.resolve(word, &cwd, spec) {
                    None => self.out(),
                    Some(Resolved::One(path)) => self.check_path(&path, recursive),
                    Some(Resolved::Many(found)) => {
                        for path in found {
                            self.check_path(&path, recursive);
                        }
                    }
                }
            }
        }
    }

    /// The path a word names, resolved to its real path; several for a glob. `None` when it
    /// cannot be read from the word. With [`Spec::Below`], the folder the spec names is checked
    /// as a recursive command's folder first.
    fn resolve(&mut self, word: &Word, cwd: &Path, spec: Spec) -> Option<Resolved> {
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
        let glob_word = value.contains(['*', '?', '[']);
        let below = match spec {
            Spec::Here => false,
            Spec::Below => true,
            Spec::BelowUnlessFolder => glob_word || !path.is_dir(),
        };
        if below {
            // The spec is matched in every folder below its own (`findstr /s key *.pem` reads a
            // `.pem` in any of them, and `findstr /s key credentials` reads `~/.aws/credentials`
            // from home): that folder is checked as a recursive command's.
            let folder = path.parent().unwrap_or(&path);
            if folder.to_string_lossy().contains(['*', '?', '[']) {
                return None;
            }
            let folder = resolved_form(folder)?;
            self.check_path(&folder, true);
        }
        if !glob_word {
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
            if exact(pattern, &name, fold) {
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

/// Whether a word may expand to text it does not show: `$` (a variable, `${...}`, `$(...)`,
/// PowerShell's `$env:`) or a backquote in either reading, and `%` or `!` (variables, delayed
/// expansion) in `cmd`'s. Quoting is not looked at: a single-quoted `$` keeps the line out too.
fn expands(raw: &str, dialect: Dialect) -> bool {
    raw.contains(['$', '`']) || (dialect == Dialect::Cmd && raw.contains(['%', '!']))
}

/// The plan with the working directory as its path when it names none and reads that folder
/// unnamed (`grep -r x`, `find`, `ls`, `ls -R`, `dir /s`): checked like a named one.
fn with_default(mut plan: Plan) -> Plan {
    if plan.paths.is_empty() && (plan.recursive || plan.reads_cwd) {
        plan.paths.push(Word {
            raw: ".".into(),
            value: ".".into(),
        });
    }
    plan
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
    FLOOR_PATHS.iter().any(|pattern| exact(pattern, name, fold))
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

/// The flags a command is in the set with. Every other flag keeps it out: GNU programs accept any
/// unambiguous prefix of a long flag (`--recur` for `--recursive`, `--o=` for `--output=`) and
/// take a required value from the next word, so only the exact spellings listed here are read,
/// and none of them names a file to read or write unless the command's plan checks it as a path.
struct Flags {
    /// Short flags, as in getopt's option string: a letter followed by `:` takes a value,
    /// attached (`-n5`) or as the next word (`-n 5`); followed by `::`, only attached (a next
    /// word stays an argument and is checked like one; every build reads it so); followed by
    /// `;`, a value that some build (GNU) takes from the next word and another (BSD, macOS)
    /// does not take at all: only attached (`-C0`), and without one the command is out (`ls -T`,
    /// `grep -C`, `du -t`), since the reading that leaves the next word an operand would hide the
    /// working directory GNU then reads. Short flags may be clustered (`-ln`).
    short: &'static str,
    /// Long flags, matched exactly: `--name` takes no value (and no `=value`), `--name=` takes
    /// one (after `=` or as the next word), `--name[=]` one only after `=` (no build takes it
    /// from the next word), `--name(=)` one only after `=` where some build would take it from
    /// the next word, so without `=` the command is out (`grep --context 3`).
    long: &'static [&'static str],
    /// Short flags that make the command recursive.
    recursive_short: &'static str,
    /// Long flags that make it recursive.
    recursive_long: &'static [&'static str],
    /// More flags the command takes (`git log` takes `git diff`'s).
    extends: Option<&'static Flags>,
}

const NO_FLAGS: Flags = Flags {
    short: "",
    long: &[],
    recursive_short: "",
    recursive_long: &[],
    extends: None,
};

/// How a flag takes a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arity {
    None,
    /// After `=` (or attached), or as the next word.
    Required,
    /// Only after `=` (or attached).
    Attached,
    /// Only after `=` (or attached); without one the command is out, as some build would take
    /// the next word.
    Split,
}

impl Flags {
    fn long_arity(&self, name: &str) -> Option<Arity> {
        self.long
            .iter()
            .find_map(|entry| {
                if let Some(base) = entry.strip_suffix("[=]") {
                    (base == name).then_some(Arity::Attached)
                } else if let Some(base) = entry.strip_suffix("(=)") {
                    (base == name).then_some(Arity::Split)
                } else if let Some(base) = entry.strip_suffix('=') {
                    (base == name).then_some(Arity::Required)
                } else {
                    (*entry == name).then_some(Arity::None)
                }
            })
            .or_else(|| self.extends.and_then(|more| more.long_arity(name)))
    }

    fn short_arity(&self, flag: char) -> Option<Arity> {
        let spec: Vec<char> = self.short.chars().collect();
        let mut at = 0;
        while at < spec.len() {
            let letter = spec[at];
            at += 1;
            let mut colons = 0;
            while spec.get(at) == Some(&':') {
                colons += 1;
                at += 1;
            }
            let split = spec.get(at) == Some(&';');
            if split {
                at += 1;
            }
            if letter == flag {
                return Some(match colons {
                    _ if split => Arity::Split,
                    0 => Arity::None,
                    1 => Arity::Required,
                    _ => Arity::Attached,
                });
            }
        }
        self.extends.and_then(|more| more.short_arity(flag))
    }

    fn recursive_short(&self, flag: char) -> bool {
        self.recursive_short.contains(flag)
            || self.extends.is_some_and(|more| more.recursive_short(flag))
    }

    fn recursive_long(&self, name: &str) -> bool {
        self.recursive_long.contains(&name)
            || self.extends.is_some_and(|more| more.recursive_long(name))
    }
}

/// The words a POSIX-style command line splits into: flags (with their values) and the rest.
struct Split {
    /// Every flag given, by name (`-l`, `--list`; a cluster gives each of its letters).
    flags: Vec<String>,
    positional: Vec<Word>,
    /// Values of flags that take one, with the flag's name.
    values: Vec<(String, Word)>,
    recursive: bool,
    /// The positional words after `--`.
    after_dashes: usize,
}

/// A value cut from inside a word (`--file=x`, `-fx`): its raw form is the value itself (the
/// whole word was checked for expansions already).
fn inner(value: &str) -> Word {
    Word {
        raw: value.to_string(),
        value: value.to_string(),
    }
}

/// Splits a command's words by `flags`; `None` when a flag is not one of them (or a value is
/// missing).
fn split(args: &[Word], flags: &Flags) -> Option<Split> {
    let mut out = Split {
        flags: Vec::new(),
        positional: Vec::new(),
        values: Vec::new(),
        recursive: false,
        after_dashes: 0,
    };
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let value = word.value.as_str();
        if value == "--" {
            let rest: Vec<Word> = words.cloned().collect();
            out.after_dashes = rest.len();
            out.positional.extend(rest);
            break;
        }
        if let Some(long) = value.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((name, rest)) => (format!("--{name}"), Some(rest)),
                None => (value.to_string(), None),
            };
            match (flags.long_arity(&name)?, attached) {
                (Arity::None | Arity::Attached, None) => {}
                (Arity::None, Some(_)) | (Arity::Split, None) => return None,
                (Arity::Required | Arity::Attached | Arity::Split, Some(rest)) => {
                    out.values.push((name.clone(), inner(rest)));
                }
                (Arity::Required, None) => out.values.push((name.clone(), words.next()?.clone())),
            }
            out.recursive |= flags.recursive_long(&name);
            out.flags.push(name);
            continue;
        }
        if let Some(cluster) = value.strip_prefix('-').filter(|rest| !rest.is_empty()) {
            for (at, letter) in cluster.char_indices() {
                let arity = flags.short_arity(letter)?;
                out.recursive |= flags.recursive_short(letter);
                out.flags.push(format!("-{letter}"));
                if arity == Arity::None {
                    continue;
                }
                let rest = &cluster[at + letter.len_utf8()..];
                if !rest.is_empty() {
                    out.values.push((format!("-{letter}"), inner(rest)));
                } else if arity == Arity::Split {
                    return None;
                } else if arity == Arity::Required {
                    out.values
                        .push((format!("-{letter}"), words.next()?.clone()));
                }
                break;
            }
            continue;
        }
        out.positional.push(word.clone());
    }
    Some(out)
}

/// Splits a Windows program's words into its `/x` flags and the rest. Each flag must be one of
/// `allowed` (compared without case): an entry ending in `:` takes a value after it (`/c:text`),
/// one ending in `*` letters or `-` after it, with or without a `:` (`/ah`, `/a:-h`). A word
/// that starts with `-` keeps the program out (`cmd` passes it on as a flag, which a build of the
/// program on the path may read).
fn cmd_split(args: &[Word], allowed: &[&str]) -> Option<(Vec<String>, Vec<Word>)> {
    let mut flags = Vec::new();
    let mut rest = Vec::new();
    for word in args {
        let lower = word.value.to_ascii_lowercase();
        if lower.len() > 1 && lower.starts_with('-') {
            return None;
        }
        if lower.starts_with('/') {
            let known = allowed.iter().any(|entry| {
                if let Some(base) = entry.strip_suffix('*') {
                    lower.strip_prefix(base).is_some_and(|tail| {
                        let tail = tail.strip_prefix(':').unwrap_or(tail);
                        tail.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                    })
                } else if entry.ends_with(':') {
                    lower.starts_with(entry)
                } else {
                    lower == *entry
                }
            });
            if !known {
                return None;
            }
            flags.push(word.value.clone());
            continue;
        }
        rest.push(word.clone());
    }
    Some((flags, rest))
}

/// `dir`'s flags (a trailing `*` takes letters or `-`, as in `/ah`).
const DIR_FLAGS: &[&str] = &[
    "/a*", "/b", "/c", "/d", "/l", "/n", "/o*", "/p", "/q", "/r", "/s", "/t*", "/w", "/x", "/4",
];
/// `findstr`'s flags: `/g:` names a file (checked through `Plan.files`), `/f:` and `/d:` are out.
const FINDSTR_FLAGS: &[&str] = &[
    "/b", "/e", "/l", "/r", "/s", "/i", "/x", "/v", "/n", "/m", "/o", "/p", "/off", "/offline",
    "/a:", "/c:", "/g:",
];
const WHERE_FLAGS: &[&str] = &["/q", "/f", "/t"];
const WINDOWS_SORT_FLAGS: &[&str] = &["/r"];
const WINDOWS_FIND_FLAGS: &[&str] = &["/v", "/c", "/n", "/i", "/off", "/offline"];
const WINDOWS_TREE_FLAGS: &[&str] = &["/f", "/a"];
const FIND_BARE: &[&str] = &[
    "(",
    ")",
    "!",
    ",",
    "-not",
    "-a",
    "-and",
    "-o",
    "-or",
    "-print",
    "-print0",
    "-ls",
    "-empty",
    "-true",
    "-false",
    "-prune",
    "-quit",
    "-depth",
    "-xdev",
    "-mount",
    "-noleaf",
    "-daystart",
    "-readable",
    "-writable",
    "-executable",
    "-nouser",
    "-nogroup",
    "-follow",
];
const FIND_VALUED: &[&str] = &[
    "-name",
    "-iname",
    "-path",
    "-ipath",
    "-wholename",
    "-iwholename",
    "-lname",
    "-ilname",
    "-regex",
    "-iregex",
    "-regextype",
    "-type",
    "-xtype",
    "-maxdepth",
    "-mindepth",
    "-size",
    "-mtime",
    "-mmin",
    "-atime",
    "-amin",
    "-ctime",
    "-cmin",
    "-used",
    "-perm",
    "-user",
    "-group",
    "-uid",
    "-gid",
    "-links",
    "-inum",
    "-fstype",
    "-printf",
];

/// What a command in the set reads, or `None` when it is not in the set as written.
fn plan(name: &str, args: &[Word], dialect: Dialect) -> Option<Plan> {
    match name {
        // Windows' own `sort`, `find` and `tree` are other programs, and a POSIX build of the
        // same name may come first on the path: in `cmd`'s reading the line must be in the set
        // read either way, and every path either reading names is checked.
        "sort" | "find" | "tree" if dialect == Dialect::Cmd => {
            // Each reading's own default folder is kept: `find -name x` names the file `x` to
            // `cmd`'s `find` and walks `.` in POSIX `find`.
            let windows = with_default(windows_plan(name, args)?);
            let posix = with_default(posix_plan(name, args)?);
            Some(Plan {
                paths: windows.paths.into_iter().chain(posix.paths).collect(),
                recursive: windows.recursive || posix.recursive,
                ..Plan::default()
            })
        }
        "date" if dialect == Dialect::Cmd => args
            .iter()
            .all(|word| word.value.eq_ignore_ascii_case("/t"))
            .then(Plan::default),
        "dir" if dialect == Dialect::Cmd => {
            let (flags, paths) = cmd_split(args, DIR_FLAGS)?;
            let recursive = flags.iter().any(|flag| flag.eq_ignore_ascii_case("/s"));
            Some(Plan {
                paths,
                recursive,
                reads_cwd: true,
                spec: if recursive {
                    Spec::BelowUnlessFolder
                } else {
                    Spec::Here
                },
                ..Plan::default()
            })
        }
        "type" if dialect == Dialect::Cmd => {
            let (_, paths) = cmd_split(args, &[])?;
            Some(Plan {
                paths,
                ..Plan::default()
            })
        }
        "findstr" => findstr(args),
        "where" => {
            // `where dir:pattern` (and `$env:VAR:pattern`) lists the names in any folder.
            if args.iter().any(|word| word.raw.contains(':')) {
                return None;
            }
            let (_, _) = cmd_split(args, WHERE_FLAGS)?;
            Some(Plan::default())
        }
        "echo" => echo(args, dialect),
        "pwd" | "true" | "false" | "whoami" | "uname" | "basename" | "dirname" | "tr" => {
            Some(Plan::default())
        }
        "which" => args
            .iter()
            .all(|word| !word.value.starts_with('-') || word.value == "-a")
            .then(Plan::default),
        "date" => date(args),
        "cd" | "chdir" => cd(args, dialect),
        "git" => git(args),
        "awk" | "gawk" | "mawk" | "nawk" => awk(args, dialect),
        _ => posix_plan(name, args),
    }
}

/// `cmd`'s `sort`, `find` and `tree`. A word that starts with `-` is read as a path here: the
/// POSIX reading of the same line ([`posix_plan`]) must accept it as well.
fn windows_plan(name: &str, args: &[Word]) -> Option<Plan> {
    let allowed: &[&str] = match name {
        "sort" => WINDOWS_SORT_FLAGS,
        "find" => WINDOWS_FIND_FLAGS,
        _ => WINDOWS_TREE_FLAGS,
    };
    let mut paths = Vec::new();
    for word in args {
        let lower = word.value.to_ascii_lowercase();
        if lower.starts_with('/') {
            if !allowed.contains(&lower.as_str()) {
                return None;
            }
        } else {
            paths.push(word.clone());
        }
    }
    let mut paths = paths.into_iter();
    if name == "find" {
        // The string searched for.
        paths.next()?;
    }
    let mut paths: Vec<Word> = paths.collect();
    let recursive = name == "tree";
    if recursive && paths.is_empty() {
        // `tree` with no folder walks the working directory; said here, since the POSIX
        // reading may name a folder (`/f`) and would hide it.
        paths.push(Word {
            raw: ".".into(),
            value: ".".into(),
        });
    }
    Some(Plan {
        paths,
        recursive,
        ..Plan::default()
    })
}

/// The commands read alike in both shells (as POSIX programs, which `cmd` runs from the path).
fn posix_plan(name: &str, args: &[Word]) -> Option<Plan> {
    match name {
        "cat" => files(args, &CAT),
        "realpath" => files(args, &REALPATH),
        "wc" => files(args, &WC),
        "stat" => files(args, &STAT),
        "file" => files(args, &FILE),
        "head" | "tail" => files(args, &HEAD),
        "cut" => files(args, &CUT),
        "sort" => files(args, &SORT),
        "ls" | "dir" => files(args, &LS).map(|plan| Plan {
            reads_cwd: true,
            ..plan
        }),
        // The shell's `type` names commands; its words are checked as paths all the same.
        "type" => files(args, &NO_FLAGS),
        "diff" => files(args, &DIFF),
        "du" => recursive(files(args, &DU)),
        "tree" => recursive(files(args, &TREE)),
        "grep" | "egrep" | "fgrep" => grep(args),
        "find" => find(args),
        _ => None,
    }
}

const CAT: Flags = Flags {
    short: "AbeEnstTuv",
    long: &[
        "--show-all",
        "--number-nonblank",
        "--show-ends",
        "--number",
        "--squeeze-blank",
        "--show-tabs",
        "--show-nonprinting",
    ],
    ..NO_FLAGS
};

const REALPATH: Flags = Flags {
    short: "eLmPqsz",
    long: &[
        "--canonicalize-existing",
        "--canonicalize-missing",
        "--logical",
        "--physical",
        "--quiet",
        "--strip",
        "--no-symlinks",
        "--zero",
    ],
    ..NO_FLAGS
};

const WC: Flags = Flags {
    short: "clmwL",
    long: &[
        "--bytes",
        "--chars",
        "--lines",
        "--words",
        "--max-line-length",
    ],
    ..NO_FLAGS
};

const STAT: Flags = Flags {
    short: "Lftc:",
    long: &[
        "--dereference",
        "--file-system",
        "--terse",
        "--format=",
        "--printf=",
    ],
    ..NO_FLAGS
};

const FILE: Flags = Flags {
    short: "bihLkrN0sEF:e:",
    long: &[
        "--brief",
        "--mime",
        "--mime-type",
        "--mime-encoding",
        "--dereference",
        "--no-dereference",
        "--keep-going",
        "--raw",
        "--no-pad",
        "--print0",
        "--special-files",
        "--extension",
        "--apple",
        "--separator=",
        "--exclude=",
    ],
    ..NO_FLAGS
};

/// `head` and `tail`: `tail`'s following flags are not among them.
const HEAD: Flags = Flags {
    short: "c:n:qvz0123456789",
    long: &[
        "--bytes=",
        "--lines=",
        "--quiet",
        "--silent",
        "--verbose",
        "--zero-terminated",
    ],
    ..NO_FLAGS
};

const CUT: Flags = Flags {
    short: "b:c:d:f:nsz",
    long: &[
        "--bytes=",
        "--characters=",
        "--delimiter=",
        "--fields=",
        "--complement",
        "--only-delimited",
        "--output-delimiter=",
        "--zero-terminated",
    ],
    ..NO_FLAGS
};

/// `sort`, without its writing (`-o`), temporary-file, program and file-list flags.
const SORT: Flags = Flags {
    short: "bdfgiMhnRrVcCmsuzk:t:",
    long: &[
        "--ignore-leading-blanks",
        "--dictionary-order",
        "--ignore-case",
        "--general-numeric-sort",
        "--ignore-nonprinting",
        "--month-sort",
        "--human-numeric-sort",
        "--numeric-sort",
        "--random-sort",
        "--reverse",
        "--version-sort",
        "--check[=]",
        "--merge",
        "--stable",
        "--unique",
        "--zero-terminated",
        "--key=",
        "--field-separator=",
        "--sort=",
    ],
    ..NO_FLAGS
};

const LS: Flags = Flags {
    short: "aAbBcCdDfFgGhHiklLmnNopqQrRsStuUvxXZ1I;w;T;",
    long: &[
        "--all",
        "--almost-all",
        "--escape",
        "--ignore-backups",
        "--classify[=]",
        "--file-type",
        "--no-group",
        "--human-readable",
        "--si",
        "--dereference-command-line",
        "--dereference-command-line-symlink-to-dir",
        "--inode",
        "--dereference",
        "--numeric-uid-gid",
        "--literal",
        "--hide-control-chars",
        "--show-control-chars",
        "--quote-name",
        "--reverse",
        "--recursive",
        "--size",
        "--directory",
        "--group-directories-first",
        "--full-time",
        "--author",
        "--context",
        "--zero",
        "--dired",
        "--color[=]",
        "--hyperlink[=]",
        "--hide=",
        "--ignore=",
        "--width=",
        "--tabsize=",
        "--format=",
        "--sort=",
        "--time=",
        "--time-style=",
        "--block-size=",
        "--indicator-style=",
        "--quoting-style=",
    ],
    recursive_short: "R",
    recursive_long: &["--recursive"],
    extends: None,
};

/// `diff`, without its file-naming flags (`--from-file`, `-X`, `-S`) or `-l`, which runs `pr`.
const DIFF: Flags = Flags {
    short: "abBcdeEintNpqrsTuwyI:C:U:W:x:F:L:D:",
    long: &[
        "--normal",
        "--brief",
        "--report-identical-files",
        "--context[=]",
        "--unified[=]",
        "--ed",
        "--rcs",
        "--side-by-side",
        "--width=",
        "--left-column",
        "--suppress-common-lines",
        "--show-c-function",
        "--show-function-line=",
        "--label=",
        "--expand-tabs",
        "--initial-tab",
        "--tabsize=",
        "--suppress-blank-empty",
        "--new-file",
        "--unidirectional-new-file",
        "--ignore-case",
        "--ignore-file-name-case",
        "--no-ignore-file-name-case",
        "--ignore-tab-expansion",
        "--ignore-trailing-space",
        "--ignore-space-change",
        "--ignore-all-space",
        "--ignore-blank-lines",
        "--ignore-matching-lines=",
        "--text",
        "--strip-trailing-cr",
        "--recursive",
        "--no-dereference",
        "--exclude=",
        "--minimal",
        "--speed-large-files",
        "--color[=]",
        "--ifdef=",
    ],
    recursive_short: "r",
    recursive_long: &["--recursive"],
    extends: None,
};

/// `du`, without its file-list and exclude-file flags.
const DU: Flags = Flags {
    short: "0abcDhHklLmPsSxd:B;t;",
    long: &[
        "--null",
        "--all",
        "--apparent-size",
        "--bytes",
        "--total",
        "--dereference-args",
        "--human-readable",
        "--si",
        "--dereference",
        "--count-links",
        "--no-dereference",
        "--summarize",
        "--separate-dirs",
        "--one-file-system",
        "--inodes",
        "--max-depth=",
        "--block-size=",
        "--threshold=",
        "--exclude=",
    ],
    ..NO_FLAGS
};

/// GNU `tree`, without its output file (`-o`), HTML (`-H`) and file-list flags.
const TREE: Flags = Flags {
    short: "adlfixpsughDFqNQrtvUcCAL:P:I:",
    long: &[
        "--noreport",
        "--dirsfirst",
        "--prune",
        "--du",
        "--si",
        "--matchdirs",
        "--ignore-case",
        "--charset(=)",
        "--filelimit(=)",
    ],
    ..NO_FLAGS
};

/// `grep`, without `-d`/`--directories` and `-D`/`--devices` (whose values GNU abbreviates:
/// `-d rec`), or the file list of `--exclude-from`.
const GREP: Flags = Flags {
    short: "EFGPiyvwxcLloqsbHhnTZzaIrRUe:f:m:A:B:C;0123456789",
    long: &[
        "--extended-regexp",
        "--fixed-strings",
        "--basic-regexp",
        "--perl-regexp",
        "--ignore-case",
        "--no-ignore-case",
        "--invert-match",
        "--word-regexp",
        "--line-regexp",
        "--count",
        "--files-without-match",
        "--files-with-matches",
        "--only-matching",
        "--quiet",
        "--silent",
        "--no-messages",
        "--byte-offset",
        "--with-filename",
        "--no-filename",
        "--line-number",
        "--initial-tab",
        "--null",
        "--null-data",
        "--text",
        "--recursive",
        "--dereference-recursive",
        "--line-buffered",
        "--color[=]",
        "--colour[=]",
        "--regexp=",
        "--file=",
        "--max-count=",
        "--after-context(=)",
        "--before-context(=)",
        "--context(=)",
        "--label=",
        "--include=",
        "--exclude=",
        "--exclude-dir=",
    ],
    recursive_short: "rR",
    recursive_long: &["--recursive", "--dereference-recursive"],
    extends: None,
};

fn recursive(plan: Option<Plan>) -> Option<Plan> {
    plan.map(|plan| Plan {
        recursive: true,
        ..plan
    })
}

/// A command whose arguments other than flags are the files it reads.
fn files(args: &[Word], flags: &Flags) -> Option<Plan> {
    let split = split(args, flags)?;
    Some(Plan {
        paths: split.positional,
        recursive: split.recursive,
        ..Plan::default()
    })
}

fn grep(args: &[Word]) -> Option<Plan> {
    let split = split(args, &GREP)?;
    let mut files = Vec::new();
    let mut pattern_given = false;
    for (flag, value) in &split.values {
        match flag.as_str() {
            "-e" | "--regexp" => pattern_given = true,
            "-f" | "--file" => {
                pattern_given = true;
                files.push(value.clone());
            }
            _ => {}
        }
    }
    let mut positional = split.positional.into_iter();
    if !pattern_given {
        positional.next()?;
    }
    Some(Plan {
        paths: positional.collect(),
        files,
        recursive: split.recursive,
        ..Plan::default()
    })
}

fn findstr(args: &[Word]) -> Option<Plan> {
    // `/f:` (a file listing the files to search) and `/d:` (folders to search) name what
    // cannot be checked here: neither is among these.
    let (flags, words) = cmd_split(args, FINDSTR_FLAGS)?;
    let mut plan = Plan::default();
    let mut pattern_given = false;
    for flag in &flags {
        let lower = flag.to_ascii_lowercase();
        if lower.starts_with("/c:") {
            pattern_given = true;
        } else if lower.starts_with("/g:") {
            pattern_given = true;
            plan.files.push(inner(&flag[3..]));
        }
        plan.recursive |= lower == "/s";
    }
    if plan.recursive {
        plan.spec = Spec::Below;
    }
    let mut positional = words.into_iter();
    if !pattern_given {
        positional.next()?;
    }
    plan.paths.extend(positional);
    Some(plan)
}

/// `find`: its starting points, then an expression of tests and actions from a list that only
/// reads and prints (no `-exec`, `-delete`, `-fprint`, `-fls`, `-files0-from` or `-newer`).
fn find(args: &[Word]) -> Option<Plan> {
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
    while let Some(word) = words.next_if(|word| {
        !(word.value.starts_with('-') || matches!(word.value.as_str(), "(" | ")" | "!" | ","))
    }) {
        plan.paths.push(word.clone());
    }
    while let Some(word) = words.next() {
        let value = word.value.as_str();
        if FIND_VALUED.contains(&value) {
            words.next()?;
        } else if !FIND_BARE.contains(&value) {
            return None;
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
                || value == "--iso-8601"
                || value.starts_with("--iso-8601=")
                || value.starts_with("--rfc-3339=") => {}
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

// `git`'s flags. A value-taking long flag is listed as `[=]` (its value only after `=`): a value
// written as the next word is then read as an argument and checked as a path, which is never
// looser. None names a file to read or write (`--output`, `-O`, `--contents`, `-S` of `blame`,
// `--ignore-revs-file`, `--exclude-from`), runs a program (`--ext-diff`, `--textconv`,
// `--show-signature`) or reads a file's lines (`log -L`).

const GIT_DIFF: Flags = Flags {
    short: "psuRwbWzaM::C::U::",
    long: &[
        "--stat[=]",
        "--shortstat",
        "--numstat",
        "--dirstat[=]",
        "--summary",
        "--name-only",
        "--name-status",
        "--patch",
        "--no-patch",
        "--raw",
        "--patch-with-stat",
        "--cached",
        "--staged",
        "--merge-base",
        "--color[=]",
        "--no-color",
        "--color-words[=]",
        "--word-diff[=]",
        "--word-diff-regex[=]",
        "--ignore-all-space",
        "--ignore-space-change",
        "--ignore-space-at-eol",
        "--ignore-blank-lines",
        "--ignore-cr-at-eol",
        "--unified[=]",
        "--function-context",
        "--find-renames[=]",
        "--find-copies[=]",
        "--no-renames",
        "--diff-filter[=]",
        "--minimal",
        "--patience",
        "--histogram",
        "--diff-algorithm[=]",
        "--relative[=]",
        "--no-relative",
        "--exit-code",
        "--quiet",
        "--check",
        "--abbrev[=]",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--text",
        "--src-prefix[=]",
        "--dst-prefix[=]",
        "--no-prefix",
    ],
    ..NO_FLAGS
};

const GIT_LOG: Flags = Flags {
    short: "n:iS::G::0123456789",
    long: &[
        "--oneline",
        "--graph",
        "--decorate[=]",
        "--no-decorate",
        "--abbrev-commit",
        "--no-abbrev-commit",
        "--no-merges",
        "--merges",
        "--first-parent",
        "--all",
        "--branches[=]",
        "--tags[=]",
        "--remotes[=]",
        "--reverse",
        "--follow",
        "--max-count[=]",
        "--skip[=]",
        "--since[=]",
        "--until[=]",
        "--after[=]",
        "--before[=]",
        "--author[=]",
        "--committer[=]",
        "--grep[=]",
        "--all-match",
        "--invert-grep",
        "--regexp-ignore-case",
        "--format[=]",
        "--pretty[=]",
        "--date[=]",
        "--relative-date",
        "--source",
        "--full-history",
        "--simplify-by-decoration",
        "--left-right",
        "--cherry-pick",
        "--cherry-mark",
        "--topo-order",
        "--date-order",
        "--author-date-order",
        "--boundary",
    ],
    extends: Some(&GIT_DIFF),
    ..NO_FLAGS
};

const GIT_STATUS: Flags = Flags {
    short: "sbvz",
    long: &[
        "--short",
        "--branch",
        "--porcelain[=]",
        "--long",
        "--verbose",
        "--untracked-files[=]",
        "--ignored[=]",
        "--ignore-submodules[=]",
        "--no-renames",
        "--renames",
        "--show-stash",
        "--ahead-behind",
        "--no-ahead-behind",
        "--null",
    ],
    ..NO_FLAGS
};

const GIT_REV_PARSE: Flags = Flags {
    short: "q",
    long: &[
        "--abbrev-ref[=]",
        "--short[=]",
        "--verify",
        "--quiet",
        "--show-toplevel",
        "--show-prefix",
        "--show-cdup",
        "--git-dir",
        "--absolute-git-dir",
        "--git-common-dir",
        "--is-inside-work-tree",
        "--is-inside-git-dir",
        "--is-bare-repository",
        "--is-shallow-repository",
        "--symbolic",
        "--symbolic-full-name",
        "--all",
        "--branches[=]",
        "--tags[=]",
        "--remotes[=]",
        "--show-superproject-working-tree",
        "--show-object-format[=]",
    ],
    ..NO_FLAGS
};

const GIT_LS_FILES: Flags = Flags {
    short: "cdmoiskuzvtfx::",
    long: &[
        "--cached",
        "--deleted",
        "--modified",
        "--others",
        "--ignored",
        "--stage",
        "--killed",
        "--unmerged",
        "--directory",
        "--no-empty-directory",
        "--eol",
        "--full-name",
        "--exclude-standard",
        "--error-unmatch",
        "--abbrev[=]",
        "--recurse-submodules",
        "--deduplicate",
        "--sparse",
        "--exclude[=]",
        "--format[=]",
    ],
    ..NO_FLAGS
};

const GIT_BLAME: Flags = Flags {
    short: "lstewpfncbL:M::C::",
    long: &[
        "--porcelain",
        "--line-porcelain",
        "--incremental",
        "--show-number",
        "--show-name",
        "--show-email",
        "--show-stats",
        "--root",
        "--minimal",
        "--first-parent",
        "--date[=]",
        "--abbrev[=]",
        "--color-lines",
        "--color-by-age",
    ],
    ..NO_FLAGS
};

const GIT_DESCRIBE: Flags = Flags {
    short: "",
    long: &[
        "--tags",
        "--all",
        "--long",
        "--always",
        "--abbrev[=]",
        "--dirty[=]",
        "--broken[=]",
        "--exact-match",
        "--contains",
        "--first-parent",
        "--match[=]",
        "--exclude[=]",
        "--candidates[=]",
    ],
    ..NO_FLAGS
};

const GIT_BRANCH: Flags = Flags {
    short: "arvl",
    long: &[
        "--list",
        "--all",
        "--remotes",
        "--verbose",
        "--show-current",
        "--no-color",
    ],
    ..NO_FLAGS
};

const GIT_TAG: Flags = Flags {
    short: "l",
    long: &["--list"],
    ..NO_FLAGS
};

const GIT_REMOTE: Flags = Flags {
    short: "v",
    long: &["--verbose"],
    ..NO_FLAGS
};

/// Read-only `git`: the subcommand comes first (no `-c`, `-C` or `--git-dir` before it), and only
/// subcommands, forms and flags that never write. Every other word is checked as a path, and a
/// path named inside a revision (`HEAD:.env`) by its name.
fn git(args: &[Word]) -> Option<Plan> {
    let (sub, rest) = args.split_first()?;
    let flags = match sub.value.as_str() {
        "status" => &GIT_STATUS,
        "log" | "show" => &GIT_LOG,
        "diff" => &GIT_DIFF,
        "rev-parse" => &GIT_REV_PARSE,
        "ls-files" => &GIT_LS_FILES,
        "blame" => &GIT_BLAME,
        "describe" => &GIT_DESCRIBE,
        "branch" | "tag" => {
            let split = split(
                rest,
                if sub.value == "branch" {
                    &GIT_BRANCH
                } else {
                    &GIT_TAG
                },
            )?;
            let listing = split
                .flags
                .iter()
                .any(|flag| flag == "-l" || flag == "--list");
            // The words are patterns, not paths.
            return (split.positional.is_empty() || listing).then(Plan::default);
        }
        "remote" => {
            let split = split(rest, &GIT_REMOTE)?;
            return split.positional.is_empty().then(Plan::default);
        }
        "stash" => {
            let (action, rest) = rest.split_first()?;
            let flags = match action.value.as_str() {
                "list" => &GIT_LOG,
                "show" => &GIT_DIFF,
                _ => return None,
            };
            // The words are stash entries.
            split(rest, flags)?;
            return Some(Plan::default());
        }
        _ => return None,
    };
    let split = split(rest, flags)?;
    let mut plan = Plan::default();
    let before = split.positional.len() - split.after_dashes;
    for (at, word) in split.positional.into_iter().enumerate() {
        let drive = word.value.as_bytes().get(1) == Some(&b':')
            && word
                .value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
            && matches!(word.value.as_bytes().get(2), None | Some(b'/' | b'\\'));
        match word.value.rsplit_once(':') {
            Some((_, path)) if at < before && !drive => {
                if !path.is_empty() {
                    plan.named.push(path.to_string());
                }
            }
            _ => plan.paths.push(word),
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

/// Regression guard for the read-only set's flag allowlists. Every flag a command accepts is
/// read here from the same tables the parser uses, and a flag that takes a file (or a folder, a
/// program, or an output to write) must not appear unless its value is checked as a path. Two
/// independent checks, so one edit cannot reopen the class of leaks (`grep -f`, `--files0=`,
/// `sort -o`, `findstr /g:`, `git blame --contents=`, `diff --from-file`):
///
/// 1. a curated denylist of known file-taking spellings per tool, none of which may be allowed
///    (the one reviewed exception is `grep -f`/`--file`, whose value goes through `Plan.files`);
/// 2. a pinned list of every value-taking flag each command allows, each reviewed as a pattern,
///    count, format, label or name and never a file: a new value-taking flag fails until it is
///    reviewed and added here.
#[cfg(test)]
mod flag_guard {
    use super::*;
    use std::collections::BTreeSet;

    /// Every allowed spelling (`-x`, `--name`) and the ones that take a value, over the
    /// `extends` chain.
    fn spellings(flags: &Flags) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut all = BTreeSet::new();
        let mut valued = BTreeSet::new();
        let mut at = Some(flags);
        while let Some(table) = at {
            let spec: Vec<char> = table.short.chars().collect();
            let mut i = 0;
            while i < spec.len() {
                let name = format!("-{}", spec[i]);
                i += 1;
                let mut takes = false;
                while matches!(spec.get(i), Some(':') | Some(';')) {
                    takes = true;
                    i += 1;
                }
                if takes {
                    valued.insert(name.clone());
                }
                all.insert(name);
            }
            for entry in table.long {
                let valued_entry = entry
                    .strip_suffix("[=]")
                    .or_else(|| entry.strip_suffix("(=)"))
                    .or_else(|| entry.strip_suffix('='));
                let base = valued_entry.unwrap_or(entry);
                if valued_entry.is_some() {
                    valued.insert(base.to_string());
                }
                all.insert(base.to_string());
            }
            at = table.extends;
        }
        (all, valued)
    }

    /// Spellings that name a file, folder, program or output in any command.
    const EVERYWHERE: &[&str] = &[
        "--files0-from",
        "--from-file",
        "--to-file",
        "--output",
        "--files-from",
        "--compress-program",
        "--random-source",
        "--temporary-directory",
        "--exclude-from",
        "--magic-file",
        "--fromfile",
        "--contents",
        "--ignore-revs-file",
        "--stdin",
        "--ext-diff",
        "--textconv",
        // Not `--git-dir`: `git rev-parse --git-dir` is a valueless query that only prints, and
        // `--git-dir=x` fails the value review and `git --git-dir=x` the subcommand-first rule.
        "--work-tree",
        "--no-index",
        "--paginate",
        "--exec-path",
    ];

    /// File-taking spellings of one tool, beyond [`EVERYWHERE`].
    fn denied(command: &str) -> &'static [&'static str] {
        match command {
            "sort" => &["-o", "-T", "-S", "--buffer-size"],
            "file" => &["-f", "-m", "-C", "--compile"],
            "diff" => &["-X", "-S", "--starting-file", "-l"],
            "du" => &["-X"],
            "tree" => &["-o", "-R", "-H"],
            "grep" => &["-d", "--directories", "-D", "--devices"],
            c if c.starts_with("git ") => &["-O", "-X", "--file", "--exclude-per-directory"],
            _ => &[],
        }
    }

    /// Reviewed exceptions: the value is checked as a path (`Plan.files`).
    const CHECKED_AS_FILE: &[(&str, &str)] = &[("grep", "-f"), ("grep", "--file")];

    /// Every table the parser reads, by command.
    fn tables() -> Vec<(&'static str, &'static Flags)> {
        vec![
            ("cat", &CAT),
            ("realpath", &REALPATH),
            ("wc", &WC),
            ("stat", &STAT),
            ("file", &FILE),
            ("head", &HEAD),
            ("cut", &CUT),
            ("sort", &SORT),
            ("ls", &LS),
            ("diff", &DIFF),
            ("du", &DU),
            ("tree", &TREE),
            ("grep", &GREP),
            ("git diff", &GIT_DIFF),
            ("git log", &GIT_LOG),
            ("git status", &GIT_STATUS),
            ("git rev-parse", &GIT_REV_PARSE),
            ("git ls-files", &GIT_LS_FILES),
            ("git blame", &GIT_BLAME),
            ("git describe", &GIT_DESCRIBE),
            ("git branch", &GIT_BRANCH),
            ("git tag", &GIT_TAG),
            ("git remote", &GIT_REMOTE),
        ]
    }

    #[test]
    fn no_allowlist_holds_a_file_taking_flag() {
        let mut found = Vec::new();
        for (command, flags) in tables() {
            let (all, _) = spellings(flags);
            let tool = command.split(' ').next().unwrap_or(command);
            for spelling in &all {
                let named = EVERYWHERE.contains(&spelling.as_str())
                    || denied(command).contains(&spelling.as_str())
                    || denied(tool).contains(&spelling.as_str());
                let reviewed = CHECKED_AS_FILE.contains(&(command, spelling.as_str()));
                if named && !reviewed {
                    found.push(format!("{command} {spelling}"));
                }
            }
        }
        assert!(
            found.is_empty(),
            "file-taking flags in the read-only allowlists: {found:?}"
        );
    }

    /// Each command's value-taking flags, every one reviewed as a non-file value (a number, a
    /// pattern, a format, a label, a name or a key) except [`CHECKED_AS_FILE`].
    fn reviewed_values(command: &str) -> &'static [&'static str] {
        match command {
            "cut" => &[
                "--bytes",
                "--characters",
                "--delimiter",
                "--fields",
                "--output-delimiter",
                "-b",
                "-c",
                "-d",
                "-f",
            ],
            "diff" => &[
                "--color",
                "--context",
                "--exclude",
                "--ifdef",
                "--ignore-matching-lines",
                "--label",
                "--show-function-line",
                "--tabsize",
                "--unified",
                "--width",
                "-C",
                "-D",
                "-F",
                "-I",
                "-L",
                "-U",
                "-W",
                "-x",
            ],
            "du" => &[
                "--block-size",
                "--exclude",
                "--max-depth",
                "--threshold",
                "-B",
                "-d",
                "-t",
            ],
            "file" => &["--exclude", "--separator", "-F", "-e"],
            "git blame" => &["--abbrev", "--date", "-C", "-L", "-M"],
            "git describe" => &[
                "--abbrev",
                "--broken",
                "--candidates",
                "--dirty",
                "--exclude",
                "--match",
            ],
            "git diff" => &[
                "--abbrev",
                "--color",
                "--color-words",
                "--diff-algorithm",
                "--diff-filter",
                "--dirstat",
                "--dst-prefix",
                "--find-copies",
                "--find-renames",
                "--relative",
                "--src-prefix",
                "--stat",
                "--unified",
                "--word-diff",
                "--word-diff-regex",
                "-C",
                "-M",
                "-U",
            ],
            "git log" => &[
                "--abbrev",
                "--after",
                "--author",
                "--before",
                "--branches",
                "--color",
                "--color-words",
                "--committer",
                "--date",
                "--decorate",
                "--diff-algorithm",
                "--diff-filter",
                "--dirstat",
                "--dst-prefix",
                "--find-copies",
                "--find-renames",
                "--format",
                "--grep",
                "--max-count",
                "--pretty",
                "--relative",
                "--remotes",
                "--since",
                "--skip",
                "--src-prefix",
                "--stat",
                "--tags",
                "--unified",
                "--until",
                "--word-diff",
                "--word-diff-regex",
                "-C",
                "-G",
                "-M",
                "-S",
                "-U",
                "-n",
            ],
            "git ls-files" => &["--abbrev", "--exclude", "--format", "-x"],
            "git rev-parse" => &[
                "--abbrev-ref",
                "--branches",
                "--remotes",
                "--short",
                "--show-object-format",
                "--tags",
            ],
            "git status" => &[
                "--ignore-submodules",
                "--ignored",
                "--porcelain",
                "--untracked-files",
            ],
            "grep" => &[
                "--after-context",
                "--before-context",
                "--color",
                "--colour",
                "--context",
                "--exclude",
                "--exclude-dir",
                "--include",
                "--label",
                "--max-count",
                "--regexp",
                "-A",
                "-B",
                "-C",
                "-e",
                "-m",
            ],
            "head" => &["--bytes", "--lines", "-c", "-n"],
            "ls" => &[
                "--block-size",
                "--classify",
                "--color",
                "--format",
                "--hide",
                "--hyperlink",
                "--ignore",
                "--indicator-style",
                "--quoting-style",
                "--sort",
                "--tabsize",
                "--time",
                "--time-style",
                "--width",
                "-I",
                "-T",
                "-w",
            ],
            "sort" => &[
                "--check",
                "--field-separator",
                "--key",
                "--sort",
                "-k",
                "-t",
            ],
            "stat" => &["--format", "--printf", "-c"],
            "tree" => &["--charset", "--filelimit", "-I", "-L", "-P"],
            _ => &[],
        }
    }

    #[test]
    fn every_value_taking_flag_is_reviewed() {
        let mut unreviewed = Vec::new();
        for (command, flags) in tables() {
            let (_, valued) = spellings(flags);
            let reviewed: BTreeSet<&str> = reviewed_values(command).iter().copied().collect();
            for spelling in &valued {
                let checked = CHECKED_AS_FILE.contains(&(command, spelling.as_str()));
                if !reviewed.contains(spelling.as_str()) && !checked {
                    unreviewed.push(format!("{command} {spelling}"));
                }
            }
        }
        assert!(
            unreviewed.is_empty(),
            "value-taking flags not reviewed as non-file: {unreviewed:?}"
        );
    }
    /// `cmd` programs' flags: none may name a file or folder to read or list but `findstr /g:`
    /// (checked through `Plan.files`); a flag taking a value (`:`) is pinned.
    #[test]
    fn windows_flag_lists_hold_no_file_taking_flag() {
        let lists: [(&str, &[&str], &[&str]); 6] = [
            ("dir", DIR_FLAGS, &[]),
            ("findstr", FINDSTR_FLAGS, &["/a:", "/c:", "/g:"]),
            ("where", WHERE_FLAGS, &[]),
            ("sort", WINDOWS_SORT_FLAGS, &[]),
            ("find", WINDOWS_FIND_FLAGS, &[]),
            ("tree", WINDOWS_TREE_FLAGS, &[]),
        ];
        // `/f:` and `/d:` of findstr, `/o` and `/t` of sort (output, temporary folder),
        // `/r dir` of where, `/g` of any list not checked as a file.
        let denied = ["/f:", "/d:", "/r:", "/rec", "/output", "/fromfile"];
        for (command, list, valued) in lists {
            for entry in list {
                let name = entry.to_ascii_lowercase();
                let rejected = denied.contains(&name.as_str())
                    || (*entry == "/o" && command == "sort")
                    || (*entry == "/t" && command == "sort")
                    || (*entry == "/r" && command == "where");
                assert!(!rejected, "{command} allows the file-taking {entry}");
            }
            let actual: BTreeSet<&str> = list
                .iter()
                .copied()
                .filter(|entry| entry.ends_with(':'))
                .collect();
            let expected: BTreeSet<&str> = valued.iter().copied().collect();
            assert_eq!(actual, expected, "{command}: value-taking flags changed");
        }
    }

    /// `find`'s allowed tests and actions: none writes or reads a named file, runs a program or
    /// deletes. Every valued test takes a pattern, number or type, never a file.
    #[test]
    fn find_allows_no_file_or_program_expression() {
        let denied = [
            "-newer",
            "-anewer",
            "-cnewer",
            "-samefile",
            "-files0-from",
            "-fprint",
            "-fprint0",
            "-fprintf",
            "-fls",
            "-exec",
            "-execdir",
            "-ok",
            "-okdir",
            "-delete",
        ];
        for entry in FIND_BARE.iter().chain(FIND_VALUED) {
            assert!(
                !denied.contains(entry) && !entry.starts_with("-newer"),
                "find allows the file-taking {entry}"
            );
        }
    }
}

#[cfg(test)]
mod single_read_tests {
    use super::*;

    #[test]
    fn a_compound_or_redirected_line_is_no_single_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        let single = |line: &str| is_single_read(line, dir.path());
        for line in ["git status", "git log --oneline"] {
            assert!(single(line), "{line}");
        }
        for line in [
            "git status && git log",
            "git status; git log",
            "git status | sort",
            "git status || git log",
            "git status & git log",
            "git status > a.txt",
            "git status >> a.txt",
            "git status 2>&1",
            "sort < a.txt",
            "(git status)",
            "git status\ngit log",
            "git status `git log`",
            "git status $(git log)",
            "git log \"--format=a|b\"",
            "git commit -m x",
            "cargo test",
            "",
        ] {
            assert!(!single(line), "{line:?}");
        }
    }
}
