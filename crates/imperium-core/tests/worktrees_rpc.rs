//! The Worktrees pane's methods (`worktrees.list`, `.remove`, `.merge`, `.sync`): what the list
//! reports for a session's, a writer's and an external worktree, what removing refuses, a writer's
//! branch merged into its delegator with a checkpoint first, syncing with the base line (conflicts
//! write nothing), `worktrees.cleanup = "on-merge"` and the kept worktrees an archive reports. Every
//! call is the user's own: a token holder gets `-32005`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState, GitWriterTrees};
use imperium_protocol::jsonrpc::{Outcome, Response, codes};
use imperium_tools::WriterTrees;
use serde_json::{Value, json};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            config.parse().unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

/// One call, waiting for a deferred answer; the error carries its code.
async fn call_code(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, (i32, String)> {
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let handled = connection.handle_text(&frame.to_string());
    let response: Response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(60), deferred)
            .await
            .expect("a reply within 60 s"),
        (None, None) => panic!("no reply to {method}"),
    };
    match response.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err((error.code, error.message)),
    }
}

async fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    call_code(connection, method, params)
        .await
        .map_err(|(_, message)| message)
}

async fn shake(mut connection: Connection) -> Connection {
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 13}}),
    )
    .await
    .unwrap();
    connection
}

struct World {
    state: Arc<DaemonState>,
    /// The user's own process (the desktop app).
    user: Connection,
    _home: tempfile::TempDir,
    repo: tempfile::TempDir,
    env: String,
    /// A plain session on the repository: the delegator of the writers.
    delegator: String,
}

async fn world(extra: &str) -> World {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    git(dir, &["init", "-q", "-b", "main"]);
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(name), format!("{name} base\n")).unwrap();
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
    let state = daemon(home.path(), extra);
    let mut user = shake(Connection::new(Arc::clone(&state)).as_desktop_app_for_tests()).await;
    let env = call(
        &mut user,
        "environments.create",
        json!({"name": "Repo", "folders": [dir]}),
    )
    .await
    .unwrap();
    let env = env["id"].as_str().unwrap().to_string();
    let delegator = call(&mut user, "session.create", json!({"environment_id": env}))
        .await
        .unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    World {
        state,
        user,
        _home: home,
        repo,
        env,
        delegator,
    }
}

impl World {
    async fn on_worktree(&mut self) -> (String, PathBuf, String) {
        let created = call(
            &mut self.user,
            "session.create",
            json!({"environment_id": self.env, "worktree": true}),
        )
        .await
        .unwrap();
        (
            created["session_id"].as_str().unwrap().to_string(),
            PathBuf::from(created["worktrees"][0]["path"].as_str().unwrap()),
            created["worktrees"][0]["branch"]
                .as_str()
                .unwrap()
                .to_string(),
        )
    }

    /// Starts a writer for the delegator, applies `edits` in its worktree and finishes it (its
    /// work is committed on its branch). Returns the writer's worktree.
    fn writer(&self, task: &str, edits: &[(&str, &str)]) -> PathBuf {
        let journal = self
            .state
            .paths()
            .data_dir()
            .join("sessions")
            .join(format!("{}.jsonl", self.delegator));
        std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
        let writers = GitWriterTrees::new(&self.delegator, &journal, None);
        let folders = [self.repo.path().canonicalize().unwrap()];
        let started = writers.start(task, &folders).unwrap().unwrap();
        for (name, text) in edits {
            std::fs::write(started.folders[0].join(name), text).unwrap();
        }
        writers.finish(task, true);
        started.folders[0].clone()
    }

    async fn list(&mut self) -> Value {
        call(&mut self.user, "worktrees.list", json!({}))
            .await
            .unwrap()
    }

    async fn rows(&mut self, method: &str, params: Value) -> Result<Value, String> {
        call(&mut self.user, method, params).await
    }
}

fn row<'a>(list: &'a Value, path: &Path) -> &'a Value {
    let wanted = path.canonicalize().unwrap();
    list["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            Path::new(row["path"].as_str().unwrap())
                .canonicalize()
                .ok()
                .as_ref()
                == Some(&wanted)
        })
        .unwrap_or_else(|| panic!("no row for {}: {list}", path.display()))
}

fn text(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name))
        .unwrap()
        .replace("\r\n", "\n")
}

fn external(repo: &Path, parent: &Path, branch: &str) -> PathBuf {
    let path = parent.join(branch);
    git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            &path.display().to_string(),
        ],
    );
    path
}

#[tokio::test]
async fn the_list_reports_owner_distance_and_dirtiness_for_each_kind_of_worktree() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let (session, session_tree, branch) = world.on_worktree().await;
    let writer_tree = world.writer("t1", &[("a.txt", "a from the writer\n")]);
    let outside = tempfile::tempdir().unwrap();
    let external_tree = external(&repo, outside.path(), "by-hand");
    // The base line moves on; the session's worktree gets an uncommitted file.
    std::fs::write(repo.join("c.txt"), "c moved\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "moved on"]);
    std::fs::write(session_tree.join("scratch.txt"), "uncommitted\n").unwrap();

    let list = world.list().await;
    let main = row(&list, &repo);
    assert_eq!(main["main"], true);
    assert_eq!(main["owner"]["kind"], "external");
    assert_eq!(main["bytes"], 0);
    assert_eq!(main["branch"], "main");

    let made = row(&list, &session_tree);
    assert_eq!(made["owner"]["kind"], "session");
    assert_eq!(made["owner"]["session_id"], session);
    assert_eq!(made["branch"], branch);
    assert_eq!(
        (made["ahead"].clone(), made["behind"].clone()),
        (json!(0), json!(1))
    );
    assert_eq!(made["dirty"], true);
    assert_eq!(made["main"], false);
    assert!(made["base"].is_string(), "{made}");
    assert!(made["bytes"].as_u64().unwrap() > 0 && made["bytes_capped"] == false);
    assert_eq!(made["environment_id"], world.env);

    let writer = row(&list, &writer_tree);
    assert_eq!(writer["owner"]["kind"], "writer");
    assert_eq!(writer["owner"]["task_id"], "t1");
    assert_eq!(writer["owner"]["session_id"], world.delegator);
    assert_eq!(
        (writer["ahead"].clone(), writer["behind"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(writer["dirty"], false);

    let outsider = row(&list, &external_tree);
    assert_eq!(outsider["owner"]["kind"], "external");
    assert_eq!(outsider["branch"], "by-hand");
    assert_eq!(
        (outsider["ahead"].clone(), outsider["behind"].clone()),
        (json!(0), json!(1))
    );
    assert_eq!(outsider["main"], false);

    // Scoped to an environment that is not this one, nothing is listed.
    let other = call(
        &mut world.user,
        "worktrees.list",
        json!({"environment_id": "no-such-environment"}),
    )
    .await
    .unwrap();
    assert_eq!(other["worktrees"], json!([]));
}

#[tokio::test]
async fn remove_refuses_the_main_checkout_a_working_session_and_a_dirty_worktree_without_force() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let (_, session_tree, _) = world.on_worktree().await;
    let outside = tempfile::tempdir().unwrap();
    let dirty = external(&repo, outside.path(), "dirty-one");
    let clean = external(&repo, outside.path(), "clean-one");
    std::fs::write(dirty.join("wip.txt"), "wip\n").unwrap();

    let refused = world
        .rows("worktrees.remove", json!({"path": repo, "force": true}))
        .await
        .unwrap_err();
    assert!(refused.contains("main checkout"), "{refused}");
    assert!(repo.join("a.txt").is_file());

    let busy = world
        .rows(
            "worktrees.remove",
            json!({"path": session_tree, "force": true}),
        )
        .await
        .unwrap_err();
    assert!(busy.contains("is working in this worktree"), "{busy}");
    assert!(session_tree.is_dir());

    let uncommitted = world
        .rows("worktrees.remove", json!({"path": dirty}))
        .await
        .unwrap_err();
    assert!(uncommitted.contains("uncommitted changes"), "{uncommitted}");
    assert!(dirty.join("wip.txt").is_file());

    // A clean one goes without force, and its branch stays.
    let removed = world
        .rows("worktrees.remove", json!({"path": clean}))
        .await
        .unwrap();
    assert_eq!(removed["branch"], "clean-one");
    assert!(!clean.exists());
    assert!(git(&repo, &["branch", "--list", "clean-one"]).contains("clean-one"));

    // Forced, a dirty one goes too.
    world
        .rows("worktrees.remove", json!({"path": dirty, "force": true}))
        .await
        .unwrap();
    assert!(!dirty.exists());
    assert!(git(&repo, &["branch", "--list", "dirty-one"]).contains("dirty-one"));
    let list = world.list().await;
    assert!(
        list["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["branch"] != "dirty-one" && row["branch"] != "clean-one"),
        "{list}"
    );
}

#[tokio::test]
async fn merging_a_writers_branch_writes_into_the_delegator_after_a_checkpoint() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let writer_tree = world.writer(
        "t1",
        &[("a.txt", "a from the writer\n"), ("w.txt", "new\n")],
    );
    // The delegator has uncommitted work of its own.
    std::fs::write(repo.join("b.txt"), "b mine\n").unwrap();

    let dry = world
        .rows(
            "worktrees.merge",
            json!({"path": writer_tree, "dry_run": true}),
        )
        .await
        .unwrap();
    assert_eq!(dry["merge"]["merged"], false);
    assert_eq!(
        dry["merge"]["repos"][0]["changed"],
        json!(["a.txt", "w.txt"])
    );
    assert!(dry["merge"]["checkpoint"].is_null() && !dry["removed"].as_bool().unwrap());
    assert_eq!(
        text(&repo, "a.txt"),
        "a.txt base\n",
        "a dry run writes nothing"
    );

    let merged = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap();
    assert_eq!(merged["merge"]["merged"], true, "{merged}");
    assert!(
        merged["merge"]["checkpoint"].is_number(),
        "a checkpoint came first"
    );
    assert_eq!(merged["into_session"], world.delegator);
    assert_eq!(text(&repo, "a.txt"), "a from the writer\n");
    assert_eq!(text(&repo, "w.txt"), "new\n");
    assert_eq!(
        text(&repo, "b.txt"),
        "b mine\n",
        "the delegator's own edit stays"
    );
    assert!(
        writer_tree.is_dir(),
        "the default cleanup keeps the worktree"
    );

    // Rewinding the files to the checkpoint undoes the merge.
    let checkpoint = merged["merge"]["checkpoint"].clone();
    world
        .rows(
            "session.rewind",
            json!({"session_id": world.delegator, "checkpoint": checkpoint, "mode": "files"}),
        )
        .await
        .unwrap();
    assert_eq!(text(&repo, "a.txt"), "a.txt base\n");
    assert!(!repo.join("w.txt").exists());
}

#[tokio::test]
async fn a_writers_conflicting_or_unfinished_work_is_not_merged() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let writer_tree = world.writer("t1", &[("a.txt", "a from the writer\n")]);
    std::fs::write(repo.join("a.txt"), "a from the delegator\n").unwrap();

    let conflict = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap();
    assert_eq!(conflict["merge"]["merged"], false);
    assert_eq!(conflict["merge"]["repos"][0]["conflicts"], json!(["a.txt"]));
    assert_eq!(text(&repo, "a.txt"), "a from the delegator\n");

    // Uncommitted changes in the writer's worktree would be left out: refused.
    std::fs::write(writer_tree.join("late.txt"), "late\n").unwrap();
    let refused = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap_err();
    assert!(refused.contains("uncommitted changes"), "{refused}");

    // A worktree nothing recorded cannot be merged, nor can the main checkout.
    let outside = tempfile::tempdir().unwrap();
    let by_hand = external(&repo, outside.path(), "by-hand");
    let external_refused = world
        .rows("worktrees.merge", json!({"path": by_hand}))
        .await
        .unwrap_err();
    assert!(
        external_refused.contains("not made by Imperium"),
        "{external_refused}"
    );
    let main_refused = world
        .rows("worktrees.merge", json!({"path": repo}))
        .await
        .unwrap_err();
    assert!(main_refused.contains("main checkout"), "{main_refused}");
}

#[tokio::test]
async fn on_merge_removes_a_merged_writers_worktree_and_keeps_its_branch() {
    let mut world = world("[worktrees]\ncleanup = \"on-merge\"\n").await;
    let repo = world.repo.path().to_path_buf();
    let writer_tree = world.writer("t1", &[("w.txt", "new\n")]);
    let branch = git(&writer_tree, &["rev-parse", "--abbrev-ref", "HEAD"]);

    let dry = world
        .rows(
            "worktrees.merge",
            json!({"path": writer_tree, "dry_run": true}),
        )
        .await
        .unwrap();
    assert_eq!(dry["removed"], false);
    assert!(writer_tree.is_dir(), "a dry run removes nothing");

    let merged = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap();
    assert_eq!(merged["merge"]["merged"], true, "{merged}");
    assert_eq!(merged["removed"], true);
    assert!(!writer_tree.exists());
    assert!(git(&repo, &["branch", "--list", &branch]).contains(&branch));
    assert_eq!(text(&repo, "w.txt"), "new\n");
    let list = world.list().await;
    assert!(
        list["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["owner"]["kind"] != "writer"),
        "the record went with the worktree: {list}"
    );
}

#[tokio::test]
async fn sync_reports_conflicts_and_writes_nothing_then_brings_in_a_clean_change() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let (_, tree, _) = world.on_worktree().await;
    // Nothing new on the base line yet.
    let level = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap();
    assert_eq!(level["synced"], false);
    assert!(level["nothing_to_sync"].is_string(), "{level}");

    // The base line changes a.txt; the worktree changes it differently.
    std::fs::write(repo.join("a.txt"), "a moved on\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "moved on"]);
    std::fs::write(tree.join("a.txt"), "a in the worktree\n").unwrap();

    let conflict = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap();
    assert_eq!(conflict["synced"], false);
    assert_eq!(conflict["repos"][0]["conflicts"], json!(["a.txt"]));
    assert_eq!(
        text(&tree, "a.txt"),
        "a in the worktree\n",
        "nothing was written"
    );

    // Without its own edit the change comes in clean; a dry run only says so.
    git(&tree, &["checkout", "--", "a.txt"]);
    let dry = world
        .rows("worktrees.sync", json!({"path": tree, "dry_run": true}))
        .await
        .unwrap();
    assert_eq!(dry["synced"], false);
    assert_eq!(dry["repos"][0]["changed"], json!(["a.txt"]));
    assert_eq!(text(&tree, "a.txt"), "a.txt base\n");

    let synced = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap();
    assert_eq!(synced["synced"], true, "{synced}");
    assert_eq!(text(&tree, "a.txt"), "a moved on\n");

    // A worktree nothing recorded and the main checkout are not synced.
    let outside = tempfile::tempdir().unwrap();
    let by_hand = external(&repo, outside.path(), "by-hand");
    let refused = world
        .rows("worktrees.sync", json!({"path": by_hand}))
        .await
        .unwrap_err();
    assert!(refused.contains("not made by Imperium"), "{refused}");
    let main_refused = world
        .rows("worktrees.sync", json!({"path": repo}))
        .await
        .unwrap_err();
    assert!(main_refused.contains("main checkout"), "{main_refused}");
}

#[tokio::test]
async fn every_action_is_the_users_own_and_a_token_holder_gets_forbidden() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let outside = tempfile::tempdir().unwrap();
    let by_hand = external(&repo, outside.path(), "by-hand");
    // Plain loopback TCP: no process of the user's own on the local socket.
    let mut holder = shake(Connection::new(Arc::clone(&world.state))).await;
    for (method, params) in [
        ("worktrees.list", json!({})),
        ("worktrees.remove", json!({"path": by_hand, "force": true})),
        ("worktrees.merge", json!({"path": by_hand})),
        ("worktrees.sync", json!({"path": by_hand})),
    ] {
        let (code, message) = call_code(&mut holder, method, params).await.unwrap_err();
        assert_eq!(code, codes::FORBIDDEN, "{method}: {message}");
    }
    assert!(by_hand.is_dir(), "nothing was removed");
}

#[tokio::test]
async fn archiving_names_the_worktrees_cleanup_kept() {
    let mut world = world("[worktrees]\ncleanup = \"on-archive\"\n").await;
    let (clean_id, clean_tree, _) = world.on_worktree().await;
    let (dirty_id, dirty_tree, _) = world.on_worktree().await;
    std::fs::write(dirty_tree.join("scratch.txt"), "uncommitted\n").unwrap();

    let clean = call(
        &mut world.user,
        "session.control",
        json!({"session_id": clean_id, "action": "archive"}),
    )
    .await
    .unwrap();
    assert_eq!(clean["kept_worktrees"], json!([]));
    assert!(!clean_tree.exists());

    let dirty = call(
        &mut world.user,
        "session.control",
        json!({"session_id": dirty_id, "action": "archive"}),
    )
    .await
    .unwrap();
    let kept = dirty["kept_worktrees"].as_array().unwrap();
    assert_eq!(kept.len(), 1, "{dirty}");
    assert!(
        Path::new(kept[0].as_str().unwrap()).canonicalize().unwrap()
            == dirty_tree.canonicalize().unwrap()
    );
    assert!(dirty_tree.join("scratch.txt").is_file());
}
