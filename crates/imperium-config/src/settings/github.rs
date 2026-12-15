use super::*;

/// GitHub watching and auto-fix (see docs/14-projects-and-automation.md#github-auto-fix).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
pub struct GithubSettings {
    #[serde(default)]
    pub watch: Vec<GithubWatch>,
    #[serde(default)]
    pub autofix: AutofixSettings,
    /// Ids of environments whose sessions keep `gh`'s login: their commands keep `GH_TOKEN`,
    /// `GITHUB_TOKEN` and `GH_CONFIG_DIR`, and the OS sandbox does not hide `gh`'s config folder.
    /// Empty (the default) for every other environment (docs/14, "GitHub auto-fix").
    #[serde(default)]
    pub session_gh: Vec<String>,
    #[serde(default)]
    pub automerge: AutomergeSettings,
    /// Where the daemon gets its GitHub token: `gh` (the `gh` login, then `GH_TOKEN` or
    /// `GITHUB_TOKEN`; the default) or `secret` (the secret `github.token`, which the server image
    /// sets). Read from the user's own config and the environment only.
    #[serde(default)]
    pub token_source: GithubTokenSource,
}

/// `github.token_source`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GithubTokenSource {
    /// `gh auth token`, then `GH_TOKEN` or `GITHUB_TOKEN`.
    #[default]
    Gh,
    /// The secret named [`GITHUB_TOKEN_SECRET`].
    Secret,
}

/// The secret `github.token_source = "secret"` reads.
pub const GITHUB_TOKEN_SECRET: &str = "github.token";

/// `[secrets]`: which store holds secrets (see docs/10-configuration.md#directory-secrets).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SecretsSettings {
    /// `auto` (today's behaviour) or `directory` (read-only files, as Docker secrets).
    pub store: SecretsStore,
    /// The folder of the `directory` store.
    pub directory: PathBuf,
}

impl Default for SecretsSettings {
    fn default() -> Self {
        SecretsSettings {
            store: SecretsStore::Auto,
            directory: PathBuf::from("/run/secrets"),
        }
    }
}

/// `secrets.store`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretsStore {
    /// The OS keychain, or the encrypted file where there is none.
    #[default]
    Auto,
    /// One read-only file per secret in [`SecretsSettings::directory`].
    Directory,
}

/// `[github.automerge]`: whether the desktop app may ask GitHub to auto-merge a pull request, and
/// which merge method it offers first. Neither key turns auto-merge on for anything: only the
/// user's switch in the desktop app does. Read from the user's own config only (a project's
/// `.imperium` files are never merged as settings).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct AutomergeSettings {
    /// `false` refuses every request to turn auto-merge on.
    pub allowed: bool,
    /// `squash`, `merge` or `rebase`: preselected when the repository allows it.
    pub default_method: String,
}

impl Default for AutomergeSettings {
    fn default() -> Self {
        AutomergeSettings {
            allowed: true,
            default_method: "squash".into(),
        }
    }
}

/// One `[[github.watch]]` entry: a repository and the local clone fixes are made from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct GithubWatch {
    /// `owner/name`.
    pub repo: String,
    /// A local clone whose `origin` is the repository.
    pub project: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct AutofixSettings {
    pub enabled: bool,
    /// `ask` (default): pushes wait for approval; `auto` pushes without asking.
    pub push: String,
    pub max_attempts_per_pr: u32,
    pub poll_s: u64,
    /// Model for fix sessions; defaults to `models.default`.
    pub model: Option<String>,
    /// Which kinds of wake exist at all: `fix_ci`, `address_review`, `resolve_conflicts`. A pull
    /// request's own auto-fix switch then turns them on for that pull request; a wake needs
    /// both.
    pub responders: Vec<String>,
    /// `ask` (default): a reply to a review thread waits until the user approved its exact
    /// text; `auto` posts it without asking.
    pub comment: String,
    /// Replies the daemon posts per pull request per hour; more are held.
    pub comment_replies_per_hour: u32,
    /// What auto-fix wakes may spend per local day, in US dollars, counted over the model calls
    /// of their turns (models with prices only); `0` is no limit.
    pub budget_usd_per_day: f64,
}

impl Default for AutofixSettings {
    fn default() -> Self {
        AutofixSettings {
            enabled: false,
            push: "ask".into(),
            max_attempts_per_pr: 3,
            poll_s: 120,
            model: None,
            responders: vec![
                "fix_ci".into(),
                "address_review".into(),
                "resolve_conflicts".into(),
            ],
            comment: "ask".into(),
            comment_replies_per_hour: 6,
            budget_usd_per_day: 0.0,
        }
    }
}
