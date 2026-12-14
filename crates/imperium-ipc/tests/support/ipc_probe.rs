//! Test probe for the Windows confinement and the broker (`tests/confine.rs`). Built only with
//! `test-support`.
//!
//! `ipc-probe hold` sleeps (a stand-in for the front). `ipc-probe worker [--warm MiB]` commits
//! `MiB` of memory, prints `ready <pid>`, reads one command line from its standard input, runs
//! it and prints the outcome:
//!
//! - `pid`: prints `pid <pid>`;
//! - `spin`: burns CPU forever;
//! - `sleep`: waits forever;
//! - `alloc <MiB>`: commits memory in chunks until it fails, then prints `allocated <MiB>`;
//! - `spawn`: tries to start a program, prints `spawn allowed` or `spawn denied`;
//! - `write <handle>`: writes to a handle value, prints `write allowed` or `write denied`;
//! - `crash`: writes through a null pointer;
//! - `abort`: `std::process::abort` (a fast fail, which skips the unhandled-exception filter).

#![allow(unsafe_code)]

#[cfg(not(windows))]
fn main() {
    eprintln!("ipc-probe runs on Windows only");
}

#[cfg(windows)]
fn main() {
    windows::main();
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::io::{BufRead, Write};
    use std::mem::ManuallyDrop;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use std::time::Duration;

    pub(super) fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args.first().map(String::as_str) {
            Some("hold") => loop {
                std::thread::sleep(Duration::from_secs(3600));
            },
            Some("worker") => worker(&args[1..]),
            _ => std::process::exit(64),
        }
    }

    fn worker(args: &[String]) {
        let mut warm: Vec<Vec<u8>> = Vec::new();
        if let [flag, mib, ..] = args
            && flag == "--warm"
        {
            let mib: usize = mib.parse().unwrap_or(0);
            warm.push(commit(mib * 1024 * 1024).unwrap_or_default());
        }
        say(&format!("ready {}", std::process::id()));
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 {
            std::process::exit(65);
        }
        let mut parts = line.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some("pid"), _) => say(&format!("pid {}", std::process::id())),
            (Some("spin"), _) => {
                let mut x = 0u64;
                loop {
                    x = std::hint::black_box(x.wrapping_add(1));
                }
            }
            (Some("sleep"), _) => loop {
                std::thread::sleep(Duration::from_secs(3600));
            },
            (Some("alloc"), Some(chunk)) => {
                let chunk: usize = chunk.parse().unwrap_or(8).max(1);
                let mut held: Vec<Vec<u8>> = Vec::new();
                while let Some(block) = commit(chunk * 1024 * 1024) {
                    held.push(block);
                }
                say(&format!("allocated {}", held.len() * chunk));
            }
            (Some("spawn"), _) => {
                let started = std::process::Command::new("cmd.exe")
                    .args(["/c", "exit"])
                    .output()
                    .is_ok();
                say(if started {
                    "spawn allowed"
                } else {
                    "spawn denied"
                });
            }
            (Some("write"), Some(value)) => {
                let value: usize = value.parse().unwrap_or(0);
                // SAFETY: the value is a number the test chose; it is wrapped without taking
                // ownership (never dropped), and a write to a handle that is not this process's
                // fails with an error. This probe exists to see that it does.
                let file = ManuallyDrop::new(unsafe { File::from_raw_handle(value as RawHandle) });
                let outcome = (&*file).write_all(b"x");
                say(if outcome.is_ok() {
                    "write allowed"
                } else {
                    "write denied"
                });
            }
            (Some("desktop"), _) => {
                // SAFETY: a null name pointer is not allowed, so the name is a nul-terminated
                // wide string that outlives the call; the other pointers are null (defaults).
                let name: Vec<u16> = "ipc-probe-desktop\0".encode_utf16().collect();
                let desktop = unsafe {
                    windows_sys::Win32::System::StationsAndDesktops::CreateDesktopW(
                        name.as_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                        0x1000_0000, // GENERIC_ALL
                        std::ptr::null(),
                    )
                };
                say(if desktop.is_null() {
                    "desktop denied"
                } else {
                    "desktop allowed"
                });
            }
            (Some("crash"), _) => {
                // SAFETY: deliberately not sound: a write through a null pointer is the crash
                // this probe is asked to cause.
                unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u8>(), 1) };
            }
            (Some("abort"), _) => std::process::abort(),
            _ => std::process::exit(64),
        }
        drop(warm);
    }

    /// `bytes` of committed, touched memory, or `None` when the system (or the job) refuses.
    fn commit(bytes: usize) -> Option<Vec<u8>> {
        let mut block: Vec<u8> = Vec::new();
        block.try_reserve_exact(bytes).ok()?;
        block.resize(bytes, 1);
        Some(block)
    }

    fn say(text: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
    }
}
