//! The system's own table of TCP sockets and the processes that hold them
//! (`GetExtendedTcpTable`, what `netstat -ano` prints). Every process may read it and none can
//! write what it says about another's sockets. Win32 calls through `windows-sys`; each `unsafe`
//! block says why it is sound (the parent module allows `unsafe`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP_STATE_LISTEN, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
    TCP_TABLE_OWNER_PID_ALL,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

/// Reads of a table that keeps growing before giving up.
const MAX_TRIES: usize = 8;

/// One TCP socket of the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpSocket {
    /// The process that opened it. A connection belongs to the process that accepted it, also
    /// after another process inherited it; 0 once nobody holds it (`TIME_WAIT`).
    pub pid: u32,
    pub local_port: u16,
    /// The address at the other end (unspecified for a listening socket).
    pub remote: IpAddr,
    pub listening: bool,
}

/// Every TCP socket of the machine, IPv4 and IPv6. `None` when either table cannot be read.
pub fn tcp_sockets() -> Option<Vec<TcpSocket>> {
    let mut sockets: Vec<TcpSocket> = rows::<MIB_TCPROW_OWNER_PID>(AF_INET)?
        .into_iter()
        .map(|row| TcpSocket {
            pid: row.dwOwningPid,
            local_port: port(row.dwLocalPort),
            remote: Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes()).into(),
            listening: is_listening(row.dwState),
        })
        .collect();
    sockets.extend(
        rows::<MIB_TCP6ROW_OWNER_PID>(AF_INET6)?
            .into_iter()
            .map(|row| TcpSocket {
                pid: row.dwOwningPid,
                local_port: port(row.dwLocalPort),
                remote: Ipv6Addr::from(row.ucRemoteAddr).into(),
                listening: is_listening(row.dwState),
            }),
    );
    Some(sockets)
}

fn is_listening(state: u32) -> bool {
    i32::try_from(state) == Ok(MIB_TCP_STATE_LISTEN)
}

/// A port as the tables hold it: its first two bytes, in network order.
fn port(raw: u32) -> u16 {
    let bytes = raw.to_ne_bytes();
    u16::from_be_bytes([bytes[0], bytes[1]])
}

/// A row type of the owner-PID tables.
///
/// # Safety
///
/// Only for plain data that is valid for every bit pattern, aligned to at most 4 bytes, and the
/// row that `GetExtendedTcpTable` writes for the family it is asked with.
unsafe trait Row: Copy {}
// SAFETY: a `repr(C)` struct of six `u32`, the row of the `AF_INET` table.
unsafe impl Row for MIB_TCPROW_OWNER_PID {}
// SAFETY: a `repr(C)` struct of `u32` and byte arrays, the row of the `AF_INET6` table.
unsafe impl Row for MIB_TCP6ROW_OWNER_PID {}

/// The rows of the `TCP_TABLE_OWNER_PID_ALL` table of `family`: a `u32` count, then the rows.
fn rows<R: Row>(family: u16) -> Option<Vec<R>> {
    const COUNT: usize = size_of::<u32>();
    let mut size = 0u32;
    // In `u32` units, so that it is aligned for the table.
    let mut buffer: Vec<u32> = Vec::new();
    for _ in 0..MAX_TRIES {
        let table = if buffer.is_empty() {
            ptr::null_mut()
        } else {
            buffer.as_mut_ptr().cast()
        };
        // SAFETY: `table` is null with `size` 0, or points to `size` writable bytes; `size` is a
        // valid in/out pointer. The call writes no more than `size` bytes.
        let status = unsafe {
            GetExtendedTcpTable(
                table,
                &mut size,
                0,
                u32::from(family),
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        match status {
            ERROR_INSUFFICIENT_BUFFER => {
                buffer = vec![0; usize::try_from(size).ok()?.div_ceil(COUNT) + 1];
                size = u32::try_from(buffer.len() * COUNT).ok()?;
            }
            NO_ERROR => {
                let count = usize::try_from(*buffer.first()?).ok()?;
                let held = (buffer.len() * COUNT - COUNT) / size_of::<R>();
                if count > held {
                    return None;
                }
                // SAFETY: the rows start after the count, inside `buffer`, which holds at least
                // `count` of them; `R` is plain data for which `u32` alignment is enough.
                let rows = unsafe {
                    std::slice::from_raw_parts(buffer.as_ptr().add(1).cast::<R>(), count)
                };
                return Some(rows.to_vec());
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    use super::*;

    #[test]
    fn the_table_shows_a_listener_and_the_connection_it_accepted() {
        for address in ["127.0.0.1", "::1"] {
            let Ok(listener) = TcpListener::bind((address, 0)) else {
                // A machine without IPv6.
                assert_eq!(address, "::1");
                continue;
            };
            let port = listener.local_addr().unwrap().port();
            let _client = TcpStream::connect((address, port)).unwrap();
            let _accepted = listener.accept().unwrap();
            let ours: Vec<TcpSocket> = tcp_sockets()
                .unwrap()
                .into_iter()
                .filter(|socket| socket.local_port == port && socket.pid == std::process::id())
                .collect();
            assert!(ours.iter().any(|socket| socket.listening), "{ours:?}");
            assert!(
                ours.iter().any(|socket| !socket.listening
                    && socket.remote == address.parse::<IpAddr>().unwrap()),
                "{ours:?}"
            );
        }
    }
}
