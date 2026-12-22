//! Reading a GGUF header from a repository with `Range` requests.

use super::error::HfError;
use super::hub::{Hub, read_capped};
use super::names::{check_path, check_repo};
use reqwest::StatusCode;

impl Hub {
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

    pub(super) async fn gguf_header_in(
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
pub(super) struct Sparse {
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
