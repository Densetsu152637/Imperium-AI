//! The file pane's read side (`files.roots`, `files.read`): paths are confined to a session's
//! folders, nothing is read through a link that leaves them, handles are bounded and closed
//! before a session is archived, and what a file holds decides how it is shown.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use imperium_core::files::{FilesError, MAX_HANDLES};
use imperium_core::{DaemonState, SessionOptions};
use imperium_protocol::methods::{FileKind, FileRootKind, FilesReadParams};

fn settings() -> imperium_config::Settings {
    imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             [workflow]\nenabled = false"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap()
}

fn daemon(home: &Path) -> Arc<DaemonState> {
    DaemonState::new(imperium_config::Paths::under(home), settings(), None)
}

fn start(daemon: &DaemonState, folder: &Path) -> String {
    daemon
        .create_session(&folder.display().to_string(), None)
        .unwrap()
        .0
        .id()
        .to_string()
}

fn params(session: &str, root: u32, path: &str) -> FilesReadParams {
    FilesReadParams {
        session_id: session.to_string(),
        root,
        path: path.to_string(),
        offset: None,
        length: None,
    }
}

async fn text(daemon: &DaemonState, session: &str, path: &str) -> String {
    daemon
        .files_read(params(session, 0, path))
        .await
        .unwrap()
        .text
        .unwrap()
}

fn refused(result: Result<imperium_protocol::methods::FileContent, FilesError>) -> String {
    result.expect_err("the read should be refused").to_string()
}

/// A canonical, temporary folder (macOS' `/var` and Windows' short names resolved).
fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(dir.path()).unwrap();
    (dir, path)
}

/// Makes `link` lead to the folder `target`: a symbolic link, or on Windows (where that needs a
/// privilege a runner may lack) a junction, which needs none. False when neither could be made.
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|output| output.status.success())
    }
}

fn unlink_dir(link: &Path) {
    // A symbolic link to a folder on Unix is a file; a junction or directory link on Windows
    // is removed as a folder (which does not touch what it leads to).
    if fs::remove_file(link).is_err() {
        let _ = fs::remove_dir(link);
    }
}

#[tokio::test]
async fn reads_inside_the_roots_work_and_the_roots_are_listed() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join("src/deep")).unwrap();
    fs::write(project.join("src/deep/a.txt"), "hello\n").unwrap();
    fs::write(project.join("top.txt"), "top").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);

    let roots = daemon.files_roots(&session).unwrap();
    assert_eq!(roots[0].index, 0);
    assert_eq!(roots[0].kind, FileRootKind::Folder);
    assert_eq!(
        roots[0].label,
        project.file_name().unwrap().to_string_lossy()
    );
    assert_eq!(text(&daemon, &session, "src/deep/a.txt").await, "hello\n");
    assert_eq!(
        text(&daemon, &session, "./src//deep/./a.txt").await,
        "hello\n"
    );
    assert_eq!(text(&daemon, &session, "top.txt").await, "top");
    let read = daemon
        .files_read(params(&session, 0, "top.txt"))
        .await
        .unwrap();
    assert_eq!((read.kind, read.size, read.offset), (FileKind::Text, 3, 0));
    assert!(read.next_offset.is_none() && !read.etag.is_empty() && read.modified_ms > 0);
    // A file that is not there, a folder, and a root that is not.
    assert!(refused(daemon.files_read(params(&session, 0, "nope.txt")).await).contains("no such"));
    assert!(refused(daemon.files_read(params(&session, 0, "src")).await).contains("regular"));
    assert!(matches!(
        daemon.files_read(params(&session, 9, "top.txt")).await,
        Err(FilesError::NoRoot(9))
    ));
    assert!(matches!(
        daemon
            .files_read(params("no-such-session", 0, "top.txt"))
            .await,
        Err(FilesError::NoSession(_))
    ));
}

#[tokio::test]
async fn escaping_and_device_spellings_are_refused_before_anything_opens() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("a.txt"), "x").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let outside = project.parent().unwrap().display().to_string();
    for path in [
        "../a.txt",
        "a/../../a.txt",
        "/etc/passwd",
        &outside,
        r"C:\Windows\win.ini",
        "C:/Windows/win.ini",
        r"\\server\share\x",
        r"\\?\C:\Windows",
        r"\\?\UNC\server\share",
        "a.txt:stream",
        "a.txt::$DATA",
        "NUL.txt",
        "con",
        "dir/CONIN$",
        "CONOUT$",
        "COM\u{b9}",
        "LPT\u{b3}.log",
        "nul.",
        "nul ",
    ] {
        let result = daemon.files_read(params(&session, 0, path)).await;
        assert!(
            matches!(result, Err(FilesError::BadPath(_))),
            "{path:?} should be refused: {result:?}"
        );
    }
}

#[tokio::test]
async fn a_link_to_outside_is_refused_and_a_link_to_inside_reads() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("secret.txt"), "OUTSIDE").unwrap();
    fs::create_dir(project.join("real")).unwrap();
    fs::write(project.join("real/in.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    if !link_dir(&outside, &project.join("out")) {
        eprintln!("skipped: this runner can make neither a symbolic link nor a junction");
        return;
    }
    let result = daemon
        .files_read(params(&session, 0, "out/secret.txt"))
        .await;
    assert!(
        result.is_err(),
        "a link to outside must not be followed: {result:?}"
    );
    if link_dir(&project.join("real"), &project.join("alias")) {
        let inside = daemon.files_read(params(&session, 0, "alias/in.txt")).await;
        // Where the platform's links are followed inside, this reads; a platform that refuses
        // every link says so, and never serves bytes from outside.
        match inside {
            Ok(content) => assert_eq!(content.text.as_deref(), Some("inside")),
            Err(error) => eprintln!("a link to inside was refused: {error}"),
        }
    } else {
        eprintln!("skipped the inside link: none could be made");
    }
}

#[tokio::test]
async fn a_folder_swapped_for_a_link_while_reading_never_gives_outside_bytes() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("f.txt"), "OUTSIDE").unwrap();
    let swap = project.join("swap");
    fs::create_dir(&swap).unwrap();
    fs::write(swap.join("f.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    // One link first, so a runner that cannot make links skips instead of testing nothing.
    if !link_dir(&outside, &project.join("probe")) {
        eprintln!("skipped: this runner can make neither a symbolic link nor a junction");
        return;
    }
    unlink_dir(&project.join("probe"));

    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let (stop, swap, outside) = (stop.clone(), swap.clone(), outside.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let _ = fs::remove_dir_all(&swap);
                link_dir(&outside, &swap);
                std::thread::sleep(Duration::from_micros(200));
                unlink_dir(&swap);
                let _ = fs::create_dir(&swap);
                let _ = fs::write(swap.join("f.txt"), "inside");
                std::thread::sleep(Duration::from_micros(200));
            }
        })
    };
    let mut inside = 0;
    for _ in 0..600 {
        if let Ok(content) = daemon.files_read(params(&session, 0, "swap/f.txt")).await {
            let read = content.text.unwrap();
            assert_ne!(read, "OUTSIDE", "bytes from outside the root were served");
            inside += 1;
        }
    }
    stop.store(true, Ordering::SeqCst);
    swapper.join().unwrap();
    eprintln!("{inside} of 600 reads got through while the folder was swapped");
}

#[tokio::test]
async fn a_root_swapped_for_a_link_before_its_first_open_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, base) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("a.txt"), "OUTSIDE").unwrap();
    let project = base.join("proj");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    // After the session exists and before any `files.*` call.
    fs::rename(&project, base.join("proj-old")).unwrap();
    if !link_dir(&outside, &project) {
        eprintln!("skipped: this runner can make neither a symbolic link nor a junction");
        return;
    }
    let error = refused(daemon.files_read(params(&session, 0, "a.txt")).await);
    assert!(error.contains("replaced"), "{error}");
    unlink_dir(&project);
}

#[tokio::test]
async fn a_root_whose_folder_above_leads_elsewhere_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, base) = folder();
    let (_keep_other, other) = folder();
    // `base/up/proj` is the root; `other/proj` is a different plain folder.
    fs::create_dir_all(base.join("up/proj")).unwrap();
    fs::write(base.join("up/proj/a.txt"), "inside").unwrap();
    fs::create_dir_all(other.join("proj")).unwrap();
    fs::write(other.join("proj/a.txt"), "OTHER").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &base.join("up/proj"));
    fs::rename(base.join("up"), base.join("up-old")).unwrap();
    if !link_dir(&other, &base.join("up")) {
        eprintln!("skipped: this runner can make neither a symbolic link nor a junction");
        return;
    }
    let error = refused(daemon.files_read(params(&session, 0, "a.txt")).await);
    assert!(error.contains("replaced"), "{error}");
    unlink_dir(&base.join("up"));
}

fn record_path(home: &Path, session: &str) -> PathBuf {
    imperium_config::Paths::under(home)
        .data_dir()
        .join("sessions")
        .join(format!("{session}.meta.json"))
}

#[tokio::test]
async fn a_plain_folder_at_its_unchanged_path_is_accepted_and_recorded_again() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let first = daemon(home.path());
    let session = start(&first, &project);
    drop(first);
    // The stored identity no longer matches the folder: a remount whose ids are not stable.
    let path = record_path(home.path(), &session);
    let mut meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let real = meta["root_ids"][0]["id"].as_str().unwrap().to_string();
    assert!(meta["root_ids"][0]["path"].as_str().is_some());
    meta["root_ids"][0]["id"] = "edited".into();
    fs::write(&path, meta.to_string()).unwrap();

    let second = daemon(home.path());
    assert_eq!(second.resume_sessions(), 1);
    assert_eq!(text(&second, &session, "a.txt").await, "inside");
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        after["root_ids"][0]["id"], real,
        "the identity is recorded again"
    );
}

#[tokio::test]
async fn an_old_record_without_identities_loads_and_gets_them() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let first = daemon(home.path());
    let session = start(&first, &project);
    drop(first);
    let path = record_path(home.path(), &session);
    let mut meta: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    meta.as_object_mut().unwrap().remove("root_ids");
    fs::write(&path, meta.to_string()).unwrap();

    let second = daemon(home.path());
    assert_eq!(second.resume_sessions(), 1);
    assert_eq!(text(&second, &session, "a.txt").await, "inside");
    let after: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(
        after["root_ids"][0]["id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
}

#[tokio::test]
async fn five_hundred_sessions_hold_at_most_sixty_four_handles() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, base) = folder();
    let daemon = daemon(home.path());
    let mut sessions = Vec::new();
    for number in 0..500 {
        let (first, second) = (
            base.join(format!("a{number}")),
            base.join(format!("b{number}")),
        );
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(first.join("f.txt"), format!("a{number}")).unwrap();
        fs::write(second.join("f.txt"), format!("b{number}")).unwrap();
        let (session, _) = daemon
            .create_session_with(
                &first.display().to_string(),
                None,
                SessionOptions {
                    folders: vec![second.display().to_string()],
                    ..SessionOptions::default()
                },
            )
            .unwrap();
        sessions.push(session.id().to_string());
    }
    for (number, session) in sessions.iter().enumerate() {
        assert_eq!(daemon.files_roots(session).unwrap().len(), 2);
        assert_eq!(text(&daemon, session, "f.txt").await, format!("a{number}"));
        let second = daemon
            .files_read(params(session, 1, "f.txt"))
            .await
            .unwrap();
        assert_eq!(second.text.unwrap(), format!("b{number}"));
        assert!(daemon.files().open_handles() <= MAX_HANDLES);
    }
    assert_eq!(daemon.files().open_handles(), MAX_HANDLES);
}

#[tokio::test]
async fn archiving_with_roots_open_lets_the_folders_be_removed() {
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let project = fs::canonicalize(base.path()).unwrap().join("proj");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    assert_eq!(text(&daemon, &session, "a.txt").await, "inside");
    assert_eq!(daemon.files().open_handles(), 1);

    daemon.archive(&session).unwrap();
    assert_eq!(daemon.files().open_handles(), 0);
    // On Windows an open handle would make this fail.
    fs::remove_dir_all(&project).unwrap();
    assert!(matches!(
        daemon.files_read(params(&session, 0, "a.txt")).await,
        Err(FilesError::Archived(_))
    ));
    assert!(matches!(
        daemon.files_roots(&session),
        Err(FilesError::Archived(_))
    ));
}

#[tokio::test]
async fn deleting_a_session_closes_its_handles_first() {
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let project = fs::canonicalize(base.path()).unwrap().join("proj");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "inside").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    assert_eq!(text(&daemon, &session, "a.txt").await, "inside");
    daemon.delete_session(&session, false).unwrap();
    assert_eq!(daemon.files().open_handles(), 0);
    fs::remove_dir_all(&project).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_pipe_is_refused_at_once_without_blocking() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let made = std::process::Command::new("mkfifo")
        .arg(project.join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        daemon.files_read(params(&session, 0, "pipe")),
    )
    .await
    .expect("a pipe must not block the read");
    assert!(matches!(result, Err(FilesError::NotAFile)), "{result:?}");
}

#[tokio::test]
async fn text_is_paged_in_mebibytes_and_what_is_in_a_file_decides_its_kind() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    // 3 MiB of lines that end in a two-byte character at every position a cut can fall.
    let mut big = String::new();
    while big.len() < 3 * 1024 * 1024 {
        big.push_str("line \u{e9}\u{e9}\u{e9} and more\n");
    }
    fs::write(project.join("big.txt"), &big).unwrap();
    fs::write(project.join("zero.bin"), b"abc\0def").unwrap();
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend("hi \u{1f600}\n".encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(project.join("wide.txt"), &utf16).unwrap();
    let png: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
    fs::write(project.join("looks-like-text.txt"), png).unwrap();
    fs::write(project.join("really-text.png"), "just words").unwrap();
    fs::write(
        project.join("logo.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .unwrap();
    fs::write(project.join("bad.txt"), b"ok \xff\xfe ok").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);

    // The pages, each cut at a character, put the file back together.
    let mut joined = String::new();
    let mut offset = 0;
    let mut pages = 0;
    loop {
        let mut call = params(&session, 0, "big.txt");
        call.offset = Some(offset);
        let page = daemon.files_read(call).await.unwrap();
        assert_eq!(page.offset, offset);
        assert!(page.text.as_ref().unwrap().len() <= 1024 * 1024);
        joined.push_str(&page.text.unwrap());
        pages += 1;
        match page.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert!(pages >= 3, "{pages} pages");
    assert_eq!(joined, big);
    // An offset inside a character starts at the next one.
    let mut inside = params(&session, 0, "big.txt");
    inside.offset = Some(("line \u{e9}".len() - 1) as u64);
    let page = daemon.files_read(inside).await.unwrap();
    assert_eq!(page.offset, "line \u{e9}".len() as u64);

    let binary = daemon
        .files_read(params(&session, 0, "zero.bin"))
        .await
        .unwrap();
    assert_eq!(binary.kind, FileKind::Binary);
    assert!(binary.text.is_none());

    let wide = daemon
        .files_read(params(&session, 0, "wide.txt"))
        .await
        .unwrap();
    assert_eq!(wide.kind, FileKind::Text);
    assert_eq!(wide.encoding.as_deref(), Some("utf-16le"));
    assert_eq!(wide.text.as_deref(), Some("hi \u{1f600}\n"));

    let image = daemon
        .files_read(params(&session, 0, "looks-like-text.txt"))
        .await
        .unwrap();
    assert_eq!(image.kind, FileKind::Image);
    assert_eq!(image.image.as_ref().unwrap().mime, "image/png");
    let words = daemon
        .files_read(params(&session, 0, "really-text.png"))
        .await
        .unwrap();
    assert_eq!(
        (words.kind, words.text.as_deref()),
        (FileKind::Text, Some("just words"))
    );
    let svg = daemon
        .files_read(params(&session, 0, "logo.svg"))
        .await
        .unwrap();
    assert_eq!(svg.kind, FileKind::Text);

    let bad = daemon
        .files_read(params(&session, 0, "bad.txt"))
        .await
        .unwrap();
    assert_eq!(bad.text.as_deref(), Some("ok \u{fffd}\u{fffd} ok"));
    assert!(bad.note.is_some());
}

#[tokio::test]
async fn an_etag_changes_with_the_file() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::write(project.join("a.txt"), "one").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let first = daemon
        .files_read(params(&session, 0, "a.txt"))
        .await
        .unwrap();
    let again = daemon
        .files_read(params(&session, 0, "a.txt"))
        .await
        .unwrap();
    assert_eq!(first.etag, again.etag);
    fs::write(project.join("a.txt"), "two!").unwrap();
    let changed = daemon
        .files_read(params(&session, 0, "a.txt"))
        .await
        .unwrap();
    assert_ne!(first.etag, changed.etag);
}

fn list_params(session: &str, path: Option<&str>) -> imperium_protocol::methods::FilesListParams {
    imperium_protocol::methods::FilesListParams {
        session_id: session.to_string(),
        root: 0,
        path: path.map(str::to_string),
        show_ignored: false,
    }
}

/// `files.list`: a folder's entries, folders first; links listed as links and never followed
/// out of the root; spelling refused as `files.read` refuses it.
#[tokio::test]
async fn folders_are_listed_inside_the_root_only() {
    use imperium_protocol::methods::FileEntryKind;
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("secret.txt"), "OUTSIDE").unwrap();
    fs::create_dir_all(project.join("src/deep")).unwrap();
    fs::write(project.join("src/a.txt"), "hello").unwrap();
    fs::write(project.join("b.txt"), "bb").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let linked = link_dir(&outside, &project.join("out"));

    let top = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let names: Vec<_> = top.entries.iter().map(|e| e.name.as_str()).collect();
    if linked {
        assert_eq!(names, ["src", "b.txt", "out"]);
        let out = top.entries.iter().find(|e| e.name == "out").unwrap();
        assert_eq!(out.kind, FileEntryKind::Link);
    } else {
        assert_eq!(names, ["src", "b.txt"]);
    }
    assert_eq!(top.entries[1].size, 2);
    assert!(!top.truncated);

    let src = daemon
        .files_list(list_params(&session, Some("src")))
        .await
        .unwrap();
    let names: Vec<_> = src
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("deep", FileEntryKind::Folder),
            ("a.txt", FileEntryKind::File)
        ]
    );

    for bad in ["../", "/etc", "C:/x", r"src\deep"] {
        let refused = daemon.files_list(list_params(&session, Some(bad))).await;
        assert!(refused.is_err(), "{bad}: {refused:?}");
    }
    assert!(
        daemon
            .files_list(list_params(&session, Some("b.txt")))
            .await
            .is_err()
    );
    assert!(
        daemon
            .files_list(list_params(&session, Some("nope")))
            .await
            .is_err()
    );
    if linked {
        let through = daemon.files_list(list_params(&session, Some("out"))).await;
        assert!(
            through.is_err(),
            "a link out must not be listed: {through:?}"
        );
        unlink_dir(&project.join("out"));
    }
    let other = daemon
        .files_list(imperium_protocol::methods::FilesListParams {
            session_id: "no-such-session".into(),
            root: 0,
            path: None,
            show_ignored: false,
        })
        .await;
    assert!(other.is_err());
}

fn show(session: &str, path: Option<&str>) -> imperium_protocol::methods::FilesListParams {
    imperium_protocol::methods::FilesListParams {
        show_ignored: true,
        ..list_params(session, path)
    }
}

async fn names(
    daemon: &DaemonState,
    params: imperium_protocol::methods::FilesListParams,
) -> Vec<String> {
    daemon
        .files_list(params)
        .await
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| entry.name)
        .collect()
}

/// An ignored file is hidden unless `show_ignored`, and then marked; a nested `.gitignore`
/// applies to its own folder only; `.git` counts as ignored; negations and folder patterns work.
#[tokio::test]
async fn ignored_entries_are_hidden_unless_asked_for() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join("sub/deep")).unwrap();
    fs::create_dir_all(project.join("target")).unwrap();
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::write(project.join(".gitignore"), "*.log\ntarget/\n!keep.log\n").unwrap();
    fs::write(project.join("a.log"), "").unwrap();
    fs::write(project.join("keep.log"), "").unwrap();
    fs::write(project.join("a.txt"), "").unwrap();
    fs::write(project.join("target/out.bin"), "").unwrap();
    fs::write(project.join("sub/.gitignore"), "*.tmp\n").unwrap();
    fs::write(project.join("sub/x.tmp"), "").unwrap();
    fs::write(project.join("sub/x.log"), "").unwrap();
    fs::write(project.join("sub/deep/y.tmp"), "").unwrap();
    fs::write(project.join("top.tmp"), "").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);

    assert_eq!(
        names(&daemon, list_params(&session, None)).await,
        ["sub", ".gitignore", "a.txt", "keep.log", "top.tmp"]
    );
    let all = daemon.files_list(show(&session, None)).await.unwrap();
    let marked: Vec<_> = all
        .entries
        .iter()
        .filter(|entry| entry.ignored)
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(marked, [".git", "target", "a.log"]);
    // The nested file hides `*.tmp` in its folder and below, and not above it.
    assert_eq!(
        names(&daemon, list_params(&session, Some("sub"))).await,
        ["deep", ".gitignore"]
    );
    assert_eq!(
        names(&daemon, list_params(&session, Some("sub/deep"))).await,
        Vec::<String>::new()
    );
    // Shown, the root's `*.log` and the nested `*.tmp` still list `x.log` and `x.tmp`.
    assert_eq!(
        names(&daemon, show(&session, Some("sub"))).await,
        ["deep", ".gitignore", "x.log", "x.tmp"]
    );
    // An ignored folder hides what it holds, even when asked for by name.
    assert!(
        names(&daemon, list_params(&session, Some("target")))
            .await
            .is_empty()
    );
    let inside = daemon
        .files_list(show(&session, Some("target")))
        .await
        .unwrap();
    assert!(inside.entries.iter().all(|entry| entry.ignored));
    assert_eq!(inside.entries.len(), 1);
}

/// A link to outside is listed with `link_outside` and its target's names are never listed; a
/// link inside is not marked.
#[tokio::test]
async fn a_link_to_outside_is_marked_and_never_followed() {
    use imperium_protocol::methods::FileEntryKind;
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let (_keep_outside, outside) = folder();
    fs::write(outside.join("secret.txt"), "OUTSIDE").unwrap();
    fs::create_dir_all(project.join("real")).unwrap();
    fs::write(project.join("real/a.txt"), "a").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    if !link_dir(&outside, &project.join("out")) {
        eprintln!("skipped: no link could be made on this runner");
        return;
    }
    assert!(link_dir(&project.join("real"), &project.join("inside")));
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let out = listed.entries.iter().find(|e| e.name == "out").unwrap();
    assert_eq!((out.kind, out.link_outside), (FileEntryKind::Link, true));
    let inside = listed.entries.iter().find(|e| e.name == "inside").unwrap();
    assert!(!inside.link_outside);
    assert!(listed.entries.iter().all(|e| e.name != "secret.txt"));
    assert!(
        daemon
            .files_list(list_params(&session, Some("out")))
            .await
            .is_err()
    );
    unlink_dir(&project.join("out"));
    unlink_dir(&project.join("inside"));
}

/// An absolute link to a nested folder under the root is not marked, while one to a sibling
/// folder whose name merely starts with the root's name is.
#[tokio::test]
async fn an_absolute_link_is_inside_only_when_it_resolves_under_the_root() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    fs::create_dir_all(project.join("real/deeper")).unwrap();
    let sibling = PathBuf::from(format!("{}-sibling", project.display()));
    fs::create_dir_all(&sibling).unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let made = link_dir(&project.join("real/deeper"), &project.join("nested"))
        && link_dir(&sibling, &project.join("near"));
    if !made {
        eprintln!("skipped: no link could be made on this runner");
        let _ = fs::remove_dir_all(&sibling);
        return;
    }
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let nested = listed.entries.iter().find(|e| e.name == "nested").unwrap();
    assert!(!nested.link_outside);
    let near = listed.entries.iter().find(|e| e.name == "near").unwrap();
    assert!(near.link_outside);
    unlink_dir(&project.join("nested"));
    unlink_dir(&project.join("near"));
    let _ = fs::remove_dir_all(&sibling);
}

/// A link whose target is a network share path is marked outside, and resolving it is never
/// tried (that could reach out over SMB).
#[cfg(windows)]
#[tokio::test]
async fn a_link_to_a_network_share_is_marked_outside() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    if !link_dir(
        Path::new(r"\\imperium-test-host.invalid\share"),
        &project.join("unc"),
    ) {
        eprintln!("skipped: no link could be made on this runner");
        return;
    }
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let unc = listed.entries.iter().find(|e| e.name == "unc").unwrap();
    assert!(unc.link_outside);
    unlink_dir(&project.join("unc"));
}

/// A link to a path below the root that runs through another link to a network share is marked
/// outside, and the share is never opened.
#[cfg(windows)]
#[tokio::test]
async fn a_link_through_an_in_root_link_to_a_share_is_marked_outside() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let share = Path::new(r"\\imperium-test-host.invalid\share");
    if !link_dir(share, &project.join("l2"))
        || !link_dir(&project.join("l2").join("x"), &project.join("chain"))
    {
        eprintln!("skipped: no link could be made on this runner");
        unlink_dir(&project.join("l2"));
        return;
    }
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    let chain = listed.entries.iter().find(|e| e.name == "chain").unwrap();
    assert!(chain.link_outside);
    unlink_dir(&project.join("chain"));
    unlink_dir(&project.join("l2"));
}

/// A FIFO lists as `other`.
#[cfg(unix)]
#[tokio::test]
async fn a_pipe_lists_as_other() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(project.join("pipe"))
            .status()
            .unwrap()
            .success()
    );
    // A pipe named `.gitignore` must not make a listing wait.
    assert!(
        std::process::Command::new("mkfifo")
            .arg(project.join(".gitignore"))
            .status()
            .unwrap()
            .success()
    );
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let listed = tokio::time::timeout(
        Duration::from_secs(10),
        daemon.files_list(list_params(&session, None)),
    )
    .await
    .expect("a pipe must not block a listing")
    .unwrap();
    let pipe = listed.entries.iter().find(|e| e.name == "pipe").unwrap();
    assert_eq!(pipe.kind, imperium_protocol::methods::FileEntryKind::Other);
}

/// 2500 entries list as 2000 with `truncated`, and the cut keeps the first by order: a folder
/// made last and a name sorting first are present, folders first.
#[tokio::test]
async fn more_than_two_thousand_entries_are_cut_with_truncated() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, project) = folder();
    for number in 0..2500 {
        fs::write(project.join(format!("f{number:04}.txt")), "").unwrap();
    }
    // Made last, so directory order cannot be what puts them first.
    fs::create_dir(project.join("zfolder")).unwrap();
    fs::write(project.join("a-first.txt"), "").unwrap();
    let daemon = daemon(home.path());
    let session = start(&daemon, &project);
    let listed = daemon
        .files_list(list_params(&session, None))
        .await
        .unwrap();
    assert_eq!(listed.entries.len(), 2000);
    assert!(listed.truncated);
    assert_eq!(listed.entries[0].name, "zfolder");
    assert_eq!(listed.entries[1].name, "a-first.txt");
    assert_eq!(listed.entries[2].name, "f0000.txt");
}

fn locate(session: &str, path: &str) -> imperium_protocol::methods::FilesLocateParams {
    imperium_protocol::methods::FilesLocateParams {
        session_id: session.to_string(),
        path: path.to_string(),
    }
}

/// `locate` maps an absolute path and one relative to the working folder to `{root, path}`,
/// picks the right root of several, and refuses anything outside (another session's folder, a
/// link that leaves, `..`) with the reason.
#[tokio::test]
async fn locate_maps_paths_inside_and_refuses_the_rest() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, first) = folder();
    let (_keep2, second) = folder();
    let (_keep3, other_session) = folder();
    fs::create_dir_all(first.join("src")).unwrap();
    fs::write(first.join("src/a.rs"), "").unwrap();
    fs::write(second.join("b.txt"), "").unwrap();
    fs::write(other_session.join("c.txt"), "").unwrap();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(
            &first.display().to_string(),
            None,
            SessionOptions {
                folders: vec![second.display().to_string()],
                ..SessionOptions::default()
            },
        )
        .unwrap();
    let session = session.id().to_string();
    let _sibling = start(&daemon, &other_session);

    let at = |located: imperium_protocol::methods::FilesLocateResult| (located.root, located.path);
    let abs = first.join("src").join("a.rs").display().to_string();
    assert_eq!(
        at(daemon.files_locate(locate(&session, &abs)).await.unwrap()),
        (0, "src/a.rs".to_string())
    );
    assert_eq!(
        at(daemon
            .files_locate(locate(&session, "src/a.rs"))
            .await
            .unwrap()),
        (0, "src/a.rs".to_string())
    );
    assert_eq!(
        at(daemon
            .files_locate(locate(&session, "./src/../src/a.rs"))
            .await
            .unwrap()),
        (0, "src/a.rs".to_string())
    );
    assert_eq!(
        at(daemon
            .files_locate(locate(
                &session,
                &second.join("b.txt").display().to_string()
            ))
            .await
            .unwrap()),
        (1, "b.txt".to_string())
    );
    // The root itself, and a file not made yet.
    assert_eq!(
        at(daemon
            .files_locate(locate(&session, &first.display().to_string()))
            .await
            .unwrap()),
        (0, String::new())
    );
    assert_eq!(
        at(daemon
            .files_locate(locate(&session, "src/new.rs"))
            .await
            .unwrap()),
        (0, "src/new.rs".to_string())
    );
    // What the locate says the other methods read.
    assert!(
        daemon
            .files_read(params(&session, 1, "b.txt"))
            .await
            .is_ok()
    );

    let sibling_file = other_session.join("c.txt").display().to_string();
    for bad in [
        sibling_file.as_str(),
        "../",
        "src/../../x",
        "missing/../../x",
        "a\0b",
    ] {
        let refused = daemon.files_locate(locate(&session, bad)).await;
        let message = refused.expect_err(bad).to_string();
        assert!(!message.is_empty(), "{bad}");
    }
    let message = daemon
        .files_locate(locate(&session, &sibling_file))
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("not inside any folder"), "{message}");

    // A link inside the folder that leads out is outside.
    if link_dir(&other_session, &first.join("gate")) {
        let through = daemon.files_locate(locate(&session, "gate/c.txt")).await;
        assert!(through.is_err(), "{through:?}");
        unlink_dir(&first.join("gate"));
    }
    assert!(
        daemon
            .files_locate(locate("no-such-session", "a"))
            .await
            .is_err()
    );
}

/// A path outside every root is refused by its spelling, before any file system call: a UNC name
/// (an attacker's share) is answered at once and never opens a network connection.
#[tokio::test]
async fn locate_refuses_a_path_outside_the_roots_before_touching_the_file_system() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, first) = folder();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(
            &first.display().to_string(),
            None,
            SessionOptions::default(),
        )
        .unwrap();
    let session = session.id().to_string();
    let climb = format!("{}/../../../../x.md", first.display());
    for crafted in [
        r"\\attacker.invalid\share\x.md",
        "//attacker.invalid/share/x.md",
        r"\\?\UNC\attacker.invalid\share\x.md",
        climb.as_str(),
    ] {
        let started = std::time::Instant::now();
        let message = daemon
            .files_locate(locate(&session, crafted))
            .await
            .expect_err(crafted)
            .to_string();
        assert!(
            message.contains("not inside any folder") || message.contains("outside"),
            "{crafted}: {message}"
        );
        // A network attempt would take far longer than a spelling check.
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "{crafted}"
        );
    }
}

/// A name made only of dots and spaces, or ending in a dot or space, is refused by `locate` as by
/// every other `files.*` method: Windows could read `.. ` or `...` as `..`.
#[tokio::test]
async fn locate_refuses_names_of_dots_and_spaces() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, first) = folder();
    fs::create_dir_all(first.join("src")).unwrap();
    fs::write(first.join("src/a.rs"), "").unwrap();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(
            &first.display().to_string(),
            None,
            SessionOptions::default(),
        )
        .unwrap();
    let session = session.id().to_string();
    let absolute = first
        .join("src")
        .join(".. ")
        .join("a.rs")
        .display()
        .to_string();
    let mut crafted_paths = vec![
        "src/.. /a.rs",
        "src/... /a.rs",
        "src/./. /a.rs",
        absolute.as_str(),
    ];
    // Only Windows rewrites a name that ends in a dot or a space; elsewhere it is a plain name.
    if cfg!(windows) {
        crafted_paths.extend(["src./a.rs", "src/a.rs ", "src/a.rs."]);
    } else {
        assert!(
            daemon
                .files_locate(locate(&session, "src/a.rs."))
                .await
                .is_ok()
        );
    }
    for crafted in crafted_paths {
        let message = daemon
            .files_locate(locate(&session, crafted))
            .await
            .expect_err(crafted)
            .to_string();
        assert!(
            message.contains("dots and spaces") || message.contains("ends in a dot or a space"),
            "{crafted}: {message}"
        );
    }
    assert!(
        daemon
            .files_locate(locate(&session, "src/a.rs"))
            .await
            .is_ok()
    );
}

/// Only the names below the root are judged: a session folder under a folder called `aux` (a
/// Windows device name, an ordinary name elsewhere) is located like any other.
#[cfg(unix)]
#[tokio::test]
async fn locate_judges_only_the_names_below_the_root() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, outer) = folder();
    let root = outer.join("aux").join("proj.");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), "").unwrap();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(&root.display().to_string(), None, SessionOptions::default())
        .unwrap();
    let session = session.id().to_string();
    let absolute = root.join("src").join("a.rs").display().to_string();
    for path in ["src/a.rs", absolute.as_str()] {
        let located = daemon.files_locate(locate(&session, path)).await.unwrap();
        assert_eq!(
            (located.root, located.path.as_str()),
            (0, "src/a.rs"),
            "{path}"
        );
    }
    // Below the root the same rules as files.read still hold.
    assert!(
        daemon
            .files_locate(locate(&session, "src/.. /a.rs"))
            .await
            .is_err()
    );
    assert!(
        daemon
            .files_locate(locate(&session, "src/nul.txt"))
            .await
            .is_err()
    );
}

/// `files.locate` opens the path it checked: `<root>/.. /../x` is worked out by its spelling to
/// `<root>/x` (the `.. ` name is cancelled by the `..` after it) and is resolved strictly as that,
/// so nothing above the root is touched; Windows never sees the `.. ` it could read as `..`.
#[tokio::test]
async fn locate_opens_the_path_it_checked() {
    let home = tempfile::tempdir().unwrap();
    let (_keep, outer) = folder();
    let root = outer.join("proj");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("x"), "").unwrap();
    // A file of the same name above the root, which a climb would find instead.
    fs::write(outer.join("x"), "").unwrap();
    let daemon = daemon(home.path());
    let (session, _) = daemon
        .create_session_with(&root.display().to_string(), None, SessionOptions::default())
        .unwrap();
    let session = session.id().to_string();
    let crafted = root.join(".. ").join("..").join("x").display().to_string();
    for path in [crafted.as_str(), ".. /../x"] {
        let located = daemon.files_locate(locate(&session, path)).await.unwrap();
        assert_eq!((located.root, located.path.as_str()), (0, "x"), "{path}");
    }
    // A `.. ` that is not cancelled is a name below the root, and refused.
    assert!(
        daemon
            .files_locate(locate(&session, ".. /x"))
            .await
            .is_err()
    );
}
