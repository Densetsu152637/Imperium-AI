//! A daemon and an MCP server (`imperium mcp-serve`) spoken to over its stdio protocol, for the
//! tests of which harness a session starts in and which way the server reaches the daemon.

use std::sync::Arc;
use std::time::Duration;

use imperium_cli::client::{Client, Route};
use imperium_cli::mcp_serve::serve;
use imperium_config::{Config, Layer, Paths, Source};
use imperium_core::{AccessToken, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use imperium_protocol::methods::Peer;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// A model nobody calls (no prompt is sent), under the rules a fresh install has; `ratio`
/// turns `ratio.enabled` on.
pub fn config(ratio: bool) -> String {
    format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [permissions]\nmode = \"ask\"\n[workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [ratio]\nenabled = {ratio}\n"
    )
}

pub fn daemon_with(config: &str, data: &std::path::Path) -> Arc<DaemonState> {
    let settings = Config::from_layers([
        Layer::defaults(),
        Layer::new(Source::User("test".into()), config.parse().unwrap()),
    ])
    .settings()
    .unwrap();
    // An in-memory secret store: a session in a Ratio profile keeps a key in the store.
    DaemonState::with_secrets(
        Paths::under(data),
        settings,
        None,
        Arc::new(imperium_config::MemorySecrets::new()),
    )
}

/// Serves `daemon` on loopback TCP and, with `socket`, on a local socket in `data` too, with
/// one token, as the real daemon does.
pub async fn start_daemon(
    daemon: Arc<DaemonState>,
    data: &std::path::Path,
    socket: bool,
) -> DaemonEndpoint {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let token = AccessToken::generate().unwrap();
    let ipc = socket.then(|| imperium_ipc::Listener::bind(data).unwrap());
    let endpoint = DaemonEndpoint {
        url: format!("ws://{}/rpc", listener.local_addr().unwrap()),
        token: token.as_str().to_string(),
        pid: std::process::id(),
        socket: ipc.as_ref().map(imperium_ipc::Listener::address),
        protocol: PROTOCOL_VERSION,
    };
    if let Some(ipc) = ipc {
        tokio::spawn(imperium_core::serve_ipc(
            ipc,
            token.clone(),
            Arc::clone(&daemon),
            std::future::pending(),
        ));
    }
    tokio::spawn(imperium_core::serve(
        listener,
        token,
        daemon,
        std::future::pending(),
    ));
    endpoint
}

pub fn me() -> Peer {
    Peer {
        name: "imperium-cli".into(),
        version: "0".into(),
    }
}

/// An MCP server connected along `route`, initialized.
pub struct Mcp {
    writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    next_id: u64,
    /// Whether the server's daemon connection runs over the local socket.
    pub on_local_socket: bool,
}

impl Mcp {
    pub async fn start(endpoint: &DaemonEndpoint, route: Route) -> Mcp {
        let client = Client::connect_via(endpoint, me(), route).await.unwrap();
        let on_local_socket = client.on_local_socket();
        let (mine, theirs) = tokio::io::duplex(1 << 20);
        let (theirs_read, theirs_write) = tokio::io::split(theirs);
        tokio::spawn(async move {
            serve(client, BufReader::new(theirs_read), theirs_write)
                .await
                .unwrap();
        });
        let (read, writer) = tokio::io::split(mine);
        let mut mcp = Mcp {
            writer,
            lines: BufReader::new(read).lines(),
            next_id: 1,
            on_local_socket,
        };
        mcp.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "test", "version": "0"}}),
        )
        .await;
        mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        mcp
    }

    async fn send(&mut self, message: Value) {
        self.writer
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let line = tokio::time::timeout(Duration::from_secs(60), self.lines.next_line())
            .await
            .expect("a reply within 60 s")
            .unwrap()
            .expect("the server is still running");
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], id);
        reply
    }

    /// A tool call: whether it failed, and its JSON result.
    pub async fn tool(&mut self, name: &str, arguments: Value) -> (bool, Value) {
        let reply = self
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await;
        let result = &reply["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        (
            result["isError"].as_bool().unwrap(),
            serde_json::from_str(text).unwrap(),
        )
    }

    pub async fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let (failed, value) = self.tool(name, arguments).await;
        assert!(!failed, "{name} failed: {value}");
        value
    }

    /// A tool call that must fail: its error message.
    pub async fn refused(&mut self, name: &str, arguments: Value) -> String {
        let (failed, value) = self.tool(name, arguments).await;
        assert!(failed, "{name} succeeded: {value}");
        value["error"].as_str().unwrap().to_owned()
    }
}

/// The Ratio profile the daemon says session `id` runs (`native` for the native loop).
pub async fn running_profile(endpoint: &DaemonEndpoint, id: &str) -> Option<String> {
    let mut user = Client::connect(endpoint, me()).await.unwrap();
    let listed = user.call_value("session.list", json!({})).await.unwrap();
    let summary = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id)
        .cloned()
        .expect("the session is listed");
    let harness = &summary["harness"];
    (!harness.is_null()).then(|| {
        harness["profile"]
            .as_str()
            .or(harness["name"].as_str())
            .unwrap()
            .to_owned()
    })
}
