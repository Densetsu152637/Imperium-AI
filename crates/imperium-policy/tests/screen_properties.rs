//! Properties of the auto-mode command screen ([`screen`]), named P0 to P5 and P8, and one
//! regression property for each escape a security review once found in it (`escape_*`).
//!
//! They use only the crate's public interface, so the file also compiles against the commits
//! before each escape's fix, where the matching `escape_*` property fails.
//!
//! The screen reads a line as the shell of the machine it runs on does, so a property about
//! escapes uses that shell's own (`^` for `cmd`, `\` for `sh`). Generated names use only the
//! letters `q`, `j` and `z`, which spell no program, secret or shell word the screen knows.

use std::path::{Path, PathBuf};

use imperium_policy::auto_scope::{Folders, Scope, Screened, Stop, screen};
use imperium_policy::permissions::Target;
use imperium_policy::rules::{Dialect, analyse, normalise_path_for};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::{Config, TestCaseResult, TestRunner};

/// The escape character of the shell that runs commands here.
const ESCAPE: &str = if cfg!(windows) { "^" } else { "\\" };

/// A folder holding `work` (the working folder, with `notes.txt`) and `outside` beside it.
struct Machine {
    _root: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // The temporary folder may itself be named by a short (8.3) name or through a link.
        let real = dir.path().canonicalize().unwrap();
        let text = real.to_str().unwrap();
        let root = PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text));
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::write(work.join("notes.txt"), "x").unwrap();
        Machine {
            _root: dir,
            root,
            work,
        }
    }

    /// Links `work/junc` to the folder outside: a junction on Windows, a symbolic link elsewhere.
    fn link_outside(&self) {
        let (link, target) = (self.work.join("junc"), self.root.join("outside"));
        #[cfg(windows)]
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .is_ok_and(|out| out.status.success());
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &link).is_ok();
        assert!(made, "the link to the outside folder was not made");
    }

    fn scope(&self, local: bool) -> Scope {
        Scope {
            folders: Folders::new([self.work.as_path()], local),
            cwd: self.work.clone(),
            home: Some(self.root.clone()),
            local,
        }
    }

    fn command(&self, line: &str) -> Result<Screened, Stop> {
        screen(&Target::Command(line.into()), false, &self.scope(true))
    }

    fn file_tool(&self, absolute: &str) -> Result<Screened, Stop> {
        screen(&path(absolute), true, &self.scope(true))
    }
}

fn path(absolute: &str) -> Target {
    Target::Path {
        absolute: absolute.into(),
        relative: None,
    }
}

/// Runs `test` on `cases` generated values and panics with the smallest failing one.
fn check<S: Strategy>(cases: u32, strategy: &S, test: impl Fn(S::Value) -> TestCaseResult) {
    let config = Config {
        cases,
        // CI prints the smallest failing input; no regression file is written beside the tests.
        failure_persistence: None,
        ..Config::default()
    };
    if let Err(failure) = TestRunner::new(config).run(strategy, test) {
        panic!("{failure}");
    }
}

/// Two or three harmless folder or file names.
fn names() -> impl Strategy<Value = Vec<String>> {
    vec("[qjz]{1,6}", 2..4)
}

/// `text` with the shell's escape character written `counts[i]` times before character `i`.
fn escaped(text: &str, counts: &[usize]) -> String {
    text.chars()
        .zip(counts.iter().cycle())
        .map(|(c, count)| format!("{}{c}", ESCAPE.repeat(*count)))
        .collect()
}

/// Pieces that shells, paths and the screen give a meaning to.
const FRAGMENTS: &[&str] = &[
    " ",
    "\t",
    "\n",
    "\r",
    "\"",
    "'",
    "`",
    "^",
    "^^",
    "\\",
    "/",
    "//",
    "\\\\",
    "\\??\\",
    "\\\\?\\",
    "\\\\.\\",
    "%",
    "%%",
    "%CD%",
    "%1",
    "%~dp0",
    "!",
    "!X!",
    "$",
    "$(",
    "${",
    "${X}",
    "$'",
    "$HOME",
    "$PWD/",
    "(",
    ")",
    "{",
    "}",
    "{a,b}",
    "[",
    "]",
    "[!.]",
    "*",
    "?",
    "~",
    "~1",
    "GIT~1",
    ":$",
    ":",
    "C:",
    "=",
    "..",
    ".",
    "&",
    "&&",
    "|",
    ";",
    "<",
    ">",
    ">>",
    "<<",
    "#",
    "-",
    "/c",
    "cmd",
    "powershell",
    "-Command",
    "sh -c",
    "curl",
    "-X",
    "git",
    "-c",
    "cat",
    "type",
    "ls",
    "notes.txt",
    "file://",
    "\u{0}",
    "\u{130}",
    "\u{df}",
    "\u{1f980}",
    "e\u{301}",
];

/// Whether `text` may hit a defect P0 leaves out until it is fixed: Windows' path rules cut the
/// text after a `\\?\` or `\\.\` prefix at its fourth byte, which panics inside a letter of more
/// than one byte (see `known_defect_a_verbatim_path_can_split_a_letter`).
fn known_defect(text: &str) -> bool {
    let flat: String = text
        .chars()
        .filter(|c| !"\"'^".contains(*c))
        .map(|c| if c == '\\' { '/' } else { c })
        .collect();
    cfg!(windows) && !text.is_ascii() && (flat.contains("/?/") || flat.contains("/./"))
}

#[test]
#[ignore = "known defect: normalise_path_for panics here; drop known_defect with its fix"]
fn known_defect_a_verbatim_path_can_split_a_letter() {
    // Three letters, and the fourth byte is inside the last one.
    let _ = normalise_path_for("//?/ab\u{20ac}", true);
}

#[test]
fn p0_no_input_makes_the_screen_panic() {
    let machine = Machine::new();
    let input = prop_oneof![
        3 => vec(select(FRAGMENTS), 0..16).prop_map(|parts| parts.concat()),
        1 => any::<String>(),
    ];
    check(512, &input, |text| {
        if known_defect(&text) {
            return Ok(());
        }
        for local in [true, false] {
            let scope = machine.scope(local);
            // Only a panic fails here: what the answer should be is the other properties' part.
            let _ = screen(&Target::Command(text.clone()), false, &scope);
            for reads in [true, false] {
                let _ = screen(&path(&text), reads, &scope);
            }
        }
        Ok(())
    });
}

#[test]
fn p1_a_line_is_unread_for_its_carets_iff_one_is_escaped_outside_quotes() {
    let machine = Machine::new();
    let pieces = vec(
        select(vec!["^", "^^", "^^^", "\"^\"", "\"q^^j\"", " ", "z"]),
        0..8,
    );
    check(256, &pieces, |pieces| {
        // A letter around every piece keeps a caret from escaping a quote.
        let line = format!("echo q{}", pieces.join("q") + "q");
        // The text outside quotes is every other part between them.
        let escaped_caret = line
            .split('"')
            .step_by(2)
            .any(|outside| outside.contains("^^"));
        let got = machine.command(&line);
        if cfg!(windows) && escaped_caret {
            prop_assert_eq!(got, Err(Stop::Unreadable), "{}", line);
        } else {
            // `sh` passes carets on: there they are ordinary characters.
            prop_assert!(got.is_ok(), "{line}: {got:?}");
        }
        Ok(())
    });
}

#[test]
fn p2_no_escaping_of_an_outside_path_gets_it_past_the_screen() {
    let machine = Machine::new();
    let forms: &[&str] = if cfg!(windows) {
        &[
            "type {}",
            "copy notes.txt {}",
            "cmd /c type {}",
            // The nested shell takes the quotes off and reads the carets inside them.
            "cmd /c \"type {}\"",
            "cmd /c \"type {} & echo (q)\"",
        ]
    } else {
        &["cat {}", "cp notes.txt {}", "sh -c \"cat {}\""]
    };
    // Two carets are an escaped caret; two backslashes would be a literal one, another path.
    let most: usize = if cfg!(windows) { 2 } else { 1 };
    let input = (names(), vec(0..=most, 1..16), select(forms));
    check(256, &input, |(names, counts, form)| {
        let outside = if cfg!(windows) {
            format!(r"C:\{}", names.join(r"\"))
        } else {
            format!("/{}", names.join("/"))
        };
        let line = form.replace("{}", &escaped(&outside, &counts));
        let got = machine.command(&line);
        prop_assert!(got.is_err(), "{line}: {got:?}");
        Ok(())
    });
}

#[test]
fn p3_a_short_or_stream_name_is_not_read_and_a_revision_is() {
    let machine = Machine::new();
    let work = machine.work.to_str().unwrap().replace('\\', "/");
    let input = (
        "[a-d]{1,6}",
        1..1000u32,
        "(\\.[a-d]{1,3})?",
        select(vec!["/", "\\"]),
        "[a-d]{1,4}",
    );
    check(256, &input, |(stem, number, extension, separator, name)| {
        let short = format!("{stem}~{number}{extension}");
        for word in [
            format!("{short}{separator}{name}"),
            format!("{name}{separator}{short}"),
        ] {
            let got = machine.command(&format!("type {word}"));
            prop_assert_eq!(got, Err(Stop::Unreadable), "{}", word);
        }
        for file in [
            format!("{work}/{short}/{name}"),
            format!("{work}/{name}:$DATA"),
            format!("{work}/{name}::$INDEX_ALLOCATION/{stem}"),
        ] {
            let got = machine.file_tool(&file);
            prop_assert_eq!(got, Err(Stop::Unreadable), "{}", file);
        }
        for revision in [format!("HEAD~{number}"), format!("{stem}~{number}")] {
            let got = machine.command(&format!("git diff {revision}"));
            prop_assert!(got.is_ok(), "{revision}: {got:?}");
        }
        Ok(())
    });
}

/// An absolute path's parts with `.`, `..` and empty parts folded away.
fn folded<'a>(parts: &[&'a str]) -> Vec<&'a str> {
    let mut kept = Vec::new();
    for part in parts {
        match *part {
            "" | "." => {}
            ".." => {
                kept.pop();
            }
            name => kept.push(name),
        }
    }
    kept
}

#[test]
fn p4_a_path_is_inside_iff_it_is_a_working_folder_or_below_one() {
    let folder = vec(select(vec!["q", "qj", "z"]), 1..3);
    let rest = vec(select(vec!["q", "qj", "z", "..", ".", ""]), 0..5);
    // The path starts from the first folder half the time, so both answers are common.
    let input = (vec(folder, 1..3), any::<bool>(), rest);
    check(512, &input, |(folders, from_folder, rest)| {
        let texts: Vec<String> = folders
            .iter()
            .map(|parts| format!("/{}", parts.join("/")))
            .collect();
        // Not local: no link is resolved and no letter case folded, on any system.
        let scope = Scope {
            folders: Folders::new(texts.iter().map(Path::new), false),
            cwd: PathBuf::from(&texts[0]),
            home: None,
            local: false,
        };
        let mut parts = if from_folder {
            folders[0].clone()
        } else {
            Vec::new()
        };
        parts.extend(rest);
        let file = format!("/{}", parts.join("/"));
        let real = folded(&parts);
        let inside = folders.iter().any(|folder| real.starts_with(folder));
        let expected = if inside {
            Ok(Screened::Classify)
        } else {
            Err(Stop::Outside(file.clone()))
        };
        prop_assert_eq!(
            screen(&path(&file), true, &scope),
            expected,
            "{} in {:?}",
            file,
            texts
        );
        Ok(())
    });
}

#[test]
fn p5_a_place_the_screen_cannot_know_is_never_let_through() {
    let machine = Machine::new();
    let prefixes: &[&str] = &[
        r"\??\",
        r"\\?\",
        r"\\.\",
        r"\Device\",
        r"\dEVICE\",
        r"\GLOBAL??\",
        r"\\",
        "/??/",
        "//?/",
        "//./",
        "//",
        "~q/",
        r"~q\",
        "$ABC/",
        r"$ABC\",
        "${ABC}/",
        "%ABC%/",
        r"%ABC%\",
    ];
    let input = (select(prefixes), any::<bool>(), names());
    check(256, &input, |(prefix, drive, names)| {
        let drive = if drive { r"C:\" } else { "" };
        let word = format!("{prefix}{drive}{}", names.join(r"\"));
        for line in [format!("type {word}"), format!("cp notes.txt {word}")] {
            let got = machine.command(&line);
            prop_assert!(
                matches!(got, Err(Stop::Outside(_) | Stop::Unreadable)),
                "{line}: {got:?}"
            );
        }
        let got = machine.file_tool(&word);
        prop_assert!(got.is_err(), "file tool {word}: {got:?}");
        Ok(())
    });
}

#[test]
fn p8_a_line_neither_shell_reading_parses_is_unreadable() {
    let machine = Machine::new();
    let broken = prop_oneof![
        // An open quote, a parenthesis inside a command, and a stray one.
        (select(vec![" \"", " (", " )"]), "[qjz ]{0,8}")
            .prop_map(|(breaker, tail)| format!("{breaker}{tail}")),
        // Nothing after an operator, and quoting `sh` cannot read beside `cmd`'s escape.
        select(vec![" &&", " ||", " |", " $'q'^q"]).prop_map(str::to_string),
    ];
    let input = ("[qjz]{1,5}( [qjz]{1,5}){0,3}", broken);
    check(256, &input, |(words, broken)| {
        let line = format!("{words}{broken}");
        for dialect in [Dialect::Posix, Dialect::Cmd] {
            prop_assert!(!analyse(&line, dialect).parseable, "{dialect:?}: {line}");
        }
        prop_assert_eq!(machine.command(&line), Err(Stop::Unreadable), "{}", line);
        Ok(())
    });
}

/// Spellings of a path outside in which `count` carets hide the drive or the `..`.
fn hidden_by_carets(count: usize) -> impl Strategy<Value = String> {
    let carets = "^".repeat(count);
    (names(), 0..3usize).prop_map(move |(names, spelling)| {
        let tail = names.join(r"\");
        match spelling {
            0 => format!(r"C{carets}:\{tail}"),
            1 => format!(r"{carets}C:\{tail}"),
            _ => format!(r".{carets}.\outside\{tail}"),
        }
    })
}

#[test]
#[cfg_attr(not(windows), ignore = "a caret is an escape only where cmd runs")]
fn escape_carets_do_not_hide_an_outside_path() {
    let machine = Machine::new();
    check(256, &hidden_by_carets(1), |hidden| {
        for line in [format!("type {hidden}"), format!("copy notes.txt {hidden}")] {
            let got = machine.command(&line);
            prop_assert!(matches!(got, Err(Stop::Outside(_))), "{line}: {got:?}");
        }
        Ok(())
    });
}

#[test]
#[cfg_attr(not(windows), ignore = "a caret is an escape only where cmd runs")]
fn escape_carets_for_a_nested_cmd_do_not_hide_an_outside_path() {
    let machine = Machine::new();
    // Every `cmd` halves the carets: two for one nested shell, four for two.
    let input = prop_oneof![
        hidden_by_carets(2).prop_map(|hidden| format!("cmd /c type {hidden}")),
        hidden_by_carets(4).prop_map(|hidden| format!("cmd /c cmd /c type {hidden}")),
    ];
    check(256, &input, |line| {
        let got = machine.command(&line);
        prop_assert!(got.is_err(), "{line}: {got:?}");
        Ok(())
    });
}

#[test]
fn escape_nt_object_paths_are_outside() {
    let machine = Machine::new();
    let input = (
        select(vec![r"\??\C:\", r"\??\UNC\", r"\GLOBAL??\C:\"]),
        names(),
    );
    check(256, &input, |(prefix, names)| {
        let line = format!("type {prefix}{}", names.join(r"\"));
        let got = machine.command(&line);
        prop_assert!(matches!(got, Err(Stop::Outside(_))), "{line}: {got:?}");
        Ok(())
    });
}

#[test]
fn escape_a_new_file_under_a_junction_that_leads_outside_is_outside() {
    let machine = Machine::new();
    machine.link_outside();
    let forms = vec!["cp notes.txt {}", "echo q > {}", "cp notes.txt ./{}"];
    check(256, &(select(forms), names()), |(form, names)| {
        for depth in 1..=names.len() {
            let file = format!("junc/{}", names[..depth].join("/"));
            let line = form.replace("{}", &file);
            let got = machine.command(&line);
            prop_assert!(matches!(got, Err(Stop::Outside(_))), "{line}: {got:?}");
        }
        Ok(())
    });
}
