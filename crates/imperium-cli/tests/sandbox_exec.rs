//! `imperium sandbox exec` on Linux: the wrapper runs one argv in a throwaway sandbox built as a
//! run's is, and leaves the host folder as it was. Where bubblewrap cannot run (missing, or user
//! namespaces refused) the tests skip, unless `IMPERIUM_REQUIRE_THROWAWAY` is set, as CI sets it.

#![cfg(target_os = "linux")]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Scratch {
    base: tempfile::TempDir,
}

impl Scratch {
    /// Under the target folder, not `/tmp`, which a sandbox replaces with its own.
    fn new() -> Self {
        let base = tempfile::Builder::new()
            .prefix("wrapper-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        for dir in ["home", "imperium", "cache"] {
            fs::create_dir_all(base.path().join(dir)).unwrap();
        }
        Self { base }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.base.path().canonicalize().unwrap().join(name)
    }

    fn imperium(&self, cwd: &Path, search_path: &str, args: &[&str]) -> Output {
        self.imperium_with(cwd, search_path, &[], args)
    }

    fn imperium_with(
        &self,
        cwd: &Path,
        search_path: &str,
        env: &[(&str, &str)],
        args: &[&str],
    ) -> Output {
        Command::new(env!("CARGO_BIN_EXE_imperium"))
            .env_clear()
            .envs(env.iter().copied())
            .env("PATH", search_path)
            .env("HOME", self.path("home"))
            .env("IMPERIUM_HOME", self.path("imperium"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap()
    }
}

fn required() -> bool {
    std::env::var("IMPERIUM_REQUIRE_THROWAWAY")
        .is_ok_and(|value| !matches!(value.as_str(), "" | "0"))
}

/// Whether the sandbox works here; otherwise the test skips (or fails when it is required).
fn works(scratch: &Scratch) -> bool {
    let out = scratch.imperium(
        &scratch.path("home"),
        "/usr/bin:/bin",
        &["sandbox", "status", "--json"],
    );
    let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    if status["available"] == true {
        return true;
    }
    assert!(!required(), "the sandbox is required here: {status}");
    eprintln!("skipping: {status}");
    false
}

#[test]
fn without_bubblewrap_it_exits_125_and_says_why() {
    let scratch = Scratch::new();
    let ws = scratch.path("ws");
    fs::create_dir_all(&ws).unwrap();
    // bubblewrap's system paths come before `PATH`, so the seam names a program that is not
    // there.
    let out = scratch.imperium_with(
        &ws,
        "/nonexistent-dir",
        &[("IMPERIUM_SANDBOX_BWRAP", "/nonexistent-dir/bwrap")],
        &["sandbox", "exec", "--", "/bin/true"],
    );
    assert_eq!(out.status.code(), Some(125));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("bubblewrap missing"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn it_runs_a_project_test_and_leaves_the_host_scratch_unchanged() {
    let scratch = Scratch::new();
    if !works(&scratch) {
        return;
    }
    let project = scratch.path("scratch/proj");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("mod.py"), "def double(x):\n    return 2 * x\n").unwrap();
    fs::write(
        project.join("test_mod.py"),
        "import unittest\nimport mod\n\nclass T(unittest.TestCase):\n    def test_double(self):\n        self.assertEqual(mod.double(2), 4)\n        open('written.txt', 'w').write('x')\n",
    )
    .unwrap();
    let listing = |dir: &Path| {
        let mut names: Vec<_> = walk(dir);
        names.sort();
        names
    };
    let before = listing(&scratch.path("scratch"));
    let out = scratch.imperium(
        &project,
        "/usr/bin:/bin",
        &[
            "sandbox",
            "exec",
            "--workspace",
            scratch.path("scratch").to_str().unwrap(),
            "--",
            "/usr/bin/python3",
            "-m",
            "unittest",
            "-q",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(listing(&scratch.path("scratch")), before);
}

fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        out.push(entry.path().display().to_string());
        if entry.path().is_dir() {
            out.extend(walk(&entry.path()));
        }
    }
    out
}

#[test]
fn home_is_the_runs_own_and_its_manifest_and_lock_are_not_visible() {
    let scratch = Scratch::new();
    if !works(&scratch) {
        return;
    }
    let ws = scratch.path("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("a.txt"), "a").unwrap();
    let out = scratch.imperium(
        &ws,
        "/usr/bin:/bin",
        &[
            "sandbox",
            "exec",
            "--",
            "/bin/sh",
            "-c",
            "echo HOME=$HOME; touch $HOME/x && echo writable; ls $(dirname $HOME)",
        ],
    );
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let home = text
        .lines()
        .find_map(|line| line.strip_prefix("HOME="))
        .unwrap();
    assert!(home.ends_with("/home"), "{home}");
    assert!(!home.starts_with(scratch.path("home").to_str().unwrap()));
    assert!(text.contains("writable"), "{text}");
    let siblings: Vec<&str> = text
        .lines()
        .skip_while(|line| *line != "writable")
        .skip(1)
        .collect();
    assert_eq!(siblings, ["home", "workspace"], "{text}");
}

#[test]
fn status_names_the_bubblewrap_it_uses() {
    let scratch = Scratch::new();
    if !works(&scratch) {
        return;
    }
    let out = scratch.imperium(
        &scratch.path("home"),
        "/usr/bin:/bin",
        &["sandbox", "status", "--json"],
    );
    let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let program = status["program"].as_str().unwrap_or_default();
    assert!(program.ends_with("/bwrap"), "{status}");
}

#[test]
fn a_disk_cap_stop_exits_99_and_says_why() {
    let scratch = Scratch::new();
    if !works(&scratch) {
        return;
    }
    let ws = scratch.path("ws");
    fs::create_dir_all(&ws).unwrap();
    let out = scratch.imperium(
        &ws,
        "/usr/bin:/bin",
        &[
            "sandbox",
            "exec",
            "--disk-mb",
            "1",
            "--",
            "/bin/sh",
            "-c",
            "mkdir h && chmod 300 h && sleep 30",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(99), "{stderr}");
    assert!(stderr.contains("cannot be read"), "{stderr}");
}
