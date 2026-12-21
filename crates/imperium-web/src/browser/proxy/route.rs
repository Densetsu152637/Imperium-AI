//! Which addresses are public, and the connection to an address that was checked.

use super::head::{Authority, BAD_TARGET, Fail, PRIVATE, UNRESOLVED};
use super::{MAX_ADDRESSES, State};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};

/// Whether an address is one a page may be sent to: a global unicast address, outside every
/// private, loopback, link-local, shared, documentation, benchmarking, multicast or reserved
/// range. An IPv4 address inside an IPv6 one is judged as IPv4; the transition forms that embed
/// one (6to4, Teredo, NAT64) are refused whole.
pub(crate) fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => public_v4(v4),
        IpAddr::V6(v6) => public_v6(v6),
    }
}

pub(super) fn public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(a == 0
        || a == 10
        || (a == 100 && (b & 0xc0) == 64)
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (b & 0xf0) == 16)
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b & 0xfe) == 18)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224)
}

pub(super) fn public_v6(address: Ipv6Addr) -> bool {
    if let Some(v4) = address.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let s = address.segments();
    // Only global unicast, 2000::/3.
    if (s[0] & 0xe000) != 0x2000 {
        return false;
    }
    // 2001::/23 (protocol assignments, Teredo), 2001:db8::/32, 6to4 2002::/16, 3fff::/20.
    !((s[0] == 0x2001 && s[1] < 0x0200)
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        || s[0] == 0x2002
        || (s[0] == 0x3fff && (s[1] & 0xf000) == 0))
}

/// The addresses a request may connect to, or why none. The decision is on the resolved
/// addresses; the preview exception accepts exactly the texts `127.0.0.1` and `localhost`. The
/// first connects to the IPv4 loopback address; `localhost` to that, then to the IPv6 one, as a
/// browser would (a dev server may listen on either).
pub(super) async fn route(state: &State, target: &Authority) -> Result<Vec<SocketAddr>, Fail> {
    let (host, port) = (target.host.as_str(), target.port);
    if port == 0 {
        return Err(BAD_TARGET);
    }
    if (host == "127.0.0.1" || host == "localhost")
        && (state.loopback_for_tests || state.preview.contains(port))
    {
        let mut addresses = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)];
        if host == "localhost" {
            addresses.push(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port));
        }
        return Ok(addresses);
    }
    let found = match host.parse::<IpAddr>() {
        Ok(literal) => vec![literal],
        Err(_) => match timeout(state.limits.connect, state.upstream.resolve(host, port)).await {
            Ok(Ok(found)) => found,
            _ => return Err(UNRESOLVED),
        },
    };
    if found.is_empty() {
        return Err(UNRESOLVED);
    }
    // One private address among the answers refuses the lot: which one is used is not for the
    // page to influence.
    if found.iter().any(|address| !is_public(*address)) {
        return Err(PRIVATE);
    }
    let mut unique: Vec<IpAddr> = Vec::new();
    for address in found {
        if !unique.contains(&address) {
            unique.push(address);
        }
    }
    Ok(unique
        .into_iter()
        .take(MAX_ADDRESSES)
        .map(|address| SocketAddr::new(address, port))
        .collect())
}

pub(super) async fn connect_any(state: &State, addresses: &[SocketAddr]) -> Option<TcpStream> {
    let deadline = Instant::now() + state.limits.connect;
    for address in addresses {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        if let Ok(Ok(stream)) = timeout(left, state.upstream.connect(*address)).await {
            return Some(stream);
        }
    }
    None
}
