use super::*;

/// The phone listener (see docs/15-mobile-and-remote.md). Off unless `bind` is set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct PhoneSettings {
    /// Address to serve phones on, such as `127.0.0.1:7681`. Without `allow_lan` the listener
    /// speaks plain HTTP and WebSocket, so only a loopback address is accepted; reach it from a
    /// phone through an encrypting proxy such as `tailscale serve`.
    #[serde(default)]
    pub bind: Option<String>,
    /// Allows a `bind` that other computers can reach, and makes the listener serve HTTPS and WSS
    /// only, with a self-signed certificate whose fingerprint `imperium phone pair` prints. Risky
    /// on a shared network: a phone must accept the certificate warning, so compare the
    /// fingerprint first.
    #[serde(default)]
    pub allow_lan: bool,
    /// The `wss://` or `https://` address phones reach this computer at, for `imperium phone
    /// pair --qr` without `--url`. Unset, the listener's own address is used.
    #[serde(default)]
    pub public_url: Option<String>,
}

/// `[remote]`: how clients on other computers reach the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RemoteSettings {
    pub tls: RemoteTlsSettings,
}

/// `[remote.tls]`: the remote TLS listener (docs/02-architecture.md#remote-tls-listener). Off
/// unless `listen` is set. Read only from the user's own `config.toml` and the environment.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RemoteTlsSettings {
    /// The address to listen on (`ip:port`); unset, the listener is off. Refused unless it is a
    /// loopback address or `allow_non_loopback` is set.
    pub listen: Option<String>,
    /// Allows a `listen` address that is not loopback.
    pub allow_non_loopback: bool,
    /// The secret holding the token a client presents; one shorter than 32 bytes is refused.
    pub token_secret: SecretName,
    /// The secret holding the operator's PEM certificate (with its chain).
    pub cert_secret: SecretName,
    /// The secret holding the operator's PEM private key.
    pub key_secret: SecretName,
}

/// What the daemon records when it starts the remote TLS listener, for `imperium server info`:
/// where it listens and the pin clients are given. Nothing secret.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RemoteTlsInfo {
    pub address: String,
    /// `sha256/<base64>` of the certificate's SubjectPublicKeyInfo.
    pub pin: String,
    /// The daemon that wrote it.
    pub pid: u32,
}

impl RemoteTlsInfo {
    /// The file it is kept in under the data folder, beside a generated certificate.
    pub fn file(data_dir: &Path) -> PathBuf {
        data_dir.join("tls").join("listener.json")
    }
}

/// The default name of the remote listener's token secret.
pub const REMOTE_TOKEN_SECRET: &str = "imperium-remote-token";

impl Default for RemoteTlsSettings {
    fn default() -> Self {
        let name = |name: &str| name.parse().expect("a valid, unreserved secret name");
        RemoteTlsSettings {
            listen: None,
            allow_non_loopback: false,
            token_secret: name(REMOTE_TOKEN_SECRET),
            cert_secret: name("imperium-tls-cert"),
            key_secret: name("imperium-tls-key"),
        }
    }
}

/// Servers the daemon offers to other programs, beside its JSON-RPC socket.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ApiSettings {
    pub openai_compatible: OpenAiApiSettings,
}

/// The OpenAI-compatible local API server (see docs/04-models-and-routing.md). Off unless
/// `enabled`. Requests need the API token kept in the secret store, never in this file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct OpenAiApiSettings {
    pub enabled: bool,
    /// 0 until a free port is chosen the first time the server is enabled.
    pub port: u16,
    /// The address to listen on; refused unless it is a loopback address or `allow_lan` is set.
    pub bind: String,
    /// Allows a `bind` that is not loopback.
    pub allow_lan: bool,
    /// Most calls in flight at once; the next is refused with `429`. At least 1.
    pub max_concurrent: u32,
    /// Specs of hosted models the server also offers; a model is never offered unless it is
    /// local or listed here.
    pub expose: Vec<String>,
}

impl Default for OpenAiApiSettings {
    fn default() -> Self {
        OpenAiApiSettings {
            enabled: false,
            port: 0,
            bind: "127.0.0.1".into(),
            allow_lan: false,
            max_concurrent: 4,
            expose: Vec::new(),
        }
    }
}

impl OpenAiApiSettings {
    /// The address `bind` listens on: an IP address (or `localhost`), and a loopback one unless
    /// `allow_lan`. The one check of `bind` and `allow_lan`, for `config.set`, `api.set` and
    /// the server itself.
    pub fn listen_ip(bind: &str, allow_lan: bool) -> Result<std::net::IpAddr, String> {
        use std::net::{IpAddr, Ipv4Addr};
        let bind = bind.trim();
        let ip = if bind.eq_ignore_ascii_case("localhost") {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            bind.parse::<IpAddr>().map_err(|_| {
                format!(
                    "api.openai_compatible.bind {bind:?} is not an IP address such as 127.0.0.1"
                )
            })?
        };
        if !ip.is_loopback() && !allow_lan {
            return Err(format!(
                "refusing to listen on {ip}: the API serves your models to anyone who has its \
                 token, so it stays on this computer unless api.openai_compatible.allow_lan is set"
            ));
        }
        Ok(ip)
    }

    /// Each exposed spec must be a hosted row of the model table: that is the opt-in being made.
    pub fn check_expose(expose: &[String], models: &ModelSettings) -> Result<(), String> {
        for spec in expose {
            let row = models
                .catalog
                .iter()
                .find(|entry| &entry.spec == spec)
                .ok_or_else(|| format!("{spec} is not a row of the model table"))?;
            let (endpoint, _) = row.spec.split_once(':').unwrap_or((&row.spec, ""));
            if crate::is_local_endpoint(endpoint) {
                return Err(format!(
                    "{spec} is a local model; local models are served without being listed"
                ));
            }
        }
        Ok(())
    }
}

/// The check of a `llama-server` the user names (`runtime.llamacpp.custom_path`): an absolute
/// path to a file on this machine whose name looks like a llama.cpp server. A filesystem check,
/// so it runs when the value is written, never when the settings load.
pub fn check_llama_server(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !path.is_file() {
        return Err(format!(
            "{} is not a file on this machine; choose the llama-server executable",
            path.display()
        ));
    }
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !name.contains("llama-server") && !name.contains("server") {
        return Err(format!(
            "{} does not look like llama-server; choose the llama-server executable from a \
             llama.cpp build",
            path.display()
        ));
    }
    Ok(())
}
