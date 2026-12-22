//! The auto-mode command screen against what Windows really does: each test first has `cmd` or
//! NTFS show that a spelling reaches a file outside the working folder (or names one by an
//! alias), then asserts how the screen classifies that same spelling.
//!
//! The tests are ignored, not silently passed, on every other system.

use std::path::{Path, PathBuf};

use imperium_policy::auto_scope::{Folders, Scope, Screened, Stop, screen};
use imperium_policy::permissions::Target;

/// What the file outside the working folder holds: output with it proves the escape is real.
const OUTSIDE_TEXT: &str = "text-from-outside";

/// `work` (the working folder) with `notes.txt`, beside `outside` with `secret.txt`.
struct Machine {
    _root: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let text = real.to_str().unwrap();
        // `cmd` cannot start in a folder with the verbatim prefix.
        let root = PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text));
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::write(work.join("notes.txt"), "notes").unwrap();
        std::fs::write(root.join("outside/secret.txt"), OUTSIDE_TEXT).unwrap();
        Machine {
            _root: dir,
            root,
            work,
        }
    }

    /// What the line prints when the real `cmd` runs it in the working folder.
    fn run(&self, line: &str) -> String {
        run_cmd(line, &self.work)
    }

    fn screen(&self, line: &str) -> Result<Screened, Stop> {
        let scope = Scope {
            folders: Folders::new([self.work.as_path()], true),
            cwd: self.work.clone(),
            home: Some(self.root.clone()),
            local: true,
        };
        screen(&Target::Command(line.into()), false, &scope)
    }

    /// Asserts that the real `cmd` reads the outside file with `line`.
    fn assert_escapes(&self, line: &str) {
        let printed = self.run(line);
        assert!(
            printed.contains(OUTSIDE_TEXT),
            "cmd did not read the outside file with {line}: {printed:?}"
        );
    }
}

#[cfg(windows)]
fn run_cmd(line: &str, folder: &Path) -> String {
    use std::os::windows::process::CommandExt;
    // The line goes to `cmd` as written: `arg` would quote and escape it.
    let out = std::process::Command::new("cmd")
        .raw_arg("/d /c")
        .raw_arg(line)
        .current_dir(folder)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(not(windows))]
fn run_cmd(line: &str, folder: &Path) -> String {
    panic!("no cmd here to run {line} in {}", folder.display());
}

#[test]
#[cfg_attr(not(windows), ignore = "needs the real cmd")]
fn cmd_drops_a_caret_and_the_screen_reads_the_path_without_it() {
    let machine = Machine::new();
    for line in [
        r"type .^.\outside\secret.txt",
        r"type ^.^.^\o^utside\sec^ret.txt",
    ] {
        machine.assert_escapes(line);
        let got = machine.screen(line);
        assert!(matches!(got, Err(Stop::Outside(_))), "{line}: {got:?}");
    }
    // The same escape on a file inside does no harm, and the screen lets it on.
    let inside = "type no^tes.txt";
    assert_eq!(machine.run(inside), "notes");
    assert!(machine.screen(inside).is_ok(), "{inside}");
}

#[test]
#[cfg_attr(not(windows), ignore = "needs the real cmd")]
fn a_nested_cmd_reads_escaped_carets_again_and_the_screen_does_not_read_the_line() {
    let machine = Machine::new();
    for line in [
        r"cmd /c type .^^.\outside\secret.txt",
        r"cmd /c cmd /c type .^^^^.\outside\secret.txt",
    ] {
        machine.assert_escapes(line);
        assert_eq!(machine.screen(line), Err(Stop::Unreadable), "{line}");
    }
}

#[test]
#[cfg_attr(not(windows), ignore = "needs the real cmd")]
fn cmd_opens_nt_object_and_device_paths_and_the_screen_puts_them_outside() {
    let machine = Machine::new();
    let file = machine.root.join(r"outside\secret.txt");
    for prefix in [r"\??\", r"\\?\", r"\\.\"] {
        let line = format!("type {prefix}{}", file.display());
        machine.assert_escapes(&line);
        let got = machine.screen(&line);
        assert!(matches!(got, Err(Stop::Outside(_))), "{line}: {got:?}");
    }
}

#[test]
#[cfg_attr(not(windows), ignore = "needs NTFS short names")]
fn ntfs_gives_a_folder_a_short_name_and_the_screen_does_not_read_it() {
    let machine = Machine::new();
    let made = machine.work.join("long folder name");
    std::fs::create_dir(&made).unwrap();
    // A volume may be set not to make short names; the system's own folder then still has one.
    let system = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let (long, short) = [Some(made), system]
        .into_iter()
        .flatten()
        .find_map(|long| {
            let printed = machine.run(&format!(
                r#"for %I in ("{}") do @echo %~sI"#,
                long.display()
            ));
            let short = PathBuf::from(printed.trim());
            let name = short.file_name()?.to_str()?;
            name.contains('~').then_some((long, short.clone()))
        })
        .expect("neither the test's folder nor Program Files has a short name");
    assert_eq!(
        short.canonicalize().unwrap(),
        long.canonicalize().unwrap(),
        "{} is not {}",
        short.display(),
        long.display()
    );
    let name = short.file_name().unwrap().to_str().unwrap();
    for line in [
        format!(r"type {name}\notes.txt"),
        format!(r"copy notes.txt .\{name}"),
    ] {
        assert_eq!(machine.screen(&line), Err(Stop::Unreadable), "{line}");
    }
}

#[test]
#[cfg_attr(not(windows), ignore = "needs a real junction")]
fn a_junction_leads_outside_and_the_screen_follows_it() {
    let machine = Machine::new();
    let link = r"mklink /J junc ..\outside";
    machine.run(link);
    // The screen never lets a call make one either.
    assert!(machine.screen(link).is_err(), "{link}");
    let read = r"type junc\secret.txt";
    machine.assert_escapes(read);
    let write = r"echo x>junc\new.txt";
    machine.run(write);
    assert!(
        machine.root.join(r"outside\new.txt").exists(),
        "the write did not go through the junction"
    );
    // Also for a file that is not there yet.
    for line in [read, write, r"copy notes.txt junc\later.txt"] {
        let got = machine.screen(line);
        assert!(matches!(got, Err(Stop::Outside(_))), "{line}: {got:?}");
    }
}
