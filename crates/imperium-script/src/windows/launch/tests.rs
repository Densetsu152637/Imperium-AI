use super::quote;
use std::{
    cell::{Cell, RefCell},
    ffi::{OsStr, OsString},
    os::windows::{io::AsRawHandle as _, process::CommandExt as _},
    path::PathBuf,
    ptr,
};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
    },
    System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess},
};

thread_local! {
    /// Whether `before_create` starts its unrelated child (only for the test below, on its
    /// own thread; other launches are not touched).
    static PROBING: Cell<bool> = const { Cell::new(false) };
    /// The daemon's handles it checked, and those the unrelated child also held.
    static CHECKED: Cell<usize> = const { Cell::new(0) };
    static LEAKED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn cmd() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(root).join("System32").join("cmd.exe")
}

/// Called just before the worker's `CreateProcessAsUserW` with the daemon's handles to the
/// worker's three pipe ends: the moment another thread's spawn would race it (review M1).
/// Starts an unrelated child the way the rest of the daemon does (Rust's `Command`, which
/// inherits every inheritable handle), suspended, and records which of `handles` it holds: a
/// handle it inherited has the same value and names the same object. Under the earlier launch,
/// whose child ends were inheritable from their creation until the launch returned, it held
/// all three.
pub(super) fn before_create(handles: &[HANDLE]) {
    if !PROBING.get() {
        return;
    }
    let mut child = std::process::Command::new(cmd())
        .args(["/c", "exit"])
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .spawn()
        .expect("the unrelated child starts");
    let process = child.as_raw_handle();
    for handle in handles {
        let mut copy: HANDLE = ptr::null_mut();
        // SAFETY: `process` is the child's handle (full access), `copy` a valid out-pointer;
        // a value the child does not hold fails harmlessly.
        let held = unsafe {
            DuplicateHandle(
                process,
                *handle,
                GetCurrentProcess(),
                &raw mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } != 0;
        if held {
            // SAFETY: two open handles.
            let same = unsafe { CompareObjectHandles(copy, *handle) } != 0;
            // SAFETY: `copy` was just made here and is closed once.
            unsafe { CloseHandle(copy) };
            if same {
                LEAKED.with_borrow_mut(|leaked| leaked.push(*handle as usize));
            }
        }
        CHECKED.set(CHECKED.get() + 1);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test]
async fn a_child_started_while_the_worker_starts_inherits_none_of_its_pipes() {
    PROBING.set(true);
    let launched = super::spawn(&cmd(), &["/c".into(), "exit".into()], 64, None);
    PROBING.set(false);
    let confined = launched.expect("the stand-in worker starts");
    drop(confined);
    assert_eq!(
        CHECKED.get(),
        3,
        "the probe did not run before the worker's start"
    );
    let leaked = LEAKED.take();
    assert!(
        leaked.is_empty(),
        "a child started meanwhile inherited the worker's pipe ends {leaked:?}"
    );
}

#[test]
fn arguments_are_quoted_for_the_c_runtime() {
    assert_eq!(quote(OsStr::new("plain")), "plain");
    assert_eq!(quote(OsStr::new("two words")), "\"two words\"");
    assert_eq!(quote(OsStr::new(r"C:\a b\")), r#""C:\a b\\""#);
    assert_eq!(quote(OsStr::new(r#"say "hi""#)), r#""say \"hi\"""#);
    assert_eq!(quote(OsStr::new("")), "\"\"");
}
