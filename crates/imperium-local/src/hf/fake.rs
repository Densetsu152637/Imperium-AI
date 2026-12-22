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
    /// What `/api/models/{owner}/{name}` answers.
    pub info: serde_json::Value,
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
                imperium_api::encoding::hex(&Sha256::digest(body))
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

async fn info(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !authorised(&shared, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let repo = shared.repo.lock().unwrap();
    axum::Json(repo.info.clone()).into_response()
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
        .route("/api/models/{owner}/{name}", get(info))
        .route("/api/models/{owner}/{name}/tree/{revision}", get(tree))
        .route("/{owner}/{name}/resolve/{revision}/{*path}", get(resolve))
        .with_state(Arc::clone(&shared));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, shared)
}
