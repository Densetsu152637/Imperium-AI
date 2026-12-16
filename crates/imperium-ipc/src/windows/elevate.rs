//! Running a program elevated: one UAC prompt (`ShellExecuteExW` with the `runas` verb), then
//! waiting for it to exit. No shell runs: the program is started directly and its arguments
//! reach it as Windows parses a command line (`CommandLineToArgvW`), each one quoted here so
//! that no argument can split into two or run into the next.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// How an elevated run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevated {
    /// The program ran elevated and exited with this code.
    Exited(u32),
    /// The user declined the UAC prompt (or cannot give an administrator's consent).
    Declined,
}

/// Runs `program` with `args` as an administrator, after the UAC prompt, and waits for it to
/// exit. Blocks: call it off the async runtime.
///
/// # Errors
///
/// When the program cannot be started (other than the prompt being declined) or its exit code
/// cannot be read.
pub fn run_elevated(program: &Path, args: &[&OsStr]) -> io::Result<Elevated> {
    let verb = wide(OsStr::new("runas"));
    let file = wide(program.as_os_str());
    let parameters = wide(OsStr::new(&command_line(args)?));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(size_of::<SHELLEXECUTEINFOW>()).expect("the struct is small"),
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: parameters.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    // SAFETY: `info` is a valid, initialised SHELLEXECUTEINFOW whose string pointers point at
    // NUL-terminated buffers (`verb`, `file`, `parameters`) that outlive the call.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            return Ok(Elevated::Declined);
        }
        return Err(error);
    }
    if info.hProcess.is_null() {
        return Err(io::Error::other("the elevated program started no process"));
    }
    // SAFETY: `hProcess` is the process handle SEE_MASK_NOCLOSEPROCESS asked for; it is open
    // until the CloseHandle below.
    let waited = unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
    let mut code = 0u32;
    // SAFETY: as above, and `code` is a valid, writable u32.
    let read =
        waited == WAIT_OBJECT_0 && unsafe { GetExitCodeProcess(info.hProcess, &mut code) } != 0;
    let error = io::Error::last_os_error();
    // SAFETY: the handle is ours (SEE_MASK_NOCLOSEPROCESS) and closed exactly once.
    unsafe { CloseHandle(info.hProcess) };
    if read {
        Ok(Elevated::Exited(code))
    } else {
        Err(error)
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// `args` as one command line that `CommandLineToArgvW` splits back into exactly `args`.
fn command_line(args: &[&OsStr]) -> io::Result<String> {
    let mut line = String::new();
    for (index, arg) in args.iter().enumerate() {
        let arg = arg.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "an argument is not valid Unicode",
            )
        })?;
        if arg.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an argument contains NUL",
            ));
        }
        if index > 0 {
            line.push(' ');
        }
        quote_into(arg, &mut line);
    }
    Ok(line)
}

/// Appends `arg` quoted by the rules `CommandLineToArgvW` reads: inside quotes, backslashes are
/// literal except before a quote, where `2n` backslashes and a quote mean `n` backslashes and a
/// literal quote, so backslashes before a quote and at the end are doubled.
fn quote_into(arg: &str, line: &mut String) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        line.push_str(arg);
        return;
    }
    line.push('"');
    let mut backslashes = 0usize;
    for character in arg.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                line.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                line.push('"');
                backslashes = 0;
            }
            other => {
                line.extend(std::iter::repeat_n('\\', backslashes));
                line.push(other);
                backslashes = 0;
            }
        }
    }
    line.extend(std::iter::repeat_n('\\', backslashes * 2));
    line.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(args: &[&str]) -> String {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        command_line(&args).unwrap()
    }

    #[test]
    fn plain_arguments_are_left_as_they_are() {
        assert_eq!(
            line(&["runtime-promote", "--sha256", "ab12"]),
            "runtime-promote --sha256 ab12"
        );
    }

    #[test]
    fn spaces_quotes_and_backslashes_cannot_split_an_argument() {
        assert_eq!(
            line(&[r"C:\Users\A B\request.json"]),
            r#""C:\Users\A B\request.json""#
        );
        assert_eq!(line(&[r"C:\dir with space\"]), r#""C:\dir with space\\""#);
        assert_eq!(line(&[r#"a"b"#]), r#""a\"b""#);
        assert_eq!(line(&[r#"a\"b"#]), r#""a\\\"b""#);
        assert_eq!(line(&["", "x"]), r#""" x"#);
    }

    #[test]
    fn a_nul_is_refused() {
        let args = [OsStr::new("a\0b")];
        assert!(command_line(&args).is_err());
    }
}
