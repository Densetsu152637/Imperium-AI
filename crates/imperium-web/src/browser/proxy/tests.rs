//! The proxy's tests: the refusal of every private range for every request type, the checked
//! address being the connected one, the invariants, the bounds, and (where a browser is
//! installed) a real page that tries to reach the network behind the proxy.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::{Instant, timeout};

use super::*;
use crate::browser::{
    BrowserConfig, BrowserService, DirectLauncher, Launched, Launcher, ProfileMode,
    browser_for_tests,
};

const PUBLIC: IpAddr = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));

/// A resolver and connector that answer from a table and record what they were asked, so a test
/// can see exactly which addresses the proxy resolved and connected to. Public addresses are
/// connected to `fixture` instead (nothing public is ever contacted); every other address is
/// connected to for real, so a private connection the proxy should have refused would be seen
/// by the listener behind it as well as in `connected`.
#[derive(Debug, Default)]
struct TestUpstream {
    /// Successive answers per name; the last one repeats.
    answers: Mutex<HashMap<String, Vec<Vec<IpAddr>>>>,
    resolved: Mutex<Vec<String>>,
    connected: Mutex<Vec<SocketAddr>>,
    fixture: Mutex<Option<SocketAddr>>,
}

impl TestUpstream {
    fn name(&self, host: &str, answers: Vec<Vec<IpAddr>>) {
        locked(&self.answers).insert(host.to_string(), answers);
    }

    fn public_goes_to(&self, fixture: SocketAddr) {
        *locked(&self.fixture) = Some(fixture);
    }

    fn connected(&self) -> Vec<SocketAddr> {
        locked(&self.connected).clone()
    }

    fn resolved(&self) -> Vec<String> {
        locked(&self.resolved).clone()
    }
}

impl Upstream for TestUpstream {
    fn resolve<'a>(&'a self, host: &'a str, _port: u16) -> BoxFuture<'a, io::Result<Vec<IpAddr>>> {
        Box::pin(async move {
            locked(&self.resolved).push(host.to_string());
            let mut answers = locked(&self.answers);
            match answers.get_mut(host) {
                Some(list) if list.len() > 1 => Ok(list.remove(0)),
                Some(list) if list.len() == 1 => Ok(list[0].clone()),
                _ => Err(io::Error::new(io::ErrorKind::NotFound, "no such name")),
            }
        })
    }

    fn connect<'a>(&'a self, address: SocketAddr) -> BoxFuture<'a, io::Result<TcpStream>> {
        Box::pin(async move {
            locked(&self.connected).push(address);
            let fixture = *locked(&self.fixture);
            let target = match fixture {
                Some(fixture) if is_public(address.ip()) => fixture,
                _ => address,
            };
            TcpStream::connect(target).await
        })
    }
}

fn config(upstream: &Arc<TestUpstream>) -> ProxyConfig {
    ProxyConfig {
        limits: ProxyLimits::default(),
        preview: PreviewPorts::default(),
        upstream: Arc::clone(upstream) as Arc<dyn Upstream>,
        loopback_for_tests: false,
    }
}

/// A server that answers every request with `body` and records the heads it was sent.
struct Fixture {
    address: SocketAddr,
    heads: Arc<Mutex<Vec<String>>>,
    accepts: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Fixture {
    async fn serving(body: &str, content_type: &str) -> Fixture {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let accepts = Arc::new(AtomicUsize::new(0));
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
        let task = {
            let (heads, accepts) = (Arc::clone(&heads), Arc::clone(&accepts));
            tokio::spawn(async move {
                let mut connections = JoinSet::new();
                while let Ok((mut stream, _)) = listener.accept().await {
                    accepts.fetch_add(1, Ordering::SeqCst);
                    let (heads, reply) = (Arc::clone(&heads), reply.clone());
                    connections.spawn(async move {
                        let mut seen = Vec::new();
                        let mut chunk = [0_u8; 1024];
                        while !seen.windows(4).any(|window| window == b"\r\n\r\n") {
                            match stream.read(&mut chunk).await {
                                Ok(read) if read > 0 => seen.extend_from_slice(&chunk[..read]),
                                _ => return,
                            }
                        }
                        locked(&heads).push(String::from_utf8_lossy(&seen).into_owned());
                        let _ = stream.write_all(reply.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    });
                }
            })
        };
        Fixture {
            address,
            heads,
            accepts,
            task,
        }
    }

    async fn ok() -> Fixture {
        Fixture::serving("ok", "text/plain").await
    }

    fn port(&self) -> u16 {
        self.address.port()
    }

    fn accepted(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A server that keeps every connection open until the other end closes it.
async fn holder() -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        while let Ok((mut stream, _)) = listener.accept().await {
            connections.spawn(async move {
                let mut chunk = [0_u8; 256];
                while matches!(stream.read(&mut chunk).await, Ok(read) if read > 0) {}
            });
        }
    });
    (address, task)
}

/// A listener that only counts the connections it is given.
async fn counting(bind: &str) -> Option<(u16, Arc<AtomicUsize>, JoinHandle<()>)> {
    let listener = TcpListener::bind(bind).await.ok()?;
    let port = listener.local_addr().ok()?.port();
    let count = Arc::new(AtomicUsize::new(0));
    let task = {
        let count = Arc::clone(&count);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        })
    };
    Some((port, count, task))
}

/// Sends `request` to the proxy and returns everything it answered until it closed.
async fn exchange(proxy: &Proxy, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(proxy.address()).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut answer = Vec::new();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
    String::from_utf8_lossy(&answer).into_owned()
}

fn status(answer: &str) -> &str {
    answer.lines().next().unwrap_or("")
}

fn get(target: &str) -> Vec<u8> {
    format!("GET {target} HTTP/1.1\r\nHost: ignored\r\n\r\n").into_bytes()
}

fn connect_request(authority: &str) -> Vec<u8> {
    format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").into_bytes()
}

/// A tunnel the proxy opened to `authority`: its `200` has been read.
async fn open_tunnel(proxy: &Proxy, authority: &str) -> TcpStream {
    let mut stream = TcpStream::connect(proxy.address()).await.unwrap();
    stream.write_all(&connect_request(authority)).await.unwrap();
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let read = timeout(Duration::from_secs(5), stream.read(&mut byte))
            .await
            .expect("the proxy answers a tunnel request")
            .unwrap();
        assert!(
            read > 0,
            "the proxy closed: {}",
            String::from_utf8_lossy(&head)
        );
        head.push(byte[0]);
    }
    assert!(
        String::from_utf8_lossy(&head).starts_with("HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&head)
    );
    stream
}

#[test]
fn only_public_addresses_are_public() {
    let public = [
        "93.184.216.34",
        "8.8.8.8",
        "1.1.1.1",
        "172.32.0.1",
        "100.128.0.1",
        "198.20.0.1",
        "2606:4700::1111",
        "2001:4860:4860::8888",
        "::ffff:8.8.8.8",
    ];
    for address in public {
        assert!(is_public(address.parse().unwrap()), "{address}");
    }
    let refused = [
        "0.0.0.0",
        "0.1.2.3",
        "10.0.0.1",
        "10.255.255.255",
        "100.64.0.1",
        "100.127.255.255",
        "127.0.0.1",
        "127.255.255.254",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.1",
        "192.0.2.1",
        "192.88.99.1",
        "192.168.1.1",
        "198.18.0.1",
        "198.19.255.255",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "239.255.255.255",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
        "::127.0.0.1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "ff02::1",
        "64:ff9b::7f00:1",
        "2002:7f00:1::1",
        "2001::1",
        "2001:db8::1",
        "3fff::1",
    ];
    for address in refused {
        assert!(!is_public(address.parse().unwrap()), "{address}");
    }
}

#[test]
fn an_authority_is_parsed_strictly() {
    let ok = |text: &str, default: Option<u16>| parse_authority(text, default);
    assert_eq!(
        ok("example.com:8080", None),
        Some(Authority {
            host: "example.com".into(),
            port: 8080
        })
    );
    assert_eq!(
        ok("example.com", Some(80)),
        Some(Authority {
            host: "example.com".into(),
            port: 80
        })
    );
    assert_eq!(
        ok("[::1]:443", None),
        Some(Authority {
            host: "::1".into(),
            port: 443
        })
    );
    for bad in [
        "",
        "example.com",
        "example.com:",
        "example.com:+80",
        "example.com:80a",
        "example.com:65536",
        "example.com:123456",
        "user@example.com:80",
        "example.com/x:80",
        "exa mple.com:80",
        "example.com%00:80",
        "::1:80",
        "[::1",
        "[::1]80",
        "[example]:80",
        "[::1%25eth0]:80",
        "[zz::1]:80",
        "ex\u{e4}mple.com:80",
        ":80",
    ] {
        assert_eq!(parse_authority(bad, None), None, "{bad:?}");
    }
}

#[tokio::test]
async fn every_request_type_to_every_private_range_is_refused_and_nothing_is_connected_to() {
    let upstream = Arc::new(TestUpstream::default());
    let proxy = Proxy::start(&config(&upstream)).await.unwrap();
    let hosts = [
        "127.0.0.1",
        "10.0.0.1",
        "169.254.169.254",
        "[::1]",
        "100.64.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "192.168.1.1",
        "172.16.0.1",
        "[fc00::1]",
        "[fe80::1]",
        "[::ffff:127.0.0.1]",
        "[2002:7f00:1::1]",
        "[64:ff9b::7f00:1]",
        "[::]",
        "255.255.255.255",
        "[ff02::1]",
        "[2001::1]",
    ];
    for host in hosts {
        // A document, a subresource, fetch and XHR all arrive as plain requests; wss and ws
        // arrive as a tunnel.
        for method in ["GET", "POST", "HEAD", "OPTIONS"] {
            let request = format!("{method} http://{host}:8080/p HTTP/1.1\r\nHost: {host}\r\n\r\n");
            let answer = exchange(&proxy, request.as_bytes()).await;
            assert!(
                status(&answer).contains(" 403 "),
                "{method} {host}: {answer}"
            );
        }
        let answer = exchange(&proxy, &get(&format!("http://{host}/"))).await;
        assert!(status(&answer).contains(" 403 "), "{host}: {answer}");
        let answer = exchange(&proxy, &connect_request(&format!("{host}:443"))).await;
        assert!(
            status(&answer).contains(" 403 "),
            "CONNECT {host}: {answer}"
        );
        // A WebSocket sent as a plain request is refused outright, not forwarded.
        let upgrade = format!(
            "GET http://{host}/ws HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\n\r\n"
        );
        let answer = exchange(&proxy, upgrade.as_bytes()).await;
        assert!(
            !status(&answer).contains(" 200 "),
            "upgrade {host}: {answer}"
        );
        assert!(
            !status(&answer).contains(" 101 "),
            "upgrade {host}: {answer}"
        );
    }
    assert!(
        upstream.connected().is_empty(),
        "connected to {:?}",
        upstream.connected()
    );
    assert!(upstream.resolved().is_empty(), "an address needs no lookup");
}

#[tokio::test]
async fn a_name_that_resolves_to_a_private_address_is_refused_whatever_else_it_resolves_to() {
    let upstream = Arc::new(TestUpstream::default());
    let private: IpAddr = "10.0.0.5".parse().unwrap();
    upstream.name("internal.test", vec![vec![private]]);
    upstream.name("mixed.test", vec![vec![PUBLIC, private]]);
    upstream.name("mixed-first.test", vec![vec![private, PUBLIC]]);
    upstream.name("loopback6.test", vec![vec!["::1".parse().unwrap()]]);
    upstream.name("empty.test", vec![vec![]]);
    let proxy = Proxy::start(&config(&upstream)).await.unwrap();
    for name in [
        "internal.test",
        "mixed.test",
        "mixed-first.test",
        "loopback6.test",
    ] {
        let answer = exchange(&proxy, &get(&format!("http://{name}/"))).await;
        assert!(status(&answer).contains(" 403 "), "{name}: {answer}");
        let answer = exchange(&proxy, &connect_request(&format!("{name}:443"))).await;
        assert!(
            status(&answer).contains(" 403 "),
            "CONNECT {name}: {answer}"
        );
    }
    for name in ["empty.test", "unknown.test"] {
        let answer = exchange(&proxy, &get(&format!("http://{name}/"))).await;
        assert!(status(&answer).contains(" 502 "), "{name}: {answer}");
    }
    assert!(
        upstream.connected().is_empty(),
        "{:?}",
        upstream.connected()
    );
}

#[tokio::test]
async fn a_dns_answer_that_changes_after_the_check_cannot_reach_loopback() {
    let fixture = Fixture::ok().await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(fixture.address);
    // The first answer is public, every later one is loopback: a rebinding.
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();
    upstream.name("rebind.test", vec![vec![PUBLIC], vec![loopback]]);
    let (counted, count, task) = counting("127.0.0.1:0").await.unwrap();
    let proxy = Proxy::start(&config(&upstream)).await.unwrap();

    let first = exchange(&proxy, &get("http://rebind.test/")).await;
    assert!(status(&first).contains(" 200 "), "{first}");
    // The name was resolved once, and the connection went to the address that was checked.
    assert_eq!(upstream.resolved(), ["rebind.test"]);
    assert_eq!(upstream.connected(), [SocketAddr::new(PUBLIC, 80)]);

    // The next request resolves again, gets loopback, and is refused at the check.
    let second = exchange(&proxy, &get(&format!("http://rebind.test:{counted}/"))).await;
    assert!(status(&second).contains(" 403 "), "{second}");
    assert_eq!(upstream.connected(), [SocketAddr::new(PUBLIC, 80)]);
    assert_eq!(count.load(Ordering::SeqCst), 0, "loopback was reached");
    task.abort();
}

#[tokio::test]
async fn only_the_session_s_own_preview_port_on_exactly_localhost_or_127_0_0_1_loads() {
    let preview = Fixture::ok().await;
    let other = Fixture::ok().await;
    let upstream = Arc::new(TestUpstream::default());
    let config = config(&upstream);
    let ports = config.preview.clone();
    let proxy = Proxy::start(&config).await.unwrap();
    let (own, elsewhere) = (preview.port(), other.port());

    // Before the grant, even the port that will be granted is refused.
    let answer = exchange(&proxy, &get(&format!("http://127.0.0.1:{own}/"))).await;
    assert!(status(&answer).contains(" 403 "), "{answer}");
    assert_eq!(preview.accepted(), 0);

    let grant = ports.grant(own);
    // Positive control: the preview port loads, by either exact name, and by a tunnel.
    for host in ["127.0.0.1", "localhost"] {
        let answer = exchange(&proxy, &get(&format!("http://{host}:{own}/"))).await;
        assert!(status(&answer).contains(" 200 "), "{host}: {answer}");
        assert!(answer.ends_with("ok"), "{answer}");
    }
    let _tunnel = open_tunnel(&proxy, &format!("127.0.0.1:{own}")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(preview.accepted(), 3);

    // Another loopback port does not, nor does any other way of writing loopback, nor a name
    // that resolves to it.
    let answer = exchange(&proxy, &get(&format!("http://127.0.0.1:{elsewhere}/"))).await;
    assert!(status(&answer).contains(" 403 "), "{answer}");
    upstream.name("evil.test", vec![vec!["127.0.0.1".parse().unwrap()]]);
    for host in [
        "LOCALHOST",
        "localhost.",
        "127.1",
        "0x7f.1",
        "2130706433",
        "[::ffff:7f00:1]",
        "[::1]",
        "127.0.0.1.evil.test",
        "evil.test",
    ] {
        let answer = exchange(&proxy, &get(&format!("http://{host}:{own}/"))).await;
        assert!(!status(&answer).contains(" 200 "), "{host}: {answer}");
    }
    assert_eq!(preview.accepted(), 3, "a spelling of loopback got through");
    assert_eq!(other.accepted(), 0);

    // The permission ends with the grant.
    drop(grant);
    let answer = exchange(&proxy, &get(&format!("http://127.0.0.1:{own}/"))).await;
    assert!(status(&answer).contains(" 403 "), "{answer}");
    assert_eq!(preview.accepted(), 3);
}

#[tokio::test]
async fn two_grants_of_one_port_end_only_with_the_last() {
    let ports = PreviewPorts::default();
    let first = ports.grant(4000);
    let second = ports.grant(4000);
    assert!(ports.contains(4000));
    drop(first);
    assert!(ports.contains(4000));
    drop(second);
    assert!(!ports.contains(4000));
    let nothing = ports.grant(0);
    assert!(!ports.contains(0));
    drop(nothing);
}

#[tokio::test]
async fn a_grant_whose_server_has_exited_admits_nothing() {
    let preview = Fixture::ok().await;
    let upstream = Arc::new(TestUpstream::default());
    let config = config(&upstream);
    let alive = Arc::new(AtomicBool::new(true));
    let _grant = {
        let alive = Arc::clone(&alive);
        config
            .preview
            .grant_while(preview.port(), move || alive.load(Ordering::SeqCst))
    };
    let proxy = Proxy::start(&config).await.unwrap();
    let url = format!("http://127.0.0.1:{}/", preview.port());
    let answer = exchange(&proxy, &get(&url)).await;
    assert!(status(&answer).contains(" 200 "), "{answer}");
    // The server's process exits: the grant is still held, but admits nothing any more.
    alive.store(false, Ordering::SeqCst);
    let answer = exchange(&proxy, &get(&url)).await;
    assert!(status(&answer).contains(" 403 "), "{answer}");
    assert_eq!(preview.accepted(), 1);
}

#[tokio::test]
async fn a_session_s_proxy_admits_only_its_own_preview_ports() {
    let mine = Fixture::ok().await;
    let theirs = Fixture::ok().await;
    let sessions = SessionPorts::default();
    let my_ports = sessions.for_session("mine");
    let _mine = my_ports.grant(mine.port());
    let _theirs = sessions.for_session("theirs").grant(theirs.port());
    // One set per session, the same for every call with its id.
    assert!(sessions.for_session("mine").contains(mine.port()));
    assert!(!sessions.for_session("mine").contains(theirs.port()));
    assert!(sessions.for_session("theirs").contains(theirs.port()));
    assert!(!sessions.for_session("theirs").contains(mine.port()));

    let upstream = Arc::new(TestUpstream::default());
    let proxy = Proxy::start(&ProxyConfig {
        preview: my_ports,
        ..config(&upstream)
    })
    .await
    .unwrap();
    let answer = exchange(&proxy, &get(&format!("http://localhost:{}/", mine.port()))).await;
    assert!(status(&answer).contains(" 200 "), "{answer}");
    for host in ["localhost", "127.0.0.1"] {
        let answer = exchange(&proxy, &get(&format!("http://{host}:{}/", theirs.port()))).await;
        assert!(!status(&answer).contains(" 200 "), "{host}: {answer}");
    }
    assert_eq!(
        theirs.accepted(),
        0,
        "another session's preview was reached"
    );
}

#[tokio::test]
async fn a_preview_served_on_ipv6_loopback_only_loads_by_localhost() {
    let Ok(listener) = TcpListener::bind("[::1]:0").await else {
        eprintln!("no IPv6 loopback here; skipping");
        return;
    };
    let port = listener.local_addr().unwrap().port();
    if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
        eprintln!("the IPv4 loopback port {port} is taken too; skipping");
        return;
    }
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        while let Ok((mut stream, _)) = listener.accept().await {
            connections.spawn(async move {
                let _ = read_head(&mut stream, Vec::new(), MAX_HEAD, None).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nv6")
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });
    let upstream = Arc::new(TestUpstream::default());
    let config = config(&upstream);
    let _grant = config.preview.grant(port);
    let proxy = Proxy::start(&config).await.unwrap();

    let answer = exchange(&proxy, &get(&format!("http://localhost:{port}/"))).await;
    assert!(status(&answer).contains(" 200 "), "{answer}");
    assert!(answer.ends_with("v6"), "{answer}");
    let _tunnel = open_tunnel(&proxy, &format!("localhost:{port}")).await;
    let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    assert!(
        upstream.connected().contains(&v6),
        "{:?}",
        upstream.connected()
    );
    // `127.0.0.1` names the IPv4 address only, and `[::1]` written out is no exception.
    for host in ["127.0.0.1", "[::1]"] {
        let answer = exchange(&proxy, &get(&format!("http://{host}:{port}/"))).await;
        assert!(!status(&answer).contains(" 200 "), "{host}: {answer}");
    }
    task.abort();
}

/// The answer of a server that keeps its connections open: it says so in every way it can.
const KEEP_ALIVE_ANSWER: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\
    Connection: keep-alive\r\nKeep-Alive: timeout=60, max=100\r\n\
    Proxy-Connection: keep-alive\r\n\r\nok";

/// How many whole requests `bytes` holds: each a head, then its body (by its `Content-Length`,
/// or, when chunked, up to the blank line that ends it; these tests' chunk data holds none).
fn whole_requests(bytes: &[u8]) -> usize {
    fn blank_line(bytes: &[u8]) -> Option<usize> {
        bytes
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|at| at + 4)
    }
    let (mut count, mut at) = (0, 0);
    while let Some(head) = blank_line(&bytes[at..]) {
        let head_end = at + head;
        let text = String::from_utf8_lossy(&bytes[at..head_end]).to_ascii_lowercase();
        let chunked = text
            .lines()
            .any(|line| line.starts_with("transfer-encoding:") && line.contains("chunked"));
        let end = if chunked {
            match blank_line(&bytes[head_end..]) {
                Some(body) => head_end + body,
                None => break,
            }
        } else {
            let length = text
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            head_end + length
        };
        if end > bytes.len() {
            break;
        }
        count += 1;
        at = end;
    }
    count
}

/// A server that answers every whole request it is sent with [`KEEP_ALIVE_ANSWER`] (once its
/// body is in, however the proxy's writes were split or joined) and keeps the connection open,
/// recording every byte it was sent.
async fn keep_alive_server() -> (
    SocketAddr,
    Arc<Mutex<Vec<u8>>>,
    Arc<AtomicUsize>,
    JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let received = Arc::new(Mutex::new(Vec::new()));
    let accepts = Arc::new(AtomicUsize::new(0));
    let task = {
        let (received, accepts) = (Arc::clone(&received), Arc::clone(&accepts));
        tokio::spawn(async move {
            let mut connections = JoinSet::new();
            while let Ok((mut stream, _)) = listener.accept().await {
                accepts.fetch_add(1, Ordering::SeqCst);
                let received = Arc::clone(&received);
                connections.spawn(async move {
                    let mut mine = Vec::new();
                    let mut answered = 0;
                    let mut chunk = [0_u8; 1024];
                    loop {
                        let read = match stream.read(&mut chunk).await {
                            Ok(read) if read > 0 => read,
                            _ => return,
                        };
                        locked(&received).extend_from_slice(&chunk[..read]);
                        mine.extend_from_slice(&chunk[..read]);
                        let whole = whole_requests(&mine);
                        while answered < whole {
                            if stream.write_all(KEEP_ALIVE_ANSWER).await.is_err() {
                                return;
                            }
                            answered += 1;
                        }
                    }
                });
            }
        })
    };
    (address, received, accepts, task)
}

#[tokio::test]
async fn a_keep_alive_upstream_cannot_carry_a_second_request() {
    let (address, received, accepts, task) = keep_alive_server().await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(address);
    upstream.name("site.test", vec![vec![PUBLIC]]);
    upstream.name("other.test", vec![vec![PUBLIC]]);
    let proxy = Proxy::start(&config(&upstream)).await.unwrap();

    // The browser is told to close, and is closed on, once the answer has ended.
    let mut stream = TcpStream::connect(proxy.address()).await.unwrap();
    stream
        .write_all(&get("http://site.test/first"))
        .await
        .unwrap();
    let mut answer = Vec::new();
    let read = timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
    assert!(
        read.is_ok(),
        "the browser's connection stayed open after the answer"
    );
    let answer = String::from_utf8_lossy(&answer).into_owned();
    assert!(status(&answer).contains(" 200 "), "{answer}");
    assert!(answer.ends_with("\r\n\r\nok"), "{answer}");
    let head = answer
        .split("\r\n\r\n")
        .next()
        .unwrap()
        .to_ascii_lowercase();
    assert!(head.contains("\r\nconnection: close"), "{head}");
    assert!(!head.contains("keep-alive"), "{head}");
    assert!(!head.contains("proxy-connection"), "{head}");
    // A second absolute-form request on the same connection, to another host, goes nowhere.
    let _ = stream.write_all(&get("http://other.test/second")).await;

    // Nor does one sent together with the first (pipelined).
    let mut stream = TcpStream::connect(proxy.address()).await.unwrap();
    let mut both = get("http://site.test/first");
    both.extend(get("http://other.test/second"));
    stream.write_all(&both).await.unwrap();
    let mut rest = Vec::new();
    let read = timeout(Duration::from_secs(5), stream.read_to_end(&mut rest)).await;
    assert!(
        read.is_ok(),
        "the browser's connection stayed open after the answer"
    );

    tokio::time::sleep(Duration::from_millis(300)).await;
    let seen = String::from_utf8_lossy(&locked(&received)).into_owned();
    assert_eq!(seen.matches("GET /first HTTP/1.1\r\n").count(), 2, "{seen}");
    assert!(
        !seen.contains("second"),
        "a second request reached the upstream: {seen}"
    );
    assert_eq!(accepts.load(Ordering::SeqCst), 2);
    assert!(
        !upstream.resolved().contains(&"other.test".to_string()),
        "{:?}",
        upstream.resolved()
    );
    task.abort();
}

#[tokio::test]
async fn a_request_body_goes_up_to_its_end_and_no_further() {
    let (address, received, _accepts, task) = keep_alive_server().await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(address);
    upstream.name("site.test", vec![vec![PUBLIC]]);
    let proxy = Proxy::start(&config(&upstream)).await.unwrap();

    // A length, with a smuggled request after it.
    let request = b"POST http://site.test/a HTTP/1.1\r\nContent-Length: 5\r\n\r\nhelloGET /smuggled HTTP/1.1\r\n\r\n";
    let answer = exchange(&proxy, request).await;
    assert!(status(&answer).contains(" 200 "), "{answer}");
    // A chunked body, sent in pieces that split its grammar, with the same after it.
    let mut stream = TcpStream::connect(proxy.address()).await.unwrap();
    let pieces: [&[u8]; 4] = [
        b"POST http://site.test/b HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3",
        b"\r\nabc\r",
        b"\n0\r\nX-Trailer: t\r\n",
        b"\r\nGET /smuggled HTTP/1.1\r\n\r\n",
    ];
    for piece in pieces {
        stream.write_all(piece).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut answer = Vec::new();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
    assert!(String::from_utf8_lossy(&answer).contains(" 200 "));

    tokio::time::sleep(Duration::from_millis(300)).await;
    let seen = String::from_utf8_lossy(&locked(&received)).into_owned();
    assert!(seen.contains("\r\n\r\nhello"), "{seen}");
    assert!(
        seen.contains("3\r\nabc\r\n0\r\nX-Trailer: t\r\n\r\n"),
        "{seen}"
    );
    assert!(!seen.contains("smuggled"), "{seen}");

    // Framing that could be read two ways is refused before anything is connected to.
    let connected = upstream.connected().len();
    let refused: [&[u8]; 5] = [
        b"POST http://site.test/ HTTP/1.1\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
        b"POST http://site.test/ HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n",
        b"POST http://site.test/ HTTP/1.1\r\nContent-Length: +1\r\n\r\n",
        b"POST http://site.test/ HTTP/1.1\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
        b"POST http://site.test/ HTTP/1.1\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n",
    ];
    for request in refused {
        let answer = exchange(&proxy, request).await;
        assert!(
            status(&answer).contains(" 400 "),
            "{:?}: {answer}",
            String::from_utf8_lossy(request)
        );
    }
    assert_eq!(upstream.connected().len(), connected);
    task.abort();
}

#[test]
fn a_chunked_body_ends_where_its_grammar_does() {
    let body = b"4;ext=1\r\nwiki\r\n5 \r\npedia\r\n0\r\nA: b\r\n\r\nNEXT";
    // Whole, and fed one byte at a time.
    let mut whole = Body::Chunked(Chunk::START);
    assert_eq!(whole.take(body), Ok(body.len() - 4));
    assert!(whole.done());
    let mut bytewise = Body::Chunked(Chunk::START);
    let mut used = 0;
    for byte in body {
        used += bytewise.take(std::slice::from_ref(byte)).unwrap();
    }
    assert_eq!(used, body.len() - 4);
    assert!(bytewise.done());
    // Without trailers.
    let mut bare = Body::Chunked(Chunk::START);
    assert_eq!(bare.take(b"0\r\n\r\nx"), Ok(5));
    let bad: [&[u8]; 6] = [
        b"g\r\n",
        b"\r\n",
        b"1\r\nab\r\n",
        b"1\nx\r\n",
        b"11111111111111111\r\n",
        b"0\r\nA: b\n\r\n",
    ];
    for bad in bad {
        let mut body = Body::Chunked(Chunk::START);
        assert_eq!(
            body.take(bad),
            Err(BadBody),
            "{:?}",
            String::from_utf8_lossy(bad)
        );
    }
    let mut length = Body::Length(3);
    assert_eq!(length.take(b"ab"), Ok(2));
    assert_eq!(length.take(b"cd"), Ok(1));
    assert!(length.done());
}

#[test]
fn an_answer_head_is_rewritten_to_close_and_framed() {
    let answer = parse_answer(
        b"HTTP/1.1 200 OK\r\nConnection: keep-alive, X-Other\r\nKeep-Alive: timeout=5\r\n\
          Proxy-Connection: keep-alive\r\nProxy-Authenticate: Basic\r\nContent-Length: 7\r\n\
          Set-Cookie: a=b\r\n\r\n",
        false,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&answer.head),
        "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nSet-Cookie: a=b\r\nConnection: close\r\n\r\n"
    );
    assert_eq!(answer.body, Body::Length(7));
    assert!(!answer.interim);

    let framed = |head: &str, head_request: bool| {
        parse_answer(head.as_bytes(), head_request).map(|answer| (answer.body, answer.interim))
    };
    assert_eq!(
        framed(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
            false
        )
        .unwrap(),
        (Body::Chunked(Chunk::START), false)
    );
    assert_eq!(
        framed("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n", false).unwrap(),
        (Body::UntilClose, false)
    );
    assert_eq!(
        framed("HTTP/1.0 200 OK\r\n\r\n", false).unwrap(),
        (Body::UntilClose, false)
    );
    assert_eq!(
        framed("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n", true).unwrap(),
        (Body::Done, false)
    );
    for status in ["204 No Content", "304 Not Modified"] {
        assert_eq!(
            framed(
                &format!("HTTP/1.1 {status}\r\nContent-Length: 9\r\n\r\n"),
                false
            )
            .unwrap(),
            (Body::Done, false)
        );
    }
    let interim = parse_answer(b"HTTP/1.1 100 Continue\r\n\r\n", false).unwrap();
    assert!(interim.interim);
    assert_eq!(
        String::from_utf8_lossy(&interim.head),
        "HTTP/1.1 100 Continue\r\n\r\n"
    );
    for bad in [
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
        "HTTP/1.1 200 OK\r\n folded: x\r\n\r\n",
        "HTTP/1.1 200 OK\r\nno-colon\r\n\r\n",
        "HTTP/2 200\r\n\r\n",
        "HTTP/1.1 20 OK\r\n\r\n",
        "HTTP/1.1 200OK\r\n\r\n",
    ] {
        assert!(framed(bad, false).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn the_proxy_adds_no_credentials_and_forwards_only_what_the_browser_sent() {
    let fixture = Fixture::ok().await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(fixture.address);
    upstream.name("site.test", vec![vec![PUBLIC]]);
    let proxy = Proxy::start(&config(&upstream)).await.unwrap();
    let request = "GET http://site.test/a/b?q=1 HTTP/1.1\r\nHost: site.test\r\n\
                   Proxy-Connection: keep-alive\r\nProxy-Authorization: Basic eDp5\r\n\
                   Cookie: a=b\r\nUser-Agent: test\r\nAccept: */*\r\n\r\n";
    let answer = exchange(&proxy, request.as_bytes()).await;
    assert!(status(&answer).contains(" 200 "), "{answer}");
    let heads = locked(&fixture.heads).clone();
    assert_eq!(heads.len(), 1, "{heads:?}");
    let head = &heads[0];
    assert!(head.starts_with("GET /a/b?q=1 HTTP/1.1\r\n"), "{head}");
    assert!(head.contains("\r\nHost: site.test\r\n"), "{head}");
    assert!(head.contains("\r\nCookie: a=b\r\n"), "{head}");
    assert!(head.contains("\r\nConnection: close\r\n"), "{head}");
    // Every header the upstream saw was one of the browser's, or the two the proxy sets.
    let sent = ["host", "cookie", "user-agent", "accept", "connection"];
    for line in head.split("\r\n").skip(1).filter(|line| !line.is_empty()) {
        let name = line.split(':').next().unwrap().to_ascii_lowercase();
        assert!(
            sent.contains(&name.as_str()),
            "the proxy added or kept {line:?}"
        );
    }
    assert!(!head.to_ascii_lowercase().contains("proxy-"), "{head}");
    assert!(
        !head.to_ascii_lowercase().contains("authorization"),
        "{head}"
    );

    // A request body that arrived with the head reaches the upstream whole.
    let post =
        "POST http://site.test/form HTTP/1.1\r\nHost: site.test\r\nContent-Length: 4\r\n\r\nbody";
    let answer = exchange(&proxy, post.as_bytes()).await;
    assert!(status(&answer).contains(" 200 "), "{answer}");
    assert!(locked(&fixture.heads)[1].contains("Content-Length: 4\r\n"));
}

#[tokio::test]
async fn a_request_is_refused_unless_it_parses_exactly() {
    let upstream = Arc::new(TestUpstream::default());
    upstream.name("site.test", vec![vec![PUBLIC]]);
    let proxy = Proxy::start(&config(&upstream)).await.unwrap();
    let cases: [(&[u8], &str); 14] = [
        (b"GARBAGE\r\n\r\n", " 400 "),
        (b"get http://site.test/ HTTP/1.1\r\n\r\n", " 400 "),
        (b"GET http://site.test/ HTTP/2.0\r\n\r\n", " 400 "),
        (b"GET http://site.test/  HTTP/1.1\r\n\r\n", " 400 "),
        (
            b"GET /relative HTTP/1.1\r\nHost: site.test\r\n\r\n",
            " 400 ",
        ),
        (b"GET https://site.test/ HTTP/1.1\r\n\r\n", " 400 "),
        (b"GET ftp://site.test/ HTTP/1.1\r\n\r\n", " 400 "),
        (b"GET http://user@site.test/ HTTP/1.1\r\n\r\n", " 400 "),
        (b"GET http://site.test/#frag HTTP/1.1\r\n\r\n", " 400 "),
        (
            b"GET http://site.test/ HTTP/1.1\r\n folded: x\r\n\r\n",
            " 400 ",
        ),
        (
            b"GET http://site.test/ HTTP/1.1\r\nBad Header: x\r\n\r\n",
            " 400 ",
        ),
        (
            b"GET http://site.test/ HTTP/1.1\r\nno-colon\r\n\r\n",
            " 400 ",
        ),
        (b"CONNECT site.test HTTP/1.1\r\n\r\n", " 400 "),
        (
            b"GET http://site.test/ HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            " 501 ",
        ),
    ];
    for (request, wanted) in cases {
        let answer = exchange(&proxy, request).await;
        assert!(
            status(&answer).contains(wanted),
            "{:?}: {answer}",
            String::from_utf8_lossy(request)
        );
    }
    // A head with a bare line feed is not a head: no blank line ever arrives, and the wait ends.
    let limits = ProxyLimits {
        request_head: Duration::from_millis(300),
        ..ProxyLimits::default()
    };
    let quick = Proxy::start(&ProxyConfig {
        limits,
        ..config(&upstream)
    })
    .await
    .unwrap();
    let answer = exchange(&quick, b"GET http://site.test/ HTTP/1.1\nHost: x\n\n").await;
    assert!(status(&answer).contains(" 408 "), "{answer}");
    // A client that sends nothing is let go of at the limit.
    let started = Instant::now();
    let answer = exchange(&quick, b"").await;
    assert!(status(&answer).contains(" 408 "), "{answer}");
    assert!(started.elapsed() < Duration::from_secs(4));
    // An oversized head is refused without being read to its end.
    let mut huge = b"GET http://site.test/ HTTP/1.1\r\nX: ".to_vec();
    huge.extend(std::iter::repeat_n(b'a', 40 * 1024));
    // (The browser may see the connection reset before it reads the answer.)
    let answer = exchange(&proxy, &huge).await;
    assert!(
        answer.is_empty() || status(&answer).contains(" 431 "),
        "{answer}"
    );
    assert!(
        upstream.connected().is_empty(),
        "{:?}",
        upstream.connected()
    );
}

#[tokio::test]
async fn the_connection_over_the_limit_waits_then_fails_and_a_freed_one_is_reused() {
    let (held, task) = holder().await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(held);
    upstream.name("site.test", vec![vec![PUBLIC]]);
    let limits = ProxyLimits {
        max_upstream: 2,
        queue_wait: Duration::from_millis(400),
        ..ProxyLimits::default()
    };
    let proxy = Proxy::start(&ProxyConfig {
        limits,
        ..config(&upstream)
    })
    .await
    .unwrap();

    let first = open_tunnel(&proxy, "site.test:443").await;
    let _second = open_tunnel(&proxy, "site.test:443").await;
    let started = Instant::now();
    let answer = exchange(&proxy, &connect_request("site.test:443")).await;
    assert!(status(&answer).contains(" 503 "), "{answer}");
    assert!(
        started.elapsed() >= Duration::from_millis(350),
        "it did not wait: {:?}",
        started.elapsed()
    );
    // Closing one frees its place for the next request.
    drop(first);
    let _third = open_tunnel(&proxy, "site.test:443").await;
    task.abort();
}

#[tokio::test]
async fn an_idle_tunnel_closes_and_traffic_keeps_it_open() {
    let (held, task) = holder().await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(held);
    upstream.name("site.test", vec![vec![PUBLIC]]);
    let limits = ProxyLimits {
        idle: Duration::from_millis(400),
        ..ProxyLimits::default()
    };
    let proxy = Proxy::start(&ProxyConfig {
        limits,
        ..config(&upstream)
    })
    .await
    .unwrap();

    // Bytes in either direction restart the clock: this tunnel outlives the limit twice over.
    let mut busy = open_tunnel(&proxy, "site.test:443").await;
    let started = Instant::now();
    for _ in 0..8 {
        busy.write_all(b"x").await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(started.elapsed() >= Duration::from_millis(750));
    // Then it falls silent and is closed by the proxy: the read ends instead of waiting.
    let mut rest = Vec::new();
    let closed = timeout(Duration::from_secs(3), busy.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "an idle tunnel stayed open");

    // One that never carries a byte is closed at the limit too.
    let mut quiet = open_tunnel(&proxy, "site.test:443").await;
    let started = Instant::now();
    let mut rest = Vec::new();
    let closed = timeout(Duration::from_secs(3), quiet.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "an idle tunnel stayed open");
    assert!(started.elapsed() < Duration::from_secs(3));
    task.abort();
}

#[tokio::test]
async fn dropping_the_proxy_closes_what_it_holds() {
    let (held, task) = holder().await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(held);
    upstream.name("site.test", vec![vec![PUBLIC]]);
    let proxy = Proxy::start(&config(&upstream)).await.unwrap();
    let address = proxy.address();
    let mut tunnel = open_tunnel(&proxy, "site.test:443").await;
    drop(proxy);
    let mut rest = Vec::new();
    let closed = timeout(Duration::from_secs(3), tunnel.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "a tunnel outlived the proxy that opened it");
    assert!(
        TcpStream::connect(address).await.is_err(),
        "the proxy still listens"
    );
    task.abort();
}

/// A launcher that starts the browser without the WebRTC policy switches (the browser's own
/// and the headless shell's), for the positive control of the UDP test: without them a page's
/// WebRTC does reach a UDP listener.
#[derive(Debug)]
struct WithoutWebRtcPolicy;

impl Launcher for WithoutWebRtcPolicy {
    fn launch(&self, program: &Path, args: &[OsString], log: File) -> io::Result<Launched> {
        let kept: Vec<OsString> = args
            .iter()
            .filter(|arg| !arg.to_string_lossy().contains("webrtc-ip-handling-policy"))
            .cloned()
            .collect();
        DirectLauncher.launch(program, &kept, log)
    }
}

/// A service whose browser reaches `public.test` (the fixture) through the proxy, and nothing
/// else outside each session's own grants.
fn browser_service(
    program: &Path,
    root: &Path,
    upstream: &Arc<TestUpstream>,
) -> (Arc<BrowserService>, SessionPorts) {
    let mut config = BrowserConfig::new(program.to_path_buf(), root.to_path_buf(), true);
    config.proxy = self::config(upstream);
    let ports = config.preview.clone();
    (BrowserService::new(config), ports)
}

#[tokio::test]
async fn a_page_cannot_reach_a_private_address_by_any_request_type_but_its_preview_loads() {
    let Some(program) = browser_for_tests() else {
        return;
    };
    let preview = Fixture::ok().await;
    let Some((loopback_port, loopback_count, loopback_task)) = counting("127.0.0.1:0").await else {
        panic!("no loopback listener");
    };
    let (other_port, other_count, other_task) = counting("127.0.0.1:0").await.unwrap();
    let v6 = counting("[::1]:0").await;
    let mut targets = vec![
        format!("127.0.0.1:{loopback_port}"),
        format!("127.0.0.1:{other_port}"),
        "10.0.0.1:80".to_string(),
        "169.254.169.254:80".to_string(),
        "[fd00::1]:80".to_string(),
    ];
    if let Some((port, _, _)) = &v6 {
        targets.push(format!("[::1]:{port}"));
    }
    let page = format!(
        "<!doctype html><title>probe</title><body><script>\n\
         const targets = {};\n\
         for (const t of targets) {{\n\
           fetch('http://' + t + '/f', {{mode: 'no-cors'}}).catch(() => {{}});\n\
           const x = new XMLHttpRequest(); x.open('GET', 'http://' + t + '/x');\n\
           x.onerror = () => {{}}; try {{ x.send(); }} catch (e) {{}}\n\
           new Image().src = 'http://' + t + '/i';\n\
           const f = document.createElement('iframe'); f.src = 'http://' + t + '/frame';\n\
           document.body.appendChild(f);\n\
           try {{ new WebSocket('ws://' + t + '/ws'); }} catch (e) {{}}\n\
         }}\n\
         fetch('http://127.0.0.1:{}/own', {{mode: 'no-cors'}}).catch(() => {{}});\n\
         </script></body>",
        serde_json::to_string(&targets).unwrap(),
        preview.port()
    );
    let site = Fixture::serving(&page, "text/html").await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(site.address);
    upstream.name("public.test", vec![vec![PUBLIC]]);

    let root = tempfile::tempdir().unwrap();
    let (service, ports) = browser_service(&program, root.path(), &upstream);
    // The session's own preview is the one exception. Another session's preview port is not:
    // the page's requests to it must reach nothing.
    let _grant = ports.for_session("probe").grant(preview.port());
    let _theirs = ports.for_session("someone-else").grant(other_port);
    // A context of the session's own, whose proxy admits that session's ports only.
    let mut browser = service.open(ProfileMode::Off, "probe").await.unwrap();
    // Before any page: the process's start-up warm-up loads the daemon's own empty page from a
    // loopback port of its own, granted for that moment only. Nothing else is connected to.
    let at_start = upstream.connected();
    for address in &at_start {
        assert!(
            address.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST)
                && ![loopback_port, other_port, preview.port()].contains(&address.port()),
            "the proxy connected to {address} before any page"
        );
    }
    browser
        .open("http://public.test/", false)
        .await
        .expect("the public page loads through the proxy");
    // The requests are made as the page runs and the frames load.
    tokio::time::sleep(Duration::from_millis(2500)).await;

    assert_eq!(
        loopback_count.load(Ordering::SeqCst),
        0,
        "loopback was reached"
    );
    assert_eq!(
        other_count.load(Ordering::SeqCst),
        0,
        "another session's preview port was reached"
    );
    if let Some((_, count, _)) = &v6 {
        assert_eq!(count.load(Ordering::SeqCst), 0, "IPv6 loopback was reached");
    }
    let allowed = [
        SocketAddr::new(PUBLIC, 80),
        SocketAddr::from(([127, 0, 0, 1], preview.port())),
    ];
    // Everything since is the page's: only the public site and the session's own preview.
    for address in &upstream.connected()[at_start.len()..] {
        assert!(
            allowed.contains(address),
            "the proxy connected to {address}"
        );
    }
    // Positive control: the page did run, and its preview request got through.
    assert!(preview.accepted() >= 1, "the preview port was not reached");
    assert!(site.accepted() >= 1);
    drop(browser);
    service.shutdown().await;
    loopback_task.abort();
    other_task.abort();
    if let Some((_, _, task)) = v6 {
        task.abort();
    }
}

/// How many datagrams a page's WebRTC sent to a UDP listener on loopback: the page asks that
/// listener (as a STUN server) to answer its ICE gathering.
async fn datagrams_from_webrtc(program: &Path, launcher: Option<Arc<dyn Launcher>>) -> usize {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let page = format!(
        "<!doctype html><title>rtc</title><script>\n\
         const pc = new RTCPeerConnection({{iceServers: [{{urls: 'stun:127.0.0.1:{port}'}}]}});\n\
         pc.createDataChannel('x');\n\
         pc.createOffer().then(offer => pc.setLocalDescription(offer));\n\
         </script>"
    );
    let site = Fixture::serving(&page, "text/html").await;
    let upstream = Arc::new(TestUpstream::default());
    upstream.public_goes_to(site.address);
    upstream.name("public.test", vec![vec![PUBLIC]]);
    let root = tempfile::tempdir().unwrap();
    let mut browser_config =
        BrowserConfig::new(program.to_path_buf(), root.path().to_path_buf(), true);
    browser_config.proxy = config(&upstream);
    if let Some(launcher) = launcher {
        browser_config.launcher = launcher;
    }
    let service = BrowserService::new(browser_config);
    let mut browser = service.open(ProfileMode::Shared, "rtc").await.unwrap();
    browser.open("http://public.test/", false).await.unwrap();
    let mut buffer = [0_u8; 2048];
    let received = timeout(Duration::from_secs(5), socket.recv_from(&mut buffer)).await;
    let seen = usize::from(matches!(received, Ok(Ok(_))));
    drop(browser);
    service.shutdown().await;
    seen
}

#[tokio::test]
async fn webrtc_sends_no_udp_around_the_proxy_and_would_without_the_flag() {
    let Some(program) = browser_for_tests() else {
        return;
    };
    // Positive control first: without the flag the same page does reach the listener, so a
    // silent listener below means the flag works and not that the page never ran.
    let without = datagrams_from_webrtc(&program, Some(Arc::new(WithoutWebRtcPolicy))).await;
    assert!(
        without >= 1,
        "the control page sent no datagram, so this test could not see a leak"
    );
    let with = datagrams_from_webrtc(&program, None).await;
    assert_eq!(with, 0, "a page's WebRTC sent UDP around the proxy");
}
