//! The files of a repository grouped into model variants, and the choice among them.

use super::DEFAULT_QUANT;
use super::error::HfError;
use crate::scan::split_part;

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

pub(super) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(super) fn is_gguf(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".gguf")
}

pub(super) fn gguf_stem(path: &str) -> &str {
    let name = file_name(path);
    &name[..name.len().saturating_sub(".gguf".len())]
}

pub(super) fn is_projector(path: &str) -> bool {
    file_name(path).to_ascii_lowercase().contains("mmproj")
}

/// Whether a name token is a llama.cpp quantisation, such as `Q4_K_M`, `IQ4_XS`, or `BF16`.
pub(super) fn is_quant(token: &str) -> bool {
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
pub(super) fn quant_label(path: &str) -> String {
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
pub(super) fn is_vllm_support_file(name: &str) -> bool {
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
