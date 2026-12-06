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

const TOOLS_HAS: &str = "no scripted answer for `tools.has`";
const TOOL_CALLS: &str = "a scripted reply's `tool_calls` cannot be answered: host API 3 carries no tool calls in a model reply";

/// What the test runner cannot do under Ratio v0.6.0, as (package, test, the host's message). The
/// testing host answers no `tools.has`, so a test that runs Consul's entry stops there (the
/// scripted-host tests in `consul.rs` cover those behaviours). Host API 3 carries no tool calls in
/// a scripted model reply, so a test that scripts one is refused. Every other failure is real, and
/// a listed test that passes or fails otherwise fails the run, so this table shrinks as Ratio does.
const SKIPPED: [(&str, &str, &str); 9] = [
    ("consul", "a clean plan is accepted with no findings and no failed method", TOOLS_HAS),
    ("consul", "a planted defect found by one method reaches the critique", TOOLS_HAS),
    ("consul", "a report's cited source followed by punctuation is not a grounding finding", TOOLS_HAS),
    ("consul", "a cited URL outside the sources is a grounding finding at its claim", TOOLS_HAS),
    ("consul", "a citation the model invents is dropped from its finding", TOOLS_HAS),
    ("consul", "the persona slot reaches every model-pass method's prompt", TOOLS_HAS),
    ("consul", "a delta review keeps standing findings and never reuses a resolved id", TOOLS_HAS),
    ("emperor", "a plan batched with a write holds the write until Consul has reviewed the plan", TOOL_CALLS),
    ("emperor", "a status-only update holds nothing", TOOL_CALLS),
];

/// The tests that ran, and those that did not pass as `(package, test, message)`.
fn run_package(name: &str) -> (usize, Vec<(String, String, String)>) {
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
    let not_passed = report
        .tests
        .iter()
        .filter(|t| t.outcome != TestOutcome::Passed)
        .map(|t| (name.to_string(), t.name.clone(), t.message.clone().unwrap_or_else(|| "failed".into())))
        .collect();
    (report.tests.len(), not_passed)
}

#[test]
fn every_package_test_block_passes() {
    let mut not_passed = Vec::new();
    for (name, at_least) in [("consul", 20), ("emperor", 6), ("aedile", 9), ("apparitor", 6), ("quaestor", 8)] {
        let (ran, wrong) = run_package(name);
        assert!(ran >= at_least, "{name}: only {ran} tests ran");
        not_passed.extend(wrong);
    }
    let mut unexpected = Vec::new();
    let mut skipped = 0;
    for (pkg, test, message) in &not_passed {
        let listed = SKIPPED.iter().any(|(p, t, m)| p == pkg && t == test && message.starts_with(m));
        if listed {
            skipped += 1;
            eprintln!("skipped (Ratio v0.6.0 testing host): {pkg}: {test}");
        } else {
            unexpected.push(format!("{pkg}: {test}: {message}"));
        }
    }
    assert!(unexpected.is_empty(), "failing tests: {unexpected:#?}");
    assert_eq!(skipped, SKIPPED.len(), "an allowlisted test now passes or the table is stale: {not_passed:#?}");
}
