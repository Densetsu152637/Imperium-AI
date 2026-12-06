//! Runs every harness package's `test` blocks through Ratio's test runner (`ratio::test::run`,
//! what `ratio test` runs), with all the packages loaded together so that Emperor can import
//! Consul. The CLI's `ratio test <package>` loads one package alone, so it cannot run Emperor's
//! tests; this does.

use std::path::Path;

use ratio::test::{TestFiles, TestOptions, TestOutcome};

fn add_dir(reg: &mut ratio::MemoryRegistry, pkg: &ratio::PackageId, dir: &Path) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "ratio") {
            let name = p.file_name().unwrap().to_str().unwrap().to_string();
            let rel = ratio::RelPath::parse(&name).unwrap();
            if name == "main.ratio" {
                reg.set_entry(pkg, rel.clone());
            }
            reg.add_file(pkg, rel, std::fs::read(&p).unwrap());
        }
    }
}

fn package(name: &str) -> ratio::PackageId {
    ratio::PackageId::new(ratio::Source::User, ratio::names::PackageName::parse(name).unwrap())
}

/// What the test runner cannot do under Ratio v0.6.0. The testing host answers no `tools.has`, so a
/// test that runs Consul's entry stops there (the scripted-host tests in `consul.rs` cover those
/// behaviours). And host API 3 carries no tool calls in a scripted model reply, so a test that
/// scripts one is refused. Any other failure is a real one.
const HOST_GAPS: [&str; 2] = [
    "no scripted answer for `tools.has`",
    "host API 3 carries no tool calls in a model reply",
];

fn run_package(name: &str) -> (usize, Vec<String>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut reg = ratio::MemoryRegistry::new();
    for n in ["consul", "emperor", "aedile", "apparitor", "quaestor"] {
        add_dir(&mut reg, &package(n), &root.join(n));
    }
    let builtin = ratio::MemoryRegistry::new();
    let qualified = ratio::QualifiedName::parse(&format!("user:{name}")).unwrap();
    let loaded = ratio::Loader::new(&reg, &builtin).load(&qualified);
    let opts = TestOptions { files: TestFiles::folder(&root.join(name)), ..TestOptions::default() };
    let report = ratio::test::run(&loaded, &opts).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut wrong = Vec::new();
    for t in &report.tests {
        if t.outcome != TestOutcome::Passed && !HOST_GAPS.iter().any(|g| t.message.as_deref().unwrap_or_default().contains(g)) {
            wrong.push(format!("{}: {}", t.name, t.message.as_deref().unwrap_or("failed")));
        }
    }
    (report.tests.len(), wrong)
}

#[test]
fn every_package_test_block_passes() {
    for (name, at_least) in [("consul", 20), ("emperor", 6), ("aedile", 9), ("apparitor", 6), ("quaestor", 8)] {
        let (ran, wrong) = run_package(name);
        assert!(ran >= at_least, "{name}: only {ran} tests ran");
        assert!(wrong.is_empty(), "{name}: {wrong:#?}");
    }
}
