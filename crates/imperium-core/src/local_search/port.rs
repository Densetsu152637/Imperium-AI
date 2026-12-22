//! Who listens on the port of the search server, as the operating system's socket table says.

use std::collections::BTreeSet;

use super::processes::{Member, tree};

/// Who holds a port, seen from the server that should.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PortUse {
    /// The server or its descendants, and nobody else: its tree, the server first.
    Own(Vec<Member>),
    /// Nobody listens, or the server is gone.
    NotHeld,
    /// At least one listener is not the server's, or not on 127.0.0.1 alone.
    Foreign,
    /// The system did not say.
    Unknown,
}

/// Who listens on `port`, for the server `root`. Only [`PortUse::Own`] allows the token out.
pub(super) fn port_use(port: u16, root: &Member) -> PortUse {
    // The sockets before the tree: a process of the server that starts in between is then not
    // taken for another program.
    let Some(listeners) = listeners(port) else {
        return PortUse::Unknown;
    };
    if listeners.is_empty() {
        return PortUse::NotHeld;
    }
    let members = tree(root);
    if members.is_empty() {
        return PortUse::NotHeld;
    }
    let pids = members.iter().map(|member| member.pid).collect();
    if all_held_by(&listeners, &pids) {
        PortUse::Own(members)
    } else {
        PortUse::Foreign
    }
}

/// Whether anybody listens on `port`; `false` also when the system did not say.
pub(super) fn is_listened_on(port: u16) -> bool {
    listeners(port).is_some_and(|listeners| !listeners.is_empty())
}

// ---- Windows ----------------------------------------------------------------------------------

/// The process that listens.
#[cfg(windows)]
type Listener = u32;

/// The listeners on `port`; `None` when the table cannot be read.
#[cfg(windows)]
fn listeners(port: u16) -> Option<Vec<Listener>> {
    let sockets = imperium_ipc::tcp_sockets()?;
    Some(
        sockets
            .iter()
            // The server listens on IPv4 only.
            .filter(|socket| {
                socket.listening && socket.local_port == port && socket.remote.is_ipv4()
            })
            .map(|socket| socket.pid)
            .collect(),
    )
}

/// Whether every one of `listeners` is held by `pids`.
#[cfg(windows)]
fn all_held_by(listeners: &[Listener], pids: &BTreeSet<u32>) -> bool {
    listeners.iter().all(|pid| pids.contains(pid))
}

// ---- Linux ------------------------------------------------------------------------------------

/// The address of a listening socket, and its inode.
#[cfg(target_os = "linux")]
type Listener = (std::net::Ipv4Addr, u64);

/// The listeners on `port`; `None` when the kernel's table cannot be read.
#[cfg(target_os = "linux")]
fn listeners(port: u16) -> Option<Vec<Listener>> {
    tcp_listeners(&std::fs::read_to_string("/proc/net/tcp").ok()?, port)
}

/// Whether every one of `listeners` is on 127.0.0.1 and held by `pids`: its inode is one that a
/// process of `pids` has open.
#[cfg(target_os = "linux")]
fn all_held_by(listeners: &[Listener], pids: &BTreeSet<u32>) -> bool {
    let held: BTreeSet<String> = pids
        .iter()
        .filter_map(|pid| std::fs::read_dir(format!("/proc/{pid}/fd")).ok())
        .flat_map(|open| open.flatten())
        .filter_map(|file| std::fs::read_link(file.path()).ok())
        .map(|target| target.to_string_lossy().into_owned())
        .collect();
    listeners.iter().all(|(address, inode)| {
        *address == std::net::Ipv4Addr::LOCALHOST && held.contains(&format!("socket:[{inode}]"))
    })
}

/// The address and inode of every socket listening on `port` in the text of `/proc/net/tcp`;
/// `None` when a line for the port cannot be read.
#[cfg(any(target_os = "linux", test))]
pub(super) fn tcp_listeners(table: &str, port: u16) -> Option<Vec<(std::net::Ipv4Addr, u64)>> {
    const LISTEN: &str = "0A";
    let mut found = Vec::new();
    for line in table.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (address, local_port) = fields.get(1)?.split_once(':')?;
        if fields.get(3) != Some(&LISTEN) || u16::from_str_radix(local_port, 16).ok()? != port {
            continue;
        }
        // The address is printed as a number in the machine's byte order.
        let address = u32::from_str_radix(address, 16).ok()?.to_ne_bytes();
        found.push((address.into(), fields.get(9)?.parse().ok()?));
    }
    Some(found)
}

// ---- macOS ------------------------------------------------------------------------------------

/// The process that listens and its socket's address.
#[cfg(target_os = "macos")]
type Listener = (Option<u32>, String);

/// The listeners on `port` as the system's `lsof` lists them; `None` when it does not run. It
/// does not list another user's sockets: a port only such a program listens on has none here.
#[cfg(target_os = "macos")]
fn listeners(port: u16) -> Option<Vec<Listener>> {
    let mut lsof = std::process::Command::new("/usr/sbin/lsof");
    lsof.args(["-n", "-P", "-Fpn", "-sTCP:LISTEN"])
        .arg(format!("-i4TCP:{port}"))
        .stdin(std::process::Stdio::null());
    let output =
        imperium_tools::internal::output_blocking(imperium_tools::CapClass::Internal, lsof, "lsof")
            .ok()?;
    Some(lsof_listeners(&String::from_utf8_lossy(&output.stdout)))
}

/// Whether every one of `listeners` is on 127.0.0.1 and held by `pids`.
#[cfg(target_os = "macos")]
fn all_held_by(listeners: &[Listener], pids: &BTreeSet<u32>) -> bool {
    listeners.iter().all(|(pid, name)| {
        name.starts_with("127.0.0.1:") && pid.is_some_and(|pid| pids.contains(&pid))
    })
}

/// The process and address of each socket in the output of `lsof -F pn`: a `p<pid>` line, then
/// an `n<address>` line for each of the process's sockets (and `f` lines, which say nothing here).
#[cfg(any(target_os = "macos", test))]
pub(super) fn lsof_listeners(output: &str) -> Vec<(Option<u32>, String)> {
    let mut pid = None;
    let mut found = Vec::new();
    for line in output.lines() {
        if let Some(id) = line.strip_prefix('p') {
            pid = id.parse().ok();
        } else if let Some(name) = line.strip_prefix('n') {
            found.push((pid, name.to_owned()));
        }
    }
    found
}

// ---- elsewhere --------------------------------------------------------------------------------

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
type Listener = u32;

/// Nothing is known of the listeners here, so the token never goes out.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn listeners(_port: u16) -> Option<Vec<Listener>> {
    None
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn all_held_by(_listeners: &[Listener], _pids: &BTreeSet<u32>) -> bool {
    false
}
