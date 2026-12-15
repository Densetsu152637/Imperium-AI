//! Hub queries: repository files, search, model cards and recommendations.

use super::*;

/// `models.hf_files`.
pub(crate) async fn files(
    state: Arc<DaemonState>,
    params: HfFilesParams,
) -> Result<HfFilesResult, ErrorObject> {
    let revision = params
        .revision
        .unwrap_or_else(|| DEFAULT_REVISION.to_string());
    let files = state
        .hub()
        .files(&params.repo, &revision)
        .await
        .map_err(rpc_error)?;
    // The machine's whole memory, as `models.recommend` judges it: a variant's fit does not
    // change with what is loaded or free at the moment.
    let budget = download_budget(&state).await?;
    let variants = imperium_local::hf::variants(&files);
    let hub = state.hub();
    let layouts = read_layouts(&state, &hub, &params.repo, &revision, &variants).await;
    let file_row = |file: &imperium_local::hf::RepoFile| HfFile {
        path: file.path.clone(),
        size_bytes: file.size,
        sha256: file.sha256.clone(),
    };
    Ok(HfFilesResult {
        default: default_variant(&variants).map(|variant| variant.name.clone()),
        variants: variants
            .iter()
            .map(|variant| variant_row(variant, &params.repo, budget, &layouts))
            .collect(),
        projectors: projectors(&files).into_iter().map(file_row).collect(),
        files: files.iter().map(file_row).collect(),
        download_dir: destination(&state, &params.repo).display().to_string(),
        repo: params.repo,
        revision,
    })
}

/// What reading a model's attention layout found: the shape, or why there is none, and the
/// context the model was trained for.
pub(super) type KvRead = (Result<KvShape, String>, Option<u64>);

/// The attention layouts of a repository's variants. The layout is the model's, not the
/// quantisation's: one read serves every GGUF variant and one every safetensors variant.
pub(super) struct Layouts {
    pub(super) gguf: Option<KvRead>,
    pub(super) gguf_experts: Option<imperium_local::suggest::ExpertShare>,
    pub(super) safetensors: Option<KvRead>,
}

/// Reads the layouts: one header (the smallest GGUF's first part) serves every GGUF variant,
/// and config.json the safetensors folder.
async fn read_layouts(
    state: &Arc<DaemonState>,
    hub: &Hub,
    repo: &str,
    revision: &str,
    variants: &[imperium_local::hf::Variant],
) -> Layouts {
    let mut gguf_experts = None;
    let gguf = match variants
        .iter()
        .filter(|variant| variant.weights == Weights::Gguf)
        .min_by_key(|variant| variant.size_bytes())
        .and_then(|variant| variant.files.first())
    {
        Some(first) => Some(match layout(state, hub, repo, revision, first).await {
            Ok(layout) => {
                gguf_experts = layout.experts;
                match layout.shape {
                    Some(shape) => (Ok(shape), layout.trained),
                    None => (Err(layout.reason.unwrap_or_default()), layout.trained),
                }
            }
            Err(error) => (Err(error.to_string()), None),
        }),
        None => None,
    };
    let safetensors = if variants
        .iter()
        .any(|variant| variant.weights == Weights::Safetensors)
    {
        Some(match hub.config(repo, revision).await {
            Ok(config) => {
                let trained = config
                    .get("max_position_embeddings")
                    .or_else(|| config["text_config"].get("max_position_embeddings"))
                    .and_then(serde_json::Value::as_u64);
                (KvShape::from_config(&config), trained)
            }
            Err(error) => (Err(error), None),
        })
    } else {
        None
    };
    Layouts {
        gguf,
        gguf_experts,
        safetensors,
    }
}

/// One variant as `models.hf_files` lists it: its size, KV cache estimate and how it fits the
/// budget.
pub(super) fn variant_row(
    variant: &imperium_local::hf::Variant,
    repo: &str,
    budget: imperium_local::planner::Budget,
    layouts: &Layouts,
) -> HfVariant {
    let shape = match variant.weights {
        Weights::Gguf => layouts.gguf.as_ref(),
        Weights::Safetensors => layouts.safetensors.as_ref(),
    };
    let kv = match shape {
        Some((Ok(shape), trained)) => Kv::of(shape, kv_context(*trained)),
        Some((Err(why), _)) => Kv::unknown(why.clone()),
        None => Kv::unknown("no file to read the attention layout from".into()),
    };
    let context_trained = shape
        .and_then(|(_, trained)| *trained)
        .and_then(|trained| u32::try_from(trained).ok())
        .filter(|trained| *trained > 0);
    let size = variant.size_bytes();
    let experts = match variant.weights {
        Weights::Gguf => layouts.gguf_experts.map(|share| share.experts(size)),
        Weights::Safetensors => None,
    };
    let overhead = match shape {
        Some((Ok(shape), trained)) => shape.overhead(u64::from(kv_context(*trained))),
        _ => imperium_local::planner::RUNTIME_OVERHEAD_BYTES,
    };
    let (fit, cpu_moe_layers) = match kv.bytes {
        Some(kv_bytes) => {
            let (fit, layers) = imperium_local::suggest::fit_moe(
                size,
                kv_bytes,
                overhead,
                variant.weights,
                budget,
                experts.unwrap_or_default(),
            );
            (fit.as_str(), (layers > 0).then_some(layers))
        }
        None => (crate::local::fit(size, variant.weights, budget), None),
    };
    let mut row = HfVariant {
        overhead_base_bytes: None,
        overhead_bytes_per_token: None,
        name: variant.name.clone(),
        runtime: variant.weights.runtime().into(),
        model_id: variant.model_id(repo),
        files: variant.files.iter().map(|file| file.path.clone()).collect(),
        size_bytes: size,
        fit: fit.into(),
        kv_bytes: None,
        kv_context: None,
        kv_bytes_per_token: None,
        kv_window: None,
        kv_window_bytes_per_token: None,
        kv_estimate: None,
        kv_reason: None,
        context_trained,
        cpu_moe_layers,
        expert_bytes: experts.map(|experts| experts.total_bytes()),
        expert_first_layer: experts.map(|experts| experts.first_layer),
        expert_layers: experts.map(|experts| experts.layers),
    };
    kv.fill_variant(&mut row);
    row
}

/// What a model to download is judged against, by `models.hf_files` and `models.recommend`
/// alike: the machine's total VRAM and RAM less the RAM headroom, as if nothing else were
/// loaded ([`imperium_local::planner::Budget::total`]), from a fresh probe.
pub(super) async fn download_budget(
    state: &Arc<DaemonState>,
) -> Result<imperium_local::planner::Budget, ErrorObject> {
    let settings = state.settings();
    tokio::task::spawn_blocking(move || {
        imperium_local::planner::Budget::total(
            &imperium_local::hardware::probe(&settings.hardware),
            settings.runtime.llamacpp.ram_headroom_mb * 1024 * 1024,
        )
    })
    .await
    .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))
}

/// `models.hf_search`.
pub(crate) async fn search(
    state: Arc<DaemonState>,
    params: HfSearchParams,
) -> Result<HfSearchResult, ErrorObject> {
    let library = match params.library.as_deref().map(str::trim) {
        None | Some("" | "gguf") => Weights::Gguf,
        Some("safetensors") => Weights::Safetensors,
        Some(other) => {
            return Err(invalid(format!(
                "library must be gguf or safetensors, not {other:?}"
            )));
        }
    };
    let sort = match params.sort.as_deref() {
        None => SearchSort::Downloads,
        Some(text) => SearchSort::parse(text).ok_or_else(|| {
            invalid(format!(
                "sort must be downloads, likes, trending or updated, not {text:?}"
            ))
        })?,
    };
    let found = state
        .hub()
        .search(&Search {
            query: params.query,
            task: params.task,
            library,
            sort,
            limit: params.limit.unwrap_or(20),
        })
        .await
        .map_err(rpc_error)?;
    Ok(HfSearchResult {
        models: found.into_iter().map(summary_row).collect(),
    })
}

pub(super) fn summary_row(found: imperium_local::hf::ModelSummary) -> HfModelSummary {
    HfModelSummary {
        repo: found.repo,
        author: found.author,
        downloads: found.downloads,
        likes: found.likes,
        gated: found.gated,
        updated: found.updated,
        task: found.task,
        tags: found.tags,
        parameters: found.parameters,
        chat: found.chat,
    }
}

/// `models.hf_card`.
pub(crate) async fn card(
    state: Arc<DaemonState>,
    params: HfCardParams,
) -> Result<HfCardResult, ErrorObject> {
    let revision = params
        .revision
        .unwrap_or_else(|| DEFAULT_REVISION.to_string());
    let card = state
        .hub()
        .card(&params.repo, &revision)
        .await
        .map_err(rpc_error)?;
    Ok(HfCardResult {
        repo: params.repo,
        text: card.text,
        truncated: card.truncated,
    })
}

/// `models.recommend`: curated candidates, then Hub search results that are chat models and
/// that this Hub's token can download, at most [`RECOMMEND_LISTINGS`] listed
/// [`RECOMMEND_PARALLEL`] at a time, ranked by [`imperium_local::suggest::recommend`] against
/// the machine's total memory.
pub(crate) async fn recommend(
    state: Arc<DaemonState>,
    params: ModelRecommendParams,
) -> Result<ModelRecommendResult, ErrorObject> {
    let need = parse_need(params.need.as_deref())?;
    let context = params.context.unwrap_or(8192).clamp(512, 1 << 20);
    let limit = params.limit.unwrap_or(5).clamp(1, 20) as usize;
    let settings = state.settings();
    let budget = download_budget(&state).await?;
    let hub = state.hub();
    let mut skipped = Vec::new();
    let mut wanted = curated_candidates(&settings, need);
    match hub.search(&recommend_search(need)).await {
        Ok(found) => add_found(&mut wanted, &mut skipped, found, need, hub.has_token()),
        Err(error) => skipped.push(format!("the Hub search failed: {error}")),
    }
    // Each candidate's listing, then the header of its smallest GGUF (one `Range` request in
    // most cases): its KV layout replaces the guess from the parameter count, and a refusal
    // there is a repository the token cannot download (a gated one whose terms it has not
    // accepted), which is left out.
    let listed: Vec<(Ranked, Result<(), String>)> = futures_util::stream::iter(
        wanted
            .into_iter()
            .map(|candidate| list_candidate(Arc::clone(&state), hub.clone(), candidate)),
    )
    .buffered(RECOMMEND_PARALLEL)
    .collect()
    .await;
    let mut ranked = Vec::new();
    for (candidate, outcome) in listed {
        match outcome {
            Ok(()) => ranked.push(candidate),
            // A gated repository the token cannot download, a missing one, the network.
            Err(error) => skipped.push(format!("{}: {error}", candidate.repo)),
        }
    }
    let picks = imperium_local::suggest::recommend(&ranked, budget, context, limit);
    Ok(ModelRecommendResult {
        context,
        recommendations: picks
            .into_iter()
            .map(|pick| recommendation_row(pick, context))
            .collect(),
        skipped,
    })
}

/// The need a recommendation is for: chat unless named, and one of the kinds a Hub search can
/// serve.
pub(super) fn parse_need(text: Option<&str>) -> Result<Need, ErrorObject> {
    let need_text = text.unwrap_or("chat");
    match Need::parse(need_text) {
        Some(need @ (Need::Local | Need::Code | Need::Vision | Need::Tools)) => Ok(need),
        _ => Err(invalid(format!(
            "need must be chat, code, vision or tools, not {need_text:?}"
        ))),
    }
}

/// The curated repositories for a need, at most [`RECOMMEND_CURATED`], ahead of any search
/// result.
pub(super) fn curated_candidates(settings: &imperium_config::Settings, need: Need) -> Vec<Ranked> {
    imperium_local::suggest::candidates_for(&settings.models.suggestions, need, None)
        .into_iter()
        .take(RECOMMEND_CURATED)
        .map(|candidate| Ranked {
            experts: None,
            repo: candidate.repo.clone(),
            source: Source::Curated,
            parameters: None,
            updated: None,
            downloads: 0,
            mmproj: candidate.mmproj,
            files: Vec::new(),
            kv: None,
            gated: false,
        })
        .collect()
}

/// The Hub search a need's recommendations draw on.
pub(super) fn recommend_search(need: Need) -> Search {
    Search {
        query: match need {
            Need::Code => Some("coder".into()),
            _ => None,
        },
        task: Some(
            match need {
                Need::Vision => "image-text-to-text",
                _ => "text-generation",
            }
            .into(),
        ),
        library: Weights::Gguf,
        sort: SearchSort::Downloads,
        limit: RECOMMEND_SEARCH,
    }
}

/// Adds the search results that are chat models to `wanted`, up to [`RECOMMEND_LISTINGS`] in
/// all and skipping repositories already there; a gated one is skipped, with a note, when the
/// Hub has no token.
pub(super) fn add_found(
    wanted: &mut Vec<Ranked>,
    skipped: &mut Vec<String>,
    found: Vec<imperium_local::hf::ModelSummary>,
    need: Need,
    has_token: bool,
) {
    for model in found {
        if wanted.len() >= RECOMMEND_LISTINGS {
            break;
        }
        if wanted
            .iter()
            .any(|w| w.repo.eq_ignore_ascii_case(&model.repo))
        {
            continue;
        }
        if !model.chat {
            continue;
        }
        if model.gated && !has_token {
            skipped.push(format!(
                "{}: gated; store a Hugging Face token with `imperium secret set {}` to \
                 consider it",
                model.repo,
                imperium_local::hf::TOKEN_SECRET
            ));
            continue;
        }
        wanted.push(Ranked {
            experts: None,
            repo: model.repo,
            source: Source::Search,
            parameters: model.parameters,
            updated: model.updated,
            downloads: model.downloads,
            mmproj: need == Need::Vision,
            files: Vec::new(),
            kv: None,
            gated: model.gated,
        });
    }
}

/// Lists a candidate's files and reads the KV layout of its smallest GGUF. A repository the
/// token cannot download comes back with its error; an unreadable header leaves the candidate
/// ranked on the guess.
async fn list_candidate(
    state: Arc<DaemonState>,
    hub: Hub,
    mut candidate: Ranked,
) -> (Ranked, Result<(), String>) {
    let files = match hub.files(&candidate.repo, DEFAULT_REVISION).await {
        Ok(files) => files,
        Err(error) => return (candidate, Err(error.to_string())),
    };
    let first = imperium_local::hf::variants(&files)
        .into_iter()
        .filter(|variant| variant.weights == Weights::Gguf)
        .min_by_key(imperium_local::hf::Variant::size_bytes)
        .and_then(|variant| variant.files.first().cloned());
    candidate.files = files;
    if let Some(first) = first {
        match layout(&state, &hub, &candidate.repo, DEFAULT_REVISION, &first).await {
            Ok(layout) => {
                candidate.kv = layout.shape;
                candidate.experts = layout.experts;
            }
            Err(error) if error.no_access() => {
                return (candidate, Err(error.to_string()));
            }
            // Unreadable: rank it on the guess.
            Err(_) => {}
        }
    }
    (candidate, Ok(()))
}

/// One pick as `models.recommend` reports it.
fn recommendation_row(
    pick: imperium_local::suggest::Recommendation,
    context: u32,
) -> ModelRecommendation {
    ModelRecommendation {
        runtime: pick.weights.runtime().into(),
        repo: pick.repo,
        variant: pick.variant,
        model_id: pick.model_id,
        size_bytes: pick.size_bytes,
        fit: pick.fit.as_str().into(),
        cpu_moe_layers: (pick.cpu_moe_layers > 0).then_some(pick.cpu_moe_layers),
        context,
        parameters: pick.parameters,
        source: pick.source.as_str().into(),
        known_publisher: pick.known_publisher,
        reason: pick.reason,
    }
}
