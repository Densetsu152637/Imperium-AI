//! KV-cache layouts read from Hub GGUF headers, and the estimates built from them.

use super::*;

/// What one GGUF header on the Hub says about the KV cache, kept by the file's content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Layout {
    pub(super) shape: Option<KvShape>,
    /// A mixture-of-experts model's experts, as a share of the tensor bytes.
    #[serde(default)]
    pub(super) experts: Option<imperium_local::suggest::ExpertShare>,
    /// The context the model was trained for.
    pub(super) trained: Option<u64>,
    /// Why there is no shape.
    pub(super) reason: Option<String>,
}

/// The context length a Hub variant's KV cache is reported at: the trained context, at most
/// [`DEFAULT_KV_CONTEXT`] (the client works out others from the per-token figures).
pub(crate) const DEFAULT_KV_CONTEXT: u32 = 8192;

pub(super) fn kv_context(trained: Option<u64>) -> u32 {
    trained
        .and_then(|trained| u32::try_from(trained).ok())
        .filter(|trained| *trained > 0)
        .map_or(DEFAULT_KV_CONTEXT, |trained| {
            trained.min(DEFAULT_KV_CONTEXT)
        })
}

/// A KV estimate in the protocol's terms, for an `hf_files` variant or a `models.local` row.
#[derive(Debug, Clone, Default)]
pub(crate) struct Kv {
    pub(super) bytes: Option<u64>,
    pub(super) context: Option<u32>,
    pub(super) per_token: Option<KvBytesPerToken>,
    pub(super) window: Option<u32>,
    pub(super) window_per_token: Option<KvBytesPerToken>,
    pub(super) estimate: Option<KvEstimate>,
    reason: Option<String>,
    /// [`imperium_local::planner::overhead_terms`]: the base and the bytes per token.
    overhead: Option<(u64, u64)>,
}

impl Kv {
    /// The cache of `shape` at `context` tokens (f16), with the per-token figures.
    pub(crate) fn of(shape: &KvShape, context: u32) -> Kv {
        let per = |pick: fn((u64, u64)) -> u64| {
            let [f16, q8_0, q4_0] = CacheType::ALL.map(|cache| pick(shape.bytes_per_token(cache)));
            KvBytesPerToken { f16, q8_0, q4_0 }
        };
        let windowed = shape.window.is_some() && shape.window_elements > 0;
        Kv {
            bytes: Some(shape.bytes(u64::from(context), CacheType::F16)),
            context: Some(context),
            per_token: Some(per(|(full, _)| full)),
            window: shape
                .window
                .filter(|_| windowed)
                .map(|window| u32::try_from(window).unwrap_or(u32::MAX)),
            window_per_token: windowed.then(|| per(|(_, window)| window)),
            estimate: Some(if shape.exact {
                KvEstimate::Exact
            } else {
                KvEstimate::Estimate
            }),
            reason: shape.note.clone(),
            overhead: imperium_local::planner::overhead_terms(shape.embedding, shape.vocab),
        }
    }

    /// No estimate, and why.
    pub(crate) fn unknown(reason: String) -> Kv {
        Kv {
            reason: Some(reason),
            ..Kv::default()
        }
    }

    /// The estimate for a local model's header at its planned context.
    pub(crate) fn of_local(info: &imperium_local::gguf::GgufInfo, context: u32) -> Kv {
        if info.ncm.is_some() {
            return Kv::unknown("an NCM model sizes its own cache".into());
        }
        let mut kv = match KvShape::from_gguf(info) {
            Ok(shape) => Kv::of(&shape, context.max(1)),
            Err(why) => Kv::unknown(why),
        };
        kv.overhead =
            imperium_local::planner::overhead_terms(info.embedding_length, info.vocab_size);
        kv
    }

    pub(super) fn fill_variant(self, row: &mut HfVariant) {
        row.overhead_base_bytes = self.overhead.map(|(base, _)| base);
        row.overhead_bytes_per_token = self.overhead.map(|(_, per_token)| per_token);
        row.kv_bytes = self.bytes;
        row.kv_context = self.context;
        row.kv_bytes_per_token = self.per_token;
        row.kv_window = self.window;
        row.kv_window_bytes_per_token = self.window_per_token;
        row.kv_estimate = self.estimate;
        row.kv_reason = self.reason;
    }

    /// Writes the estimate's figures into a local model row.
    pub(crate) fn fill_row(self, row: &mut LocalModelRow) {
        row.overhead_base_bytes = self.overhead.map(|(base, _)| base);
        row.overhead_bytes_per_token = self.overhead.map(|(_, per_token)| per_token);
        row.kv_bytes = self.bytes;
        row.kv_context = self.context;
        row.kv_bytes_per_token = self.per_token;
        row.kv_window = self.window;
        row.kv_window_bytes_per_token = self.window_per_token;
        row.kv_estimate = self.estimate;
        row.kv_reason = self.reason;
    }
}

/// The KV layout of a GGUF file on the Hub: from the data folder's record when the file (by
/// its SHA-256 in the listing, which changes with its content) was read before, else from its
/// header with `Range` requests, then recorded. A file with no SHA-256 is read each time. A
/// refusal (no token, terms not accepted) and a failed request are not recorded.
pub(super) async fn layout(
    state: &Arc<DaemonState>,
    hub: &Hub,
    repo: &str,
    revision: &str,
    file: &RepoFile,
) -> Result<Layout, imperium_local::hf::HeaderError> {
    // `#2`: records since the experts were read too.
    let key = file.sha256.as_ref().map(|sha| format!("{repo}@{sha}#2"));
    let downloads = state.downloads();
    if let Some(key) = &key
        && let Some(known) = downloads.layout(state, key)
    {
        return Ok(known);
    }
    let found = match hub.gguf_header(repo, revision, &file.path).await {
        Ok(info) => {
            let experts = imperium_local::suggest::ExpertShare::of_info(&info);
            match KvShape::from_gguf(&info) {
                Ok(shape) => Layout {
                    shape: Some(shape),
                    experts,
                    trained: info.context_length,
                    reason: None,
                },
                Err(why) => Layout {
                    shape: None,
                    experts,
                    trained: info.context_length,
                    reason: Some(why),
                },
            }
        }
        // What came back is not a readable header: that will not change for this content.
        Err(imperium_local::hf::HeaderError::Read(why)) => Layout {
            shape: None,
            experts: None,
            trained: None,
            reason: Some(why),
        },
        Err(error) => return Err(error),
    };
    if let Some(key) = key {
        downloads.remember_layout(state, key, found.clone());
    }
    Ok(found)
}

impl Downloads {
    fn layouts_path(state: &DaemonState) -> std::path::PathBuf {
        state.data_dir().join(LAYOUTS)
    }

    /// A recorded layout.
    fn layout(&self, state: &DaemonState, key: &str) -> Option<Layout> {
        let mut layouts = self.layouts.lock().unwrap_or_else(PoisonError::into_inner);
        let layouts = layouts.get_or_insert_with(|| {
            std::fs::read(Self::layouts_path(state))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        });
        layouts.get(key).cloned()
    }

    /// Records a layout and writes the record (the oldest keys go past [`MAX_LAYOUTS`]; keys
    /// sort by repository, so which go is arbitrary but bounded).
    fn remember_layout(&self, state: &DaemonState, key: String, layout: Layout) {
        let mut layouts = self.layouts.lock().unwrap_or_else(PoisonError::into_inner);
        let layouts = layouts.get_or_insert_with(Default::default);
        layouts.insert(key.clone(), layout);
        while layouts.len() > MAX_LAYOUTS {
            let Some(drop) = layouts.keys().find(|k| **k != key).cloned() else {
                break;
            };
            layouts.remove(&drop);
        }
        let path = Self::layouts_path(state);
        let written = serde_json::to_vec(&*layouts)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                let staged = path.with_extension("json.tmp");
                std::fs::write(&staged, text)?;
                std::fs::rename(&staged, &path)
            });
        if let Err(error) = written {
            tracing::warn!(%error, "could not record a model's KV layout");
        }
    }
}
