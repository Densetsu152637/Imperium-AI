//! Hugging Face Hub downloads: listing a repository's files, choosing the ones a runtime needs
//! (a GGUF quantisation for llama.cpp, or a safetensors folder for vLLM), and downloading them
//! with resume and SHA256 checks into `<dir>/<owner>/<repo>/`, where the scanner finds them.

use imperium_api::encoding::hex;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use imperium_config::SecretStore;
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, LINK, RANGE};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::scan::split_part;

/// The public Hub; `HF_ENDPOINT` overrides it, as it does for `huggingface_hub`.
pub const DEFAULT_ENDPOINT: &str = "https://huggingface.co";
/// The quantisation chosen when a request names neither a quantisation nor a file.
pub const DEFAULT_QUANT: &str = "Q4_K_M";
/// The keychain secret read for a token when `HF_TOKEN` is not set.
pub const TOKEN_SECRET: &str = "huggingface";

/// A file in a repository, as the tree listing reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoFile {
    /// Relative to the repository root, with `/` separators.
    pub path: String,
    pub size: u64,
    /// The LFS object id, which is the content's SHA256; small files stored in Git have none.
    pub sha256: Option<String>,
}

/// What a set of files is served by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Weights {
    /// GGUF files, served by llama.cpp.
    #[default]
    Gguf,
    /// A Hugging Face folder of safetensors, served by vLLM.
    Safetensors,
}

impl Weights {
    /// The `[[models.catalog]]` endpoint that serves these weights.
    pub fn runtime(self) -> &'static str {
        match self {
            Weights::Gguf => "llamacpp",
            Weights::Safetensors => "vllm",
        }
    }
}

/// One downloadable model in a repository: a GGUF quantisation (every part of a split set) or
/// the safetensors folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    /// The quantisation, such as `Q4_K_M`, or `safetensors`.
    pub name: String,
    pub weights: Weights,
    pub files: Vec<RepoFile>,
}

impl Variant {
    pub fn size_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }

    /// The id the scanner will give the downloaded model: the GGUF file name without `.gguf`
    /// and the split suffix, or the repository's name for a safetensors folder.
    pub fn model_id(&self, repo: &str) -> String {
        match self.weights {
            Weights::Safetensors => repo.rsplit('/').next().unwrap_or(repo).to_string(),
            Weights::Gguf => {
                let first = self
                    .files
                    .iter()
                    .find(|file| !is_projector(&file.path))
                    .or(self.files.first());
                let stem = first.map_or("", |file| gguf_stem(&file.path));
                split_part(stem)
                    .map_or(stem, |(base, _, _)| base)
                    .to_string()
            }
        }
    }
}

/// What to download from a repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    /// A GGUF quantisation, matched case-insensitively; [`DEFAULT_QUANT`] when neither this
    /// nor `file` is set and the repository has more than one.
    pub quant: Option<String>,
    /// A file by path or name; every part when it belongs to a split set.
    pub file: Option<String>,
    /// Also download the multimodal projector (`mmproj`) of a GGUF repository.
    pub mmproj: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum HfError {
    #[error("{0:?} is not a Hugging Face repository id; use owner/name")]
    InvalidRepo(String),
    #[error(
        "{repo} needs a Hugging Face token (it is gated or private): set HF_TOKEN, or store one with `imperium secret set {TOKEN_SECRET}`"
    )]
    TokenNeeded { repo: String },
    #[error("the Hugging Face token was refused for {repo}; check that it is valid")]
    TokenRefused { repo: String },
    #[error(
        "access to {repo} is restricted: accept its terms at {url} with the account the token belongs to"
    )]
    Forbidden { repo: String, url: String },
    #[error("{repo} at revision {revision} was not found{hint}")]
    NotFound {
        repo: String,
        revision: String,
        hint: &'static str,
    },
    #[error("{url}: {message}")]
    Http { url: String, message: String },
    #[error("the file listing of {repo} could not be read: {message}")]
    Listing { repo: String, message: String },
    #[error("{repo} lists an unsafe file path {path:?}")]
    UnsafePath { repo: String, path: String },
    #[error("{repo} has no GGUF or safetensors weights")]
    NoWeights { repo: String },
    #[error("no GGUF file in {repo} has quantisation {quant}; it has {}", .available.join(", "))]
    NoQuant {
        repo: String,
        quant: String,
        available: Vec<String>,
    },
    #[error("quantisation {quant} matches several file sets in {repo}; pick one with --file: {}", .candidates.join(", "))]
    Ambiguous {
        repo: String,
        quant: String,
        candidates: Vec<String>,
    },
    #[error("{repo} has no file {file:?}")]
    NoFile { repo: String, file: String },
    #[error("{file} is {actual} bytes, expected {expected}")]
    Size {
        file: String,
        expected: u64,
        actual: u64,
    },
    #[error("checksum mismatch for {file}: expected {expected}, got {actual}")]
    Checksum {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
}

fn io(context: &Path) -> impl FnOnce(std::io::Error) -> HfError + '_ {
    move |error| HfError::Io(context.display().to_string(), error)
}

/// Progress through a download, reported after every chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress<'a> {
    /// The file being downloaded, as the repository names it.
    pub file: &'a str,
    pub file_done: u64,
    pub file_total: u64,
    /// Across every file of the download.
    pub done: u64,
    pub total: u64,
}

/// What to search the Hub for ([`Hub::search`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    /// Words in the repository name.
    pub query: Option<String>,
    /// The Hub's `pipeline_tag`, such as `text-generation`.
    pub task: Option<String>,
    /// The library tag the repository must have.
    pub library: Weights,
    pub sort: SearchSort,
    /// At most this many results, 1 to [`MAX_SEARCH_LIMIT`].
    pub limit: u32,
}

/// The most results one search asks for.
pub const MAX_SEARCH_LIMIT: u32 = 100;
/// The most of a model card read ([`Hub::card`]).
pub const MAX_CARD_BYTES: usize = 64 * 1024;

/// How search results are ordered, most first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SearchSort {
    #[default]
    Downloads,
    Likes,
    Trending,
    Updated,
}

impl SearchSort {
    /// Reads `downloads`, `likes`, `trending` or `updated`.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text.trim().to_ascii_lowercase().as_str() {
            "downloads" => SearchSort::Downloads,
            "likes" => SearchSort::Likes,
            "trending" => SearchSort::Trending,
            "updated" | "recent" => SearchSort::Updated,
            _ => return None,
        })
    }

    /// The Hub's name for the order.
    fn hub_key(self) -> &'static str {
        match self {
            SearchSort::Downloads => "downloads",
            SearchSort::Likes => "likes",
            SearchSort::Trending => "trendingScore",
            SearchSort::Updated => "lastModified",
        }
    }
}

/// One repository a search found. Every string is the uploader's text: data, not instructions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSummary {
    pub repo: String,
    pub author: String,
    pub downloads: u64,
    pub likes: u64,
    /// Downloads need a token and accepted terms.
    pub gated: bool,
    /// ISO 8601, as the Hub writes it.
    pub updated: Option<String>,
    pub task: Option<String>,
    pub tags: Vec<String>,
    /// Parameters, from the Hub's reading of the GGUF or safetensors header.
    pub parameters: Option<u64>,
    /// A chat template ships with it, or the Hub tags it conversational.
    pub chat: bool,
}

/// A model card ([`Hub::card`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub text: String,
    pub truncated: bool,
}

/// A Hub to list and download from. The token is sent as `Authorization: Bearer` and is never
/// logged or shown by `Debug`.
#[derive(Clone)]
pub struct Hub {
    http: reqwest::Client,
    endpoint: String,
    token: Option<String>,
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

    /// The header of a GGUF file in the repository, read with HTTP `Range` requests of
    /// [`HEADER_FIRST`] bytes and growing as the reader needs more (arrays of fixed-size values are
    /// skipped without being fetched), never past [`HEADER_CAP`]: the weights are not
    /// downloaded. A server that ignores `Range` has its answer cut at the cap.
    pub async fn gguf_header(
        &self,
        repo: &str,
        revision: &str,
        path: &str,
    ) -> Result<crate::gguf::GgufInfo, HeaderError> {
        self.gguf_header_in(repo, revision, path, HEADER_FIRST, HEADER_CAP)
            .await
    }

    async fn gguf_header_in(
        &self,
        repo: &str,
        revision: &str,
        path: &str,
        first: u64,
        cap: u64,
    ) -> Result<crate::gguf::GgufInfo, HeaderError> {
        check_repo(repo)?;
        check_path(repo, path)?;
        let url = self.file_url(repo, revision, path);
        let mut sparse = Sparse::new(cap);
        // Each request asks for twice the last, from where the parser stopped: a small header
        // costs one request, a large vocabulary a few.
        let mut size = first.max(1);
        loop {
            sparse.position = 0;
            sparse.missing = None;
            let parsed = crate::gguf::read(&mut sparse);
            let Some(at) = sparse.missing.take() else {
                return parsed.map_err(|error| {
                    HeaderError::Read(match error {
                        crate::gguf::GgufError::Io(_) if sparse.past_cap => {
                            format!("the header is larger than the {cap} bytes read")
                        }
                        error => error.to_string(),
                    })
                });
            };
            let wanted = size.min(cap - at);
            size = size.saturating_mul(2);
            let range = format!("bytes={at}-{}", at + wanted - 1);
            let response = self.get(&url, Some(&range), repo, revision).await?;
            if response.status() == StatusCode::PARTIAL_CONTENT {
                let room = usize::try_from(wanted).unwrap_or(usize::MAX);
                let (bytes, _) = read_capped(response, room, &url).await?;
                if (bytes.len() as u64) < wanted {
                    // A short answer is the end of the file.
                    sparse.end = Some(at + bytes.len() as u64);
                }
                sparse.segments.insert(at, bytes);
            } else {
                // The whole file came back: keep what the cap allows, and drop the rest unread.
                let room = usize::try_from(cap).unwrap_or(usize::MAX);
                let (bytes, cut) = read_capped(response, room, &url).await?;
                if !cut {
                    sparse.end = Some(bytes.len() as u64);
                }
                sparse.segments.clear();
                sparse.segments.insert(0, bytes);
            }
        }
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

    fn file_url(&self, repo: &str, revision: &str, path: &str) -> String {
        format!(
            "{}/{repo}/resolve/{}/{}",
            self.endpoint,
            encode(revision),
            path.split('/').map(encode).collect::<Vec<_>>().join("/")
        )
    }

    /// Downloads `files` from `repo` into `dir`, keeping each file's path in the repository.
    /// A file already present with the expected size is kept; a `<file>.part` left by an
    /// interrupted download is resumed. Returns the downloaded paths.
    pub async fn download(
        &self,
        repo: &str,
        revision: &str,
        files: &[RepoFile],
        dir: &Path,
        mut progress: impl FnMut(Progress<'_>) + Send,
    ) -> Result<Vec<PathBuf>, HfError> {
        check_repo(repo)?;
        let total = files.iter().map(|file| file.size).sum();
        let mut done = 0;
        let mut paths = Vec::new();
        for file in files {
            check_path(repo, &file.path)?;
            let target = dir.join(&file.path);
            let present = tokio::fs::metadata(&target)
                .await
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size);
            if !present {
                let url = format!(
                    "{}/{repo}/resolve/{}/{}",
                    self.endpoint,
                    encode(revision),
                    file.path
                        .split('/')
                        .map(encode)
                        .collect::<Vec<_>>()
                        .join("/")
                );
                let before = done;
                self.fetch(repo, revision, &url, file, &target, &mut |file_done| {
                    progress(Progress {
                        file: &file.path,
                        file_done,
                        file_total: file.size,
                        done: before + file_done,
                        total,
                    });
                })
                .await?;
            }
            done += file.size;
            progress(Progress {
                file: &file.path,
                file_done: file.size,
                file_total: file.size,
                done,
                total,
            });
            paths.push(target);
        }
        Ok(paths)
    }

    /// Downloads one file to `<target>.part`, resuming it when present, then checks its size
    /// and checksum and moves it into place.
    async fn fetch(
        &self,
        repo: &str,
        revision: &str,
        url: &str,
        file: &RepoFile,
        target: &Path,
        progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<(), HfError> {
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(io(parent))?;
        }
        let mut part_name = target.file_name().unwrap_or_default().to_os_string();
        part_name.push(".part");
        let part = target.with_file_name(part_name);
        let mut have = tokio::fs::metadata(&part)
            .await
            .map_or(0, |meta| meta.len());
        if have > file.size {
            have = 0;
        }
        let mut hasher = Sha256::new();
        if have > 0 && file.sha256.is_some() {
            hash_prefix(&part, have, &mut hasher).await?;
        }
        if have < file.size || file.size == 0 {
            let range = (have > 0).then(|| format!("bytes={have}-"));
            let response = self.get(url, range.as_deref(), repo, revision).await?;
            let resumed = response.status() == StatusCode::PARTIAL_CONTENT;
            if !resumed {
                // The server sent the whole file (or no range was asked for): start over.
                have = 0;
                hasher = Sha256::new();
            }
            let mut out = tokio::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .append(resumed)
                .truncate(!resumed)
                .open(&part)
                .await
                .map_err(io(&part))?;
            let mut body = response.bytes_stream();
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|error| HfError::Http {
                    url: url.to_string(),
                    message: error.to_string(),
                })?;
                hasher.update(&chunk);
                out.write_all(&chunk).await.map_err(io(&part))?;
                have += chunk.len() as u64;
                progress(have);
            }
            out.flush().await.map_err(io(&part))?;
        }
        if have != file.size {
            // A short body can be resumed; a long one cannot be right.
            if have > file.size {
                let _ = tokio::fs::remove_file(&part).await;
            }
            return Err(HfError::Size {
                file: file.path.clone(),
                expected: file.size,
                actual: have,
            });
        }
        if let Some(expected) = &file.sha256 {
            let actual = hex(&hasher.finalize());
            if &actual != expected {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(HfError::Checksum {
                    file: file.path.clone(),
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        tokio::fs::rename(&part, target).await.map_err(io(target))
    }

    /// Sends a GET with the token, turning refusals into errors that say what to do.
    async fn get(
        &self,
        url: &str,
        range: Option<&str>,
        repo: &str,
        revision: &str,
    ) -> Result<reqwest::Response, HfError> {
        let mut request = self.http.get(url);
        if let Some(token) = &self.token {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(range) = range {
            request = request.header(RANGE, range);
        }
        let response = request.send().await.map_err(|error| HfError::Http {
            url: url.to_string(),
            message: error.to_string(),
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let code = response
            .headers()
            .get("x-error-code")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let not_found = |hint| HfError::NotFound {
            repo: repo.into(),
            revision: revision.into(),
            hint,
        };
        Err(match status {
            // The Hub answers 401 for private repositories and for ones that do not exist.
            StatusCode::UNAUTHORIZED if self.token.is_none() && code == "RepoNotFound" => {
                not_found(" (if it is private, set HF_TOKEN or the huggingface secret)")
            }
            StatusCode::UNAUTHORIZED if self.token.is_none() => {
                HfError::TokenNeeded { repo: repo.into() }
            }
            StatusCode::UNAUTHORIZED => HfError::TokenRefused { repo: repo.into() },
            StatusCode::FORBIDDEN => HfError::Forbidden {
                repo: repo.into(),
                url: format!("{}/{repo}", self.endpoint),
            },
            StatusCode::NOT_FOUND => not_found(""),
            status => HfError::Http {
                url: url.to_string(),
                message: format!("HTTP {status}"),
            },
        })
    }
}

/// Why a GGUF header could not be read from the Hub ([`Hub::gguf_header`]).
#[derive(Debug, thiserror::Error)]
pub enum HeaderError {
    /// The Hub refused or failed the request: access (a token, accepted terms), the network.
    #[error(transparent)]
    Hub(#[from] HfError),
    /// What came back is not a readable header within the cap.
    #[error("{0}")]
    Read(String),
}

impl HeaderError {
    /// The token cannot download from the repository: none, refused, or terms not accepted.
    pub fn no_access(&self) -> bool {
        matches!(
            self,
            HeaderError::Hub(
                HfError::TokenNeeded { .. }
                    | HfError::TokenRefused { .. }
                    | HfError::Forbidden { .. }
            )
        )
    }
}

/// Bytes asked for by the first `Range` request of a GGUF header (each later one asks for twice
/// the last), and the most read in all.
pub const HEADER_FIRST: u64 = 2 * 1024 * 1024;
pub const HEADER_CAP: u64 = 64 * 1024 * 1024;

/// A file read through the byte ranges fetched so far: a read where nothing was fetched notes
/// the position in `missing` and fails, so the caller fetches from there and parses again from
/// the start; a seek past the cap fails, and a read at or past `end` (where the file was found
/// to end) reads nothing.
struct Sparse {
    /// Fetched bytes by the offset they start at.
    segments: std::collections::BTreeMap<u64, Vec<u8>>,
    cap: u64,
    end: Option<u64>,
    position: u64,
    missing: Option<u64>,
    past_cap: bool,
}

impl Sparse {
    fn new(cap: u64) -> Self {
        Sparse {
            segments: std::collections::BTreeMap::new(),
            cap,
            end: None,
            position: 0,
            missing: None,
            past_cap: false,
        }
    }
}

impl std::io::Read for Sparse {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.end.is_some_and(|end| self.position >= end) {
            return Ok(0);
        }
        if self.position >= self.cap {
            // Read as the end of the file: the metadata must end before the cap, and a tensor
            // table that runs past it is left out.
            self.past_cap = true;
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let found = self
            .segments
            .range(..=self.position)
            .next_back()
            .filter(|(start, bytes)| self.position < **start + bytes.len() as u64);
        let Some((start, bytes)) = found else {
            self.missing = Some(self.position);
            return Err(std::io::Error::other("not fetched yet"));
        };
        let offset = usize::try_from(self.position - start).unwrap_or(usize::MAX);
        let count = buffer.len().min(bytes.len() - offset);
        buffer[..count].copy_from_slice(&bytes[offset..offset + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl std::io::Seek for Sparse {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            std::io::SeekFrom::Start(at) => Some(at),
            std::io::SeekFrom::Current(by) => self.position.checked_add_signed(by),
            std::io::SeekFrom::End(_) => None,
        };
        match target {
            Some(at) if at <= self.cap => {
                self.position = at;
                Ok(at)
            }
            _ => {
                self.past_cap = true;
                Err(std::io::Error::other("a seek past the header cap"))
            }
        }
    }
}

/// What a search's errors name in place of a repository.
const SEARCH: &str = "the Hub's model search";

/// Reads at most `cap` bytes of a response body, dropping the rest unread; says whether there
/// was more.
async fn read_capped(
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

/// One entry of the Hub's model listing; `None` when it has no usable id.
fn summary(entry: &serde_json::Value) -> Option<ModelSummary> {
    let repo = entry["id"].as_str().or_else(|| entry["modelId"].as_str())?;
    check_repo(repo).ok()?;
    let text = |key: &str| entry[key].as_str().map(str::to_string);
    let tags: Vec<String> = entry["tags"]
        .as_array()
        .map(|tags| {
            tags.iter()
                .filter_map(|tag| tag.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    // `gated` is false, or `"auto"` / `"manual"` for the kind of approval.
    let gated = match &entry["gated"] {
        serde_json::Value::Bool(gated) => *gated,
        serde_json::Value::String(kind) => !kind.is_empty() && kind != "false",
        _ => false,
    };
    let parameters = entry["gguf"]["total"]
        .as_u64()
        .or_else(|| entry["safetensors"]["total"].as_u64())
        .filter(|total| *total > 0);
    let chat = entry["gguf"]["chat_template"]
        .as_str()
        .is_some_and(|template| !template.is_empty())
        || tags.iter().any(|tag| tag == "conversational");
    Some(ModelSummary {
        repo: repo.to_string(),
        author: text("author")
            .unwrap_or_else(|| repo.split('/').next().unwrap_or_default().to_string()),
        downloads: entry["downloads"].as_u64().unwrap_or(0),
        likes: entry["likes"].as_u64().unwrap_or(0),
        gated,
        updated: text("lastModified"),
        task: text("pipeline_tag"),
        tags,
        parameters,
        chat,
    })
}

/// Reads the first `len` bytes of an interrupted download into `hasher`.
async fn hash_prefix(part: &Path, len: u64, hasher: &mut Sha256) -> Result<(), HfError> {
    let file = tokio::fs::File::open(part).await.map_err(io(part))?;
    let mut reader = file.take(len);
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = reader.read(&mut buffer).await.map_err(io(part))?;
        if read == 0 {
            return Ok(());
        }
        hasher.update(&buffer[..read]);
    }
}

/// The `rel="next"` page of a paginated listing, when it is on the same Hub (so the token is
/// never sent elsewhere).
fn next_page(headers: &reqwest::header::HeaderMap, endpoint: &str) -> Option<String> {
    let link = headers.get(LINK)?.to_str().ok()?;
    link.split(',').find_map(|part| {
        let (target, params) = part.split_once(';')?;
        let target = target.trim().strip_prefix('<')?.strip_suffix('>')?;
        let next = params
            .split(';')
            .any(|param| param.trim().replace(' ', "") == "rel=\"next\"");
        (next && target.starts_with(&format!("{endpoint}/"))).then(|| target.to_string())
    })
}

/// Repository ids are `owner/name`, each of letters, digits, `-`, `_`, and `.`.
fn check_repo(repo: &str) -> Result<(), HfError> {
    let part = |text: &str| {
        !text.is_empty()
            && text != "."
            && text != ".."
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    match repo.split_once('/') {
        Some((owner, name)) if part(owner) && part(name) => Ok(()),
        _ => Err(HfError::InvalidRepo(repo.into())),
    }
}

/// Paths come from the server, so each must stay inside the download folder.
fn check_path(repo: &str, path: &str) -> Result<(), HfError> {
    let safe = !path.is_empty()
        && !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if safe {
        Ok(())
    } else {
        Err(HfError::UnsafePath {
            repo: repo.into(),
            path: path.into(),
        })
    }
}

/// Percent-encodes everything but unreserved characters, so a revision such as `refs/pr/1`
/// stays one path segment.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_gguf(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".gguf")
}

fn gguf_stem(path: &str) -> &str {
    let name = file_name(path);
    &name[..name.len().saturating_sub(".gguf".len())]
}

fn is_projector(path: &str) -> bool {
    file_name(path).to_ascii_lowercase().contains("mmproj")
}

/// Whether a name token is a llama.cpp quantisation, such as `Q4_K_M`, `IQ4_XS`, or `BF16`.
fn is_quant(token: &str) -> bool {
    let token = token.to_ascii_uppercase();
    let numbered = |prefix: &str| {
        token
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    numbered("Q")
        || numbered("IQ")
        || numbered("TQ")
        || token.starts_with("MXFP4")
        || matches!(
            token.as_str(),
            "F16" | "BF16" | "F32" | "FP16" | "FP32" | "FP8"
        )
}

/// The quantisation a GGUF file's name (or, failing that, its folder) shows; the file name
/// itself when neither does.
fn quant_label(path: &str) -> String {
    let stem = gguf_stem(path);
    let stem = split_part(stem).map_or(stem, |(base, _, _)| base);
    let in_name = stem.split(['-', '.']).rev().find(|token| is_quant(token));
    let in_folder = || {
        path.rsplit('/')
            .skip(1)
            .flat_map(|dir| dir.split(['-', '.']).rev())
            .find(|token| is_quant(token))
    };
    in_name.or_else(in_folder).unwrap_or(stem).to_string()
}

/// Files a vLLM folder needs, besides the safetensors themselves.
fn is_vllm_support_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".json")
        || lower.ends_with(".jinja")
        || lower.ends_with(".tiktoken")
        || matches!(
            lower.as_str(),
            "tokenizer.model" | "merges.txt" | "vocab.txt" | "spiece.model"
        )
}

/// The models a repository offers: each GGUF quantisation (split sets as one, projectors left
/// out) in name order, then the safetensors folder when there is one.
pub fn variants(files: &[RepoFile]) -> Vec<Variant> {
    let mut sets: Vec<(String, Variant)> = Vec::new();
    for file in files {
        if !is_gguf(&file.path) || is_projector(&file.path) {
            continue;
        }
        let stem = gguf_stem(&file.path);
        let base = split_part(stem).map_or(stem, |(base, _, _)| base);
        let dir = file.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let key = format!("{dir}/{base}");
        match sets.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, variant)) => variant.files.push(file.clone()),
            None => sets.push((
                key,
                Variant {
                    name: quant_label(&file.path),
                    weights: Weights::Gguf,
                    files: vec![file.clone()],
                },
            )),
        }
    }
    let mut variants: Vec<Variant> = sets.into_iter().map(|(_, variant)| variant).collect();
    variants.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then(a.files[0].path.cmp(&b.files[0].path))
    });

    // Only top-level files: subfolders hold things such as `original/` checkpoints or ONNX.
    let top: Vec<&RepoFile> = files.iter().filter(|f| !f.path.contains('/')).collect();
    let has_config = top.iter().any(|file| file.path == "config.json");
    if has_config && top.iter().any(|file| file.path.ends_with(".safetensors")) {
        variants.push(Variant {
            name: "safetensors".into(),
            weights: Weights::Safetensors,
            files: top
                .into_iter()
                .filter(|file| {
                    file.path.ends_with(".safetensors") || is_vllm_support_file(&file.path)
                })
                .cloned()
                .collect(),
        });
    }
    variants
}

/// Multimodal projectors in a GGUF repository.
pub fn projectors(files: &[RepoFile]) -> Vec<&RepoFile> {
    files
        .iter()
        .filter(|file| is_gguf(&file.path) && is_projector(&file.path))
        .collect()
}

/// The variant a request with no quantisation or file gets: the only one, else
/// [`DEFAULT_QUANT`], else the safetensors folder.
pub fn default_variant(variants: &[Variant]) -> Option<&Variant> {
    if let [only] = variants {
        return Some(only);
    }
    let named = |name: &str| {
        variants
            .iter()
            .find(|variant| variant.name.eq_ignore_ascii_case(name))
    };
    named(DEFAULT_QUANT).or_else(|| named("safetensors"))
}

/// Chooses what to download from `repo`'s `files`. A projector is added to GGUF downloads with
/// `mmproj` (the F16 one when there are several).
pub fn choose(repo: &str, files: &[RepoFile], choice: &Choice) -> Result<Variant, HfError> {
    let variants = variants(files);
    let mut chosen = if let Some(wanted) = &choice.file {
        let matches = |file: &RepoFile| file.path == *wanted || file_name(&file.path) == wanted;
        match variants
            .iter()
            .find(|variant| variant.files.iter().any(matches))
        {
            // A part of a GGUF set brings the whole set; a safetensors file brings just itself.
            Some(variant) if variant.weights == Weights::Gguf => variant.clone(),
            _ => {
                let file =
                    files
                        .iter()
                        .find(|file| matches(file))
                        .ok_or_else(|| HfError::NoFile {
                            repo: repo.into(),
                            file: wanted.clone(),
                        })?;
                Variant {
                    name: file_name(&file.path).to_string(),
                    weights: if is_gguf(&file.path) {
                        Weights::Gguf
                    } else {
                        Weights::Safetensors
                    },
                    files: vec![file.clone()],
                }
            }
        }
    } else {
        let quant = match &choice.quant {
            Some(quant) => quant.as_str(),
            None => match default_variant(&variants) {
                Some(variant) => variant.name.as_str(),
                None if variants.is_empty() => {
                    return Err(HfError::NoWeights { repo: repo.into() });
                }
                None => DEFAULT_QUANT,
            },
        };
        let found: Vec<&Variant> = variants
            .iter()
            .filter(|variant| variant.name.eq_ignore_ascii_case(quant))
            .collect();
        match found.as_slice() {
            [variant] => (*variant).clone(),
            [] if variants.is_empty() => return Err(HfError::NoWeights { repo: repo.into() }),
            [] => {
                return Err(HfError::NoQuant {
                    repo: repo.into(),
                    quant: quant.into(),
                    available: variants
                        .iter()
                        .map(|variant| variant.name.clone())
                        .collect(),
                });
            }
            several => {
                return Err(HfError::Ambiguous {
                    repo: repo.into(),
                    quant: quant.into(),
                    candidates: several
                        .iter()
                        .map(|variant| variant.files[0].path.clone())
                        .collect(),
                });
            }
        }
    };
    if choice.mmproj && chosen.weights == Weights::Gguf {
        let projectors = projectors(files);
        let projector = projectors
            .iter()
            .find(|file| file.path.to_ascii_uppercase().contains("F16"))
            .or(projectors.first());
        if let Some(projector) = projector
            && !chosen.files.contains(projector)
        {
            chosen.files.push((*projector).clone());
        }
    }
    Ok(chosen)
}

#[cfg(test)]
pub(crate) mod fake {
    //! A fake Hub serving a tree listing and file downloads, with `Range` support and an
    //! optional required token.

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::{Path as UrlPath, State};
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use sha2::{Digest, Sha256};

    #[derive(Debug, Default)]
    pub(crate) struct Repo {
        /// Path to contents.
        pub files: BTreeMap<String, Vec<u8>>,
        /// Paths whose listed checksum is wrong, to test the check.
        pub bad_checksums: Vec<String>,
        /// When set, requests without `Bearer <token>` get 401.
        pub token: Option<String>,
        /// Paths whose downloads stop after this many bytes.
        pub truncate_at: BTreeMap<String, usize>,
        /// What `/api/models` answers.
        pub search: Vec<serde_json::Value>,
        /// Ignore `Range` and send whole files, as some servers do.
        pub ignore_ranges: bool,
    }

    #[derive(Debug, Default)]
    pub(crate) struct Shared {
        pub repo: Mutex<Repo>,
        /// Range headers seen, by path.
        pub ranges: Mutex<Vec<(String, Option<String>)>>,
        /// Query strings of searches.
        pub searches: Mutex<Vec<String>>,
    }

    fn authorised(shared: &Shared, headers: &HeaderMap) -> bool {
        let repo = shared.repo.lock().unwrap();
        repo.token.as_ref().is_none_or(|token| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                == Some(format!("Bearer {token}").as_str())
        })
    }

    async fn tree(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Response {
        if !authorised(&shared, &headers) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let repo = shared.repo.lock().unwrap();
        let entries: Vec<serde_json::Value> = repo
            .files
            .iter()
            .map(|(path, body)| {
                let oid = if repo.bad_checksums.contains(path) {
                    "0".repeat(64)
                } else {
                    super::hex(&Sha256::digest(body))
                };
                serde_json::json!({
                    "type": "file", "path": path, "size": body.len(), "oid": "git",
                    "lfs": {"oid": oid, "size": body.len(), "pointerSize": 130}
                })
            })
            .chain([serde_json::json!({"type": "directory", "path": "sub", "size": 0})])
            .collect();
        axum::Json(entries).into_response()
    }

    async fn search(
        State(shared): State<Arc<Shared>>,
        axum::extract::RawQuery(query): axum::extract::RawQuery,
        headers: HeaderMap,
    ) -> Response {
        if !authorised(&shared, &headers) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        shared
            .searches
            .lock()
            .unwrap()
            .push(query.unwrap_or_default());
        let repo = shared.repo.lock().unwrap();
        axum::Json(repo.search.clone()).into_response()
    }

    async fn resolve(
        State(shared): State<Arc<Shared>>,
        UrlPath((_owner, _name, _revision, path)): UrlPath<(String, String, String, String)>,
        headers: HeaderMap,
    ) -> Response {
        if !authorised(&shared, &headers) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let range = headers
            .get(header::RANGE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        shared
            .ranges
            .lock()
            .unwrap()
            .push((path.clone(), range.clone()));
        let repo = shared.repo.lock().unwrap();
        let Some(body) = repo.files.get(&path) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut body = body.clone();
        // `bytes=<start>-` or `bytes=<start>-<end>` (inclusive).
        let (start, end) = range
            .as_deref()
            .filter(|_| !repo.ignore_ranges)
            .and_then(|range| range.strip_prefix("bytes="))
            .and_then(|range| range.split_once('-'))
            .map_or((None, None), |(start, end)| {
                (start.parse::<usize>().ok(), end.parse::<usize>().ok())
            });
        if let Some(cut) = repo.truncate_at.get(&path) {
            body.truncate(*cut);
        }
        match start {
            Some(start) if start <= body.len() => {
                let end = end.map_or(body.len(), |end| (end + 1).min(body.len()));
                (StatusCode::PARTIAL_CONTENT, body[start..end].to_vec()).into_response()
            }
            _ => body.into_response(),
        }
    }

    /// Serves `repo` at a local address; returns the endpoint and the shared state.
    pub(crate) async fn serve(repo: Repo) -> (String, Arc<Shared>) {
        let shared = Arc::new(Shared {
            repo: Mutex::new(repo),
            ranges: Mutex::default(),
            searches: Mutex::default(),
        });
        let app = Router::new()
            .route("/api/models", get(search))
            .route("/api/models/{owner}/{name}/tree/{revision}", get(tree))
            .route("/{owner}/{name}/resolve/{revision}/{*path}", get(resolve))
            .with_state(Arc::clone(&shared));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (url, shared)
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Repo, serve};
    use super::*;

    fn file(path: &str, size: u64) -> RepoFile {
        RepoFile {
            path: path.into(),
            size,
            sha256: None,
        }
    }

    fn repo(files: &[(&str, &[u8])]) -> Repo {
        Repo {
            files: files
                .iter()
                .map(|(path, body)| (path.to_string(), body.to_vec()))
                .collect(),
            ..Repo::default()
        }
    }

    #[test]
    fn quantisations_are_read_from_names_and_folders() {
        assert_eq!(quant_label("Qwen3-8B-Q4_K_M.gguf"), "Q4_K_M");
        assert_eq!(quant_label("phi-2.q8_0.gguf"), "q8_0");
        assert_eq!(quant_label("Llama-3.2-1B-UD-IQ2_XXS.gguf"), "IQ2_XXS");
        assert_eq!(quant_label("big-BF16-00001-of-00002.gguf"), "BF16");
        assert_eq!(quant_label("Q6_K/model-00001-of-00003.gguf"), "Q6_K");
        assert_eq!(quant_label("gpt-oss-20b-mxfp4.gguf"), "mxfp4");
        assert_eq!(quant_label("plain.gguf"), "plain");
    }

    #[test]
    fn gguf_repos_offer_each_quant_once_with_split_sets_together() {
        let files = [
            file("README.md", 10),
            file("Model-Q4_K_M.gguf", 400),
            file("Model-Q8_0-00001-of-00002.gguf", 500),
            file("Model-Q8_0-00002-of-00002.gguf", 300),
            file("mmproj-Model-F16.gguf", 50),
            file("mmproj-Model-Q8_0.gguf", 30),
        ];
        let variants = variants(&files);
        let names: Vec<_> = variants.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["Q4_K_M", "Q8_0"]);
        assert_eq!(variants[1].size_bytes(), 800);
        assert_eq!(variants[1].model_id("o/r"), "Model-Q8_0");
        assert_eq!(projectors(&files).len(), 2);

        // No choice means Q4_K_M; quants match regardless of case; projectors only on request.
        let chosen = choose("o/r", &files, &Choice::default()).unwrap();
        assert_eq!(chosen.files, [file("Model-Q4_K_M.gguf", 400)]);
        let chosen = choose(
            "o/r",
            &files,
            &Choice {
                quant: Some("q8_0".into()),
                mmproj: true,
                ..Choice::default()
            },
        )
        .unwrap();
        let paths: Vec<_> = chosen.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "Model-Q8_0-00001-of-00002.gguf",
                "Model-Q8_0-00002-of-00002.gguf",
                "mmproj-Model-F16.gguf"
            ]
        );
        // Naming one part brings the whole set.
        let by_file = Choice {
            file: Some("Model-Q8_0-00002-of-00002.gguf".into()),
            ..Choice::default()
        };
        assert_eq!(choose("o/r", &files, &by_file).unwrap().files.len(), 2);

        let missing = Choice {
            quant: Some("Q2_K".into()),
            ..Choice::default()
        };
        let error = choose("o/r", &files, &missing).unwrap_err();
        assert!(matches!(error, HfError::NoQuant { .. }), "{error}");
        assert!(error.to_string().contains("Q4_K_M, Q8_0"), "{error}");
    }

    #[test]
    fn a_single_gguf_is_the_default_whatever_its_quant() {
        let files = [file("tiny-F16.gguf", 10)];
        assert_eq!(
            choose("o/r", &files, &Choice::default()).unwrap().name,
            "F16"
        );
    }

    #[test]
    fn safetensors_repos_take_weights_config_and_tokenizer_only() {
        let files = [
            file("config.json", 1),
            file("generation_config.json", 1),
            file("model-00001-of-00002.safetensors", 100),
            file("model-00002-of-00002.safetensors", 100),
            file("model.safetensors.index.json", 1),
            file("tokenizer.json", 1),
            file("tokenizer.model", 1),
            file("pytorch_model.bin", 200),
            file("original/consolidated.00.pth", 200),
            file("README.md", 1),
        ];
        let chosen = choose("Qwen/Qwen3-8B", &files, &Choice::default()).unwrap();
        assert_eq!(chosen.weights, Weights::Safetensors);
        assert_eq!(chosen.model_id("Qwen/Qwen3-8B"), "Qwen3-8B");
        let paths: Vec<_> = chosen.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "config.json",
                "generation_config.json",
                "model-00001-of-00002.safetensors",
                "model-00002-of-00002.safetensors",
                "model.safetensors.index.json",
                "tokenizer.json",
                "tokenizer.model"
            ]
        );
        let error = choose("o/r", &[file("README.md", 1)], &Choice::default()).unwrap_err();
        assert!(matches!(error, HfError::NoWeights { .. }), "{error}");
    }

    #[test]
    fn repo_ids_and_paths_are_checked() {
        assert!(check_repo("Qwen/Qwen3-8B-GGUF").is_ok());
        for bad in ["qwen", "a/b/c", "../x", "a/..", "a b/c", "/x"] {
            assert!(check_repo(bad).is_err(), "{bad}");
        }
        for bad in ["../x.gguf", "a//b", "C:/x", "a\\b", "/abs", "a/./b"] {
            assert!(check_path("o/r", bad).is_err(), "{bad}");
        }
        assert_eq!(encode("refs/pr/1"), "refs%2Fpr%2F1");
    }

    #[test]
    fn the_token_never_shows_in_debug_output() {
        let hub = Hub::new("http://x", Some("hf_secret".into()));
        assert!(!format!("{hub:?}").contains("hf_secret"));
    }

    #[tokio::test]
    async fn lists_and_downloads_a_split_gguf_with_checksums() {
        let part1 = crate::gguf::fixture::llama("M");
        let part2 = vec![2u8; 1000];
        let (url, _) = serve(repo(&[
            ("M-Q4_K_M-00001-of-00002.gguf", &part1),
            ("M-Q4_K_M-00002-of-00002.gguf", &part2),
            ("M-Q8_0.gguf", b"eight"),
        ]))
        .await;
        let hub = Hub::new(&url, None);
        let files = hub.files("o/r", "main").await.unwrap();
        assert_eq!(files.len(), 3, "directories are left out");
        assert!(files.iter().all(|file| file.sha256.is_some()));
        let chosen = choose("o/r", &files, &Choice::default()).unwrap();
        assert_eq!(chosen.files.len(), 2);

        let dir = tempfile::tempdir().unwrap();
        let mut seen = Vec::new();
        let paths = hub
            .download("o/r", "main", &chosen.files, dir.path(), |p| {
                seen.push((p.file.to_string(), p.done, p.total));
            })
            .await
            .unwrap();
        assert_eq!(std::fs::read(&paths[0]).unwrap(), part1);
        assert_eq!(std::fs::read(&paths[1]).unwrap(), part2);
        let total = (part1.len() + part2.len()) as u64;
        assert_eq!(seen.last().unwrap().1, total);
        assert!(
            seen.iter()
                .all(|(_, done, all)| done <= all && *all == total)
        );
        // The scanner finds the set as one model, under the id the variant predicted.
        let scan = crate::scan::scan(&[dir.path().to_path_buf()]);
        assert_eq!(scan.models.len(), 1, "{:?}", scan.skipped);
        assert_eq!(scan.models[0].parts, 2);
        assert_eq!(scan.models[0].id, chosen.model_id("o/r"));
    }

    #[tokio::test]
    async fn interrupted_downloads_resume_from_the_part_file() {
        let body: Vec<u8> = (0..5000u32).map(|n| (n % 251) as u8).collect();
        let mut fake = repo(&[("m-Q4_K_M.gguf", &body)]);
        fake.truncate_at.insert("m-Q4_K_M.gguf".into(), 2000);
        let (url, shared) = serve(fake).await;
        let hub = Hub::new(&url, None);
        let files = hub.files("o/r", "main").await.unwrap();
        let dir = tempfile::tempdir().unwrap();

        let error = hub
            .download("o/r", "main", &files, dir.path(), |_| {})
            .await
            .unwrap_err();
        assert!(
            matches!(error, HfError::Size { actual: 2000, .. }),
            "{error}"
        );
        let part = dir.path().join("m-Q4_K_M.gguf.part");
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 2000);

        shared.repo.lock().unwrap().truncate_at.clear();
        let paths = hub
            .download("o/r", "main", &files, dir.path(), |_| {})
            .await
            .unwrap();
        assert_eq!(std::fs::read(&paths[0]).unwrap(), body);
        assert!(!part.exists());
        let ranges = shared.ranges.lock().unwrap();
        assert_eq!(ranges[0].1, None);
        assert_eq!(ranges[1].1.as_deref(), Some("bytes=2000-"));
    }

    #[tokio::test]
    async fn checksum_mismatches_are_rejected_and_nothing_is_left_behind() {
        let mut fake = repo(&[("m-Q4_K_M.gguf", b"tampered weights")]);
        fake.bad_checksums.push("m-Q4_K_M.gguf".into());
        let (url, _) = serve(fake).await;
        let hub = Hub::new(&url, None);
        let files = hub.files("o/r", "main").await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let error = hub
            .download("o/r", "main", &files, dir.path(), |_| {})
            .await
            .unwrap_err();
        assert!(matches!(error, HfError::Checksum { .. }), "{error}");
        assert!(!dir.path().join("m-Q4_K_M.gguf").exists());
        assert!(!dir.path().join("m-Q4_K_M.gguf.part").exists());
    }

    #[tokio::test]
    async fn searches_ask_for_the_fields_shown_and_read_them() {
        let mut fake = repo(&[]);
        fake.search = vec![
            serde_json::json!({
                "id": "acme/Chat-7B-GGUF", "author": "acme", "downloads": 1200, "likes": 30,
                "gated": false, "lastModified": "2026-11-01T00:00:00.000Z",
                "pipeline_tag": "text-generation", "tags": ["gguf", "conversational"],
                "gguf": {"total": 7_000_000_000u64, "architecture": "llama"}
            }),
            serde_json::json!({
                "id": "acme/Locked-GGUF", "downloads": 5, "likes": 0, "gated": "manual",
                "tags": ["gguf"], "safetensors": {"total": 3_000_000_000u64}
            }),
            serde_json::json!({"id": "../escape"}),
            serde_json::json!({"id": "acme/Templated", "gguf": {"chat_template": "{{ x }}"}}),
        ];
        let (url, shared) = serve(fake).await;
        let hub = Hub::new(&url, None);
        let found = hub
            .search(&Search {
                query: Some("chat 7b".into()),
                task: Some("text-generation".into()),
                library: Weights::Gguf,
                sort: SearchSort::Trending,
                limit: 500,
            })
            .await
            .unwrap();
        assert_eq!(found.len(), 3, "an unsafe id is dropped: {found:?}");
        assert_eq!(found[0].repo, "acme/Chat-7B-GGUF");
        assert_eq!(found[0].parameters, Some(7_000_000_000));
        assert!(found[0].chat && !found[0].gated);
        assert_eq!(
            found[0].updated.as_deref(),
            Some("2026-11-01T00:00:00.000Z")
        );
        assert_eq!(
            found[1].author, "acme",
            "the owner when the Hub names no author"
        );
        assert!(found[1].gated && !found[1].chat);
        assert_eq!(found[1].parameters, Some(3_000_000_000));
        assert!(found[2].chat, "a chat template makes a chat model");
        let query = shared.searches.lock().unwrap()[0].clone();
        for part in [
            "filter=gguf",
            "sort=trendingScore",
            "limit=100",
            "search=chat%207b",
            "pipeline_tag=text-generation",
            "expand%5B%5D=gated",
            "expand%5B%5D=gguf",
        ] {
            assert!(query.contains(part), "{part} in {query}");
        }
    }

    #[tokio::test]
    async fn model_cards_are_capped_and_a_missing_one_is_empty() {
        let long = "x".repeat(MAX_CARD_BYTES + 10);
        let (url, _) = serve(repo(&[("README.md", long.as_bytes())])).await;
        let card = Hub::new(&url, None).card("o/r", "main").await.unwrap();
        assert_eq!(card.text.len(), MAX_CARD_BYTES);
        assert!(card.truncated);
        let (url, _) = serve(repo(&[])).await;
        let card = Hub::new(&url, None).card("o/r", "main").await.unwrap();
        assert_eq!((card.text.as_str(), card.truncated), ("", false));
    }

    /// A header with a large array of numbers (skipped by seeking) and a vocabulary (read)
    /// before the architecture's fields, followed by "weights".
    fn big_header() -> Vec<u8> {
        use crate::gguf::fixture::{V, header};
        let numbers: Vec<i32> = (0..20_000).collect();
        let words: Vec<String> = (0..300).map(|n| format!("token{n}")).collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let mut bytes = header(&[
            ("general.architecture", V::Str("llama")),
            ("tokenizer.ggml.token_type", V::I32Array(&numbers)),
            ("tokenizer.ggml.tokens", V::StrArray(&words)),
            ("llama.block_count", V::U32(32)),
            ("llama.embedding_length", V::U32(4096)),
            ("llama.attention.head_count", V::U32(32)),
            ("llama.attention.head_count_kv", V::U32(8)),
        ]);
        bytes.extend(vec![7u8; 200_000]);
        bytes
    }

    #[tokio::test]
    async fn a_gguf_header_is_read_with_ranges_and_arrays_are_skipped() {
        let body = big_header();
        let (url, shared) = serve(repo(&[("m-Q4_K_M.gguf", &body)])).await;
        let hub = Hub::new(&url, None);
        let info = hub
            .gguf_header_in("o/r", "main", "m-Q4_K_M.gguf", 1024, 1 << 20)
            .await
            .unwrap();
        assert_eq!((info.block_count, info.head_count_kv), (Some(32), Some(8)));
        assert_eq!(info.vocab_size, Some(300));
        let ranges = shared.ranges.lock().unwrap();
        assert!(ranges.len() > 1, "the header is larger than one chunk");
        // The 80 kB array of numbers and the weights were not fetched: far fewer chunks than
        // the 275 of the file.
        assert!(ranges.len() < 20, "{} ranges", ranges.len());
        assert_eq!(ranges[0].1.as_deref(), Some("bytes=0-1023"));
    }

    #[tokio::test]
    async fn a_tensor_table_past_the_first_range_is_read_for_the_experts() {
        use crate::gguf::fixture::{V, with_tensors};
        let words: Vec<String> = (0..300).map(|n| format!("token{n}")).collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let pairs = [
            ("general.architecture", V::Str("qwen3moe")),
            ("tokenizer.ggml.tokens", V::StrArray(&words)),
            ("qwen3moe.block_count", V::U32(2)),
        ];
        let tensors: [(&str, &[u64], u32); 3] = [
            ("blk.0.ffn_up_exps.weight", &[512, 256, 8], 12),
            ("blk.1.ffn_up_exps.weight", &[512, 256, 8], 12),
            ("output.weight", &[512, 1024], 1),
        ];
        let mut body = with_tensors(&pairs, &tensors);
        assert!(body.len() > 2048, "the table starts past the first range");
        body.extend(vec![0u8; 100_000]);
        let (url, shared) = serve(repo(&[("m.gguf", &body)])).await;
        let info = Hub::new(&url, None)
            .gguf_header_in("o/r", "main", "m.gguf", 1024, 1 << 20)
            .await
            .unwrap();
        let layer = 512 * 256 * 8 / 256 * 144;
        assert_eq!(info.expert_layer_bytes, vec![layer, layer]);
        assert!(shared.ranges.lock().unwrap().len() > 1);
    }

    #[tokio::test]
    async fn a_header_under_the_first_range_costs_one_request() {
        let (url, shared) = serve(repo(&[("m.gguf", &big_header())])).await;
        let info = Hub::new(&url, None)
            .gguf_header("o/r", "main", "m.gguf")
            .await
            .unwrap();
        assert_eq!(info.block_count, Some(32));
        let ranges = shared.ranges.lock().unwrap();
        assert_eq!(ranges.len(), 1, "{ranges:?}");
        assert_eq!(
            ranges[0].1.as_deref(),
            Some(format!("bytes=0-{}", HEADER_FIRST - 1).as_str())
        );
    }

    #[tokio::test]
    async fn a_server_that_ignores_ranges_is_cut_at_the_cap() {
        let body = big_header();
        let mut fake = repo(&[("m.gguf", &body)]);
        fake.ignore_ranges = true;
        let (url, shared) = serve(fake).await;
        let hub = Hub::new(&url, None);
        let info = hub
            .gguf_header_in("o/r", "main", "m.gguf", 1024, 1 << 20)
            .await
            .unwrap();
        assert_eq!(info.block_count, Some(32));
        assert_eq!(
            shared.ranges.lock().unwrap().len(),
            1,
            "one whole answer is enough"
        );
        // A cap smaller than the header: an error, not a hang or a full download.
        let error = hub
            .gguf_header_in("o/r", "main", "m.gguf", 1024, 4096)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("larger than"), "{error}");
        let error = hub
            .gguf_header_in("o/r", "main", "missing.gguf", 1024, 4096)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("not found"), "{error}");
    }

    #[tokio::test]
    async fn a_header_the_token_cannot_read_says_so() {
        let mut fake = repo(&[("m.gguf", &big_header())]);
        fake.token = Some("hf_good".into());
        let (url, _) = serve(fake).await;
        let error = Hub::new(&url, None)
            .gguf_header("o/r", "main", "m.gguf")
            .await
            .unwrap_err();
        assert!(error.no_access(), "{error}");
        let read = Hub::new(&url, Some("hf_good".into()))
            .gguf_header("o/r", "main", "m.gguf")
            .await
            .unwrap();
        assert_eq!(read.block_count, Some(32));
    }

    #[tokio::test]
    async fn gated_repos_ask_for_a_token_and_accept_one() {
        let mut fake = repo(&[("m-Q4_K_M.gguf", b"weights")]);
        fake.token = Some("hf_good".into());
        let (url, _) = serve(fake).await;

        let error = Hub::new(&url, None).files("o/r", "main").await.unwrap_err();
        assert!(matches!(error, HfError::TokenNeeded { .. }), "{error}");
        assert!(error.to_string().contains("HF_TOKEN"), "{error}");

        let error = Hub::new(&url, Some("hf_bad".into()))
            .files("o/r", "main")
            .await
            .unwrap_err();
        assert!(matches!(error, HfError::TokenRefused { .. }), "{error}");
        assert!(!error.to_string().contains("hf_bad"));

        let hub = Hub::new(&url, Some("hf_good".into()));
        let files = hub.files("o/r", "main").await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        hub.download("o/r", "main", &files, dir.path(), |_| {})
            .await
            .unwrap();
        assert!(dir.path().join("m-Q4_K_M.gguf").is_file());
    }
}
