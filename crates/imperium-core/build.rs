//! Stamps the release tag and commit into `--version` (see `build-support/build_version.rs`), and
//! embeds the Ratio harness packages this repository ships (`harnesses/<name>/`), which the
//! daemon's registry lists as `user:<name>` (docs/plans/ratio-host.md, D7).

include!("../../build-support/build_version.rs");

use std::fmt::Write as _;

fn main() {
    emit_build_version();
    embed_harnesses();
}

/// Writes `$OUT_DIR/shipped_harnesses.rs`: every package folder of `harnesses/` (one with a
/// `main.ratio`, so not `driver/` or `scripts/`), each `.ratio` file of it, in name order.
fn embed_harnesses() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let root = Path::new(&manifest).join("../../harnesses");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut out = String::from("&[\n");
    let mut packages: Vec<_> = std::fs::read_dir(&root)
        .map(|dir| dir.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    packages.sort();
    for package in packages {
        if !package.join("main.ratio").is_file() {
            continue;
        }
        println!("cargo:rerun-if-changed={}", package.display());
        let name = package.file_name().unwrap().to_string_lossy().into_owned();
        let mut files: Vec<_> = std::fs::read_dir(&package)
            .expect("a package folder")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "ratio"))
            .collect();
        files.sort();
        for file in files {
            println!("cargo:rerun-if-changed={}", file.display());
            let path = file.file_name().unwrap().to_string_lossy().into_owned();
            let _ = writeln!(
                out,
                "    ({name:?}, {path:?}, include_str!({:?})),",
                file.display().to_string()
            );
        }
    }
    out.push(']');
    let target =
        Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("shipped_harnesses.rs");
    std::fs::write(target, out).expect("writes the shipped harnesses");
}
