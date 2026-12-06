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
//!   absolute `http` URL or a `host:port`, an `Upgrade`, a request body whose length is not
//!   stated exactly once (`Content-Length`, or `Transfer-Encoding: chunked` alone), a name that
//!   does not resolve, or an answer with any non-public address among its addresses, is refused.
//! - **One request per connection, both ways.** A plain HTTP request is forwarded with
//!   `Connection: close`; the answer's head is rewritten to say `Connection: close` to the
//!   browser too (its `Connection`, `Keep-Alive` and `Proxy-Connection` are removed), nothing the
//!   browser sends after the request's body is forwarded, and the browser's connection is closed
//!   when the answer ends. So neither side can carry a second request, to a host that was not
//!   checked, over a connection that was checked for the first. A browser tunnels WebSockets
//!   through `CONNECT`, so an `Upgrade` on a plain request is refused.
//! - **No credentials of its own.** The proxy adds no authentication header, cookie, client
//!   certificate or proxy credential. It removes the hop-by-hop proxy headers and sets `Host` and
//!   `Connection`, and forwards the rest as the browser sent it.
//!
//! The single exception is a session's own running preview port ([`PreviewPorts`]): each proxy
//! admits the ports of one set, and a [`SessionPorts`] gives every session a set of its own.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};

/// The longest request head (request line and headers) read from the browser, and the longest
/// trailer section of a chunked body.
const MAX_HEAD: usize = 32 * 1024;
/// The longest answer head (status line and headers) read from an upstream.
const MAX_ANSWER_HEAD: usize = 64 * 1024;
/// The most interim (`1xx`) answers passed on before the final one.
const MAX_INTERIM: usize = 16;
/// The longest chunk extension (after the size, before the line's end).
const MAX_CHUNK_EXTENSION: usize = 1024;
/// The most addresses of one answer connected to in turn.
const MAX_ADDRESSES: usize = 4;
/// The longest a refusal is given to be written.
const REFUSAL_WRITE: Duration = Duration::from_secs(2);

/// The bounds on the proxy: fixed limits. No setting changes them; the daemon always uses
/// [`ProxyLimits::default`].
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

/// Whether what a grant was given for still runs (its dev server's process, say).
type Alive = Arc<dyn Fn() -> bool + Send + Sync>;

/// One grant of a port: its id (for its drop to remove it) and, if it has one, the check that
/// what serves the port still runs.
struct Held {
    id: u64,
    alive: Option<Alive>,
}

/// The ids of grants, unique in the process.
static NEXT_GRANT: AtomicU64 = AtomicU64::new(1);

/// The loopback ports one session is serving its preview on, which that session's browser may
/// reach. A grant lasts as long as its [`PortGrant`], and (for [`PreviewPorts::grant_while`])
/// only while what serves the port still runs.
#[derive(Clone, Default)]
pub struct PreviewPorts {
    ports: Arc<Mutex<HashMap<u16, Vec<Held>>>>,
}

impl std::fmt::Debug for PreviewPorts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ports: Vec<u16> = locked(&self.ports).keys().copied().collect();
        f.debug_struct("PreviewPorts")
            .field("ports", &ports)
            .finish()
    }
}

impl PreviewPorts {
    /// Lets the browser reach loopback `port` until the returned grant is dropped.
    pub fn grant(&self, port: u16) -> PortGrant {
        self.hold(port, None)
    }

    /// Lets the browser reach loopback `port` until the returned grant is dropped, and only
    /// while `alive` says what serves it still runs: a port whose server has exited is closed
    /// at once, before anything else could start listening on it. `alive` is asked at each
    /// request, so it must be quick and must not block.
    pub fn grant_while(
        &self,
        port: u16,
        alive: impl Fn() -> bool + Send + Sync + 'static,
    ) -> PortGrant {
        self.hold(port, Some(Arc::new(alive)))
    }

    fn hold(&self, port: u16, alive: Option<Alive>) -> PortGrant {
        let id = NEXT_GRANT.fetch_add(1, Ordering::Relaxed);
        if port != 0 {
            locked(&self.ports)
                .entry(port)
                .or_default()
                .push(Held { id, alive });
        }
        PortGrant {
            ports: self.clone(),
            port,
            id,
        }
    }

    /// Whether a live grant holds `port`.
    pub(crate) fn contains(&self, port: u16) -> bool {
        // The checks run outside the lock: they may take locks of their own.
        let checks: Vec<Option<Alive>> = match locked(&self.ports).get(&port) {
            Some(held) => held.iter().map(|held| held.alive.clone()).collect(),
            None => return false,
        };
        checks.iter().any(|alive| match alive {
            Some(alive) => alive(),
            None => true,
        })
    }
}

/// One port the browser may reach; dropping it takes the permission away.
pub struct PortGrant {
    ports: PreviewPorts,
    port: u16,
    id: u64,
}

impl std::fmt::Debug for PortGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortGrant")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Drop for PortGrant {
    fn drop(&mut self) {
        if self.port == 0 {
            return;
        }
        let mut ports = locked(&self.ports.ports);
        if let Some(held) = ports.get_mut(&self.port) {
            held.retain(|held| held.id != self.id);
            if held.is_empty() {
                ports.remove(&self.port);
            }
        }
    }
}

/// Every session's own [`PreviewPorts`]: a session's browser reaches only the ports its own
/// previews hold, never another session's. Clones share the table.
#[derive(Debug, Clone, Default)]
pub struct SessionPorts {
    sessions: Arc<Mutex<HashMap<String, PreviewPorts>>>,
}

impl SessionPorts {
    /// The ports of `session_id`, the same set for every call with that id.
    pub fn for_session(&self, session_id: &str) -> PreviewPorts {
        let mut sessions = locked(&self.sessions);
        // A set that only this table still holds (no preview tools, grant or proxy has it) is
        // empty and unused: it is let go of, and made again if the session asks.
        sessions.retain(|id, ports| id == session_id || Arc::strong_count(&ports.ports) > 1);
        sessions.entry(session_id.to_string()).or_default().clone()
    }
}

#[cfg(feature = "test-support")]
static LOOPBACK_FOR_TESTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Lets every browser service made after this call reach `127.0.0.1` and `localhost` on any
/// port. For tests that serve their pages from loopback; it exists only with the
/// `test-support` feature, which no release build enables.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn allow_loopback_for_tests() {
    LOOPBACK_FOR_TESTS.store(true, Ordering::SeqCst);
}

#[cfg(feature = "test-support")]
fn loopback_by_default() -> bool {
    LOOPBACK_FOR_TESTS.load(Ordering::SeqCst)
}

#[cfg(all(test, not(feature = "test-support")))]
fn loopback_by_default() -> bool {
    false
}

/// What a proxy is started with.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub limits: ProxyLimits,
    /// The loopback ports this proxy admits. A [`BrowserService`](super::BrowserService) sets
    /// it for each process and context it starts, from
    /// [`BrowserConfig::preview`](super::BrowserConfig::preview); what is put here is not
    /// used there.
    pub preview: PreviewPorts,
    pub upstream: Arc<dyn Upstream>,
    /// Whether loopback is open on every port. Only in tests, and with the `test-support`
    /// feature (see `allow_loopback_for_tests`); a release build has no such switch.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub loopback_for_tests: bool,
}

impl ProxyConfig {
    #[cfg(any(test, feature = "test-support"))]
    fn loopback_open(&self) -> bool {
        self.loopback_for_tests
    }

    #[cfg(not(any(test, feature = "test-support")))]
    fn loopback_open(&self) -> bool {
        false
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        ProxyConfig {
            limits: ProxyLimits::default(),
            preview: PreviewPorts::default(),
            upstream: Arc::new(SystemUpstream),
            #[cfg(any(test, feature = "test-support"))]
            loopback_for_tests: loopback_by_default(),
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
            loopback_for_tests: config.loopback_open(),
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
const BAD_ANSWER: Fail = Fail(502, "Bad Gateway", "the answer could not be parsed");

async fn refuse<W: AsyncWrite + Unpin>(client: &mut W, fail: Fail) {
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

/// Reads up to the end of a head (after the bytes already in `buffer`); returns it (blank line
/// included) and the bytes that came after it. A head longer than `limit` is an error.
async fn read_head<R: AsyncRead + Unpin>(
    from: &mut R,
    mut buffer: Vec<u8>,
    limit: usize,
    activity: Option<&Activity>,
) -> Result<(Vec<u8>, Vec<u8>), HeadError> {
    let mut chunk = [0_u8; 2048];
    let mut searched = 0;
    loop {
        if let Some(at) = buffer[searched..]
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        {
            let end = searched + at + 4;
            let rest = buffer.split_off(end);
            return Ok((buffer, rest));
        }
        if buffer.len() > limit {
            return Err(HeadError::TooLarge);
        }
        searched = buffer.len().saturating_sub(3);
        let read = match from.read(&mut chunk).await {
            Ok(0) | Err(_) => return Err(HeadError::Closed),
            Ok(read) => read,
        };
        if let Some(activity) = activity {
            activity.touch();
        }
        buffer.extend_from_slice(&chunk[..read]);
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
    /// A plain request, rewritten and sent with its path, then its body (and nothing after).
    Plain {
        authority: String,
        path: String,
        body: Body,
    },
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
    let body = request_body(request)?;
    Ok(Plan {
        target,
        kind: Kind::Plain {
            authority: authority.to_string(),
            path,
            body,
        },
    })
}

/// Where a message body ends, found as its bytes go by, so that nothing past its end is
/// passed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    /// No body, or its end has been reached.
    Done,
    /// This many bytes still belong to it.
    Length(u64),
    /// A chunked body, at this point of the chunk grammar.
    Chunked(Chunk),
    /// Everything up to the end of the connection (an answer's only).
    UntilClose,
}

/// A point in the chunked body grammar (RFC 9112, section 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chunk {
    /// The size's hex digits, `digits` of them read so far.
    Size {
        size: u64,
        digits: u8,
    },
    /// After the size, an extension (or white space) up to the line's end.
    Extension {
        size: u64,
        length: usize,
    },
    /// The line feed that ends the size line.
    SizeLf {
        size: u64,
    },
    /// This many data bytes still to come.
    Data(u64),
    /// The CR LF after a chunk's data.
    DataCr,
    DataLf,
    /// At the start of a trailer line, or of the blank line that ends the body; `length` is
    /// the trailer read so far.
    TrailerStart {
        length: usize,
    },
    TrailerLine {
        length: usize,
    },
    TrailerLf {
        length: usize,
    },
    /// The line feed of the final blank line.
    EndLf,
}

impl Chunk {
    const START: Chunk = Chunk::Size { size: 0, digits: 0 };

    /// The point after `byte`, `None` once the body has ended, or an error for a byte the
    /// grammar does not allow there.
    fn after(self, byte: u8) -> Result<Option<Chunk>, BadBody> {
        let next = match self {
            Chunk::Size { size, digits } => match char::from(byte).to_digit(16) {
                Some(value) if digits < 16 => Chunk::Size {
                    size: (size << 4) | u64::from(value),
                    digits: digits + 1,
                },
                Some(_) => return Err(BadBody),
                None if digits == 0 => return Err(BadBody),
                None if matches!(byte, b';' | b' ' | b'\t') => Chunk::Extension { size, length: 0 },
                None if byte == b'\r' => Chunk::SizeLf { size },
                None => return Err(BadBody),
            },
            Chunk::Extension { size, length } => match byte {
                b'\r' => Chunk::SizeLf { size },
                b'\n' | 0 => return Err(BadBody),
                _ if length >= MAX_CHUNK_EXTENSION => return Err(BadBody),
                _ => Chunk::Extension {
                    size,
                    length: length + 1,
                },
            },
            Chunk::SizeLf { size } => match byte {
                b'\n' if size == 0 => Chunk::TrailerStart { length: 0 },
                b'\n' => Chunk::Data(size),
                _ => return Err(BadBody),
            },
            Chunk::Data(left) if left > 1 => Chunk::Data(left - 1),
            Chunk::Data(_) => Chunk::DataCr,
            Chunk::DataCr if byte == b'\r' => Chunk::DataLf,
            Chunk::DataLf if byte == b'\n' => Chunk::START,
            Chunk::DataCr | Chunk::DataLf => return Err(BadBody),
            Chunk::TrailerStart { length } => match byte {
                b'\r' => Chunk::EndLf,
                b'\n' | 0 => return Err(BadBody),
                _ => Chunk::TrailerLine { length: length + 1 },
            },
            Chunk::TrailerLine { length } => match byte {
                b'\r' => Chunk::TrailerLf { length: length + 1 },
                b'\n' | 0 => return Err(BadBody),
                _ if length >= MAX_HEAD => return Err(BadBody),
                _ => Chunk::TrailerLine { length: length + 1 },
            },
            Chunk::TrailerLf { length } if byte == b'\n' => {
                Chunk::TrailerStart { length: length + 1 }
            }
            Chunk::TrailerLf { .. } => return Err(BadBody),
            Chunk::EndLf if byte == b'\n' => return Ok(None),
            Chunk::EndLf => return Err(BadBody),
        };
        Ok(Some(next))
    }
}

/// A body whose bytes break its framing.
#[derive(Debug, PartialEq, Eq)]
struct BadBody;

impl Body {
    fn done(&self) -> bool {
        *self == Body::Done
    }

    /// How many of `bytes` (the next ones of the message) belong to the body; the rest are
    /// past its end.
    fn take(&mut self, bytes: &[u8]) -> Result<usize, BadBody> {
        match self {
            Body::Done => Ok(0),
            Body::UntilClose => Ok(bytes.len()),
            Body::Length(left) => {
                let used = usize::try_from(*left).map_or(bytes.len(), |left| left.min(bytes.len()));
                *left -= used as u64;
                if *left == 0 {
                    *self = Body::Done;
                }
                Ok(used)
            }
            Body::Chunked(point) => {
                let mut used = 0;
                while used < bytes.len() {
                    // Data is skipped in one step; the grammar around it byte by byte.
                    if let Chunk::Data(left) = *point {
                        let step = usize::try_from(left)
                            .map_or(bytes.len() - used, |left| left.min(bytes.len() - used));
                        used += step;
                        let left = left - step as u64;
                        *point = if left == 0 {
                            Chunk::DataCr
                        } else {
                            Chunk::Data(left)
                        };
                        continue;
                    }
                    let byte = bytes[used];
                    used += 1;
                    match point.after(byte)? {
                        Some(next) => *point = next,
                        None => {
                            *self = Body::Done;
                            return Ok(used);
                        }
                    }
                }
                Ok(used)
            }
        }
    }
}

fn parse_length(value: &[u8]) -> Option<u64> {
    if value.is_empty() || value.len() > 19 || !value.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(value).ok()?.parse().ok()
}

/// A request's body as its head states it: exactly one `Content-Length`, or exactly one
/// `Transfer-Encoding: chunked` and no length, or none. Anything else could be read two ways
/// (a smuggled second request), so it is refused.
fn request_body(request: &Request) -> Result<Body, Fail> {
    let mut length = None;
    let mut chunked = false;
    for (name, value) in &request.headers {
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.eq_ignore_ascii_case(b"chunked") {
                return Err(BAD_REQUEST);
            }
            chunked = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(BAD_REQUEST);
            }
            length = Some(parse_length(value).ok_or(BAD_REQUEST)?);
        }
    }
    match (chunked, length) {
        (true, Some(_)) => Err(BAD_REQUEST),
        (true, None) => Ok(Body::Chunked(Chunk::START)),
        (false, None | Some(0)) => Ok(Body::Done),
        (false, Some(length)) => Ok(Body::Length(length)),
    }
}

/// An upstream's answer head as the browser gets it.
#[derive(Debug)]
struct Answer {
    /// The head, rewritten: the hop-by-hop connection headers removed, and (on a final
    /// answer) `Connection: close` added.
    head: Vec<u8>,
    /// An interim (`1xx`) answer; the final one follows.
    interim: bool,
    body: Body,
}

/// Answer headers the proxy removes: this hop's, which only the proxy decides.
const ANSWER_REMOVED: [&str; 4] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
];

/// Parses an answer head strictly and rewrites it for the browser. `head_request` is whether
/// the request was a `HEAD`, whose answer has no body whatever its headers say.
fn parse_answer(head: &[u8], head_request: bool) -> Result<Answer, Fail> {
    let text = head.strip_suffix(b"\r\n\r\n").ok_or(BAD_ANSWER)?;
    let lines = split_lines(text);
    let first = lines.first().ok_or(BAD_ANSWER)?;
    let status_text = first
        .strip_prefix(b"HTTP/1.1 ")
        .or_else(|| first.strip_prefix(b"HTTP/1.0 "))
        .ok_or(BAD_ANSWER)?;
    let (code, reason) = status_text.split_at_checked(3).ok_or(BAD_ANSWER)?;
    if !code.iter().all(u8::is_ascii_digit)
        || reason.first().is_some_and(|byte| *byte != b' ')
        || reason.iter().any(|byte| matches!(*byte, 0 | b'\r' | b'\n'))
    {
        return Err(BAD_ANSWER);
    }
    let status = std::str::from_utf8(code)
        .ok()
        .and_then(|code| code.parse::<u16>().ok())
        .filter(|status| *status >= 100)
        .ok_or(BAD_ANSWER)?;
    // The proxy never asks for a protocol switch (it refuses `Upgrade`), so one is not an
    // answer to anything it sent.
    if status == 101 {
        return Err(BAD_ANSWER);
    }
    let interim = status < 200;
    let mut out = Vec::with_capacity(head.len() + 24);
    out.extend_from_slice(first);
    out.extend_from_slice(b"\r\n");
    let mut lengths: Vec<u64> = Vec::new();
    let mut last_coding: Option<String> = None;
    for line in &lines[1..] {
        if line.is_empty()
            || line[0] == b' '
            || line[0] == b'\t'
            || line.iter().any(|byte| matches!(*byte, 0 | b'\r' | b'\n'))
        {
            return Err(BAD_ANSWER);
        }
        let colon = line
            .iter()
            .position(|byte| *byte == b':')
            .ok_or(BAD_ANSWER)?;
        let name = std::str::from_utf8(&line[..colon]).map_err(|_| BAD_ANSWER)?;
        if !is_token(name) {
            return Err(BAD_ANSWER);
        }
        let value = line[colon + 1..].trim_ascii();
        if name.eq_ignore_ascii_case("content-length") {
            lengths.push(parse_length(value).ok_or(BAD_ANSWER)?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            let codings = String::from_utf8_lossy(value);
            if let Some(last) = codings
                .split(',')
                .map(str::trim)
                .rfind(|coding| !coding.is_empty())
            {
                last_coding = Some(last.to_ascii_lowercase());
            }
        }
        if ANSWER_REMOVED
            .iter()
            .any(|removed| name.eq_ignore_ascii_case(removed))
        {
            continue;
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    if !interim {
        out.extend_from_slice(b"Connection: close\r\n");
    }
    out.extend_from_slice(b"\r\n");
    if last_coding.is_some() && !lengths.is_empty() {
        // Two framings at once: which one the browser would follow is not for the page's
        // server to set.
        return Err(BAD_ANSWER);
    }
    if lengths.windows(2).any(|pair| pair[0] != pair[1]) {
        return Err(BAD_ANSWER);
    }
    let body = if interim || head_request || status == 204 || status == 304 {
        Body::Done
    } else if let Some(coding) = last_coding {
        if coding == "chunked" {
            Body::Chunked(Chunk::START)
        } else {
            Body::UntilClose
        }
    } else {
        match lengths.first() {
            Some(0) => Body::Done,
            Some(length) => Body::Length(*length),
            None => Body::UntilClose,
        }
    };
    Ok(Answer {
        head: out,
        interim,
        body,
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
/// addresses; the preview exception accepts exactly the texts `127.0.0.1` and `localhost`. The
/// first connects to the IPv4 loopback address; `localhost` to that, then to the IPv6 one, as a
/// browser would (a dev server may listen on either).
async fn route(state: &State, target: &Authority) -> Result<Vec<SocketAddr>, Fail> {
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
    let head = timeout(
        state.limits.request_head,
        read_head(&mut client, Vec::new(), MAX_HEAD, None),
    )
    .await;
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
    match plan.kind {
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
            let (client_read, client_write) = client.into_split();
            let (upstream_read, upstream_write) = upstream.into_split();
            tunnel(
                (client_read, client_write),
                (upstream_read, upstream_write),
                state.limits.idle,
            )
            .await;
        }
        Kind::Plain {
            authority,
            path,
            body,
        } => {
            let head = forward_head(&request, &authority, &path);
            if upstream.write_all(&head).await.is_err() {
                return;
            }
            let head_request = request.method == "HEAD";
            plain_exchange(
                client,
                upstream,
                (early, body),
                head_request,
                state.limits.idle,
            )
            .await;
        }
    }
}

/// One plain request's body, then its answer, then the end of both connections. Only the
/// request's own body goes up (what the browser sends after it is read and dropped), and only
/// the answer goes down, its head rewritten to `Connection: close`: neither connection carries
/// a second exchange.
async fn plain_exchange(
    client: TcpStream,
    upstream: TcpStream,
    (early, body): (Vec<u8>, Body),
    head_request: bool,
    idle: Duration,
) {
    let (mut client_read, mut client_write) = client.into_split();
    let (upstream_read, mut upstream_write) = upstream.into_split();
    let activity = Activity::new();
    {
        let up = async {
            let sent = send_body(
                &mut client_read,
                &mut upstream_write,
                body,
                &early,
                &activity,
            )
            .await;
            if sent.is_err() {
                // The request did not arrive whole, or its body broke its framing.
                return;
            }
            // Read and dropped, so that closing does not reset the answer away. Not activity:
            // it keeps nothing open.
            let mut sink = vec![0_u8; 4096];
            while matches!(client_read.read(&mut sink).await, Ok(read) if read > 0) {}
            std::future::pending::<()>().await;
        };
        let down = answer(upstream_read, &mut client_write, head_request, &activity);
        tokio::select! {
            () = down => {}
            () = up => {}
            () = activity.idle_for(idle) => {}
        }
    }
    let _ = timeout(REFUSAL_WRITE, client_write.shutdown()).await;
}

/// Sends the request's body (its first bytes in `early`) and stops at its end.
async fn send_body<R, W>(
    from: &mut R,
    to: &mut W,
    mut body: Body,
    early: &[u8],
    activity: &Activity,
) -> Result<(), BadBody>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let used = body.take(early)?;
    if used > 0 {
        to.write_all(&early[..used]).await.map_err(|_| BadBody)?;
        activity.touch();
    }
    let mut buffer = vec![0_u8; 16 * 1024];
    while !body.done() {
        let read = match from.read(&mut buffer).await {
            Ok(0) | Err(_) => return Err(BadBody),
            Ok(read) => read,
        };
        activity.touch();
        let used = body.take(&buffer[..read])?;
        to.write_all(&buffer[..used]).await.map_err(|_| BadBody)?;
        activity.touch();
    }
    Ok(())
}

/// Passes the upstream's answer to the browser: its interim answers and its final one, each
/// head rewritten, then the final one's body up to its end, and nothing after it. An answer
/// that cannot be parsed before anything was passed on is refused with a `502`.
async fn answer<R, W>(mut from: R, to: &mut W, head_request: bool, activity: &Activity)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut pending = Vec::new();
    let mut passed = false;
    for _ in 0..=MAX_INTERIM {
        let parsed = match read_head(&mut from, pending, MAX_ANSWER_HEAD, Some(activity)).await {
            Ok((head, rest)) => parse_answer(&head, head_request).map(|answer| (answer, rest)),
            Err(_) => Err(BAD_ANSWER),
        };
        let (answer, rest) = match parsed {
            Ok(parsed) => parsed,
            Err(fail) => {
                if !passed {
                    refuse(to, fail).await;
                }
                return;
            }
        };
        if to.write_all(&answer.head).await.is_err() {
            return;
        }
        passed = true;
        activity.touch();
        if answer.interim {
            pending = rest;
            continue;
        }
        let mut body = answer.body;
        let Ok(used) = body.take(&rest) else {
            return;
        };
        if used > 0 && to.write_all(&rest[..used]).await.is_err() {
            return;
        }
        let mut buffer = vec![0_u8; 16 * 1024];
        while !body.done() {
            let read = match from.read(&mut buffer).await {
                Ok(0) | Err(_) => return,
                Ok(read) => read,
            };
            activity.touch();
            let Ok(used) = body.take(&buffer[..read]) else {
                return;
            };
            if to.write_all(&buffer[..used]).await.is_err() {
                return;
            }
            activity.touch();
        }
        return;
    }
    // Too many interim answers: what has been passed on stays, and the exchange ends.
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

/// Copies a tunnel's bytes both ways until both ends are done, or until nothing has moved for
/// `idle`.
async fn tunnel<CR, CW, UR, UW>(
    (client_read, client_write): (CR, CW),
    (upstream_read, upstream_write): (UR, UW),
    idle: Duration,
) where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
    UR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    let activity = Activity::new();
    let up = pump(client_read, upstream_write, &activity);
    let down = pump(upstream_read, client_write, &activity);
    tokio::select! {
        _ = async { tokio::join!(up, down) } => {}
        () = activity.idle_for(idle) => {}
    }
}

#[cfg(test)]
mod tests;
