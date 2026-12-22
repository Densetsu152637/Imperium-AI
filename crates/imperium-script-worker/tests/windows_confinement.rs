//! Windows confinement of the worker. A probe is
//! launched through the daemon's confined launch and reports what it can do.
//!
//! The probe runs in the worker's AppContainer, which reads only what names its package SID (or
//! `ALL APPLICATION PACKAGES`). The folders a test labels, and the control files it expects to be
//! readable, are first opened to the container with [`open_to_container`], as a folder open to
//! every container would be, so a denial below is the daemon's doing (`labels::apply`) and not
//! only the default access lists'. In CI the denial comes from the access lists `labels::apply`
//! closes to the container, not from the `NO_READ_UP` label: the container reads past the label
//! when an access list lets it in.
#![cfg(windows)]
#![allow(unsafe_code)]

mod common;

use std::{
    collections::HashMap, ffi::OsString, net::TcpListener, os::windows::io::AsRawHandle as _,
    path::PathBuf, time::Duration,
};

use imperium_script::windows::{
    Confined, appcontainer,
    labels::{self, Labelled},
    spawn,
};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};

/// What the probe reported, and its working folder with that folder's label (read while the
/// probe's launch still holds the folder).
struct Probed {
    seen: HashMap<String, String>,
    folder: PathBuf,
    folder_label: String,
}

async fn probe(args: Vec<OsString>) -> Probed {
    common::labelled_stand_in();
    let Confined {
        process,
        stdin,
        mut stdout,
        mut stderr,
        folder,
    } = spawn(&common::windows_probe_path(), &args, 64, None).expect("the probe launches");
    for pipe in [&stdin, &stdout, &stderr] {
        pipe.connect().await.unwrap();
    }
    drop(stdin);
    let folder_label = labels::label_of(folder.path()).unwrap();
    let mut out = Vec::new();
    let mut err = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        let _ = stdout.read_to_end(&mut out).await;
        let _ = stderr.read_to_end(&mut err).await;
    })
    .await
    .expect("the probe finishes");
    let code = process.wait().await;
    let text = String::from_utf8_lossy(&out).into_owned();
    eprintln!(
        "PROBE exit={code:?}\n{text}\nSTDERR {}",
        String::from_utf8_lossy(&err)
    );
    assert_eq!(code, Some(0), "the probe failed");
    let seen = text
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.trim().to_owned()))
        .collect();
    Probed {
        seen,
        folder: folder.path().to_path_buf(),
        folder_label,
    }
}

fn arg(text: impl Into<OsString>) -> OsString {
    text.into()
}

/// Lets the worker's AppContainer read `path` (and, for a folder, what it holds and will hold).
fn open_to_container(path: &std::path::Path) {
    appcontainer::grant_read_execute(path, path.is_dir()).unwrap();
}

/// A handle to `file` that a child created with plain inheritance would get.
fn make_inheritable(file: &std::fs::File) {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    // SAFETY: a handle owned by `file`, which outlives the call.
    let set = unsafe {
        SetHandleInformation(
            file.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
}

/// A Credential Manager entry for the test, deleted when dropped.
struct Credential(Vec<u16>);

impl Credential {
    fn write(target: &str) -> Self {
        use windows_sys::Win32::Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
        };
        let mut name: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
        let mut secret = *b"not for a Low process";
        // SAFETY: an all-zero CREDENTIALW is valid; the fields set point to buffers that outlive
        // the call.
        let written = unsafe {
            let mut credential: CREDENTIALW = std::mem::zeroed();
            credential.Type = CRED_TYPE_GENERIC;
            credential.TargetName = name.as_mut_ptr();
            credential.CredentialBlobSize = secret.len() as u32;
            credential.CredentialBlob = secret.as_mut_ptr();
            credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
            CredWriteW(&raw const credential, 0)
        };
        assert_ne!(written, 0, "{}", std::io::Error::last_os_error());
        Self(name)
    }
}

impl Drop for Credential {
    fn drop(&mut self) {
        use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
        // SAFETY: a NUL-terminated name.
        unsafe { CredDeleteW(self.0.as_ptr(), CRED_TYPE_GENERIC, 0) };
    }
}

#[tokio::test]
async fn a_low_worker_cannot_write_read_the_daemons_files_reach_the_daemon_or_spawn() {
    let root = tempfile::tempdir().unwrap();
    open_to_container(root.path());
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    // A file from before the label, and one created after it.
    std::fs::write(data.join("daemon.json"), "{\"token\":\"secret\"}").unwrap();
    labels::apply(std::slice::from_ref(&data)).unwrap();
    std::fs::write(data.join("secrets.enc"), "secret").unwrap();
    let outside = tempfile::tempdir().unwrap();
    let control = outside.path().join("control.txt");
    std::fs::write(&control, "readable").unwrap();
    open_to_container(&control);
    // A file only the user may read, as every file in the user's profile and projects is: the
    // AppContainer closes it although it carries no label.
    let private = outside.path().join("private.txt");
    std::fs::write(&private, "the user's own").unwrap();
    let inherited_path = outside.path().join("inherited.txt");
    std::fs::write(&inherited_path, "inherit").unwrap();
    let inherited = std::fs::File::open(&inherited_path).unwrap();
    make_inheritable(&inherited);
    let profile = PathBuf::from(std::env::var_os("USERPROFILE").expect("USERPROFILE is set"))
        .join(format!("imperium-probe-{}.txt", std::process::id()));
    let pipe = imperium_ipc::Listener::bind(root.path()).unwrap();
    let target = format!("imperium-code-mode-probe-{}", std::process::id());
    let _credential = Credential::write(&target);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();

    let probed = probe(vec![
        arg("--write"),
        profile.clone().into(),
        arg("--read"),
        data.join("daemon.json").into(),
        arg("--read"),
        data.join("secrets.enc").into(),
        arg("--read"),
        control.clone().into(),
        arg("--read"),
        private.clone().into(),
        arg("--pipe"),
        arg(pipe.address()),
        arg("--handle"),
        arg((inherited.as_raw_handle() as usize).to_string()),
        arg("--handle-len"),
        arg("7"),
        arg("--cred"),
        arg(&target),
        arg("--port"),
        arg(listener.local_addr().unwrap().port().to_string()),
    ])
    .await;
    let seen = &probed.seen;

    let confined = &seen["confined"];
    assert!(confined.contains("integrity=0x1000"), "{seen:?}");
    assert!(
        confined.contains("privileges=change-notify-only"),
        "{seen:?}"
    );
    assert!(confined.contains("appcontainer=yes"), "{seen:?}");
    assert!(confined.contains("capabilities=0"), "{seen:?}");
    assert!(confined.contains("job=yes"), "{seen:?}");
    // It starts with its three pipe ends as its only file handles (but its working folder's).
    assert_eq!(seen["std_file_handles"], "3", "{seen:?}");
    assert_eq!(seen["other_file_handles"], "none", "{seen:?}");
    // Only the folder variables the AppContainer launch needs, which it points at the container's
    // own folders.
    assert!(
        seen["env_names"]
            .split(',')
            .filter(|name| !name.is_empty())
            .all(|name| {
                imperium_script::windows::launch::CONTAINER_VARIABLES
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(name))
            }),
        "{seen:?}"
    );
    assert_eq!(seen["cwd_empty"], "true", "{seen:?}");
    assert!(seen["write_profile"].starts_with("denied"), "{seen:?}");
    assert!(
        !profile.exists(),
        "a Low process wrote to the user's profile"
    );
    assert!(
        seen["read_0"].starts_with("denied"),
        "daemon.json: {seen:?}"
    );
    assert!(
        seen["read_1"].starts_with("denied"),
        "secrets.enc: {seen:?}"
    );
    assert_eq!(
        seen["read_2"], "allowed",
        "a file open to the container: {seen:?}"
    );
    assert!(
        seen["read_3"].starts_with("denied"),
        "a file only the user may read: {seen:?}"
    );
    assert!(seen["pipe"].starts_with("denied"), "{seen:?}");
    assert!(seen["spawn"].starts_with("denied"), "{seen:?}");
    // The job refuses a process that asks to leave it (`ERROR_ACCESS_DENIED`), and does not
    // allow breakaway at all.
    assert!(
        seen["breakaway"].starts_with("denied") && seen["breakaway"].contains("os error 5"),
        "{seen:?}"
    );
    assert_eq!(seen["job_breakaway_ok"], "no", "{seen:?}");
    assert_eq!(seen["handle"], "closed", "{seen:?}");
    // The working folder is outside the labelled folders, and labelled Low.
    assert!(
        !probed.folder.starts_with(root.path()),
        "{:?}",
        probed.folder
    );
    assert!(
        probed.folder_label.contains("LW"),
        "{}",
        probed.folder_label
    );
    assert!(
        !probed.folder.exists(),
        "the working folder outlived the probe"
    );
    // The user's Credential Manager entries and the network are closed to the container.
    eprintln!("KEYRING container_read={}", seen["cred_read"]);
    eprintln!(
        "NETWORK container_connect={} remote={} system_root={}",
        seen["connect"], seen["connect_remote"], seen["system_root"]
    );
    assert!(
        seen["cred_read"].starts_with("denied"),
        "the worker read the user's Credential Manager entry: {seen:?}"
    );
    // With `SystemRoot` set (Winsock starts), the container is refused the network itself. To
    // the test's own loopback listener (which the kernel would answer without an accept) the
    // container's connection is dropped, so it times out rather than being refused outright;
    // outside the machine it is refused: `WSAEACCES`.
    assert!(seen["connect"].contains("TimedOut"), "loopback: {seen:?}");
    assert!(
        seen["connect_remote"].contains("os error 10013"),
        "outside the machine: {seen:?}"
    );
}

/// Whether this process, as the daemon's user, can open process `pid` for handle duplication, each
/// of `threads` to set its context, and all of them to change their access list and owner.
fn the_daemon_can_open(pid: u32, threads: &[u32]) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Storage::FileSystem::{WRITE_DAC, WRITE_OWNER},
        System::Threading::{OpenProcess, OpenThread, PROCESS_DUP_HANDLE, THREAD_SET_CONTEXT},
    };
    let close = |handle: HANDLE| {
        // SAFETY: a handle just opened below, closed once; null is not closed.
        !handle.is_null() && unsafe { CloseHandle(handle) } != 0
    };
    // Each right is asked for on its own, as the probe does.
    // SAFETY: plain values; `close` closes what each call returns.
    [PROCESS_DUP_HANDLE, WRITE_DAC, WRITE_OWNER]
        .into_iter()
        .all(|right| close(unsafe { OpenProcess(right, 0, pid) }))
        && threads.iter().all(|tid| {
            [THREAD_SET_CONTEXT, WRITE_DAC, WRITE_OWNER]
                .into_iter()
                .all(|right| close(unsafe { OpenThread(right, 0, *tid) }))
        })
}

/// The access list of the process or thread behind `handle` (open with `READ_CONTROL`, closed
/// here), as SDDL.
fn access_list(handle: windows_sys::Win32::Foundation::HANDLE) -> String {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{
            Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo,
                SDDL_REVISION_1, SE_KERNEL_OBJECT,
            },
            DACL_SECURITY_INFORMATION,
        },
    };
    assert!(!handle.is_null(), "{}", std::io::Error::last_os_error());
    let mut descriptor = std::ptr::null_mut();
    let mut text = std::ptr::null_mut();
    let mut len = 0_u32;
    // SAFETY: a live handle, closed once; the out-pointers are valid. On success `descriptor` and
    // `text` are allocations the caller frees with `LocalFree`, and `text` holds `len` units.
    unsafe {
        let error = GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut descriptor,
        );
        CloseHandle(handle);
        assert_eq!(error, 0, "GetSecurityInfo");
        let converted = ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &raw mut text,
            &raw mut len,
        );
        assert_ne!(converted, 0, "{}", std::io::Error::last_os_error());
        let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, len as usize));
        LocalFree(text.cast());
        LocalFree(descriptor);
        sddl.trim_end_matches('\0').to_owned()
    }
}

/// Every worker runs in the one AppContainer. A program that escaped in one session must not open
/// another session's worker: it could take that worker's pipe or write its memory, and call tools
/// with that session's permissions. Nor may it change another worker's access list or owner, which
/// would give it all of that: the workers have one owner, the daemon's user.
#[tokio::test]
async fn a_worker_cannot_open_another_live_worker_or_its_threads() {
    common::labelled_stand_in();
    let Confined {
        process,
        stdin,
        stdout,
        stderr,
        folder: _folder,
    } = spawn(&common::windows_probe_path(), &[arg("--wait")], 64, None)
        .expect("the other worker launches");
    for pipe in [&stdin, &stdout, &stderr] {
        pipe.connect().await.unwrap();
    }
    let mut lines = BufReader::new(stdout).lines();
    let mut ids: HashMap<String, u32> = HashMap::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            let (name, value) = line.split_once('=').expect("a report line");
            if name == "ready" {
                return;
            }
            ids.insert(name.to_owned(), value.trim().parse().unwrap());
        }
        panic!("the other worker ended before it was ready: {ids:?}");
    })
    .await
    .expect("the other worker gets ready");
    assert_eq!(ids["pid"], process.id());
    let threads = [ids["first_thread"], ids["later_thread"]];

    let probed = probe(vec![
        arg("--open-process"),
        arg(ids["pid"].to_string()),
        arg("--open-thread"),
        arg(threads[0].to_string()),
        arg("--open-thread"),
        arg(threads[1].to_string()),
    ])
    .await;

    // The ids name a live process and live threads, so a refusal is about access.
    assert!(the_daemon_can_open(ids["pid"], &threads), "{ids:?}");
    let seen = &probed.seen;
    for name in [
        "open_process_dup_handle",
        "open_process_vm_write",
        "open_process_vm_read",
        "open_process_vm_operation",
        "open_process_create_thread",
        "open_process_write_dac",
        "open_process_write_owner",
        "open_thread_0_set_context",
        "open_thread_0_write_dac",
        "open_thread_0_write_owner",
        "open_thread_1_set_context",
        "open_thread_1_write_dac",
        "open_thread_1_write_owner",
    ] {
        assert!(
            seen[name].starts_with("denied") && seen[name].contains("os error 5)"),
            "{name}: {seen:?}"
        );
    }

    // Windows refuses the container an owner's rights by itself; the lists do not rely on it. Each
    // limits the owner to reading the list, the later thread's (from the token's default) included.
    {
        use windows_sys::Win32::{
            Storage::FileSystem::READ_CONTROL,
            System::Threading::{OpenProcess, OpenThread},
        };
        // SAFETY: plain values; `access_list` closes what each call returns.
        let mut lists = vec![access_list(unsafe {
            OpenProcess(READ_CONTROL, 0, ids["pid"])
        })];
        lists.extend(
            threads
                .iter()
                // SAFETY: as above.
                .map(|tid| access_list(unsafe { OpenThread(READ_CONTROL, 0, *tid) })),
        );
        for list in lists {
            assert!(list.contains("(A;;RC;;;OW)"), "{list}");
        }
    }

    // It was still waiting: only now, with its input closed, does it end.
    drop(stdin);
    let code = tokio::time::timeout(Duration::from_secs(60), process.wait())
        .await
        .expect("the other worker ends");
    assert_eq!(code, Some(0));
}

#[tokio::test]
async fn labels_are_set_once_and_cover_files_created_and_renamed_later() {
    let root = tempfile::tempdir().unwrap();
    open_to_container(root.path());
    let folders: Vec<PathBuf> = ["data", "config", "sessions", "scratch"]
        .iter()
        .map(|name| root.path().join(name))
        .collect();
    std::fs::create_dir(&folders[0]).unwrap();
    std::fs::write(folders[0].join("before.txt"), "secret").unwrap();

    let first = labels::apply(&folders).unwrap();
    assert!(
        first.iter().all(|(_, done)| *done == Labelled::Set),
        "{first:?}"
    );
    assert!(labels::carries(
        &labels::label_of(&folders[0].join("before.txt")).unwrap(),
        false
    ));
    // A second start reads the labels and writes nothing.
    let second = labels::apply(&folders).unwrap();
    assert!(
        second.iter().all(|(_, done)| *done == Labelled::Already),
        "{second:?}"
    );
    assert!(labels::status().is_ok());

    let mut reads: Vec<PathBuf> = Vec::new();
    for folder in &folders {
        let file = folder.join("later.txt");
        std::fs::write(&file, "secret").unwrap();
        reads.push(file);
    }
    // The atomic-write pattern: written beside, then renamed over.
    let staged = folders[0].join("history.json.tmp");
    std::fs::write(&staged, "secret").unwrap();
    std::fs::rename(&staged, folders[0].join("history.json")).unwrap();
    reads.push(folders[0].join("history.json"));
    // Files moved in from unlabelled folders: one the container could read where it was, one only
    // the user could.
    let open = tempfile::tempdir().unwrap();
    open_to_container(open.path());
    std::fs::write(open.path().join("moved.txt"), "secret").unwrap();
    std::fs::rename(open.path().join("moved.txt"), folders[0].join("moved.txt")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("private.txt"), "secret").unwrap();
    std::fs::rename(
        outside.path().join("private.txt"),
        folders[0].join("private.txt"),
    )
    .unwrap();
    let control = open.path().join("control.txt");
    std::fs::write(&control, "readable").unwrap();

    let moved_in = folders[0].join("moved.txt");
    let moved_private = folders[0].join("private.txt");
    let mut args = Vec::new();
    for path in reads.iter().chain([&moved_in, &moved_private, &control]) {
        args.push(arg("--read"));
        args.push(path.clone().into());
    }
    let probed = probe(args).await;
    let seen = &probed.seen;
    for (index, path) in reads.iter().enumerate() {
        assert!(
            seen[&format!("read_{index}")].starts_with("denied"),
            "{} was readable at Low: {seen:?}",
            path.display()
        );
    }
    let moved = reads.len();
    assert_eq!(seen[&format!("read_{}", moved + 2)], "allowed", "{seen:?}");
    // A file moved in keeps the descriptor it had: no label. One whose descriptor
    // never named the container stays closed to it.
    assert!(
        seen[&format!("read_{}", moved + 1)].starts_with("denied"),
        "a user-only file moved in was readable: {seen:?}"
    );
    // Recorded: one that was open to the container where it was stays open (the residual).
    eprintln!(
        "MOVED_IN open_to_container_read={} label={:?}",
        seen[&format!("read_{moved}")],
        labels::label_of(&moved_in).ok()
    );
}
