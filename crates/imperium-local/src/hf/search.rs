//! Search requests and the summaries and cards the Hub answers with.

use super::names::check_repo;
use super::variants::Weights;
use reqwest::header::LINK;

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
/// The most of a repository's description read ([`super::Hub::tags`]); a longer one is an error.
pub(super) const MAX_INFO_BYTES: usize = 1024 * 1024;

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
    pub(super) fn hub_key(self) -> &'static str {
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

/// One entry of the Hub's model listing; `None` when it has no usable id.
pub(super) fn summary(entry: &serde_json::Value) -> Option<ModelSummary> {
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

/// The `rel="next"` page of a paginated listing, when it is on the same Hub (so the token is
/// never sent elsewhere).
pub(super) fn next_page(headers: &reqwest::header::HeaderMap, endpoint: &str) -> Option<String> {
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
