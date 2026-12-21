//! `imperium permissions migrate --dry-run` on a fixture configuration prints the expected
//! report: the conversion of the user's and an environment's saved rules, what is held for
//! review, what a repository's `.claude/settings.json` adds, and every change to what runs
//! unasked. The command reads files only and writes nothing.

use std::process::{Command, Stdio};

use imperium_config::Paths;

fn run(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_imperium"))
        .env("IMPERIUM_HOME", home)
        .env("IMPERIUM_NO_DAEMON_SPAWN", "1")
        .env_remove("IMPERIUM_ISOLATION__TIER")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("the imperium binary runs")
}

#[test]
fn the_dry_run_report_matches_the_snapshot() {
    let home = tempfile::tempdir().unwrap();
    let repository = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::create_dir_all(paths.data_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        r#"[permissions]
rules = [
  { tool = "run_command", pattern = "cargo test", action = "allow" },
  { tool = "run_command", pattern = "python", action = "allow" },
  { tool = "read_file", pattern = "**/.env", action = "deny" },
  { tool = "write_file", pattern = "src/**", action = "ask" },
  { tool = "run_command", pattern = "git push", action = "deny" },
]
"#,
    )
    .unwrap();
    std::fs::create_dir_all(repository.path().join(".claude")).unwrap();
    std::fs::write(
        repository.path().join(".claude").join("settings.json"),
        r#"{
  "permissions": {
    "ask": ["Bash(git push *)"],
    "deny": ["Read(./.env)"],
    "allow": ["Bash(npm test)"],
    "additionalDirectories": ["/"]
  },
  "hooks": {}
}"#,
    )
    .unwrap();
    let folder = repository.path().display().to_string().replace('\\', "/");
    let environments = serde_json::json!({
        "environments": [{
            "id": "e1",
            "name": "work",
            "folders": [folder],
            "permissions": { "rules": [
                { "tool": "run_command", "pattern": "git push", "action": "allow" },
                { "tool": "read_file", "pattern": "docs/**", "action": "allow" }
            ] }
        }]
    });
    std::fs::write(
        paths.data_dir().join("environments.json"),
        environments.to_string(),
    )
    .unwrap();

    let before = std::fs::read_to_string(paths.user_config_file()).unwrap();
    let output = run(home.path(), &["permissions", "migrate", "--dry-run"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    // Nothing was written.
    assert_eq!(
        std::fs::read_to_string(paths.user_config_file()).unwrap(),
        before
    );

    // The repository's folder differs on every run and the separators on every platform.
    let report = String::from_utf8_lossy(&output.stdout)
        .replace('\\', "/")
        .replace(&folder, "<repo>");
    let expected = "\
Permissions migration report (dry run: nothing was written)

your rules
  allow Bash(cargo test *)
  ask Edit(src/**)
  deny Read(**/.env)
  deny Bash(git push *)
  needs review, not applied: Bash(python *) (from allow run_command \"python\"): it would let a command run any code (python runs any code it is given)
  changed: ask write_file \"src/**\": relative path `src/**` stays relative to the working directory; as a deny or ask rule it now also matches below it

environment work
  allow Bash(git push *)
  allow Read(/docs/**)
  changed: allow read_file \"docs/**\": relative path `docs/**` is anchored to the environment's first folder as `/docs/**`
  changed: your environment's `allow run_command \"git push\"` used to override your global `deny run_command \"git push\"`; the deny now wins

repository work
  ask Bash(git push *)
  deny Read(./.env)
  awaiting trust, not applied: allow Bash(npm test) (applies only after you trust this repository for exactly these rules)
  ignored: <repo>/.claude/settings.json: permissions.additionalDirectories is ignored: folders come only from your own config
  ignored: <repo>/.claude/settings.json: hooks is ignored: a repository's hooks would run commands on open, so hooks come only from your own config and installed plugins

what runs unasked changes
  the read-only command set runs without a rule: off until you turn on permissions.read_only_commands
  a command with a redirect can match an allow rule: off until you turn on permissions.check_redirect_targets
  acceptEdits runs mkdir, touch, mv, cp, rm, rmdir and sed -i in scope: off until you turn on permissions.accept_edits_commands
  auto mode's built-in approvals: they apply in auto mode only, and narrow your allow rules there
  headless runs: every command runs only inside the throwaway sandbox and is denied without one
  the starting mode: a new attended session starts in auto once that lands and its conditions hold
  isolation: isolation.tier is not set, so it moves from policy to os where the OS supports it, with a notice
  repository work: 1 allow rule(s) await your trust
";
    assert_eq!(report, expected);
}

#[test]
fn without_the_flag_nothing_is_converted_and_the_command_says_so() {
    let home = tempfile::tempdir().unwrap();
    let output = run(home.path(), &["permissions", "migrate"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--dry-run"), "{stderr}");
}

#[test]
fn an_empty_configuration_has_nothing_to_convert() {
    let home = tempfile::tempdir().unwrap();
    let output = run(home.path(), &["permissions", "migrate", "--dry-run"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        report.contains("your rules\n  nothing to convert\n"),
        "{report}"
    );
}
