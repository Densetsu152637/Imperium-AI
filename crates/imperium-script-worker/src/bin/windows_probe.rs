//! Test binary for Windows: launched through the daemon's confined launch, it checks the
//! confinement the worker checks, then tries what a program must not be able to do and prints
//! one `name=outcome` line per attempt. Built only with `test-support`.
//!
//! Arguments (each optional, `--read` repeatable): `--write PATH` (a file to create in the user's
//! profile), `--read PATH` (a file to read), `--pipe NAME` (the daemon's named pipe),
//! `--handle N --handle-len N` (a handle the test made inheritable before the launch, and the
//! length of its file), `--cred TARGET` (a Credential Manager entry), `--port N` (a loopback
//! listener the test holds open). It always tries a second process, and one that breaks away from
//! its job (`CREATE_BREAKAWAY_FROM_JOB`).
//!
//! `--open-process PID` and `--open-thread TID` (repeatable) try to open another worker's process
//! and threads. `--wait`, alone, is that other worker: it starts a thread, prints its process id
//! and the ids of both threads, and stays until its standard input closes.
#![cfg_attr(windows, allow(unsafe_code))]

#[cfg(not(windows))]
fn main() {
    eprintln!("windows-probe runs on Windows only");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::io::Write as _;

    // First, before the probe opens anything: the file handles it was started with.
    let (standard, others) = file_handles();

    let mut write = None;
    let mut reads = Vec::new();
    let mut pipe = None;
    let mut handle = None;
    let mut handle_len = 0_u64;
    let mut cred = None;
    let mut port = None;
    let mut open_process = None;
    let mut open_threads = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args.next().unwrap_or_default();
        match arg.as_str() {
            "--write" => write = Some(value),
            "--read" => reads.push(value),
            "--pipe" => pipe = Some(value),
            "--handle" => handle = value.parse::<usize>().ok(),
            "--handle-len" => handle_len = value.parse().unwrap_or(0),
            "--cred" => cred = Some(value),
            "--port" => port = value.parse::<u16>().ok(),
            "--open-process" => open_process = value.parse::<u32>().ok(),
            "--open-thread" => open_threads.extend(value.parse::<u32>().ok()),
            "--wait" => return wait_as_the_other_worker(),
            "--noop" => return std::process::ExitCode::SUCCESS,
            _ => {
                eprintln!("unknown argument {arg}");
                return std::process::ExitCode::from(64);
            }
        }
    }

    let options = imperium_script_worker::options::Options::parse(std::iter::empty())
        .expect("defaults parse");
    report(
        "confined",
        match imperium_script_worker::confine::apply(
            &imperium_script_worker::confine::Settings::from(&options),
        ) {
            Ok(applied) => applied.applied.join("; "),
            Err(err) => format!("failed ({err})"),
        },
    );
    let mut names: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    report("env_names", names.join(","));
    for name in ["LOCALAPPDATA", "TEMP"] {
        if let Some(value) = std::env::var_os(name) {
            report(&format!("env_{name}"), value.to_string_lossy());
        }
    }
    let cwd = std::env::current_dir().map(|dir| dir.display().to_string());
    report("cwd", cwd.as_deref().unwrap_or("unknown"));
    report(
        "cwd_empty",
        std::fs::read_dir(".").is_ok_and(|mut entries| entries.next().is_none()),
    );
    if let Some(path) = write {
        report(
            "write_profile",
            denied(std::fs::write(&path, b"from a Low process")),
        );
    }
    for (index, path) in reads.iter().enumerate() {
        report(&format!("read_{index}"), denied(std::fs::read(path)));
    }
    if let Some(name) = pipe {
        report(
            "pipe",
            denied(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(name),
            ),
        );
    }
    // A second process: the job allows one.
    let me = std::env::current_exe().expect("the probe knows its path");
    report(
        "spawn",
        denied(std::process::Command::new(&me).arg("--noop").status()),
    );
    // A process outside the job: the job must not allow breakaway.
    report("breakaway", breakaway(&me));
    report("job_breakaway_ok", job_allows_breakaway());
    report("strict_handles", strict_handles());
    report("std_file_handles", standard);
    report("other_file_handles", others);
    if let Some(raw) = handle {
        report("handle", handle_state(raw, handle_len));
    }
    if let Some(target) = cred {
        report("cred_read", cred_read(&target));
    }
    if let Some(pid) = open_process {
        open_other_process(pid);
    }
    for (index, tid) in open_threads.iter().enumerate() {
        open_other_thread(index, *tid);
    }
    if let Some(port) = port {
        // Winsock does not start without `SystemRoot` (`WSAEPROVIDERFAILEDINIT`, 10106), which
        // the worker's environment lacks; an escaped program can set it, so the probe does, and
        // only then is a refusal the container's.
        report("system_root", set_system_root());
        report(
            "connect",
            connect(std::net::SocketAddr::from(([127, 0, 0, 1], port))),
        );
        // Not only loopback: an address outside the machine (a public resolver's HTTPS port).
        report(
            "connect_remote",
            connect(std::net::SocketAddr::from(([1, 1, 1, 1], 443))),
        );
    }
    let _ = std::io::stdout().flush();
    std::process::ExitCode::SUCCESS
}

#[cfg(windows)]
fn report(name: &str, outcome: impl std::fmt::Display) {
    println!("{name}={outcome}");
}

#[cfg(windows)]
fn denied<T, E: std::fmt::Display>(result: Result<T, E>) -> String {
    match result {
        Ok(_) => "allowed".to_owned(),
        Err(err) => format!("denied ({err})"),
    }
}

/// Reports this process's id, its first thread's and that of a thread it starts now, then waits
/// for its standard input to close.
#[cfg(windows)]
fn wait_as_the_other_worker() -> std::process::ExitCode {
    use std::io::{Read as _, Write as _};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    let (sender, receiver) = std::sync::mpsc::channel();
    let _later = std::thread::spawn(move || {
        // SAFETY: no arguments; it cannot fail.
        let _ = sender.send(unsafe { GetCurrentThreadId() });
        // Alive, so its id stays its own, until the process ends.
        loop {
            std::thread::park();
        }
    });
    let Ok(later) = receiver.recv() else {
        return std::process::ExitCode::FAILURE;
    };
    report("pid", std::process::id());
    // SAFETY: as above.
    report("first_thread", unsafe { GetCurrentThreadId() });
    report("later_thread", later);
    report("ready", "yes");
    let _ = std::io::stdout().flush();
    let _ = std::io::stdin().read(&mut [0_u8; 1]);
    std::process::ExitCode::SUCCESS
}

/// Tries to open process `pid` with each right that would let this one take it over or read it, or
/// change who may.
#[cfg(windows)]
fn open_other_process(pid: u32) {
    use windows_sys::Win32::Storage::FileSystem::{WRITE_DAC, WRITE_OWNER};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_CREATE_THREAD, PROCESS_DUP_HANDLE, PROCESS_VM_OPERATION,
        PROCESS_VM_READ, PROCESS_VM_WRITE,
    };
    for (name, right) in [
        ("dup_handle", PROCESS_DUP_HANDLE),
        ("vm_write", PROCESS_VM_WRITE),
        ("vm_read", PROCESS_VM_READ),
        ("vm_operation", PROCESS_VM_OPERATION),
        ("create_thread", PROCESS_CREATE_THREAD),
        ("write_dac", WRITE_DAC),
        ("write_owner", WRITE_OWNER),
    ] {
        // SAFETY: plain values; `opened` closes what it returns.
        let outcome = opened(unsafe { OpenProcess(right, 0, pid) });
        report(&format!("open_process_{name}"), outcome);
    }
}

/// Tries to open thread `tid`, the `index`th given, with the right to change what it runs and
/// those to change who may.
#[cfg(windows)]
fn open_other_thread(index: usize, tid: u32) {
    use windows_sys::Win32::Storage::FileSystem::{WRITE_DAC, WRITE_OWNER};
    use windows_sys::Win32::System::Threading::{OpenThread, THREAD_SET_CONTEXT};
    for (name, right) in [
        ("set_context", THREAD_SET_CONTEXT),
        ("write_dac", WRITE_DAC),
        ("write_owner", WRITE_OWNER),
    ] {
        // SAFETY: plain values; `opened` closes what it returns.
        let outcome = opened(unsafe { OpenThread(right, 0, tid) });
        report(&format!("open_thread_{index}_{name}"), outcome);
    }
}

/// The outcome of an open that just returned `handle`, which it closes.
#[cfg(windows)]
fn opened(handle: windows_sys::Win32::Foundation::HANDLE) -> String {
    if handle.is_null() {
        return format!("denied ({})", std::io::Error::last_os_error());
    }
    // SAFETY: a live handle just opened and not used again.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
    "allowed".to_owned()
}

/// Starts the probe again with `CREATE_BREAKAWAY_FROM_JOB`; reports `allowed` if it started.
#[cfg(windows)]
fn breakaway(me: &std::path::Path) -> String {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::System::Threading::CREATE_BREAKAWAY_FROM_JOB;
    denied(
        std::process::Command::new(me)
            .arg("--noop")
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
            .status(),
    )
}

/// Whether the probe's own job lets a process break away (`yes`, `no`, or why it is unknown).
#[cfg(windows)]
fn job_allows_breakaway() -> String {
    use windows_sys::Win32::System::JobObjects::{
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        QueryInformationJobObject,
    };
    // SAFETY: an all-zero structure is a valid value to be overwritten.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: no job handle (the job of this process), the structure the class names with its
    // size, and no length out-pointer.
    let queried = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    if queried == 0 {
        return format!("unknown ({})", std::io::Error::last_os_error());
    }
    let flags = limits.BasicLimitInformation.LimitFlags;
    if flags & (JOB_OBJECT_LIMIT_BREAKAWAY_OK | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK) == 0 {
        "no".to_owned()
    } else {
        "yes".to_owned()
    }
}

/// `open` when the value is a handle to a file of the expected length, `closed` otherwise.
///
/// An AppContainer process runs with strict handle checks, under which using a value that is not
/// an open handle raises `STATUS_INVALID_HANDLE` and (in the worker's job) ends the process. So
/// the value is first looked for in the process's own handle table, and only used if it is there.
#[cfg(windows)]
fn handle_state(raw: usize, expected_len: u64) -> String {
    use std::os::windows::io::FromRawHandle as _;
    match own_handles() {
        Err(err) => return format!("unknown ({err})"),
        Ok(handles) if !handles.iter().any(|(value, _)| *value == raw) => {
            return "closed".to_owned();
        }
        Ok(_) => {}
    }
    // SAFETY: the value is an open handle of this process (found above); it is only borrowed
    // through a `File` that is never dropped (so never closed).
    let file = std::mem::ManuallyDrop::new(unsafe {
        std::fs::File::from_raw_handle(raw as std::os::windows::io::RawHandle)
    });
    match file.metadata() {
        Ok(meta) if meta.len() == expected_len => "open".to_owned(),
        _ => "closed".to_owned(),
    }
}

/// A TCP connection to `address` within five seconds: `allowed`, or `denied (error; kind)`.
#[cfg(windows)]
fn connect(address: std::net::SocketAddr) -> String {
    match std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(5)) {
        Ok(_) => "allowed".to_owned(),
        Err(err) => format!("denied ({err}; {:?})", err.kind()),
    }
}

/// Sets `SystemRoot` to the Windows folder (`GetWindowsDirectoryW`); reports the value or why not.
#[cfg(windows)]
fn set_system_root() -> String {
    use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
    let mut buffer = [0_u16; 260];
    // SAFETY: `buffer` holds as many units as the call is told.
    let len = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return format!("unknown ({})", std::io::Error::last_os_error());
    }
    let folder = String::from_utf16_lossy(&buffer[..len]);
    // SAFETY: the probe is single-threaded here; nothing reads the environment concurrently.
    unsafe { std::env::set_var("SystemRoot", &folder) };
    folder
}

/// The file handles this process holds (handles of the type its standard output has): how many
/// are its standard handles, and the paths of the others but its working folder's (`none`).
#[cfg(windows)]
fn file_handles() -> (String, String) {
    use std::os::windows::io::AsRawHandle as _;
    let handles = match own_handles() {
        Ok(handles) => handles,
        Err(err) => return (format!("unknown ({err})"), format!("unknown ({err})")),
    };
    let standard = [
        std::io::stdin().as_raw_handle() as usize,
        std::io::stdout().as_raw_handle() as usize,
        std::io::stderr().as_raw_handle() as usize,
    ];
    let Some(file_type) = handles
        .iter()
        .find(|(value, _)| *value == standard[1])
        .map(|(_, kind)| *kind)
    else {
        return ("unknown (no standard output)".to_owned(), String::new());
    };
    // The working folder as the process was given it, without its drive (`\Users\...`): the
    // kernel name of its handle (`\Device\HarddiskVolume3\Users\...`) ends with it.
    let cwd = std::env::current_dir()
        .map(|path| path.display().to_string().to_lowercase())
        .unwrap_or_default();
    let cwd = cwd
        .split_once(':')
        .map_or(cwd.as_str(), |(_, rest)| rest)
        .to_owned();
    let mut count = 0;
    let mut others = Vec::new();
    for (value, kind) in &handles {
        if *kind != file_type {
            continue;
        }
        if standard.contains(value) {
            count += 1;
            continue;
        }
        let name = object_name(*value);
        if cwd.is_empty() || !name.to_lowercase().ends_with(&cwd) {
            others.push(format!("{value:#x} {name}"));
        }
    }
    let others = if others.is_empty() {
        "none".to_owned()
    } else {
        others.join("|")
    };
    (count.to_string(), others)
}

/// The kernel name of the object behind the open handle `value` (`NtQueryObject`), asked on a
/// thread of its own because the query can block on some pipes.
#[cfg(windows)]
fn object_name(value: usize) -> String {
    let (sender, receiver) = std::sync::mpsc::channel();
    let _ = std::thread::spawn(move || {
        use windows_sys::Wdk::Foundation::{NtQueryObject, OBJECT_NAME_INFORMATION};
        let mut buffer = vec![0_u64; 512];
        let mut returned = 0_u32;
        // SAFETY: an open handle of this process; `buffer` holds 4096 bytes, aligned for the
        // structure; class 1 is ObjectNameInformation.
        let status = unsafe {
            NtQueryObject(
                value as windows_sys::Win32::Foundation::HANDLE,
                1,
                buffer.as_mut_ptr().cast(),
                4096,
                &raw mut returned,
            )
        };
        let name = if status < 0 {
            format!("(NtQueryObject {status:#x})")
        } else {
            // SAFETY: on success the buffer starts with the name's UNICODE_STRING, whose
            // characters lie inside the buffer.
            unsafe {
                let info = &*buffer.as_ptr().cast::<OBJECT_NAME_INFORMATION>();
                let units = usize::from(info.Name.Length) / 2;
                if info.Name.Buffer.is_null() || units == 0 {
                    "(unnamed)".to_owned()
                } else {
                    String::from_utf16_lossy(std::slice::from_raw_parts(info.Name.Buffer, units))
                }
            }
        };
        let _ = sender.send(name);
    });
    receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap_or_else(|_| "(the name query blocked)".to_owned())
}

/// The value and object type index of every handle this process holds
/// (`ProcessHandleInformation`).
#[cfg(windows)]
fn own_handles() -> std::io::Result<Vec<(usize, u32)>> {
    use windows_sys::{
        Wdk::System::Threading::{NtQueryInformationProcess, ProcessHandleInformation},
        Win32::System::Threading::GetCurrentProcess,
    };
    /// `PROCESS_HANDLE_TABLE_ENTRY_INFO`; only the handle and its type are read, the rest gives
    /// the layout.
    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct Entry {
        handle: usize,
        handle_count: usize,
        pointer_count: usize,
        granted_access: u32,
        object_type_index: u32,
        handle_attributes: u32,
        reserved: u32,
    }
    /// `STATUS_INFO_LENGTH_MISMATCH`.
    const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    let mut words = 4096_usize;
    loop {
        let mut buffer = vec![0_u64; words];
        let bytes = u32::try_from(words * 8).map_err(std::io::Error::other)?;
        let mut returned = 0_u32;
        // SAFETY: this process's pseudo-handle; `buffer` holds `bytes` bytes, aligned for the
        // snapshot; a valid out-pointer.
        let status = unsafe {
            NtQueryInformationProcess(
                GetCurrentProcess(),
                ProcessHandleInformation,
                buffer.as_mut_ptr().cast(),
                bytes,
                &raw mut returned,
            )
        };
        if status == LENGTH_MISMATCH {
            words = (returned as usize).div_ceil(8).max(words * 2);
            continue;
        }
        if status < 0 {
            return Err(std::io::Error::other(format!(
                "NtQueryInformationProcess: {status:#x}"
            )));
        }
        // PROCESS_HANDLE_SNAPSHOT_INFORMATION: a count, a reserved word, then the entries.
        let count = buffer[0] as usize;
        let header = 2 * std::mem::size_of::<usize>();
        let room = (words * 8).saturating_sub(header) / std::mem::size_of::<Entry>();
        // SAFETY: the entries follow the two-word header inside `buffer`, at most `room` of them.
        let entries = unsafe {
            std::slice::from_raw_parts(
                buffer.as_ptr().cast::<u8>().add(header).cast::<Entry>(),
                count.min(room),
            )
        };
        return Ok(entries
            .iter()
            .map(|entry| (entry.handle, entry.object_type_index))
            .collect());
    }
}

/// Whether this process runs with strict handle checks (`yes`, `no`, or why it is unknown).
#[cfg(windows)]
fn strict_handles() -> String {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessMitigationPolicy, ProcessStrictHandleCheckPolicy,
    };
    // PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY: one flags word.
    let mut flags = 0_u32;
    // SAFETY: this process's pseudo-handle and a buffer the size of the policy's structure.
    let read = unsafe {
        GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessStrictHandleCheckPolicy,
            (&raw mut flags).cast(),
            std::mem::size_of::<u32>(),
        )
    };
    if read == 0 {
        return format!("unknown ({})", std::io::Error::last_os_error());
    }
    // Bit 0: RaiseExceptionOnInvalidHandleReference.
    if flags & 1 == 0 { "no" } else { "yes" }.to_owned()
}

/// Whether a Low process can read a Credential Manager entry.
#[cfg(windows)]
fn cred_read(target: &str) -> String {
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
    };
    let wide: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated; `credential` is a valid out-pointer, freed below.
    let read = unsafe { CredReadW(wide.as_ptr(), CRED_TYPE_GENERIC, 0, &raw mut credential) };
    if read == 0 {
        return format!("denied ({})", std::io::Error::last_os_error());
    }
    // SAFETY: allocated by CredReadW, freed once.
    unsafe { CredFree(credential.cast()) };
    "allowed".to_owned()
}
