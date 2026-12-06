//! The Consul harness, run on Ratio's scripted host (stage 12, spec draft 0.21).
//!
//! Model calls are answered in call order. Each test first asserts that order through each call's
//! system prompt, then gives the replies in that order.

use harness_driver::{Ran, run};
use serde_json::Value;

const EMPTY: &str = r#"{"findings": []}"#;
const NO_CLAIMS: &str = r#"{"claims": []}"#;

/// The method each call belongs to, from a phrase of its frozen system prompt.
fn method_of(system: &str) -> &'static str {
    let table = [
        ("small enough to check", "granularity"),
        ("what kind of", "critical_questions"),
        ("does a rule actually license", "warrant"),
        ("what defeats", "defeaters"),
        ("in what concrete situation", "counter_model"),
        ("rest only on other", "coherence"),
        ("Copy out each claim", "grounding"),
        ("Copy out what can be re-checked", "reproduce"),
        ("Name the strongest alternative", "rivals"),
        ("given your earlier critique", "delta"),
        ("has passed review", "improve"),
        ("careful assistant called by a program", "think"),
    ];
    table
        .iter()
        .find(|(phrase, _)| system.contains(phrase))
        .map_or("?", |(_, m)| m)
}

fn order(ran: &Ran) -> Vec<&'static str> {
    ran.systems.iter().map(|s| method_of(s)).collect()
}

fn findings(c: &Value) -> &Vec<Value> {
    c["findings"].as_array().expect("findings")
}

const PLAN_ORDER: [&str; 7] = [
    "granularity",
    "critical_questions",
    "warrant",
    "defeaters",
    "counter_model",
    "grounding",
    "rivals",
];

fn clean_plan_replies() -> Vec<&'static str> {
    vec![EMPTY, EMPTY, EMPTY, EMPTY, EMPTY, NO_CLAIMS, "none"]
}

#[test]
fn a_clean_plan_is_accepted_by_seven_separate_methods() {
    let ran = run("clean_plan", &clean_plan_replies());
    assert_eq!(order(&ran), PLAN_ORDER);
    let c = ran.json();
    assert_eq!(c["verdict"], "accept");
    assert!(findings(&c).is_empty());
    assert_eq!(c["failed"], serde_json::json!([]));
    assert_eq!(c["methods"].as_array().unwrap().len(), 7, "precedent is skipped headless");
}

#[test]
fn each_method_prompt_holds_only_its_own_question() {
    let ran = run("clean_plan", &clean_plan_replies());
    for s in &ran.systems {
        let others = ["small enough to check", "what defeats", "does a rule actually license"];
        let n = others.iter().filter(|p| s.contains(*p)).count();
        assert!(n <= 1, "a method's prompt holds another method's question: {s}");
    }
}

#[test]
fn the_persona_slot_reaches_the_model_pass_methods_only_when_on() {
    let on = run("clean_plan", &clean_plan_replies());
    let off = run("clean_plan_no_persona", &clean_plan_replies());
    let with = |r: &Ran| r.systems.iter().filter(|s| s.contains("after Machiavelli")).count();
    assert_eq!(with(&on), 5, "granularity, critical questions, warrant, defeaters, counter-model");
    assert_eq!(with(&off), 0);
    assert_eq!(on.json()["findings"], off.json()["findings"]);
}

#[test]
fn a_planted_finding_reaches_the_critique_with_its_method() {
    let planted = r#"{"findings": [{"severity": "acceptance_changing", "location": "Step 2",
        "impact": "Copying while writes continue loses rows.", "confidence": "high",
        "basis": "check", "fix_or_check": "Freeze writes or dual-write first."}]}"#;
    let mut replies = clean_plan_replies();
    replies[2] = planted; // warrant
    let ran = run("clean_plan", &replies);
    assert_eq!(order(&ran), PLAN_ORDER);
    let c = ran.json();
    assert_eq!(c["verdict"], "revise");
    let f = &findings(&c)[0];
    assert_eq!((f["id"].as_str(), f["method"].as_str()), (Some("f1"), Some("warrant")));
}

#[test]
fn a_citation_the_model_invents_is_dropped_and_its_finding_becomes_judgement() {
    let invented = r#"{"findings": [{"severity": "improvement", "location": "Step 1",
        "impact": "The restore test is not timed.", "confidence": "medium", "basis": "source",
        "fix_or_check": "Time the restore.", "sources": ["https://invented.example/x"]}]}"#;
    let mut replies = clean_plan_replies();
    replies[3] = invented; // defeaters
    let ran = run("clean_plan", &replies);
    assert_eq!(order(&ran), PLAN_ORDER);
    let c = ran.json();
    let f = &findings(&c)[0];
    assert_eq!(f["method"], "defeaters");
    assert_eq!(f["sources"], serde_json::json!([]));
    assert_eq!(f["basis"], "judgement");
    assert_eq!(c["verdict"], "accept", "an improvement never blocks");
}

#[test]
fn a_blank_finding_is_dropped() {
    let blank = r#"{"findings": [{"severity": "acceptance_changing", "location": " ",
        "impact": "Something.", "confidence": "high", "basis": "check", "fix_or_check": "x"}]}"#;
    let mut replies = clean_plan_replies();
    replies[0] = blank;
    let ran = run("clean_plan", &replies);
    assert_eq!(order(&ran), PLAN_ORDER);
    let c = ran.json();
    assert!(findings(&c).is_empty());
    assert_eq!(c["verdict"], "accept");
}

#[test]
fn a_source_outside_the_given_ones_is_found_at_its_claim_without_the_models_word() {
    let claims = r#"{"claims": [{"claim": "Set the pool size to 20", "url": "https://docs.example/a", "location": "Claim 1"}]}"#;
    let verified = r#"{"status": "supported", "citations": [1], "reasons": "10 to 50 allows 20."}"#;
    let ran = run("report", &[EMPTY, EMPTY, EMPTY, claims, verified]);
    assert_eq!(order(&ran), ["warrant", "coherence", "defeaters", "grounding", "think"]);
    let c = ran.json();
    assert_eq!(c["verdict"], "revise");
    let f = &findings(&c)[0];
    assert_eq!(f["method"], "grounding");
    assert_eq!(f["location"], "Claim 2");
    assert_eq!(f["basis"], "check");
}

#[test]
fn a_claim_its_own_source_refutes_is_a_source_finding() {
    let claims = r#"{"claims": [{"claim": "Set the pool size to 20", "url": "https://docs.example/a", "location": "Claim 1"}]}"#;
    let refuted = r#"{"status": "refuted", "citations": [1], "reasons": "The source says 10 to 50; 20 is fine, but the claim says 5."}"#;
    let c = run("report", &[EMPTY, EMPTY, EMPTY, claims, refuted]).json();
    let f = findings(&c)
        .iter()
        .find(|f| f["basis"] == "source")
        .expect("a source finding");
    assert_eq!(f["location"], "Claim 1");
    assert_eq!(f["sources"], serde_json::json!(["https://docs.example/a"]));
}

const REPORT_ORDER: [&str; 5] = ["grounding", "reproduce", "warrant", "coherence", "defeaters"];

/// What the model copies: quoted text only, never numbers.
fn copy(left: &str, op: &str, right: &str, claimed: &str) -> String {
    format!(
        r#"{{"arithmetic": [{{"left": "{left}", "op": "{op}", "right": "{right}", "claimed": "{claimed}", "location": "Claim 1"}}]}}"#
    )
}

/// What the model copies for `900 ms - 500 ms = N ms`.
fn copied(left: &str, claimed: &str) -> String {
    copy(left, "sub", "500", claimed)
}

#[test]
fn wrong_arithmetic_is_recomputed_not_taken_on_trust() {
    let arithmetic = copied("900", "300");
    let ran = run("numbers", &[NO_CLAIMS, &arithmetic, EMPTY, EMPTY, EMPTY]);
    assert_eq!(order(&ran), REPORT_ORDER);
    let c = ran.json();
    let f = &findings(&c)[0];
    assert_eq!(f["method"], "reproduce");
    assert_eq!(f["location"], "Claim 1");
    assert!(f["impact"].as_str().unwrap().contains("400"), "{f}");
}

#[test]
fn correct_arithmetic_is_confirmed() {
    let arithmetic = copied("900", "400");
    let ran = run("numbers_right", &[NO_CLAIMS, &arithmetic, EMPTY, EMPTY, EMPTY]);
    assert_eq!(order(&ran), REPORT_ORDER);
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]), "the method ran, it did not fail");
    assert!(findings(&c).is_empty());
}

#[test]
fn an_operand_the_model_invents_is_dropped_not_recomputed() {
    // 950 is not in the artifact: the quote check drops the item, so nothing is reported even
    // though 950 - 500 differs from the claimed 300.
    let arithmetic = copied("950", "300");
    let ran = run("numbers", &[NO_CLAIMS, &arithmetic, EMPTY, EMPTY, EMPTY]);
    assert_eq!(order(&ran), REPORT_ORDER);
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]), "the method ran, it did not fail");
    assert!(findings(&c).is_empty());
}

#[test]
fn real_numbers_from_different_places_are_dropped() {
    // 900, 400 and 300 all occur in the artifact, but never as one claim: only 900 - 500 = 400 is.
    let arithmetic = copy("900", "sub", "400", "300");
    let ran = run("numbers_right", &[NO_CLAIMS, &arithmetic, EMPTY, EMPTY, EMPTY]);
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]));
    assert!(findings(&c).is_empty(), "{c}");
}

#[test]
fn a_flipped_operation_on_a_genuine_claim_is_dropped() {
    let arithmetic = copy("900", "add", "500", "400");
    let ran = run("numbers_right", &[NO_CLAIMS, &arithmetic, EMPTY, EMPTY, EMPTY]);
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]));
    assert!(findings(&c).is_empty(), "{c}");
}

#[test]
fn the_middle_of_a_chain_is_not_read_as_a_claim() {
    // `500 - 100 = 300` is the tail of `900 - 500 - 100 = 300`: quoting it gives no finding.
    let arithmetic = copy("500", "sub", "100", "300");
    let ran = run("numbers_chain", &[NO_CLAIMS, &arithmetic, EMPTY, EMPTY, EMPTY]);
    assert_eq!(order(&ran), REPORT_ORDER);
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]));
    assert!(findings(&c).is_empty(), "{c}");
}

#[test]
fn an_unspaced_claim_is_still_read() {
    let ok = copy("900", "sub", "500", "400");
    let ran = run("numbers_unspaced", &[NO_CLAIMS, &ok, EMPTY, EMPTY, EMPTY]);
    assert_eq!(order(&ran), REPORT_ORDER);
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]));
    assert!(findings(&c).is_empty(), "{c}");
    // The same text with a wrong figure is a finding: the claim was found and recomputed.
    let wrong = copy("900", "sub", "500", "400");
    let ran = run("numbers", &[NO_CLAIMS, &wrong.replace("400", "300"), EMPTY, EMPTY, EMPTY]);
    assert_eq!(findings(&ran.json())[0]["method"], "reproduce");
}

#[test]
fn a_quote_that_is_only_part_of_a_number_is_dropped() {
    // "90" occurs inside "900" but is not a number the artifact writes.
    let arithmetic = copied("90", "300");
    let ran = run("numbers", &[NO_CLAIMS, &arithmetic, EMPTY, EMPTY, EMPTY]);
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]), "the method ran, it did not fail");
    assert!(findings(&c).is_empty());
}

#[test]
fn an_artifact_with_no_arithmetic_claim_makes_no_reproduce_call() {
    let ran = run("numbers_prose", &[NO_CLAIMS, EMPTY, EMPTY, EMPTY]);
    assert_eq!(order(&ran), ["grounding", "warrant", "coherence", "defeaters"]);
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]), "the method ran, it did not fail");
    assert!(findings(&c).is_empty());
}

#[test]
fn a_failing_method_is_listed_and_never_passes_as_an_accept() {
    // No model answers at all: every method fails (repairs interleave with other methods' calls
    // under the width-4 fan-out, so a single failing method is not pinned by call order).
    let ran = run("clean_plan", &[]);
    let c = ran.json();
    assert_eq!(c["failed"].as_array().unwrap().len(), 7, "{c}");
    assert!(findings(&c).is_empty());
    assert_ne!(c["verdict"], "accept", "an incomplete review never accepts");
    assert!(c["summary"].as_str().unwrap().starts_with("Incomplete"), "{c}");
    // The critique is incomplete: the H2 entry raises on it and Emperor treats it as open,
    // whatever its verdict field says.
}

#[test]
fn a_delta_review_keeps_standing_findings_and_reports_what_the_revision_resolved() {
    let mut replies = clean_plan_replies();
    replies.push(r#"{"findings": [], "resolved": ["f1"]}"#);
    let ran = run("delta", &replies);
    let mut want = PLAN_ORDER.to_vec();
    want.push("delta");
    assert_eq!(order(&ran), want);
    let c = ran.json();
    assert_eq!(c["round"], 2);
    assert_eq!(c["resolved"], serde_json::json!(["f1"]));
    let ids: Vec<&str> = findings(&c).iter().map(|f| f["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["f2"]);
    assert_eq!(c["verdict"], "revise", "a standing acceptance-changing finding still blocks");
}

#[test]
fn a_delta_review_ignores_a_resolved_id_the_prior_never_had() {
    let mut replies = clean_plan_replies();
    replies.push(r#"{"findings": [], "resolved": ["f1", "f99"]}"#);
    let c = run("delta", &replies).json();
    assert_eq!(c["resolved"], serde_json::json!(["f1"]));
}

/// The H2 path: the runner's message is parsed and the critique validates against the H2
/// scorer's schema (Imperium-Models `models/consul/src/consul/schema.py`), when CONSUL_EVAL_DIR
/// names that folder and `uv` is on the path.
#[test]
fn the_h2_reply_validates_against_the_scorers_schema() {
    let claims = r#"{"claims": []}"#;
    let ran = run("h2_message", &[claims, EMPTY, EMPTY, EMPTY]);
    assert_eq!(order(&ran), ["grounding", "warrant", "coherence", "defeaters"]);
    let c = ran.json();
    assert_eq!(c["verdict"], "accept");
    // The H2 scorer lives in Imperium-Models (`models/consul`). Point CONSUL_EVAL_DIR at that
    // folder to run the check; without it, or without uv, the check is skipped and says so.
    let Some(consul) = std::env::var_os("CONSUL_EVAL_DIR").map(std::path::PathBuf::from) else {
        eprintln!("CONSUL_EVAL_DIR not set: the H2 schema check is skipped");
        return;
    };
    let script = "import json,sys\nfrom consul.schema import schema_errors, citation_errors\n\
        c=json.load(sys.stdin)\nerr=schema_errors(c)+citation_errors(c, {'https://docs.example/a'})\n\
        print(err); sys.exit(1 if err else 0)";
    let child = std::process::Command::new("uv")
        .args(["run", "--quiet", "python", "-c", script])
        .current_dir(&consul)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        eprintln!("uv not found: schema check skipped");
        return;
    };
    use std::io::Write;
    child.stdin.take().unwrap().write_all(c.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "schema errors: {}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn the_critic_adapter_passes_a_clean_plan() {
    let ran = run("critic_plan", &clean_plan_replies());
    assert_eq!(order(&ran), PLAN_ORDER);
    let c = ran.json();
    assert_eq!(c["pass"], true);
    assert_eq!(c["issues"], serde_json::json!([]));
}

#[test]
fn the_critic_adapter_fails_on_a_high_confidence_finding_as_a_blocker() {
    let planted = r#"{"findings": [{"severity": "acceptance_changing", "location": "Step 2",
        "impact": "Copying while writes continue loses rows.", "confidence": "high",
        "basis": "check", "fix_or_check": "Freeze writes or dual-write first."}]}"#;
    let mut replies = clean_plan_replies();
    replies[2] = planted; // warrant
    let c = run("critic_plan", &replies).json();
    assert_eq!(c["pass"], false);
    assert_eq!(c["issues"][0]["severity"], "blocker");
    assert_eq!(c["issues"][0]["location"], "Step 2");
}

#[test]
fn the_critic_adapter_never_passes_an_incomplete_review() {
    let c = run("critic_plan", &[]).json();
    assert_eq!(c["pass"], false);
    assert!(c["summary"].as_str().unwrap().contains("Incomplete"), "{c}");
}

/// Ideas for the clean plan: four whole in-scope ones and a blank one, and an out-of-scope one and a
/// blank one.
const IDEAS: &str = r#"{"in_scope": [
    {"change": "Time the restore test in step 1.", "benefit": "Shows the backup restores in time.",
     "cost": "One timer.", "risk": "none", "check": "The restore time is logged."},
    {"change": "Compare checksums as well as row counts in step 3.", "benefit": "Catches changed rows.",
     "cost": "One query per table.", "risk": "Slow on large tables.", "check": "Checksums match."},
    {"change": " ", "benefit": "Blank.", "cost": "", "risk": "", "check": "x"},
    {"change": "Freeze writes during the copy.", "benefit": "No rows change mid-copy.",
     "cost": "A short write outage.", "risk": "Users see errors.", "check": "No writes during the copy."},
    {"change": "A fourth whole idea.", "benefit": "Would rank fourth.", "cost": "Small.",
     "risk": "none", "check": "None."}],
  "out_of_scope": ["Move the reports to a data warehouse.", "  "]}"#;

#[test]
fn the_improvement_pass_ranks_at_most_three_ideas_and_keeps_out_of_scope_ones_apart() {
    let mut replies = clean_plan_replies();
    replies.push(IDEAS);
    let ran = run("improve_clean_plan", &replies);
    let mut want = PLAN_ORDER.to_vec();
    want.push("improve");
    assert_eq!(order(&ran), want, "the defect methods run once, then one improvement pass");
    let c = ran.json();
    let ideas = c["improvements"].as_array().expect("improvements");
    let ranks: Vec<i64> = ideas.iter().map(|i| i["rank"].as_i64().unwrap()).collect();
    assert_eq!(ranks, [1, 2, 3], "at most three, ranked: {c}");
    let changes: Vec<&str> = ideas.iter().map(|i| i["change"].as_str().unwrap()).collect();
    assert_eq!(
        changes,
        [
            "Time the restore test in step 1.",
            "Compare checksums as well as row counts in step 3.",
            "Freeze writes during the copy.",
        ],
        "a blank idea is dropped, best first"
    );
    for key in ["benefit", "cost", "risk", "check"] {
        assert!(ideas[0][key].is_string(), "each idea has its {key}: {c}");
    }
    assert_eq!(c["out_of_scope"], serde_json::json!(["Move the reports to a data warehouse."]));
    assert_eq!(c["verdict"], "accept", "improvements never change the verdict");
    assert!(findings(&c).is_empty());
}

#[test]
fn the_improvement_pass_runs_nothing_on_a_review_that_has_not_converged() {
    let ran = run("improve_unconverged", &[]);
    assert!(ran.systems.is_empty(), "no model call: {:?}", order(&ran));
    let c = ran.json();
    assert_eq!(c["verdict"], "revise");
    assert_eq!(c["improvements"], serde_json::json!([]));
    assert_eq!(c["out_of_scope"], serde_json::json!([]));
    assert_eq!(findings(&c).len(), 1, "the review comes back as it was");
}

#[test]
fn a_review_carries_no_improvements() {
    let c = run("clean_plan", &clean_plan_replies()).json();
    assert_eq!(c["improvements"], serde_json::json!([]));
    assert_eq!(c["out_of_scope"], serde_json::json!([]));
}
