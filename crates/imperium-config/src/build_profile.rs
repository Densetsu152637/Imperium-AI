//! Whether an Imperium program on disk is a release or a development build.
//!
//! The daemon opens terminals and saves files for the desktop app installed beside it, and a
//! release daemon does so only for a release app (`imperium-core`'s desktop gate). What the app
//! says about itself over the connection proves nothing, so its executable carries a mark the
//! daemon reads from the file. Every program that asks where its folders are
//! ([`crate::Paths::from_env`]) carries it: the app, the daemon and the command-line client do,
//! without a build step of their own that could be forgotten.

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

/// How a program was compiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildProfile {
    /// With debug assertions: `cargo build`, `tauri dev`. Never shipped.
    Debug,
    Release,
}

/// The mark's first byte, which is rare in programs and in none of the mark's text.
const START: u8 = 0xf1;
/// What follows [`START`] in a mark, before the name of the build.
const LABEL: &[u8] = b"imperium-build-profile=";
/// The rest of a release build's mark.
const RELEASE: &[u8] = b"release;";

#[cfg(debug_assertions)]
static MARK: &[u8] = b"\xf1imperium-build-profile=debug;";
#[cfg(not(debug_assertions))]
static MARK: &[u8] = b"\xf1imperium-build-profile=release;";

/// Keeps this build's mark in the program that calls it: `black_box` counts as a use of the
/// bytes, so neither the compiler nor the linker drops them.
pub(crate) fn keep_mark() {
    let _ = std::hint::black_box(MARK);
}

impl BuildProfile {
    /// How the running program was compiled.
    pub const THIS: BuildProfile = if cfg!(debug_assertions) {
        BuildProfile::Debug
    } else {
        BuildProfile::Release
    };

    /// What the mark in the executable `program` says; `None` when it has none. A program with
    /// several marks is a release build only when every one says so.
    ///
    /// # Errors
    /// When the file cannot be read.
    pub fn of_program(program: &Path) -> io::Result<Option<BuildProfile>> {
        read_marks(BufReader::with_capacity(1024 * 1024, File::open(program)?))
    }
}

fn read_marks(mut program: impl BufRead) -> io::Result<Option<BuildProfile>> {
    let mut found = None;
    let mut after = Vec::new();
    program.skip_until(START)?;
    loop {
        // What stands between one START and the next: a mark is the beginning of such a stretch.
        after.clear();
        if program.read_until(START, &mut after)? == 0 {
            return Ok(found);
        }
        match after.strip_prefix(LABEL) {
            Some(name) if name.starts_with(RELEASE) => {
                found = found.or(Some(BuildProfile::Release));
            }
            Some(_) => found = Some(BuildProfile::Debug),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(program: &[u8]) -> Option<BuildProfile> {
        // A small buffer, so marks also lie across its ends.
        read_marks(BufReader::with_capacity(7, program)).unwrap()
    }

    fn marked(name: &str) -> Vec<u8> {
        // Joined at run time, so this test program holds no mark but its own.
        let mut mark = vec![START];
        for part in [LABEL, name.as_bytes(), b";"] {
            mark.extend_from_slice(part);
        }
        mark
    }

    #[test]
    fn a_program_is_what_its_marks_say() {
        let code = b"\x7fELF\xf1\xf1\x00imperium\xf1".to_vec();
        let (debug, release) = (marked("debug"), marked("release"));
        assert_eq!(read(b""), None);
        assert_eq!(read(&code), None);
        // The label alone, as a program that reads marks holds it, is no mark.
        assert_eq!(read(LABEL), None);
        assert_eq!(
            read(&[&code[..], &debug, &code].concat()),
            Some(BuildProfile::Debug)
        );
        assert_eq!(
            read(&[&code[..], &release, &code].concat()),
            Some(BuildProfile::Release)
        );
        assert_eq!(
            read(&[&release[..], &release].concat()),
            Some(BuildProfile::Release)
        );
        // A doubtful program is not a release build.
        for doubtful in [
            [&release[..], &debug].concat(),
            [&debug[..], &release].concat(),
            marked("bench"),
            marked("released"),
            release[..release.len() - 1].to_vec(),
        ] {
            assert_eq!(read(&doubtful), Some(BuildProfile::Debug));
        }
    }

    /// The mark is really in a program that asks for its folders, and says how it was built.
    #[test]
    fn this_test_program_carries_the_mark_of_its_own_build() {
        let _ = crate::Paths::from_env();
        let program = std::env::current_exe().unwrap();
        assert_eq!(
            BuildProfile::of_program(&program).unwrap(),
            Some(BuildProfile::THIS)
        );
    }

    #[test]
    fn a_program_that_cannot_be_read_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        assert!(BuildProfile::of_program(&folder.path().join("missing")).is_err());
    }
}
