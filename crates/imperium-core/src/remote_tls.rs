//! The remote TLS listener (docs/02-architecture.md#remote-tls-listener): JSON-RPC on `/rpc` over
//! TLS 1.3, for clients on other computers that hold the remote token. Off unless
//! `remote.tls.listen` is set.
//!
//! - **Token.** The secret `remote.tls.token_secret` (the directory store on a server, the user's
//!   secret store elsewhere), at least 32 bytes, or the listener does not start. Once TLS is up it
//!   is the first thing checked, in constant time, before any failure counter is looked at and
//!   before any WebSocket frame. It is separate from the per-launch local token.
//! - **Certificate.** The operator's PEM certificate and key from the secrets
//!   `remote.tls.cert_secret` and `remote.tls.key_secret`, or else a P-256 key and self-signed
//!   certificate made once under `<data>/tls/` (key readable by its owner only) and kept. The pin
//!   is `sha256/<base64>` of the certificate's SubjectPublicKeyInfo.
//! - **Paths.** Only `/rpc`; any other path is 404 after authentication and 401 before it.
//! - **Admission.** [`admission`] decides who gets a handshake, which unauthenticated connection
//!   to evict, and when a failed token's 401 is sent.
//!
//! A connection here has no peer process, so the calls the daemon takes only from its local
//! socket are refused, and on a server the desktop-only ones answer `-32010`, as over loopback.

pub mod admission;

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use imperium_config::{RemoteTlsInfo, RemoteTlsSettings, SecretStore};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tower_service::Service;

use crate::tls_listener::{self, TlsServer};
use crate::{AccessToken, Connection, DaemonState};
pub use admission::{Action, Admission, AdmissionParams, Id};

/// The shortest remote token accepted, in bytes.
pub const MIN_TOKEN_BYTES: usize = 32;

/// The only path served.
const RPC_PATH: &str = "/rpc";

/// Why the listener did not start. No variant holds a secret's value.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("remote.tls.listen = {0:?} is not an address and port such as 127.0.0.1:7443")]
    InvalidListen(String),
    #[error(
        "remote.tls.listen = {0} is not a loopback address; set remote.tls.allow_non_loopback = true to listen there"
    )]
    NotLoopback(SocketAddr),
    #[error(
        "no remote token: store at least 32 random bytes as the secret `{0}` (for the server image, the Docker secret file of that name)"
    )]
    NoToken(String),
    #[error(
        "the remote token in the secret `{0}` is shorter than 32 bytes; store at least 32 random bytes"
    )]
    ShortToken(String),
    #[error("could not read the secret `{name}`: {reason}")]
    Secret { name: String, reason: String },
    #[error(
        "only one of the secrets `{present}` and `{missing}` is stored: give both the certificate and its key, or neither to use a generated one"
    )]
    HalfCertificate { present: String, missing: String },
    #[error("the operator certificate in the secrets `{cert}` and `{key}` is not usable: {reason}")]
    OperatorCertificate {
        cert: String,
        key: String,
        reason: String,
    },
    #[error(
        "the listener's key file {0} is accessible to other users or is not a plain file; make it mode 0600 (or delete it to make a new key, which changes the pin)"
    )]
    LooseKey(PathBuf),
    #[error("the generated certificate: {0}")]
    Certificate(#[from] tls_listener::TlsError),
    #[error("could not listen on {address}: {source}")]
    Bind {
        address: SocketAddr,
        source: std::io::Error,
    },
}

/// The running listener. Dropping it stops accepting; connections already authenticated run on.
#[derive(Debug)]
pub struct RemoteTls {
    address: SocketAddr,
    pin: String,
    tasks: Vec<JoinHandle<()>>,
}

impl RemoteTls {
    /// The address it listens on.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// The certificate's pin, `sha256/<base64>`, which clients are given.
    pub fn pin(&self) -> &str {
        &self.pin
    }
}

impl Drop for RemoteTls {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Starts the listener when `remote.tls.listen` is set, with the documented bounds. `Ok(None)`
/// when it is not set. A refusal is logged with its reason (never a secret) and returned.
pub async fn start(daemon: &Arc<DaemonState>) -> Result<Option<RemoteTls>, StartError> {
    start_with(daemon, AdmissionParams::default()).await
}

/// [`start`] with other bounds, for tests.
pub async fn start_with(
    daemon: &Arc<DaemonState>,
    params: AdmissionParams,
) -> Result<Option<RemoteTls>, StartError> {
    let settings = daemon.settings();
    let config = &settings.remote.tls;
    let Some(listen) = config.listen.as_deref() else {
        return Ok(None);
    };
    let started = open(daemon, config, listen, params).await;
    match &started {
        Ok(listener) => tracing::info!(
            address = %listener.address,
            pin = %listener.pin,
            "the remote TLS listener is on: clients need the remote token and this pin"
        ),
        Err(error) => tracing::error!(%error, "the remote TLS listener is off"),
    }
    started.map(Some)
}

async fn open(
    daemon: &Arc<DaemonState>,
    config: &RemoteTlsSettings,
    listen: &str,
    params: AdmissionParams,
) -> Result<RemoteTls, StartError> {
    let address: SocketAddr = listen
        .trim()
        .parse()
        .map_err(|_| StartError::InvalidListen(listen.to_string()))?;
    if !address.ip().is_loopback() && !config.allow_non_loopback {
        return Err(StartError::NotLoopback(address));
    }
    let token = remote_token(daemon.secrets().as_ref(), config)?;
    let dir = daemon.data_dir().join("tls");
    let certificate = certificate(daemon.secrets().as_ref(), config, &dir, address)?;
    let pin = certificate.pin();
    let listener = TcpListener::bind(address)
        .await
        .map_err(|source| StartError::Bind { address, source })?;
    let bound = listener
        .local_addr()
        .map_err(|source| StartError::Bind { address, source })?;
    if bound.ip().is_loopback() {
        imperium_tools::hide_loopback_port(bound.port());
    }
    write_info(daemon.data_dir(), bound, &pin);

    let mut seed = [0u8; 8];
    // A predictable seed would only let an attacker guess whom eviction picks.
    if getrandom::fill(&mut seed).is_err() {
        seed = u64::from(std::process::id())
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .to_le_bytes();
    }
    let shared = Arc::new(Shared {
        admission: Mutex::new(Admission::new(params, u64::from_le_bytes(seed))),
        started: tokio::time::Instant::now(),
        phases: Mutex::new(HashMap::new()),
        wake: Notify::new(),
    });
    let context = Arc::new(ListenerContext {
        daemon: Arc::clone(daemon),
        token,
        certificate,
        header_timeout: params.preauth_timeout,
    });
    let ticker = tokio::spawn(run_ticker(Arc::clone(&shared)));
    let accepter = tokio::spawn(accept_loop(listener, shared, context));
    Ok(RemoteTls {
        address: bound,
        pin,
        tasks: vec![accepter, ticker],
    })
}

/// The remote token, refused when missing or shorter than [`MIN_TOKEN_BYTES`].
fn remote_token(
    secrets: &dyn SecretStore,
    config: &RemoteTlsSettings,
) -> Result<AccessToken, StartError> {
    let name = config.token_secret.as_str().to_string();
    let token = secrets
        .load(&config.token_secret)
        .map_err(|error| StartError::Secret {
            name: name.clone(),
            reason: error.to_string(),
        })?
        .ok_or_else(|| StartError::NoToken(name.clone()))?;
    if token.len() < MIN_TOKEN_BYTES {
        return Err(StartError::ShortToken(name));
    }
    Ok(AccessToken::from(token))
}

/// The certificate the listener presents.
enum Certificate {
    /// Made and kept under `<data>/tls/`.
    Generated(Arc<TlsServer>),
    /// The operator's, from the secret store.
    Operator { acceptor: TlsAcceptor, pin: String },
}

impl Certificate {
    fn acceptor(&self) -> TlsAcceptor {
        match self {
            Certificate::Generated(server) => server.acceptor(),
            Certificate::Operator { acceptor, .. } => acceptor.clone(),
        }
    }

    fn pin(&self) -> String {
        match self {
            Certificate::Generated(server) => server.spki_pin(),
            Certificate::Operator { pin, .. } => pin.clone(),
        }
    }
}

fn certificate(
    secrets: &dyn SecretStore,
    config: &RemoteTlsSettings,
    dir: &Path,
    address: SocketAddr,
) -> Result<Certificate, StartError> {
    let load = |name: &imperium_config::SecretName| {
        secrets.load(name).map_err(|error| StartError::Secret {
            name: name.as_str().to_string(),
            reason: error.to_string(),
        })
    };
    let (cert_name, key_name) = (&config.cert_secret, &config.key_secret);
    match (load(cert_name)?, load(key_name)?) {
        (Some(cert), Some(key)) => {
            let (acceptor, pin) = tls_listener::acceptor_from_pem(cert.as_bytes(), key.as_bytes())
                .map_err(|error| StartError::OperatorCertificate {
                    cert: cert_name.as_str().to_string(),
                    key: key_name.as_str().to_string(),
                    reason: error.to_string(),
                })?;
            Ok(Certificate::Operator { acceptor, pin })
        }
        (None, None) => {
            check_key_file(&dir.join("key.pem"))?;
            let server = crate::phone::open_tls(dir.to_path_buf(), address)?;
            if let tls_listener::Opened::NewKey { replaced: true } = server.opened() {
                tracing::warn!(
                    pin = %server.spki_pin(),
                    "the remote listener's key file no longer held a key, so a new key was made: every client must be given the new pin"
                );
            }
            Ok(Certificate::Generated(Arc::new(server)))
        }
        (Some(_), None) => Err(StartError::HalfCertificate {
            present: cert_name.as_str().to_string(),
            missing: key_name.as_str().to_string(),
        }),
        (None, Some(_)) => Err(StartError::HalfCertificate {
            present: key_name.as_str().to_string(),
            missing: cert_name.as_str().to_string(),
        }),
    }
}

/// Refuses a kept key that another user could read, or that is not a plain file (a link could
/// point the daemon at someone else's key). A missing file is fine: one is made, mode 0600.
#[cfg(unix)]
fn check_key_file(path: &Path) -> Result<(), StartError> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() || meta.permissions().mode() & 0o077 != 0 => {
            Err(StartError::LooseKey(path.to_path_buf()))
        }
        _ => Ok(()),
    }
}

/// On Windows the key file gets a protected DACL for the current user when it is written.
#[cfg(not(unix))]
fn check_key_file(path: &Path) -> Result<(), StartError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.file_type().is_file() => Err(StartError::LooseKey(path.to_path_buf())),
        _ => Ok(()),
    }
}

/// Records the address and pin for `imperium server info`; nothing secret is in it.
fn write_info(data_dir: &Path, address: SocketAddr, pin: &str) {
    let info = RemoteTlsInfo {
        address: address.to_string(),
        pin: pin.to_string(),
        pid: std::process::id(),
    };
    let written = std::fs::create_dir_all(data_dir.join("tls")).and_then(|()| {
        let text = serde_json::to_vec_pretty(&info).map_err(std::io::Error::other)?;
        std::fs::write(RemoteTlsInfo::file(data_dir), text)
    });
    if let Err(error) = written {
        tracing::warn!(%error, "could not record the remote listener's address and pin for `imperium server info`");
    }
}

/// Where a connection is in admission, as its task sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Queued,
    Admitted,
    Reply,
    Closed,
}

/// Admission and the connections' phases, shared by the accept loop, the ticker and the
/// connections.
struct Shared {
    admission: Mutex<Admission>,
    started: tokio::time::Instant,
    phases: Mutex<HashMap<Id, watch::Sender<Phase>>>,
    /// Wakes the ticker to look at the next deadline again.
    wake: Notify,
}

impl Shared {
    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    fn admission(&self) -> std::sync::MutexGuard<'_, Admission> {
        self.admission
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Carries out `actions` (outside the admission lock).
    fn apply(&self, actions: Vec<Action>) {
        if actions.is_empty() {
            return;
        }
        let mut phases = self.phases.lock().unwrap_or_else(PoisonError::into_inner);
        for action in actions {
            let (id, phase) = match action {
                Action::Admit(id) => (id, Phase::Admitted),
                Action::Reply(id) => (id, Phase::Reply),
                Action::Close(id) => (id, Phase::Closed),
            };
            if let Some(sender) = phases.get(&id) {
                sender.send_replace(phase);
            }
            if phase == Phase::Closed {
                phases.remove(&id);
            }
        }
    }

    /// [`Shared::apply`], then has the ticker look at the deadlines again.
    fn apply_and_wake(&self, actions: Vec<Action>) {
        self.apply(actions);
        self.wake.notify_one();
    }
}

/// Holds a connection's place in admission until every holder is gone: the connection's task
/// and, after an upgrade, the WebSocket's.
struct Slot {
    shared: Arc<Shared>,
    id: Id,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.shared
            .phases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
        let actions = self.shared.admission().closed(self.shared.now(), self.id);
        self.shared.apply_and_wake(actions);
    }
}

/// What every connection needs.
struct ListenerContext {
    daemon: Arc<DaemonState>,
    token: AccessToken,
    certificate: Certificate,
    header_timeout: Duration,
}

async fn run_ticker(shared: Arc<Shared>) {
    loop {
        let deadline = shared.admission().next_deadline();
        let sleep = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(shared.started + at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = sleep => {}
            () = shared.wake.notified() => {}
        }
        let actions = shared.admission().tick(shared.now());
        shared.apply(actions);
    }
}

async fn accept_loop(listener: TcpListener, shared: Arc<Shared>, context: Arc<ListenerContext>) {
    let mut next_id: Id = 0;
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of descriptors and the like: back off rather than spin.
                tracing::debug!(%error, "accepting a remote TLS connection failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        next_id += 1;
        let id = next_id;
        let addr = peer.ip().to_canonical();
        let (sender, phase) = watch::channel(Phase::Queued);
        shared
            .phases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, sender);
        let slot = Arc::new(Slot {
            shared: Arc::clone(&shared),
            id,
        });
        tokio::spawn(connection(stream, addr, slot, phase, Arc::clone(&context)));
        let actions = shared.admission().arrive(shared.now(), id, addr);
        shared.apply_and_wake(actions);
    }
}

/// Waits until the phase is `wanted` or [`Phase::Closed`]; `true` for `wanted`.
async fn reach(phase: &mut watch::Receiver<Phase>, wanted: Phase) -> bool {
    match phase
        .wait_for(|now| *now == wanted || *now == Phase::Closed)
        .await
    {
        Ok(now) => *now == wanted,
        Err(_) => false,
    }
}

async fn connection(
    stream: TcpStream,
    addr: IpAddr,
    slot: Arc<Slot>,
    mut phase: watch::Receiver<Phase>,
    context: Arc<ListenerContext>,
) {
    if !reach(&mut phase, Phase::Admitted).await {
        return;
    }
    let mut closed = phase.clone();
    let served = serve_connection(stream, addr, Arc::clone(&slot), phase, context);
    tokio::select! {
        () = served => {}
        _ = closed.wait_for(|now| *now == Phase::Closed) => {}
    }
}

async fn serve_connection(
    stream: TcpStream,
    addr: IpAddr,
    slot: Arc<Slot>,
    phase: watch::Receiver<Phase>,
    context: Arc<ListenerContext>,
) {
    let Ok(stream) = context.certificate.acceptor().accept(stream).await else {
        return;
    };
    let header_timeout = context.header_timeout;
    let service = service_fn(move |request: hyper::Request<Incoming>| {
        let (slot, phase, context) = (Arc::clone(&slot), phase.clone(), Arc::clone(&context));
        async move { Ok::<_, Infallible>(respond(request, addr, slot, phase, context).await) }
    });
    // One request per connection: an upgrade, or a refusal and the end.
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    let _ = connection.await;
}

/// The token first, then the path. A failed token's 401 waits for admission's word.
async fn respond(
    request: hyper::Request<Incoming>,
    addr: IpAddr,
    slot: Arc<Slot>,
    mut phase: watch::Receiver<Phase>,
    context: Arc<ListenerContext>,
) -> Response {
    let shared = Arc::clone(&slot.shared);
    if crate::server::presents_token(request.headers(), &context.token) {
        if !shared.admission().authenticated(slot.id) {
            // Evicted or timed out meanwhile: the connection is being closed.
            return closing(StatusCode::SERVICE_UNAVAILABLE);
        }
        if request.uri().path() != RPC_PATH {
            return closing(StatusCode::NOT_FOUND);
        }
        let mut router = Router::new()
            .route(RPC_PATH, get(upgrade))
            .with_state(Upgrade {
                daemon: Arc::clone(&context.daemon),
                slot,
            });
        return match router.call(request.map(Body::new)).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
    }
    let (delay, actions) = shared.admission().failed(shared.now(), slot.id, addr);
    shared.apply_and_wake(actions);
    if !delay.is_zero() && !reach(&mut phase, Phase::Reply).await {
        // Pushed out of the tarpit: closed unanswered, as the connection's task drops this.
        return std::future::pending().await;
    }
    let mut response = closing(StatusCode::UNAUTHORIZED);
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

/// `status` with `Connection: close`.
fn closing(status: StatusCode) -> Response {
    let mut response = status.into_response();
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

#[derive(Clone)]
struct Upgrade {
    daemon: Arc<DaemonState>,
    slot: Arc<Slot>,
}

/// The WebSocket on `/rpc`: the same JSON-RPC as the local transports, for a connection with no
/// peer process.
async fn upgrade(State(state): State<Upgrade>, ws: WebSocketUpgrade) -> Response {
    let Upgrade { daemon, slot } = state;
    ws.protocols([crate::server::SUBPROTOCOL])
        .on_upgrade(move |socket| async move {
            let announcements = daemon.announcements();
            crate::server::run_connection(socket, Connection::new(daemon), announcements).await;
            // The authenticated slot is held until the WebSocket ends.
            drop(slot);
        })
}
