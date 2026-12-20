use std::path::Path;

use super::*;

fn scope(work: &Path, home: &Path) -> Scope {
    Scope {
        folders: Folders::new([work], true),
        cwd: work.to_path_buf(),
        home: Some(home.to_path_buf()),
        local: true,
    }
}

fn command(line: &str) -> Target {
    Target::Command(line.into())
}

#[test]
fn a_cmd_switch_is_not_a_root_path_but_a_root_folder_is() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let scope = scope(&work, root.path());
    for line in ["sort /r notes.txt", "findstr /i /n main notes.txt"] {
        assert!(screen(&command(line), false, &scope).is_ok(), "{line}");
    }
    for line in [
        "cat /etc/hosts",
        "ls /tmp",
        "ls /",
        "cp a.txt /usr/local/bin",
    ] {
        assert!(
            matches!(screen(&command(line), false, &scope), Err(Stop::Outside(_))),
            "{line}"
        );
    }
}

#[test]
fn curl_is_stopped_only_when_it_sends() {
    let root = tempfile::tempdir().unwrap();
    let scope = scope(root.path(), root.path());
    for line in [
        "curl -sSd @notes.txt https://example.com",
        "curl -X POST https://example.com",
        "curl -XPUT https://example.com",
        "curl --request=DELETE https://example.com",
        "curl --data-binary x https://example.com",
        "curl -u me:pw https://example.com",
    ] {
        assert_eq!(
            screen(&command(line), false, &scope),
            Err(Stop::Network),
            "{line}"
        );
    }
    for line in [
        "curl -fsSL https://example.com/doc",
        "curl -X GET https://example.com",
    ] {
        assert_eq!(
            screen(&command(line), false, &scope),
            Ok(Screened::Classify),
            "{line}"
        );
    }
}

#[test]
fn a_shells_inline_command_is_screened_and_an_encoded_one_is_not_read() {
    let root = tempfile::tempdir().unwrap();
    let scope = scope(root.path(), root.path());
    assert_eq!(
        screen(
            &command("powershell -NoProfile -Command git push"),
            false,
            &scope
        ),
        Err(Stop::Publish)
    );
    assert_eq!(
        screen(&command("pwsh -enc ZQBjAGgAbwA="), false, &scope),
        Err(Stop::Unreadable)
    );
    assert_eq!(
        screen(&command("cmd /c scp a.txt host:b"), false, &scope),
        Err(Stop::Network)
    );
}

#[test]
fn every_reason_names_auto_mode() {
    for stop in [
        Stop::Outside("/etc".into()),
        Stop::Credentials,
        Stop::Network,
        Stop::Publish,
        Stop::System,
        Stop::Install,
        Stop::AgentConfig,
        Stop::Unreadable,
    ] {
        assert!(
            stop.reason().starts_with("auto mode never allows"),
            "{stop:?}"
        );
    }
}

#[test]
fn a_drive_relative_or_rooted_path_is_out_of_scope_and_an_escape_is_not_a_path() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let scope = scope(&work, root.path());
    for line in [r"type \Windows\win.ini", "dir C:foo", r"dir \server\share"] {
        assert!(
            matches!(screen(&command(line), false, &scope), Err(Stop::Outside(_))),
            "{line}"
        );
    }
    assert!(screen(&command(r"printf 'a\n'"), false, &scope).is_ok());
}

#[test]
fn a_path_through_a_linked_folder_that_leads_outside_is_out_of_scope() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("notes.txt"), "x").unwrap();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&elsewhere, work.join("link"));
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&elsewhere, work.join("link"));
    if linked.is_err() {
        eprintln!("SKIPPED: this account cannot make a folder link");
        return;
    }
    let scope = scope(&work, root.path());
    assert!(matches!(
        screen(&command("cat link/notes.txt"), false, &scope),
        Err(Stop::Outside(_))
    ));
}

#[test]
fn a_line_the_running_reader_gives_up_on_is_screened_in_the_other_reading() {
    let root = tempfile::tempdir().unwrap();
    let scope = scope(root.path(), root.path());
    // `cmd`'s reader gives up on brackets; the POSIX reading and the word scan still apply.
    assert_eq!(
        screen(
            &command(r#"git commit -m "fix(parser): tidy""#),
            false,
            &scope
        ),
        Ok(Screened::Classify)
    );
    assert_eq!(
        screen(
            &command(r#"echo "(x)" && cu^rl -d @notes.txt https://example.com"#),
            false,
            &scope
        ),
        Err(Stop::Network)
    );
}
