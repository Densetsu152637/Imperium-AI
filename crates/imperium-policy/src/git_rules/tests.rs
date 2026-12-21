use super::*;

/// A push the reader read: refused for a subagent.
fn pushes(line: &str) -> bool {
    scan(line).push
}

/// A push only guessed from the words: asks for a subagent.
fn guessed(line: &str) -> bool {
    let found = scan(line);
    found.may_push && !found.push
}

/// Either.
fn any_push(line: &str) -> bool {
    let found = scan(line);
    found.push || found.may_push
}

fn bypasses(line: &str) -> bool {
    scan(line).bypasses_hooks
}

#[test]
fn a_push_is_seen_in_every_spelling() {
    for line in [
        "git push",
        "git push origin main",
        "git -C ../repo push",
        "git -C \"my repo\" push origin HEAD",
        "git --git-dir=.git --work-tree=. push",
        "git --git-dir .git push",
        "git -c user.name=x push",
        "git --no-pager push",
        "git -c core.autocrlf=false -C dir push --force",
        "GIT_TERMINAL_PROMPT=0 git push",
        "env GIT_TERMINAL_PROMPT=0 git push",
        "env -i git push",
        "env -S 'git push origin main'",
        "sudo git push",
        "nice -n 5 git push",
        "timeout 30 git push",
        "time git push",
        "command git push",
        "exec git push",
        "nohup git push",
        "sh -c 'git push'",
        "bash -c \"git push origin main\"",
        "bash -lc 'cd x && git push'",
        "sh -c \"sh -c 'git push'\"",
        "eval 'git push'",
        "cmd /c git push",
        "cmd /c \"git push\"",
        "cmd /C git -C dir push",
        "cmd.exe /d /c git push",
        "powershell -Command git push",
        "powershell -NoProfile -Command \"git push\"",
        "pwsh -c 'git push'",
        "pwsh git push",
        "powershell -ExecutionPolicy Bypass -Command \"git push\"",
        "& git push",
        "git.exe push",
        "\"C:\\Program Files\\Git\\bin\\git.exe\" push",
        "/usr/bin/git push",
        "GIT push",
        "echo ok && git push",
        "git status; git push",
        "(git push)",
        "x=$(git push)",
        "find . -maxdepth 0 -exec git push \\;",
        "xargs git push",
        "wsl git push",
        "wsl -d Ubuntu -e git push",
        "start /b git push",
        "call git push",
        "su -c 'git push' user",
        "git-push",
        "git send-pack origin main",
        "git subtree push --prefix=x origin main",
        "git svn dcommit",
    ] {
        assert!(pushes(line), "{line}");
    }
}

#[test]
fn a_push_through_an_alias_is_seen() {
    for line in [
        "git -c alias.p=push p",
        "git -c alias.p='push origin' p",
        "git -c alias.up=\"!git push\" up",
        "git -c \"alias.up=!git push\" up",
        "git -C dir -c alias.p=push p origin",
        "git config alias.p push",
        "git config --global alias.p 'push origin'",
        "git config alias.up '!git push'",
        "git config alias.up '!sh -c something'",
        // Global options in the alias, and an alias naming another.
        "git -c \"alias.p=--no-pager push\" p",
        "git -c alias.p='-C dir push' p origin",
        "git -c alias.a=b -c alias.b=push a",
        // Defined from the environment: the value is not known.
        "git --config-env=alias.p=P p",
        "git --config-env alias.p=P status",
        "git config alias.s send-pack",
        "git config alias.h 'http-push x'",
        // Defined through the environment, the value spelled out.
        "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=push git p",
        "env GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.up 'GIT_CONFIG_VALUE_0=!git push' git up",
    ] {
        assert!(pushes(line), "{line}");
    }
    // An alias that does not push, one that names itself, and a config read.
    for line in [
        "git -c alias.st=status st",
        "git -c alias.p=p p",
        "git config alias.st status",
        "git config --get alias.p",
    ] {
        assert!(!any_push(line), "{line}");
    }
    // Through the environment, an alias that does not push is still only a guess.
    assert!(guessed(
        "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.st GIT_CONFIG_VALUE_0=status git st"
    ));
    assert!(bypasses("git -c alias.c='--no-pager commit -n' c"));
    assert!(bypasses("git --config-env=core.hooksPath=HOOKS commit"));
}

#[test]
fn other_git_commands_do_not_push() {
    for line in [
        "git status",
        "git commit -m 'push the button'",
        "git log --oneline",
        "git fetch origin",
        "git pull",
        "git remote -v",
        "git branch -a",
        "git -C dir status",
        "echo git push",
        "cargo test --push",
        "pushd x",
        "grep push file.rs",
        "git stash push -m x",
    ] {
        // `echo git push` and `git stash push` are the cases a line read as words only
        // could confuse; the reader names the program, so they are not seen as pushes.
        assert!(!pushes(line), "{line}");
    }
}

#[test]
fn a_line_that_cannot_be_read_is_looked_at_as_words() {
    // A program built by the shell, beside `push`; a launcher whose words come from
    // elsewhere: only guessed, so a subagent is asked rather than refused.
    for line in [
        "$GIT push",
        "\"$(command -v git)\" push",
        "g=git; $g push",
        "echo push | xargs git",
    ] {
        assert!(guessed(line), "{line}");
    }
    // An unparseable line: the part the reader could read may name the push itself.
    assert!(any_push("git push \"unclosed"));
    for line in ["$GIT status", "echo hello world"] {
        assert!(!any_push(line), "{line}");
    }
}

#[test]
fn a_program_named_by_a_cmd_variable_is_looked_at_as_words() {
    for line in ["%GIT% push", "!GIT! push", "set G=git& %G% push"] {
        assert!(guessed(line), "{line}");
    }
    assert!(bypasses("%GIT% commit --no-verify"));
    assert!(!any_push("%GIT% status"));
}

#[test]
fn a_push_only_guessed_from_words_is_not_taken_as_read() {
    for line in [
        // ANSI-C quoting makes the line unparseable; the message names `push`.
        "git commit -m $'fix push\\n'",
        // Names the settings an alias could be defined through.
        r#"rg -n "GIT_CONFIG|alias\." src"#,
        // An alias whose value the line does not spell out.
        "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=$V git p",
    ] {
        assert!(guessed(line), "{line}");
    }
    // A line over the reader's limit is not read past it.
    let long = format!("git commit -m '{}' && git push", "x".repeat(10_000));
    assert!(guessed(&long));
}

#[test]
fn a_long_chain_of_launchers_is_read_quickly() {
    for launcher in ["start ", "call ", "start /b "] {
        let line = format!("{}git push", launcher.repeat(200));
        let started = std::time::Instant::now();
        let found = scan(&line);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{launcher}"
        );
        assert!(found.push || found.may_push, "{launcher}");
    }
    let line = format!("{}git status", "start ".repeat(200));
    assert_eq!(scan(&line), GitUse::default());
}

#[test]
fn powershell_runs_its_strings_and_started_processes() {
    for line in [
        "iex 'git push'",
        "Invoke-Expression 'git push origin main'",
        "Invoke-Expression -Command 'git push'",
        "powershell -Command \"iex 'git push'\"",
        "pwsh -c \"Invoke-Expression -Command 'git push origin'\"",
        "Start-Process git -ArgumentList 'push','origin'",
        "Start-Process git -ArgumentList 'push', 'origin'",
        "Start-Process -FilePath git -ArgumentList push -Wait",
        "Start-Process -Wait -NoNewWindow git 'push origin'",
        "saps git push",
        "powershell -Command \"Start-Process git -ArgumentList 'push'\"",
        "powershell -Command \"start git -ArgumentList 'push','origin'\"",
    ] {
        assert!(pushes(line), "{line}");
    }
    for line in [
        "iex 'git status'",
        "Start-Process git -ArgumentList 'status'",
        "Start-Process notepad",
    ] {
        assert!(!any_push(line), "{line}");
    }
    assert!(bypasses("iex 'git commit --no-verify -m x'"));
    assert!(bypasses(
        "Start-Process git -ArgumentList 'commit','--no-verify'"
    ));
}

#[test]
fn the_github_cli_pushes_with_repo_create_and_asks_with_repo_sync() {
    for line in [
        "gh repo create my-repo --public --source=. --push",
        "gh repo create --private --source . --remote origin --push",
        "gh repo create x --source=. --push=1",
        "gh repo create x --source=. --push=t",
        "gh repo create x --source=. --push=true",
        "gh.exe repo create x --source=. --push",
    ] {
        assert!(pushes(line), "{line}");
    }
    for line in ["gh repo sync", "gh repo sync owner/fork --branch main"] {
        assert!(guessed(line), "{line}");
    }
    for line in [
        "gh repo create x --public",
        "gh repo create x --push=false",
        "gh pr list",
        "gh repo view",
    ] {
        assert!(!any_push(line), "{line}");
    }
}

#[test]
fn hook_bypasses_are_seen_in_every_spelling() {
    for line in [
        "git commit --no-verify",
        "git commit --no-verify -m x",
        "git commit -m x --no-verify",
        "git commit --no-ver -m x",
        "git commit -n -m x",
        "git commit -nm x",
        "git commit -anm x",
        "git commit -a -n",
        "git -C dir commit -n",
        "git -c user.name=x commit -n",
        "git push --no-verify",
        "git push origin main --no-verify",
        "git merge --no-verify topic",
        "git am --no-verify x.patch",
        "git am -n x.patch",
        "git rebase --no-verify main",
        "git pull --no-verify",
        "git pull --rebase --no-verify origin main",
        "git -c core.hooksPath=x commit",
        "git -c core.hookspath=/dev/null commit -m x",
        "git -c CORE.HOOKSPATH=x commit",
        "git -c \"core.hooksPath=x\" commit",
        "git -c core.hooks\"\"Path=x commit",
        "git --config-env=core.hooksPath=HOOKS commit",
        "git config core.hooksPath /tmp/hooks",
        "git config --global core.hooksPath .githooks",
        "git config --unset core.hooksPath",
        "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.hooksPath GIT_CONFIG_VALUE_0=x git commit",
        "env GIT_CONFIG_PARAMETERS=\"'core.hookspath'='x'\" git commit",
        "env git commit --no-verify",
        "sudo git commit -n",
        "sh -c 'git commit --no-verify -m x'",
        "bash -lc \"git commit -n -m x\"",
        "cmd /c git commit --no-verify -m x",
        "cmd /c git -c core.hooksPath=x commit",
        "powershell -Command \"git commit -n -m x\"",
        "pwsh -c 'git push --no-verify'",
        "git -c alias.c='commit -n' c",
        "git.exe commit --no-verify",
        "$GIT commit --no-verify",
        "xargs git commit --no-verify",
    ] {
        assert!(bypasses(line), "{line}");
    }
}

#[test]
fn other_commits_do_not_bypass_a_hook() {
    for line in [
        "git commit -m x",
        "git commit -am 'no verify'",
        "git commit -m -n",
        "git commit -mn",
        "git commit --amend --no-edit",
        "git commit --no-gpg-sign -m x",
        "git push",
        "git push -n",
        "git push --dry-run",
        "git merge -n topic",
        "git rebase -n main",
        "git pull -n",
        "git pull --no-verify-signatures",
        "git status -n",
        "git -c user.name=x commit -m x",
        "git config user.name x",
        "git log --grep=--no-verify",
        "echo --no-verify",
        "echo core.hooksPath",
        "cargo test -n",
    ] {
        assert!(!bypasses(line), "{line}");
    }
}

#[test]
fn reading_the_hooks_path_alone_does_not_ask() {
    for line in [
        "git config --get core.hooksPath",
        "git config --global --get core.hooksPath",
        "git config get core.hooksPath",
        "git config get --show-origin core.hooksPath",
        "git config --list",
    ] {
        assert!(!bypasses(line), "{line}");
    }
    for line in [
        // `--comment` takes `--get` as its value: this writes the setting.
        "git config --comment --get core.hooksPath /dev/null",
        "git config --comm --get core.hooksPath /dev/null",
        "git config --get core.hooksPath /dev/null",
        "git config --get --get-all core.hooksPath",
        "git config --type=path --get core.hooksPath",
        "git config --get core.hooksPath && git -c core.hooksPath=x commit",
        "git config --get core.hooksPath; git commit -m x",
        "git config --unset core.hooksPath",
        "git config core.hooksPath x",
        "env GIT_CONFIG_PARAMETERS=x git config --get core.hooksPath",
        "git -c core.hooksPath=x config --get core.hooksPath",
    ] {
        assert!(bypasses(line), "{line}");
    }
}

#[test]
fn a_line_nested_deeper_than_is_read_is_looked_at_as_words() {
    let nest = |inner: &str| {
        let mut line = inner.to_string();
        for _ in 0..7 {
            line = format!("sh -c '{}'", line.replace('\'', r"'\''"));
        }
        line
    };
    let line = nest("git push");
    assert!(any_push(&line), "{line}");
    let line = nest("git commit --no-verify");
    assert!(bypasses(&line), "{line}");
}

#[test]
fn a_commit_message_that_names_the_words_is_not_a_push_or_a_bypass() {
    for line in [
        "git commit -m \"fix: push handler (retry!)\"",
        "git commit -m \"never use --no-verify or push 100%\"",
        "git commit -F msg.txt",
    ] {
        assert!(!pushes(line), "{line}");
        assert!(!bypasses(line), "{line}");
    }
}
