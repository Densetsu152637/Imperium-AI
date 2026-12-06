//! The private-network proxy: the one way out of a browser process.
//!
//! Every browser process is started with `--proxy-server` naming this proxy and
//! `--proxy-bypass-list=<-loopback>` (so loopback traffic goes through it too). The proxy
//! resolves each host itself and refuses, at connect time and for every request type (documents,
//! subresources, fetch and XHR, WebSockets and `CONNECT` tunnels), any address that is not a
//! public one: private, loopback, link-local, CGNAT, unspecified, multicast and reserved ranges,
//! and the IPv6 forms that embed an IPv4 address. It then connects to an address it has checked,
//! never to the name again, so a DNS answer that changes between the check and the connect (a
//! rebinding) cannot reach a private host.
//!
//! Rules this module keeps, because the page behind the proxy is hostile:
//!
//! - **The decision is made on addresses, never on text.** A host name or a spelling of an
//!   address (`127.1`, `0x7f.1`, `2130706433`, `[::ffff:7f00:1]`) only chooses what to resolve;
//!   what is allowed is judged on the resolved [`IpAddr`]. The one place the text matters is the
//!   preview exception, which accepts exactly `127.0.0.1` or `localhost` and nothing that merely
//!   normalises to them.
//! - **Fail closed.** A request head that does not parse exactly, a target that is not an
//!   absolute `http` URL or a `host:port`, an `Upgrade`, a name that does not resolve, or an
//!   answer with any non-public address among its addresses, is refused.
//! - **One request per connection.** A plain HTTP request is forwarded with `Connection: close`,
//!   so the connection never carries a second request to a host that was not checked. A browser
//!   tunnels WebSockets through `CONNECT`, so an `Upgrade` on a plain request is refused.
//! - **No credentials of its own.** The proxy adds no authentication header, cookie, client
//!   certificate or proxy credential. It removes the hop-by-hop proxy headers and sets `Host` and
//!   `Connection`, and forwards the rest as the browser sent it.
//!
//! The single exception is the session's own running preview port ([`PreviewPorts`]).

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};

/// The longest request head (request line and headers) read from the browser.
const MAX_HEAD: usize = 32 * 1024;
/// The most addresses of one answer connected to in turn.
const MAX_ADDRESSES: usize = 4;
/// The longest a refusal is given to be written.
const REFUSAL_WRITE: Duration = Duration::from_secs(2);

/// The bounds on the proxy. Only the user raises them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyLimits {
    /// Open upstream connections per browser process. A request over the limit waits up to
    /// `queue_wait`, then fails.
    pub max_upstream: usize,
    pub queue_wait: Duration,
    /// A tunnel (or any connection) with no bytes either way for this long is closed.
    pub idle: Duration,
    /// Resolving a name, and connecting upstream.
    pub connect: Duration,
    /// A client that has not sent a whole request head by then is dropped.
    pub request_head: Duration,
    /// Connections from the browser held at once.
    pub max_clients: usize,
}

impl Default for ProxyLimits {
    fn default() -> Self {
        ProxyLimits {
            max_upstream: 256,
            queue_wait: Duration::from_secs(10),
            idle: Duration::from_secs(120),
            connect: Duration::from_secs(10),
            request_head: Duration::from_secs(10),
            max_clients: 1024,
        }
    }
}

/// How the proxy resolves a name and connects: the seam tests replace.
pub trait Upstream: Send + Sync + std::fmt::Debug {
    /// The addresses `host` names. Called once per request.
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> BoxFuture<'a, io::Result<Vec<IpAddr>>>;
    /// A connection to an address the proxy has checked.
    fn connect<'a>(&'a self, address: SocketAddr) -> BoxFuture<'a, io::Result<TcpStream>>;
}

/// The operating system's resolver and a plain TCP connect.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemUpstream;

impl Upstream for SystemUpstream {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> BoxFuture<'a, io::Result<Vec<IpAddr>>> {
        Box::pin(async move {
            let found = tokio::net::lookup_host((host, port)).await?;
            Ok(found.map(|address| address.ip()).collect())
        })
    }

    fn connect<'a>(&'a self, address: SocketAddr) -> BoxFuture<'a, io::Result<TcpStream>> {
        Box::pin(async move { TcpStream::connect(address).await })
    }
}

/// The loopback ports a session is serving its preview on, which the browser may reach. A
/// grant lasts as long as its [`PortGrant`].
#[derive(Debug, Clone, Default)]
pub struct PreviewPorts {
    ports: Arc<Mutex<HashMap<u16, usize>>>,
}

impl PreviewPorts {
    /// Lets the browser reach `127.0.0.1:port` until the returned grant is dropped.
    pub fn grant(&self, port: u16) -> PortGrant {
        if port != 0 {
            *locked(&self.ports).entry(port).or_insert(0) += 1;
        }
        PortGrant {
            ports: self.clone(),
            port,
        }
    }

    pub(crate) fn contains(&self, port: u16) -> bool {
        locked(&self.ports).contains_key(&port)
    }
}

/// One port the browser may reach; dropping it takes the permission away.
#[derive(Debug)]
pub struct PortGrant {
    ports: PreviewPorts,
    port: u16,
}

impl Drop for PortGrant {
    fn drop(&mut self) {
        if self.port == 0 {
            return;
        }
        let mut ports = locked(&self.ports.ports);
        if let Some(count) = ports.get_mut(&self.port) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                ports.remove(&self.port);
            }
        }
    }
}

static LOOPBACK_FOR_TESTS: AtomicBool = AtomicBool::new(false);

/// Lets every browser service made after this call reach `127.0.0.1` and `localhost` on any
/// port. For tests that serve their pages from loopback; production never calls it.
#[doc(hidden)]
pub fn allow_loopback_for_tests() {
    LOOPBACK_FOR_TESTS.store(true, Ordering::SeqCst);
}

/// What a browser process's proxy is started with.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub limits: ProxyLimits,
    pub preview: PreviewPorts,
    pub upstream: Arc<dyn Upstream>,
    /// Whether loopback is open on every port (see [`allow_loopback_for_tests`]).
    #[doc(hidden)]
    pub loopback_for_tests: bool,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        ProxyConfig {
            limits: ProxyLimits::default(),
            preview: PreviewPorts::default(),
            upstream: Arc::new(SystemUpstream),
            loopback_for_tests: LOOPBACK_FOR_TESTS.load(Ordering::SeqCst),
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A proxy listening on a loopback port chosen at start. Dropping it stops the listener and
/// every connection it holds.
#[derive(Debug)]
pub(crate) struct Proxy {
    address: SocketAddr,
    task: JoinHandle<()>,
}

impl Proxy {
    pub(crate) async fn start(config: &ProxyConfig) -> io::Result<Proxy> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let state = Arc::new(State {
            limits: config.limits,
            permits: Arc::new(Semaphore::new(config.limits.max_upstream)),
            preview: config.preview.clone(),
            upstream: Arc::clone(&config.upstream),
            loopback_for_tests: config.loopback_for_tests,
        });
        let task = tokio::spawn(accept_loop(listener, state));
        Ok(Proxy { address, task })
    }

    pub(crate) fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct State {
    limits: ProxyLimits,
    permits: Arc<Semaphore>,
    preview: PreviewPorts,
    upstream: Arc<dyn Upstream>,
    loopback_for_tests: bool,
}

async fn accept_loop(listener: TcpListener, state: Arc<State>) {
    // The connections' tasks are this task's: aborting it ends them with the listener.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    // The listener is on loopback; anything else is not the browser.
                    if !peer.ip().is_loopback() || connections.len() >= state.limits.max_clients {
                        continue;
                    }
                    connections.spawn(serve(Arc::clone(&state), stream));
                }
                Err(error) => {
                    tracing::debug!(%error, "the browser proxy could not accept a connection");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

/// Why a request is not served: the status line and a short reason, with no page text in it.
#[derive(Debug, Clone, Copy)]
struct Fail(u16, &'static str, &'static str);

const BAD_REQUEST: Fail = Fail(400, "Bad Request", "the request could not be parsed");
const BAD_TARGET: Fail = Fail(
    400,
    "Bad Request",
    "the target is not an absolute http URL or a host and port",
);
const NO_UPGRADE: Fail = Fail(
    501,
    "Not Implemented",
    "an upgrade is only served through a tunnel",
);
const PRIVATE: Fail = Fail(403, "Forbidden", "refused: the address is not a public one");
const UNRESOLVED: Fail = Fail(502, "Bad Gateway", "the name did not resolve");
const UNREACHABLE: Fail = Fail(502, "Bad Gateway", "the host could not be reached");
const BUSY: Fail = Fail(503, "Service Unavailable", "too many open connections");
const SLOW: Fail = Fail(
    408,
    "Request Timeout",
    "no complete request arrived in time",
);
const TOO_LARGE: Fail = Fail(
    431,
    "Request Header Fields Too Large",
    "the request head is too large",
);

async fn refuse(client: &mut TcpStream, fail: Fail) {
    let Fail(status, reason, why) = fail;
    let body = format!("{why}\n");
    let text = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = timeout(REFUSAL_WRITE, async {
        let _ = client.write_all(text.as_bytes()).await;
        let _ = client.shutdown().await;
    })
    .await;
}

enum HeadError {
    Closed,
    TooLarge,
}

/// Reads up to the end of the request head; returns it (blank line included) and the bytes
/// that came after it.
async fn read_head(client: &mut TcpStream) -> Result<(Vec<u8>, Vec<u8>), HeadError> {
    let mut buffer: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 2048];
    loop {
        let from = buffer.len().saturating_sub(3);
        let read = match client.read(&mut chunk).await {
            Ok(0) | Err(_) => return Err(HeadError::Closed),
            Ok(read) => read,
        };
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(at) = buffer[from..]
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        {
            let end = from + at + 4;
            let rest = buffer.split_off(end);
            return Ok((buffer, rest));
        }
        if buffer.len() > MAX_HEAD {
            return Err(HeadError::TooLarge);
        }
    }
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, Vec<u8>)>,
}

fn split_lines(mut rest: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    while let Some(at) = rest.windows(2).position(|window| window == b"\r\n") {
        lines.push(&rest[..at]);
        rest = &rest[at + 2..];
    }
    lines.push(rest);
    lines
}

fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// Parses a request head exactly: anything the grammar does not allow is an error, so a head
/// that two parsers could read differently is refused instead.
fn parse_head(head: &[u8]) -> Result<Request, Fail> {
    let body = head.strip_suffix(b"\r\n\r\n").ok_or(BAD_REQUEST)?;
    let lines = split_lines(body);
    let first = lines.first().ok_or(BAD_REQUEST)?;
    if !first
        .iter()
        .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
    {
        return Err(BAD_REQUEST);
    }
    let first = std::str::from_utf8(first).map_err(|_| BAD_REQUEST)?;
    let mut parts = first.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(BAD_REQUEST);
    };
    if !is_token(method) || !method.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(BAD_REQUEST);
    }
    if target.is_empty() || !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return Err(BAD_REQUEST);
    }
    let mut headers = Vec::new();
    for line in &lines[1..] {
        if line.is_empty()
            || line[0] == b' '
            || line[0] == b'\t'
            || line.iter().any(|byte| matches!(*byte, 0 | b'\r' | b'\n'))
        {
            return Err(BAD_REQUEST);
        }
        let colon = line
            .iter()
            .position(|byte| *byte == b':')
            .ok_or(BAD_REQUEST)?;
        let name = std::str::from_utf8(&line[..colon]).map_err(|_| BAD_REQUEST)?;
        if !is_token(name) {
            return Err(BAD_REQUEST);
        }
        let value = line[colon + 1..].trim_ascii();
        headers.push((name.to_string(), value.to_vec()));
    }
    Ok(Request {
        method: method.to_string(),
        target: target.to_string(),
        headers,
    })
}

fn has_token(value: &[u8], wanted: &str) -> bool {
    String::from_utf8_lossy(value)
        .split(',')
        .any(|token| token.trim().eq_ignore_ascii_case(wanted))
}

/// A host and port as the browser named them.
#[derive(Debug, PartialEq, Eq)]
struct Authority {
    /// Without the brackets of an IPv6 literal.
    host: String,
    port: u16,
}

/// `host`, `host:port` or `[v6]:port`, strictly: no userinfo, path, escapes or non-ASCII.
fn parse_authority(text: &str, default_port: Option<u16>) -> Option<Authority> {
    if text.is_empty() || text.len() > 300 {
        return None;
    }
    let (host, port_text) = if let Some(inner) = text.strip_prefix('[') {
        let close = inner.find(']')?;
        let host = &inner[..close];
        let after = &inner[close + 1..];
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':')?)
        };
        host.parse::<Ipv6Addr>().ok()?;
        (host, port)
    } else {
        let (host, port) = match text.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        };
        if !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
        {
            return None;
        }
        (host, port)
    };
    if host.is_empty() {
        return None;
    }
    let port = match port_text {
        Some(digits) => {
            if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            digits.parse::<u16>().ok()?
        }
        None => default_port?,
    };
    Some(Authority {
        host: host.to_string(),
        port,
    })
}

enum Kind {
    /// `CONNECT`: bytes are copied both ways after a `200`.
    Tunnel,
    /// A plain request, rewritten and sent with its path.
    Plain { authority: String, path: String },
}

struct Plan {
    target: Authority,
    kind: Kind,
}

fn plan(request: &Request) -> Result<Plan, Fail> {
    if request.method == "CONNECT" {
        let target = parse_authority(&request.target, None).ok_or(BAD_TARGET)?;
        return Ok(Plan {
            target,
            kind: Kind::Tunnel,
        });
    }
    let upgrades = request.headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("upgrade")
            || (name.eq_ignore_ascii_case("connection") && has_token(value, "upgrade"))
    });
    if upgrades {
        return Err(NO_UPGRADE);
    }
    let rest = request
        .target
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("http://"))
        .map(|_| &request.target[7..])
        .ok_or(BAD_TARGET)?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if tail.contains('#') {
        return Err(BAD_TARGET);
    }
    let path = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };
    let target = parse_authority(authority, Some(80)).ok_or(BAD_TARGET)?;
    Ok(Plan {
        target,
        kind: Kind::Plain {
            authority: authority.to_string(),
            path,
        },
    })
}

/// Headers the proxy replaces or removes: its own hop, never the browser's end-to-end ones.
const REPLACED: [&str; 6] = [
    "host",
    "connection",
    "proxy-connection",
    "proxy-authorization",
    "proxy-authenticate",
    "keep-alive",
];

/// The request as the upstream gets it: origin-form, one `Host`, `Connection: close`, and the
/// browser's other headers untouched. Nothing is added that identifies or authenticates.
fn forward_head(request: &Request, authority: &str, path: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(request.method.as_bytes());
    out.push(b' ');
    out.extend_from_slice(path.as_bytes());
    out.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    out.extend_from_slice(authority.as_bytes());
    out.extend_from_slice(b"\r\n");
    for (name, value) in &request.headers {
        if REPLACED
            .iter()
            .any(|replaced| name.eq_ignore_ascii_case(replaced))
        {
            continue;
        }
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out
}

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

fn public_v4(address: Ipv4Addr) -> bool {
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

fn public_v6(address: Ipv6Addr) -> bool {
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
/// addresses; the preview exception accepts exactly the texts `127.0.0.1` and `localhost`.
async fn route(state: &State, target: &Authority) -> Result<Vec<SocketAddr>, Fail> {
    let (host, port) = (target.host.as_str(), target.port);
    if port == 0 {
        return Err(BAD_TARGET);
    }
    if (host == "127.0.0.1" || host == "localhost")
        && (state.loopback_for_tests || state.preview.contains(port))
    {
        return Ok(vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)]);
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

async fn connect_any(state: &State, addresses: &[SocketAddr]) -> Option<TcpStream> {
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

async fn serve(state: Arc<State>, mut client: TcpStream) {
    let _ = client.set_nodelay(true);
    let head = timeout(state.limits.request_head, read_head(&mut client)).await;
    let (head, early) = match head {
        Ok(Ok(parts)) => parts,
        Ok(Err(HeadError::Closed)) => return,
        Ok(Err(HeadError::TooLarge)) => return refuse(&mut client, TOO_LARGE).await,
        Err(_) => return refuse(&mut client, SLOW).await,
    };
    let request = match parse_head(&head) {
        Ok(request) => request,
        Err(fail) => return refuse(&mut client, fail).await,
    };
    let plan = match plan(&request) {
        Ok(plan) => plan,
        Err(fail) => return refuse(&mut client, fail).await,
    };
    let addresses = match route(&state, &plan.target).await {
        Ok(addresses) => addresses,
        Err(fail) => {
            tracing::debug!(
                port = plan.target.port,
                status = fail.0,
                "the browser proxy refused a request"
            );
            return refuse(&mut client, fail).await;
        }
    };
    let permit = timeout(
        state.limits.queue_wait,
        Arc::clone(&state.permits).acquire_owned(),
    )
    .await;
    let Ok(Ok(_permit)) = permit else {
        return refuse(&mut client, BUSY).await;
    };
    let Some(mut upstream) = connect_any(&state, &addresses).await else {
        return refuse(&mut client, UNREACHABLE).await;
    };
    let _ = upstream.set_nodelay(true);
    let plain = match &plan.kind {
        Kind::Tunnel => {
            if client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .is_err()
            {
                return;
            }
            if !early.is_empty() && upstream.write_all(&early).await.is_err() {
                return;
            }
            false
        }
        Kind::Plain { authority, path } => {
            let mut out = forward_head(&request, authority, path);
            out.extend_from_slice(&early);
            if upstream.write_all(&out).await.is_err() {
                return;
            }
            true
        }
    };
    let (client_read, client_write) = client.into_split();
    let (upstream_read, upstream_write) = upstream.into_split();
    tunnel(
        (client_read, client_write),
        (upstream_read, upstream_write),
        state.limits.idle,
        plain,
    )
    .await;
}

/// When bytes last moved, for the idle limit.
struct Activity {
    base: Instant,
    last: AtomicU64,
}

impl Activity {
    fn new() -> Self {
        Activity {
            base: Instant::now(),
            last: AtomicU64::new(0),
        }
    }

    fn touch(&self) {
        let elapsed = self.base.elapsed().as_millis();
        self.last.store(
            u64::try_from(elapsed).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    /// Returns once nothing has moved for `limit`.
    async fn idle_for(&self, limit: Duration) {
        loop {
            let last = Duration::from_millis(self.last.load(Ordering::Relaxed));
            let due = self.base + last + limit;
            if Instant::now() >= due {
                return;
            }
            sleep_until(due).await;
        }
    }
}

async fn pump<R, W>(mut from: R, mut to: W, activity: &Activity)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0_u8; 16 * 1024];
    loop {
        let read = match from.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        activity.touch();
        if to.write_all(&buffer[..read]).await.is_err() {
            return;
        }
        activity.touch();
    }
    let _ = to.shutdown().await;
}

/// Copies both ways until both ends are done, or (for a plain request, whose answer ends the
/// exchange) until the upstream is done, or until nothing has moved for `idle`.
async fn tunnel<CR, CW, UR, UW>(
    (client_read, client_write): (CR, CW),
    (upstream_read, upstream_write): (UR, UW),
    idle: Duration,
    end_with_answer: bool,
) where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
    UR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    let activity = Activity::new();
    let up = pump(client_read, upstream_write, &activity);
    let down = pump(upstream_read, client_write, &activity);
    if end_with_answer {
        // The answer ends the exchange. The browser finishing its side first (a half-close)
        // does not: the answer may still be on its way.
        tokio::select! {
            () = down => {}
            () = async {
                up.await;
                std::future::pending::<()>().await;
            } => {}
            () = activity.idle_for(idle) => {}
        }
        return;
    }
    tokio::select! {
        _ = async { tokio::join!(up, down) } => {}
        () = activity.idle_for(idle) => {}
    }
}

#[cfg(test)]
mod tests;
