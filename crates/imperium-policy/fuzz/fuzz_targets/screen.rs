//! The auto-mode command screen on arbitrary text: it never panics, a line neither shell reading
//! parses is never let through, and its caret check agrees with one round of `cmd`.
//!
//! The screen asks the caret check only where `cmd` runs, and this target runs on Linux. So the
//! screen's string checks are compiled in here from their source and called directly too, with
//! `cmd`'s rules on. That the screen calls them on Windows is for `tests/screen_properties.rs`
//! and `tests/screen_windows_oracle.rs` to show.
#![no_main]

use std::path::PathBuf;
use std::sync::LazyLock;

use imperium_policy::auto_scope::{Folders, Scope, Stop, screen};
use imperium_policy::permissions::Target;
use imperium_policy::rules::{Dialect, analyse};
use libfuzzer_sys::fuzz_target;

#[path = "../../src/auto_scope/forms.rs"]
mod forms;

/// A working folder with one file and a link that leads outside, made once per process.
static SCOPE: LazyLock<Scope> = LazyLock::new(|| {
    let root = std::env::temp_dir().join(format!("screen-fuzz-{}", std::process::id()));
    let (work, outside) = (root.join("work"), root.join("outside"));
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(work.join("README.md"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, work.join("junc")).unwrap();
    Scope {
        folders: Folders::new([work.as_path()], true),
        cwd: work,
        home: Some(root),
        local: true,
    }
});

/// The same folders as on another machine: nothing is resolved on the disk.
static REMOTE: LazyLock<Scope> = LazyLock::new(|| Scope {
    folders: Folders::new([PathBuf::from("/home/q/work").as_path()], false),
    cwd: PathBuf::from("/home/q/work"),
    home: None,
    local: false,
});

/// Whether one round of `cmd` over `line` leaves a caret that an unquoted caret escaped: the next
/// `cmd` would read it as an escape again.
fn leaves_a_caret(line: &str) -> bool {
    let (mut quoted, mut escaping, mut left) = (false, false, false);
    for c in line.chars() {
        if escaping {
            escaping = false;
            left |= c == '^';
        } else if c == '"' {
            quoted = !quoted;
        } else if c == '^' && !quoted {
            escaping = true;
        }
    }
    left
}

/// Whether `text` may hit a defect the target leaves out until it is fixed (issue #717): the
/// screen's wildcard matcher takes exponential time in the `*`s of a word, so one long run of
/// them would end every fuzz run on its timeout. A few `*` still reach the matcher; the limit is
/// low because a word may also list a large system folder with long names.
fn wildcard_defect(text: &str) -> bool {
    text.matches('*').count() > 4
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    assert_eq!(forms::nested_caret(text), leaves_a_caret(text));
    assert!(forms::alias_form(text) || !text.contains(":$"));
    let _ = forms::brace_expansion(text);
    for posix in [true, false] {
        let _ = forms::unquoted_wildcard(text, posix);
        let _ = forms::unknown_variable(text, posix, true);
    }

    if wildcard_defect(text) {
        return;
    }
    let unparseable = [Dialect::Posix, Dialect::Cmd]
        .into_iter()
        .all(|dialect| !analyse(text, dialect).parseable);
    for scope in [&*SCOPE, &*REMOTE] {
        let got = screen(&Target::Command(text.into()), false, scope);
        if unparseable {
            // A secret named in the line is reported before the line is read.
            assert!(
                matches!(got, Err(Stop::Unreadable | Stop::Credentials)),
                "{got:?}"
            );
        }
        for reads in [true, false] {
            let path = Target::Path {
                absolute: text.into(),
                relative: None,
            };
            let _ = screen(&path, reads, scope);
        }
    }
});
