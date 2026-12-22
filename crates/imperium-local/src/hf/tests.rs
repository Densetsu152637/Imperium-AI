#![cfg_attr(not(unix), allow(unused_imports))]
use super::error::HfError;
use super::header::HEADER_FIRST;
use super::hub::Hub;
use super::names::{check_path, check_repo, encode};
use super::search::{MAX_CARD_BYTES, Search, SearchSort};
use super::variants::{Choice, RepoFile, Weights, choose, projectors, quant_label, variants};

use super::fake::{Repo, serve};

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

#[tokio::test]
async fn card_tags_are_read_and_an_answer_without_them_is_an_error() {
    use serde_json::json;
    let tags = async |info: serde_json::Value| {
        let mut fake = repo(&[]);
        fake.info = info;
        let (url, _) = serve(fake).await;
        Hub::new(&url, None).tags("o/r").await
    };
    let read = tags(json!({"id": "o/r", "tags": ["gguf", "uncensored"]})).await;
    assert_eq!(read.unwrap(), ["gguf", "uncensored"]);
    assert!(tags(json!({"tags": []})).await.unwrap().is_empty());
    for info in [json!({"id": "o/r"}), json!({"tags": null}), json!([])] {
        assert!(tags(info.clone()).await.is_err(), "{info}");
    }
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
