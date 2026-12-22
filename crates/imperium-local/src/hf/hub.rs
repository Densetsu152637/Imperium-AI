//! The Hub client: listing, searching and reading small files.

use super::error::HfError;
use super::names::{check_path, check_repo, encode};
use super::search::{
    Card, MAX_CARD_BYTES, MAX_INFO_BYTES, MAX_SEARCH_LIMIT, ModelSummary, Search, next_page,
    summary,
};
use super::variants::{RepoFile, Weights};
use super::{DEFAULT_ENDPOINT, TOKEN_SECRET};
use futures_util::StreamExt;
use imperium_config::SecretStore;
use std::fmt;
use std::time::Duration;

/// A Hub to list and download from. The token is sent as `Authorization: Bearer` and is never
/// logged or shown by `Debug`.
#[derive(Clone)]
pub struct Hub {
    pub(super) http: reqwest::Client,
    pub(super) endpoint: String,
    pub(super) token: Option<String>,
}

impl fmt::Debug for Hub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hub")
            .field("endpoint", &self.endpoint)
            .field("token", &self.token.as_ref().map(|_| "<set>"))
            .finish_non_exhaustive()
    }
}

impl Hub {
    pub fn new(endpoint: impl Into<String>, token: Option<String>) -> Self {
        // A stalled connection fails instead of hanging; the `.part` file lets it resume.
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_default();
        Hub {
            http,
            endpoint: endpoint.into().trim_end_matches('/').to_string(),
            token: token.filter(|token| !token.is_empty()),
        }
    }

    /// The Hub at `HF_ENDPOINT` (or [`DEFAULT_ENDPOINT`]), with a token from `HF_TOKEN` or, when
    /// that is unset or empty, the secret [`TOKEN_SECRET`] in `secrets`.
    pub fn from_env(secrets: &dyn SecretStore) -> Self {
        let endpoint = std::env::var("HF_ENDPOINT")
            .ok()
            .filter(|endpoint| !endpoint.is_empty())
            .unwrap_or_else(|| DEFAULT_ENDPOINT.into());
        let token = std::env::var("HF_TOKEN")
            .ok()
            .filter(|token| !token.is_empty())
            .or_else(|| {
                let name = TOKEN_SECRET.parse().ok()?;
                secrets.load(&name).ok().flatten()
            });
        Hub::new(endpoint, token)
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// Every file in `repo` at `revision`, following the listing's pages.
    pub async fn files(&self, repo: &str, revision: &str) -> Result<Vec<RepoFile>, HfError> {
        check_repo(repo)?;
        let mut url = format!(
            "{}/api/models/{repo}/tree/{}?recursive=true",
            self.endpoint,
            encode(revision)
        );
        let mut files = Vec::new();
        loop {
            let response = self.get(&url, None, repo, revision).await?;
            let next = next_page(response.headers(), &self.endpoint);
            let listing: serde_json::Value =
                response.json().await.map_err(|error| HfError::Listing {
                    repo: repo.into(),
                    message: error.to_string(),
                })?;
            let entries = listing.as_array().ok_or_else(|| HfError::Listing {
                repo: repo.into(),
                message: "expected a list of files".into(),
            })?;
            for entry in entries {
                if entry["type"] != "file" {
                    continue;
                }
                let path = entry["path"].as_str().ok_or_else(|| HfError::Listing {
                    repo: repo.into(),
                    message: "a file has no path".into(),
                })?;
                check_path(repo, path)?;
                let sha256 = entry["lfs"]["oid"]
                    .as_str()
                    .filter(|oid| oid.len() == 64 && oid.bytes().all(|b| b.is_ascii_hexdigit()))
                    .map(str::to_ascii_lowercase);
                files.push(RepoFile {
                    path: path.to_string(),
                    size: entry["size"].as_u64().unwrap_or(0),
                    sha256,
                });
            }
            match next {
                Some(next) => url = next,
                None => break,
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    /// Searches the Hub's models (`/api/models`), with the fields a model browser shows.
    pub async fn search(&self, search: &Search) -> Result<Vec<ModelSummary>, HfError> {
        let library = match search.library {
            Weights::Gguf => "gguf",
            Weights::Safetensors => "safetensors",
        };
        let mut url = format!(
            "{}/api/models?filter={library}&sort={}&direction=-1&limit={}",
            self.endpoint,
            search.sort.hub_key(),
            search.limit.clamp(1, MAX_SEARCH_LIMIT)
        );
        if let Some(query) = search
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
        {
            url.push_str(&format!("&search={}", encode(query)));
        }
        if let Some(task) = search
            .task
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            url.push_str(&format!("&pipeline_tag={}", encode(task)));
        }
        for field in [
            "author",
            "downloads",
            "likes",
            "lastModified",
            "tags",
            "pipeline_tag",
            "gated",
            "gguf",
            "safetensors",
        ] {
            url.push_str(&format!("&expand%5B%5D={field}"));
        }
        let response = self.get(&url, None, SEARCH, "").await?;
        let listing: serde_json::Value =
            response.json().await.map_err(|error| HfError::Listing {
                repo: SEARCH.into(),
                message: error.to_string(),
            })?;
        let entries = listing.as_array().ok_or_else(|| HfError::Listing {
            repo: SEARCH.into(),
            message: "expected a list of models".into(),
        })?;
        Ok(entries.iter().filter_map(summary).collect())
    }

    /// The repository's model card (`README.md`), at most [`MAX_CARD_BYTES`]; empty when it has
    /// none.
    pub async fn card(&self, repo: &str, revision: &str) -> Result<Card, HfError> {
        check_repo(repo)?;
        let url = format!(
            "{}/{repo}/resolve/{}/README.md",
            self.endpoint,
            encode(revision)
        );
        let response = match self.get(&url, None, repo, revision).await {
            Ok(response) => response,
            Err(HfError::NotFound { .. }) => {
                return Ok(Card {
                    text: String::new(),
                    truncated: false,
                });
            }
            Err(error) => return Err(error),
        };
        let (bytes, truncated) = read_capped(response, MAX_CARD_BYTES, &url).await?;
        Ok(Card {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            truncated,
        })
    }

    /// The repository's card tags as the Hub's search reports them (its default branch's). An
    /// answer without a list of tags is an error, never an empty list.
    pub async fn tags(&self, repo: &str) -> Result<Vec<String>, HfError> {
        #[derive(serde::Deserialize)]
        struct Info {
            tags: Vec<String>,
        }
        check_repo(repo)?;
        let url = format!("{}/api/models/{repo}?expand%5B%5D=tags", self.endpoint);
        let response = self.get(&url, None, repo, "main").await?;
        let (bytes, _) = read_capped(response, MAX_INFO_BYTES, &url).await?;
        serde_json::from_slice::<Info>(&bytes)
            .map(|info| info.tags)
            .map_err(|error| HfError::Http {
                url,
                message: format!("no list of tags: {error}"),
            })
    }

    /// The repository's `config.json`, at most 1 MiB.
    pub async fn config(&self, repo: &str, revision: &str) -> Result<serde_json::Value, String> {
        check_repo(repo).map_err(|error| error.to_string())?;
        let url = self.file_url(repo, revision, "config.json");
        let response = self
            .get(&url, None, repo, revision)
            .await
            .map_err(|error| error.to_string())?;
        let (bytes, cut) = read_capped(response, 1024 * 1024, &url)
            .await
            .map_err(|error| error.to_string())?;
        if cut {
            return Err("config.json is larger than 1 MiB".into());
        }
        serde_json::from_slice(&bytes).map_err(|error| format!("config.json: {error}"))
    }

    pub(super) fn file_url(&self, repo: &str, revision: &str, path: &str) -> String {
        format!(
            "{}/{repo}/resolve/{}/{}",
            self.endpoint,
            encode(revision),
            path.split('/').map(encode).collect::<Vec<_>>().join("/")
        )
    }
}

/// What a search's errors name in place of a repository.
pub(super) const SEARCH: &str = "the Hub's model search";

/// Reads at most `cap` bytes of a response body, dropping the rest unread; says whether there
/// was more.
pub(super) async fn read_capped(
    response: reqwest::Response,
    cap: usize,
    url: &str,
) -> Result<(Vec<u8>, bool), HfError> {
    let mut bytes = Vec::new();
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|error| HfError::Http {
            url: url.to_string(),
            message: error.to_string(),
        })?;
        let room = cap - bytes.len();
        if chunk.len() > room {
            bytes.extend_from_slice(&chunk[..room]);
            return Ok((bytes, true));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, false))
}
