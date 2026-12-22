//! Whether the installed llama.cpp can run a model, told from the model's header before anything
//! loads: a static table says since which llama.cpp build each newer pre-tokenizer and
//! architecture is known, and `llama-server --version` says which build is installed. A model
//! that needs a newer build gets a problem that names the build and the command to update.
//!
//! What the tables do not list is not judged: the load is tried, and a server that refuses the
//! file for its pre-tokenizer or architecture gives the same problem ([`need_in_failure`]).

use std::path::Path;
use std::time::SystemTime;

use crate::gguf::GgufInfo;

/// The command that installs llama.cpp's latest release.
pub const UPDATE_COMMAND: &str = "imperium runtime update";

/// A clone without history numbers its builds from 1, and llama.cpp could not read GGUF this
/// early: such a number says nothing of what the build knows.
const FIRST_TELLING_BUILD: u64 = 1000;

/// The longest name taken from a server's log.
const MAX_NAME: usize = 64;

/// The llama.cpp build and commit something was added in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Since {
    pub build: u64,
    pub commit: &'static str,
}

const fn since(build: u64, commit: &'static str) -> Since {
    Since { build, commit }
}

/// Values of `tokenizer.ggml.pre` llama.cpp learned after b12180, the release the app pins
/// (`runtimes/llama-cpp.env`), read from the history of its `src/llama-vocab.cpp`.
const PRE_TOKENIZERS: &[(&str, Since)] = &[
    ("inkling2", since(12_406, "5c008e000")),
    ("zonos3", since(12_424, "7ae3c6b23")),
    ("domyn-edge", since(12_568, "55d323507")),
    ("raon", since(12_758, "5a09582d8")),
    ("qwen4", since(12_969, "74e7f4465")),
    ("bilge", since(13_192, "5303dd9c7")),
];

/// Values of `general.architecture` llama.cpp learned after b12180, from the history of its
/// `src/llama-arch.cpp`.
const ARCHITECTURES: &[(&str, Since)] = &[
    ("inkling2", since(12_406, "5c008e000")),
    ("zonos3", since(12_424, "7ae3c6b23")),
    ("kokoro", since(12_494, "307e3f155")),
    ("tiny-voca", since(12_497, "3574df84b")),
    ("zaya1", since(12_519, "98d67c8d5")),
    ("domynedge", since(12_568, "55d323507")),
    ("inkling2_loop", since(12_600, "29b52d398")),
    ("moshi", since(12_619, "c622f623f")),
    ("hy_v4_flash", since(12_755, "c94333133")),
    ("raon1", since(12_758, "5a09582d8")),
    ("minicpm5_moe", since(12_847, "e18d1b215")),
    ("clef-omni", since(12_920, "94be107ac")),
    ("ergo", since(12_938, "9b4a75c47")),
    ("bienenelfe1", since(13_172, "a9760f820")),
    ("cohere_asr_v2", since(13_189, "7bc939427")),
    ("clef2", since(13_276, "19e27494b")),
    ("aion", since(13_433, "77aef257b")),
    ("nemochonk", since(13_444, "80ca635e1")),
    ("quark", since(13_559, "6a72ead81")),
];

/// The part of a model file llama.cpp has to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    PreTokenizer,
    Architecture,
}

impl Part {
    fn since(self, name: &str) -> Option<Since> {
        let table = match self {
            Part::PreTokenizer => PRE_TOKENIZERS,
            Part::Architecture => ARCHITECTURES,
        };
        table
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, since)| *since)
    }

    fn noun(self) -> &'static str {
        match self {
            Part::PreTokenizer => "tokenizer",
            Part::Architecture => "architecture",
        }
    }
}

/// What a model needs that the installed llama.cpp lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub part: Part,
    pub name: String,
    /// The first build that has it; `None` when the tables do not list it.
    pub since: Option<Since>,
}

impl Need {
    /// The problem shown with the model: what it needs, the first build that has it and the
    /// command to get it. It reads on from the model's name.
    pub fn problem(&self) -> String {
        let build = match self.since {
            Some(Since { build, commit }) => {
                format!("llama.cpp b{build} (commit {commit}) or newer")
            }
            None => "a newer llama.cpp".to_string(),
        };
        format!(
            "needs {build} with the {} {}; run `{UPDATE_COMMAND}`",
            self.name,
            self.part.noun()
        )
    }
}

/// What the model of header `info` needs that llama.cpp build `build` lacks, by the tables; of
/// two, the one that came later. `None` when nothing is known to be missing, which includes a
/// build whose number is unknown.
pub fn missing(info: &GgufInfo, build: Option<u64>) -> Option<Need> {
    let build = build.filter(|build| *build >= FIRST_TELLING_BUILD)?;
    [
        (Part::PreTokenizer, info.pre_tokenizer.as_deref()),
        (Part::Architecture, info.architecture.as_deref()),
    ]
    .into_iter()
    .filter_map(|(part, name)| {
        let name = name?;
        let since = part.since(name).filter(|since| since.build > build)?;
        Some((since.build, part, name, since))
    })
    .max_by_key(|(first, ..)| *first)
    .map(|(_, part, name, since)| Need {
        part,
        name: name.to_string(),
        since: Some(since),
    })
}

/// What a server's log says it lacks: its `unknown pre-tokenizer type: '<name>'` or
/// `unknown model architecture: '<name>'` line. `None` for any other failure.
pub fn need_in_failure(cause: &str) -> Option<Need> {
    [
        ("unknown pre-tokenizer type", Part::PreTokenizer),
        ("unknown model architecture", Part::Architecture),
    ]
    .into_iter()
    .find_map(|(marker, part)| {
        let (_, rest) = cause.split_once(marker)?;
        // The name comes from the model file: only what a name is made of is kept.
        let name: String = rest
            .trim_start_matches([':', ' ', '\''])
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .take(MAX_NAME)
            .collect();
        Some(Need {
            part,
            since: part.since(&name),
            name: if name.is_empty() {
                "model's".to_string()
            } else {
                name
            },
        })
    })
}

/// Tells one version of the file at a path from another without reading it; `None` when there is
/// no file.
pub fn stamp(server: &Path) -> Option<(u64, Option<SystemTime>)> {
    let data = std::fs::metadata(server)
        .ok()
        .filter(|data| data.is_file())?;
    Some((data.len(), data.modified().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::fixture::{V, header};
    use std::io::Cursor;

    const PINNED: Option<u64> = Some(12_180);

    fn info(architecture: &str, pre: &str) -> GgufInfo {
        let bytes = header(&[
            ("general.architecture", V::Str(architecture)),
            ("tokenizer.ggml.model", V::Str("gpt2")),
            ("tokenizer.ggml.pre", V::Str(pre)),
            ("tokenizer.ggml.tokens", V::StrArray(&["a", "b"])),
        ]);
        crate::gguf::read(&mut Cursor::new(bytes)).unwrap()
    }

    /// The headers of the two Qwen4 files that failed to load: the 35B-A3B quantisation and the
    /// fine-tune of it with its refusals removed.
    fn qwen4_headers() -> [GgufInfo; 2] {
        ["Qwen4 35B A3B", "Qwen4 35B A3B Abliterated"].map(|name| {
            let bytes = header(&[
                ("general.architecture", V::Str("qwen4exp")),
                ("general.name", V::Str(name)),
                ("general.size_label", V::Str("35B-A3B")),
                ("general.file_type", V::U32(12)),
                ("qwen4exp.block_count", V::U32(48)),
                ("qwen4exp.context_length", V::U32(262_144)),
                ("tokenizer.ggml.model", V::Str("gpt2")),
                ("tokenizer.ggml.pre", V::Str("qwen4")),
                ("tokenizer.ggml.tokens", V::StrArray(&["a", "b", "c"])),
            ]);
            crate::gguf::read(&mut Cursor::new(bytes)).unwrap()
        })
    }

    #[test]
    fn both_qwen4_headers_need_the_build_that_added_their_tokenizer() {
        for info in qwen4_headers() {
            assert_eq!(info.pre_tokenizer.as_deref(), Some("qwen4"));
            let need = missing(&info, PINNED).unwrap();
            assert_eq!(
                need.problem(),
                "needs llama.cpp b12969 (commit 74e7f4465) or newer with the qwen4 tokenizer; \
                 run `imperium runtime update`"
            );
            assert!(missing(&info, Some(12_968)).is_some());
            assert_eq!(missing(&info, Some(12_969)), None);
            assert_eq!(missing(&info, Some(13_602)), None);
        }
    }

    #[test]
    fn a_supported_header_and_an_unlisted_one_have_no_problem() {
        assert_eq!(missing(&info("qwen35", "qwen35"), PINNED), None);
        // Not in the tables: the load decides.
        assert_eq!(missing(&info("brand-new", "brand-new"), PINNED), None);
        assert_eq!(missing(&GgufInfo::default(), PINNED), None);
    }

    #[test]
    fn a_build_whose_number_says_nothing_judges_no_model() {
        for build in [None, Some(0), Some(1)] {
            assert_eq!(missing(&info("qwen4exp", "qwen4"), build), None);
        }
    }

    #[test]
    fn the_later_of_two_missing_parts_is_named() {
        let need = missing(&info("quark", "qwen4"), PINNED).unwrap();
        assert_eq!(
            (need.part, need.name.as_str()),
            (Part::Architecture, "quark")
        );
        assert!(need.problem().contains("b13559"), "{}", need.problem());
        let need = missing(&info("quark", "qwen4"), Some(13_559));
        assert_eq!(need, None);
    }

    #[test]
    fn a_failed_load_names_what_the_server_does_not_know() {
        let need = need_in_failure(
            "llama_model_load: error loading model: error loading model vocabulary: unknown \
             pre-tokenizer type: 'qwen4'",
        )
        .unwrap();
        // The same problem the header gives.
        assert_eq!(Some(need), missing(&qwen4_headers()[0], PINNED));

        let need = need_in_failure("unknown model architecture: 'brand-new'").unwrap();
        assert_eq!(
            need.problem(),
            "needs a newer llama.cpp with the brand-new architecture; run `imperium runtime update`"
        );
        assert_eq!(
            need_in_failure("check_tensor_dims: tensor 'x' not found"),
            None
        );
    }

    #[test]
    fn the_tables_are_in_build_order_without_duplicates() {
        for table in [PRE_TOKENIZERS, ARCHITECTURES] {
            assert!(table.is_sorted_by_key(|(_, since)| since.build));
            let names: std::collections::HashSet<_> = table.iter().map(|(name, _)| name).collect();
            assert_eq!(names.len(), table.len());
        }
    }
}
