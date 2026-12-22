//! Downloading files, resuming the `.part` a broken download left.

use super::error::{HfError, io};
use super::hub::Hub;
use super::names::{check_path, check_repo, encode};
use super::variants::RepoFile;
use futures_util::StreamExt;
use imperium_api::encoding::hex;
use reqwest::StatusCode;
use reqwest::header::AUTHORIZATION;
use reqwest::header::RANGE;
use sha2::Digest;
use sha2::Sha256;
use std::path::Path;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

impl Hub {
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
    pub(super) async fn get(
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

/// Reads the first `len` bytes of an interrupted download into `hasher`.
pub(super) async fn hash_prefix(part: &Path, len: u64, hasher: &mut Sha256) -> Result<(), HfError> {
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
