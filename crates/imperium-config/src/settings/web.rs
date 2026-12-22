use super::*;

/// Pets (see docs/16-pets.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PetSettings {
    pub enabled: bool,
    /// The pet's id; the first found when unset.
    pub pet: Option<String>,
    /// Folders of Pixel Pets v3 packages, besides `<config>/pets`.
    pub folders: Vec<PathBuf>,
    pub sleep_after_minutes: u64,
    pub fidget: bool,
}

impl Default for PetSettings {
    fn default() -> Self {
        PetSettings {
            enabled: true,
            pet: None,
            folders: Vec::new(),
            sleep_after_minutes: 5,
            fidget: true,
        }
    }
}

/// Web tools (see docs/05-tools-and-isolation.md#built-in-tools).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WebSettings {
    /// Offer `web_fetch` and `web_search` to agents.
    pub enabled: bool,
    /// `none`, `local` (SearXNG run by the daemon), `searxng`, `brave`, `tavily`, `kagi`, or `exa`.
    pub search: String,
    /// A SearXNG instance with the JSON format enabled.
    pub searxng_url: String,
    /// The key for Brave, Tavily, Kagi, or Exa, from the keychain; a provider's own key
    /// below wins over it.
    pub api_key: Option<SecretRef>,
    /// Providers tried in this order after `search` when it is blocked, fails or finds
    /// nothing: names from `local`, `searxng`, `brave`, `tavily`, `kagi`, `exa`. Empty: no fallback.
    pub search_fallback: Vec<String>,
    /// Brave Search API key, from the keychain.
    pub brave_key: Option<SecretRef>,
    /// Tavily key, from the keychain.
    pub tavily_key: Option<SecretRef>,
    /// Kagi Search API token, from the keychain.
    pub kagi_key: Option<SecretRef>,
    /// Exa key, from the keychain.
    pub exa_key: Option<SecretRef>,
    /// When `web_fetch` meets a CAPTCHA or bot-protection challenge, ask the Wayback Machine
    /// for an archived copy of a public page (and say it is archived). Off by default.
    pub archive_fallback: bool,
    /// Domains `web_fetch` may read without asking (subdomains included).
    pub allow_domains: Vec<String>,
    /// How long `web_fetch` reuses a page it has read, in seconds; 0 turns the cache off.
    pub cache_ttl_s: u64,
    /// The most disk the `web_fetch` cache may use, in MB; 0 turns the cache off.
    pub cache_max_mb: u64,
    /// `respect` (refuse pages `robots.txt` disallows) or `off`.
    pub robots: String,
    /// With `respect`, what an unreadable `robots.txt` (a server error, no connection) means:
    /// `allow` (fail open) or `deny` (fail closed).
    pub robots_unreachable: String,
    /// Offer browser tools (Chrome, Chromium, or Edge over CDP).
    pub browser: bool,
    /// The browser to drive; found automatically when empty.
    pub browser_path: Option<PathBuf>,
    /// Run the browser without a window (the desktop app mirrors it either way).
    pub headless: bool,
    /// The folder `browser_download` saves into; empty means a `downloads` folder inside the
    /// session's scratch folder (or its working folder when it has none).
    pub download_dir: Option<PathBuf>,
    /// The largest file `browser_download` saves, in MB; 0 turns downloads off.
    pub download_max_mb: u64,
}

impl Default for WebSettings {
    fn default() -> Self {
        WebSettings {
            enabled: true,
            search: "none".into(),
            searxng_url: String::new(),
            api_key: None,
            search_fallback: Vec::new(),
            brave_key: None,
            tavily_key: None,
            kagi_key: None,
            exa_key: None,
            archive_fallback: false,
            allow_domains: Vec::new(),
            cache_ttl_s: 900,
            cache_max_mb: 50,
            robots: "respect".into(),
            robots_unreachable: "allow".into(),
            browser: true,
            browser_path: None,
            headless: true,
            download_dir: None,
            download_max_mb: 25,
        }
    }
}
