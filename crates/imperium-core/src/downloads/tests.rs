use super::kv::DEFAULT_KV_CONTEXT;
use super::remove::removable;
use super::transfer::{check_space, still_to_download};
use super::*;

const GIB: u64 = 1024 * 1024 * 1024;

#[test]
fn variants_carry_the_overhead_terms_a_client_recomputes() {
    let shape = KvShape {
        full_elements: 48 * 4 * 256,
        window_elements: 0,
        window: None,
        exact: true,
        note: None,
        embedding: Some(2048),
        vocab: Some(151_936),
    };
    let mut row = HfVariant {
        name: "Q4_K_M".into(),
        runtime: "llamacpp".into(),
        model_id: "m".into(),
        files: Vec::new(),
        size_bytes: 1,
        fit: "gpu".into(),
        kv_bytes: None,
        kv_context: None,
        kv_bytes_per_token: None,
        kv_window: None,
        kv_window_bytes_per_token: None,
        kv_estimate: None,
        kv_reason: None,
        context_trained: None,
        overhead_base_bytes: None,
        overhead_bytes_per_token: None,
        cpu_moe_layers: None,
        expert_bytes: None,
        expert_first_layer: None,
        expert_layers: None,
    };
    Kv::of(&shape, 8192).fill_variant(&mut row);
    let (base, per_token) = (
        row.overhead_base_bytes.unwrap(),
        row.overhead_bytes_per_token.unwrap(),
    );
    for context in [8192u64, 65_536] {
        assert_eq!(
            (base + per_token * context).max(imperium_local::planner::RUNTIME_OVERHEAD_BYTES),
            shape.overhead(context),
            "{context}"
        );
    }
    // No vocabulary in the header: no terms, the flat figure.
    Kv::of(
        &KvShape {
            vocab: None,
            ..shape
        },
        8192,
    )
    .fill_variant(&mut row);
    assert_eq!(row.overhead_base_bytes, None);
}

#[test]
fn kv_estimates_carry_the_figures_to_recompute_them() {
    let shape = KvShape {
        embedding: None,
        vocab: None,
        full_elements: 10,
        window_elements: 32,
        window: Some(1024),
        exact: true,
        note: None,
    };
    let kv = Kv::of(&shape, 4096);
    assert_eq!(kv.bytes, Some(20 * 4096 + 64 * 1024));
    assert_eq!(kv.context, Some(4096));
    assert_eq!(
        kv.per_token,
        Some(KvBytesPerToken {
            f16: 20,
            q8_0: 11,
            q4_0: 6
        })
    );
    assert_eq!(kv.window, Some(1024));
    assert_eq!(kv.window_per_token.map(|w| w.f16), Some(64));
    assert_eq!(kv.estimate, Some(KvEstimate::Exact));
    let full = Kv::of(
        &KvShape {
            window_elements: 0,
            window: None,
            exact: false,
            note: Some("why".into()),
            ..shape
        },
        100,
    );
    assert_eq!((full.window, full.window_per_token), (None, None));
    assert_eq!(full.estimate, Some(KvEstimate::Estimate));
    assert_eq!(kv_context(Some(2048)), 2048);
    assert_eq!(kv_context(Some(131_072)), DEFAULT_KV_CONTEXT);
    assert_eq!(kv_context(None), DEFAULT_KV_CONTEXT);
}

#[test]
fn a_download_that_would_fill_the_disk_is_refused() {
    let dir = std::path::Path::new("/models");
    assert!(check_space(Some(10 * GIB), 7 * GIB, 0, dir).is_ok());
    let error = check_space(Some(10 * GIB), 9 * GIB, 0, dir).unwrap_err();
    assert!(error.contains("not enough disk space"), "{error}");
    // Bytes still due to running downloads count.
    let error = check_space(Some(10 * GIB), 4 * GIB, 5 * GIB, dir).unwrap_err();
    assert!(error.contains("still running"), "{error}");
    // Unknown free space does not block.
    assert!(check_space(None, 900 * GIB, 0, dir).is_ok());
}

#[test]
fn present_files_and_part_files_count_toward_what_is_downloaded() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("whole.gguf"), vec![0; 10]).unwrap();
    std::fs::write(dir.path().join("half.gguf.part"), vec![0; 4]).unwrap();
    let file = |path: &str, size| RepoFile {
        path: path.into(),
        size,
        sha256: None,
    };
    let files = [
        file("whole.gguf", 10),
        file("half.gguf", 10),
        file("new.gguf", 7),
    ];
    assert_eq!(still_to_download(dir.path(), &files), 6 + 7);
}

#[test]
fn only_recorded_files_inside_the_download_folder_are_removable() {
    let root = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(root.path()).unwrap();
    let repo = root.join("acme").join("m-GGUF");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("m-Q4_K_M.gguf"), vec![1; 5]).unwrap();
    let entry = |dir: &std::path::Path, files: &[&str]| Downloaded {
        model: "llamacpp:m-Q4_K_M".into(),
        repo: "acme/m-GGUF".into(),
        variant: "Q4_K_M".into(),
        dir: dir.display().to_string(),
        files: files.iter().map(|f| f.to_string()).collect(),
        size_bytes: 5,
    };
    let ok = removable(&root, &repo, &entry(&repo, &["m-Q4_K_M.gguf", "gone.gguf"])).unwrap();
    assert_eq!(ok.len(), 1, "a file already gone is left out");
    assert_eq!(ok[0].1, 5);
    // A record whose folder is not the repository's place in the download folder.
    let elsewhere = tempfile::tempdir().unwrap();
    assert!(removable(&root, &repo, &entry(elsewhere.path(), &["m-Q4_K_M.gguf"])).is_err());
    // Paths that climb out.
    for bad in ["../x.gguf", "a/../../b", "C:/x", "a\\b", ""] {
        assert!(
            removable(&root, &repo, &entry(&repo, &[bad])).is_err(),
            "{bad}"
        );
    }
}

fn summary(repo: &str, chat: bool, gated: bool) -> imperium_local::hf::ModelSummary {
    imperium_local::hf::ModelSummary {
        repo: repo.into(),
        author: "a".into(),
        downloads: 7,
        likes: 1,
        gated,
        updated: None,
        task: None,
        tags: Vec::new(),
        parameters: Some(8),
        chat,
    }
}

#[test]
fn a_need_is_chat_unless_named_and_must_be_one_a_search_serves() {
    use super::catalog::parse_need;
    assert_eq!(parse_need(None).unwrap(), Need::Local);
    assert_eq!(parse_need(Some("chat")).unwrap(), Need::Local);
    assert_eq!(parse_need(Some("coding")).unwrap(), Need::Code);
    assert_eq!(parse_need(Some("image")).unwrap(), Need::Vision);
    for refused in ["context", "bogus"] {
        let error = parse_need(Some(refused)).unwrap_err();
        assert_eq!(error.code, codes::INVALID_PARAMS);
        assert_eq!(
            error.message,
            format!("need must be chat, code, vision or tools, not {refused:?}")
        );
    }
}

#[test]
fn the_search_for_a_need_asks_the_hub_for_gguf_text_models() {
    use super::catalog::recommend_search;
    let code = recommend_search(Need::Code);
    assert_eq!(code.query.as_deref(), Some("coder"));
    assert_eq!(code.task.as_deref(), Some("text-generation"));
    assert_eq!(
        (code.library, code.limit),
        (Weights::Gguf, RECOMMEND_SEARCH)
    );
    let vision = recommend_search(Need::Vision);
    assert_eq!(vision.query, None);
    assert_eq!(vision.task.as_deref(), Some("image-text-to-text"));
    assert_eq!(
        recommend_search(Need::Tools).task.as_deref(),
        Some("text-generation")
    );
}

#[test]
fn search_results_join_the_candidates_when_they_chat_and_can_be_downloaded() {
    use super::catalog::add_found;
    let curated = |repo: &str| Ranked {
        experts: None,
        repo: repo.into(),
        source: Source::Curated,
        parameters: None,
        updated: None,
        downloads: 0,
        mmproj: false,
        files: Vec::new(),
        kv: None,
        gated: false,
    };
    let found = || {
        vec![
            summary("o/Known", true, false),
            summary("o/plain", false, false),
            summary("o/locked", true, true),
            summary("o/new", true, false),
        ]
    };
    let (mut wanted, mut skipped) = (vec![curated("o/known")], Vec::new());
    add_found(&mut wanted, &mut skipped, found(), Need::Vision, false);
    let repos: Vec<_> = wanted.iter().map(|w| w.repo.as_str()).collect();
    assert_eq!(
        repos,
        ["o/known", "o/new"],
        "a duplicate, a non-chat model and a gated one drop"
    );
    assert!(wanted[1].mmproj && wanted[1].source == Source::Search);
    assert_eq!(wanted[1].downloads, 7);
    assert_eq!(
        skipped,
        [format!(
            "o/locked: gated; store a Hugging Face token with `imperium secret set {}` to consider it",
            imperium_local::hf::TOKEN_SECRET
        )]
    );
    let (mut wanted, mut skipped) = (Vec::new(), Vec::new());
    add_found(&mut wanted, &mut skipped, found(), Need::Local, true);
    assert_eq!(wanted.len(), 3);
    assert!(wanted[1].gated && !wanted[1].mmproj && skipped.is_empty());
    let many = (0..30)
        .map(|n| summary(&format!("o/m{n}"), true, false))
        .collect();
    let mut wanted = Vec::new();
    add_found(&mut wanted, &mut Vec::new(), many, Need::Local, true);
    assert_eq!(wanted.len(), RECOMMEND_LISTINGS);
}

#[test]
fn a_variant_without_a_readable_layout_says_so_and_is_judged_on_its_size() {
    use super::catalog::{Layouts, variant_row};
    let variant = imperium_local::hf::Variant {
        name: "Q4_K_M".into(),
        weights: Weights::Gguf,
        files: vec![RepoFile {
            path: "m-Q4_K_M.gguf".into(),
            size: 2 * GIB,
            sha256: None,
        }],
    };
    let budget = imperium_local::planner::Budget {
        vram_bytes: 24 * GIB,
        ram_bytes: 32 * GIB,
        unified: false,
    };
    let none = Layouts {
        gguf: None,
        gguf_experts: None,
        safetensors: None,
    };
    let row = variant_row(&variant, "o/m", budget, &none);
    assert_eq!(
        (row.name.as_str(), row.runtime.as_str(), row.size_bytes),
        ("Q4_K_M", "llamacpp", 2 * GIB)
    );
    assert_eq!(row.files, ["m-Q4_K_M.gguf"]);
    assert_eq!(row.fit, crate::local::fit(2 * GIB, Weights::Gguf, budget));
    assert_eq!(row.kv_bytes, None);
    assert!(row.kv_reason.is_some());
    assert_eq!((row.context_trained, row.cpu_moe_layers), (None, None));
    let broken = Layouts {
        gguf: Some((Err("no header".into()), Some(32768))),
        ..none
    };
    let row = variant_row(&variant, "o/m", budget, &broken);
    assert_eq!(row.kv_reason.as_deref(), Some("no header"));
    assert_eq!(row.context_trained, Some(32768));
}

#[test]
fn deleting_counts_what_was_freed_and_forgives_a_file_already_gone() {
    use super::remove::{delete_files, remove_empty_folders};
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let nested = root.join("owner/name");
    std::fs::create_dir_all(&nested).unwrap();
    let (a, b, gone) = (nested.join("a"), nested.join("b"), nested.join("gone"));
    std::fs::write(&a, b"123").unwrap();
    std::fs::write(&b, b"45").unwrap();
    let files = vec![(a.clone(), 3), (gone, 100), (b.clone(), 2)];
    assert_eq!(delete_files(&files), Ok(5));
    assert!(!a.exists() && !b.exists());
    remove_empty_folders(Some(&root), &files);
    assert!(!root.join("owner").exists(), "the empty folders go");
    assert!(root.exists(), "the download folder stays");
    // A folder with something else in it ends the climb; no root means nothing is removed.
    let keep = root.join("keep");
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::write(keep.join("other"), b"x").unwrap();
    std::fs::write(keep.join("f"), b"y").unwrap();
    let files = vec![(keep.join("f"), 1)];
    delete_files(&files).unwrap();
    remove_empty_folders(Some(&root), &files);
    assert!(keep.exists());
    std::fs::remove_file(keep.join("other")).unwrap();
    remove_empty_folders(None, &files);
    assert!(keep.exists());
    let blocked = vec![(keep.clone(), 1)];
    assert!(
        delete_files(&blocked)
            .unwrap_err()
            .starts_with("could not delete")
    );
}
