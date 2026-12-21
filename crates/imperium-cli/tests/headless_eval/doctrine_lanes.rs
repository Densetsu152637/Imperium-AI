//! DCT-LANES/I8 on the public headless CLI path, using only a loopback model.

use super::{Daemon, endpoint_with, run_args, text_body, tool_call_body, tool_results};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

const HOST_REFERENCE: &str = "lane-fixture:IMPERIUM.md";
const NATIVE_BRIEF: &str = "Native lane acceptance.";
const AEDILE_BRIEF: &str = "Aedile lane acceptance.";

fn write_pack(pack: &Path) {
    let manifest = "iwc = '1.2'\nname = 'lane-fixture'\nskills_prefix = 'doctrine'\n\
        [hosts]\nimperium = 'IMPERIUM.md'\nclaude-code = 'CLAUDE.md'\n\
        [roles]\nleaf = ['workflows/AGENTS.leaf.md']\n";
    for (path, text) in [
        ("imperium-workflow.toml", manifest),
        ("AGENTS.md", "# Shared workflow\n\nCore lane sentinel."),
        ("IMPERIUM.md", "Imperium lane sentinel."),
        ("CLAUDE.md", "Claude-only lane sentinel."),
        ("workflows/AGENTS.leaf.md", "Leaf lane sentinel."),
        (
            "agents/validator.md",
            "---\nname: validator\ndescription: Validates work.\n---\nNative lane profile sentinel.",
        ),
    ] {
        let target = pack.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    }
}

fn handback(task_id: &str) -> String {
    let result = json!({
        "schema": "doctrine-result/1",
        "task_id": task_id,
        "status": "ready for review",
        "verdicts": [{"goal": "Understands the task", "pass": true, "evidence": "fixture"}],
        "commits": [],
        "paths": [],
        "next_action": {"action": "review", "owner": "root"},
        "lessons": [],
    });
    text_body(&format!(
        "Done: reviewed work\nVerified: observed the fixture\nNot done: nothing\n\n```json\n{result}\n```"
    ))
}

fn last_user(body: &Value) -> &str {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default()
}

fn load_required(prompt: &str) -> String {
    let references: Vec<&str> = prompt
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split_once(" (required"))
        .map(|(reference, _)| reference)
        .collect();
    tool_call_body("context_load", &json!({"references": references}))
}

fn scripted_reply(body: &Value) -> String {
    let prompt = last_user(body);
    let stage = tool_results(body);
    if prompt.contains(AEDILE_BRIEF) || body.to_string().contains("You are Aedile") {
        return handback("t2");
    }
    if prompt.contains(NATIVE_BRIEF) {
        return if stage == 0 {
            load_required(prompt)
        } else {
            handback("t1")
        };
    }
    match stage {
        0 => load_required(prompt),
        1 => tool_call_body(
            "spawn_agent",
            &json!({"agent": "doctrine:validator", "brief": NATIVE_BRIEF}),
        ),
        2 => tool_call_body(
            "spawn_agent",
            &json!({"harness": "user:aedile", "brief": AEDILE_BRIEF}),
        ),
        3 => tool_call_body("await_tasks", &json!({})),
        _ => text_body("Both lane checks finished."),
    }
}

fn assert_journal(journal: &Path) {
    let mut loaded = std::collections::BTreeSet::new();
    let mut returned = std::collections::BTreeSet::new();
    for line in fs::read_to_string(journal).unwrap().lines() {
        let AgentEvent { agent_id, event } = serde_json::from_str(line).unwrap();
        match event {
            SessionEvent::ContextLoaded { references }
                if references.iter().any(|reference| reference == HOST_REFERENCE) =>
            {
                loaded.insert(agent_id);
            }
            SessionEvent::TaskFinished {
                task_id,
                ok,
                result,
                report,
                ..
            } => {
                assert!(ok, "{task_id}: {report}");
                let result = result.unwrap_or_else(|| panic!("{task_id}: {report}"));
                assert_eq!(result.task_id, task_id);
                assert_eq!(result.verdicts[0].pass, Some(true));
                returned.insert(task_id);
            }
            _ => {}
        }
    }
    assert_eq!(
        returned.iter().map(String::as_str).collect::<Vec<_>>(),
        ["t1", "t2"]
    );
    assert_eq!(
        loaded.iter().map(String::as_str).collect::<Vec<_>>(),
        ["root", "t1", "t2"]
    );
}

#[tokio::test]
async fn explicit_workflow_pack_runs_native_and_aedile_leaves() {
    let daemon = Daemon::start(
        "[workflow]\nenforce = 'required-before-action'\n[harness]\noffered = ['user:aedile']\n",
    )
    .await;
    let workspace = tempfile::tempdir().unwrap();
    let fixture = tempfile::tempdir().unwrap();
    let pack = fixture.path().join("pack");
    write_pack(&pack);
    let journal = fixture.path().join("journal.jsonl");
    let (url, seen) = endpoint_with(|_, body| scripted_reply(body)).await;
    let outcome = daemon
        .run(&run_args(
            "Delegate the paired lane checks.",
            workspace.path(),
            &url,
            &[
                "--workflow-pack-dir",
                pack.to_str().unwrap(),
                "--journal",
                journal.to_str().unwrap(),
                "--context-tokens",
                "32768",
                "--timeout-s",
                "30",
            ],
        ))
        .await;

    assert_eq!(outcome.code, 0, "{:#}", outcome.json);
    assert_eq!(
        outcome.json["exit_reason"], "completed",
        "{:#}", outcome.json
    );
    assert_journal(&journal);
    let requests = seen.lock().unwrap();
    assert!(last_user(&requests[0]).contains(HOST_REFERENCE));
    let prompts = requests.iter().map(Value::to_string).collect::<Vec<_>>();
    for sentinel in [
        "Core lane sentinel.",
        "Imperium lane sentinel.",
        "Leaf lane sentinel.",
        "Native lane profile sentinel.",
        "You are Aedile",
    ] {
        assert!(
            prompts.iter().any(|prompt| prompt.contains(sentinel)),
            "{sentinel}"
        );
    }
    assert!(
        prompts
            .iter()
            .all(|prompt| !prompt.contains("Claude-only lane sentinel."))
    );
}
