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
