//! `imperium sandbox exec` on Windows: its command is untrusted, so no words in it may make the
//! program act as the sandbox's own launcher, which applies none of the caller's limits.

#![cfg(windows)]

use std::{
    fs,
    process::{Command, Output},
};

#[test]
fn the_launchers_own_words_are_an_ordinary_program_name() {
    let base = tempfile::Builder::new()
        .prefix("wrapper-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let project = base.path().join("project");
    for dir in ["project", "imperium", "cache"] {
        fs::create_dir_all(base.path().join(dir)).unwrap();
    }
    let imperium = |args: &[&str]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_imperium"))
            .env("IMPERIUM_HOME", base.path().join("imperium"))
            .env("LOCALAPPDATA", base.path().join("cache"))
            .current_dir(&project)
            .args(args)
            .output()
            .unwrap()
    };
    // Its probe makes the shared container, so the launch below would find it.
    let status = imperium(&["sandbox", "status", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();

    let system32 = format!(r"{}\System32", std::env::var("SystemRoot").unwrap());
    let done = imperium(&[
        "sandbox",
        "exec",
        "--network",
        "off",
        "--",
        "imperium-appcontainer-launch",
        "Imperium.Sandbox",
        "Imperium.Sandbox.0123456789abcdef0123456789abcdef",
        "on",
        &system32,
        &format!(r"{system32}\cmd.exe"),
        "/D",
        "/C",
        "echo LAUNCHED",
    ]);
    let stdout = String::from_utf8_lossy(&done.stdout);
    let stderr = String::from_utf8_lossy(&done.stderr);
    assert!(!stdout.contains("LAUNCHED"), "{stdout}{stderr}");
    let launcher_spoke = stderr
        .lines()
        .any(|line| line.starts_with("appcontainer: "));
    assert!(!launcher_spoke, "{stderr}");
    assert_eq!(done.status.code(), Some(125), "{stdout}{stderr}");
    let refusal = if status["available"] == true {
        "the program imperium-appcontainer-launch was not found"
    } else {
        "no sandbox is available here"
    };
    assert!(stderr.contains(refusal), "{status}: {stderr}");
}
