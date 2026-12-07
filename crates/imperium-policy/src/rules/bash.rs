//! `Bash(...)` rules: whole-text wildcard patterns, matched against the commands the
//! [reader](super::reader) finds in a line.
//!
//! A part is matched in every form that remains as wrappers and leading assignments are
//! stripped: `NODE_ENV=test timeout 30 npm test` is matched as written, as `timeout 30 npm test`
//! and as `npm test`. An allow rule matches past an assignment only for the names in
//! [`SAFE_ASSIGNMENTS`] and never past a launcher (`sudo`, `env`, `exec`); deny and ask rules
//! match past any. Deny and ask rules also match a program spelled with quotes, a path, another
//! case or `.exe` (`r''m`, `/bin/RM`), and a part whose program cannot be named matches all of
//! them.

use super::RuleKind;
use super::reader::CommandPart;

/// Variables an allow rule matches past: `NODE_ENV=test npm test` is `npm test`.
///
/// Claude Code strips "certain known-safe" variables but does not publish the list, so this is
/// a conservative subset: locale, terminal and colour settings, log levels and runtime flags
/// that cannot change which program runs, load code, or redirect output. A name not listed
/// (`PATH`, `LD_PRELOAD`, `NODE_OPTIONS`, `GIT_*`, `HOME`, proxies, ...) stops an allow rule.
/// Source: <https://code.claude.com/docs/en/permissions> (wrappers).
pub const SAFE_ASSIGNMENTS: &[&str] = &[
    "NODE_ENV",
    "CI",
    "TZ",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_COLLATE",
    "LC_TIME",
    "LC_MESSAGES",
    "TERM",
    "NO_COLOR",
    "FORCE_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "RUST_LOG",
    "RUST_BACKTRACE",
    "RUST_LIB_BACKTRACE",
    "RUST_TEST_THREADS",
    "CARGO_TERM_COLOR",
    "GOOS",
    "GOARCH",
    "CGO_ENABLED",
    "PYTHONUNBUFFERED",
    "PYTHONDONTWRITEBYTECODE",
    "PYTHONHASHSEED",
    "NODE_NO_WARNINGS",
];

/// A parsed `Bash(...)` specifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPattern {
    tokens: Vec<Token>,
    /// For a rule whose only wildcard is a trailing ` *` (or `:*`): the command without it,
    /// which the rule also matches.
    bare: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Literal(Vec<char>),
    Star,
}

impl CommandPattern {
    /// Parses the text between the parentheses of a `Bash(...)` rule. `*` stands for any text,
    /// spaces included; `\*` is a literal star and `\\` a backslash. A trailing ` *` or `:*`
    /// also matches the bare command; `:*` elsewhere is literal.
    ///
    /// # Errors
    ///
    /// Returns a message when the pattern is empty.
    pub fn parse(specifier: &str) -> Result<Self, String> {
        let specifier = specifier.trim();
        if specifier.is_empty() {
            return Err("a Bash pattern cannot be empty".to_string());
        }
        let (body, colon) = match specifier.strip_suffix(":*") {
            Some(body) if !body.ends_with('\\') => (body, true),
            _ => (specifier, false),
        };
        let mut tokens: Vec<Token> = Vec::new();
        let mut chars = body.chars().peekable();
        let mut literal: Vec<char> = Vec::new();
        let mut stars = 0usize;
        while let Some(c) = chars.next() {
            match c {
                '\\' if matches!(chars.peek(), Some('*' | '\\')) => {
                    literal.extend(chars.next());
                }
                '*' => {
                    if !literal.is_empty() {
                        tokens.push(Token::Literal(std::mem::take(&mut literal)));
                    }
                    if tokens.last() != Some(&Token::Star) {
                        tokens.push(Token::Star);
                    }
                    stars += 1;
                }
                other => literal.push(other),
            }
        }
        if colon {
            literal.push(' ');
        }
        if !literal.is_empty() {
            tokens.push(Token::Literal(literal));
        }
        if colon {
            tokens.push(Token::Star);
            stars += 1;
        }
        // `Bash(ls *)`, `Bash(ls:*)`: the only wildcard is a trailing ` *`.
        let bare = match tokens.as_slice() {
            [Token::Literal(head), Token::Star] if stars == 1 && head.last() == Some(&' ') => {
                Some(head[..head.len() - 1].iter().collect::<String>())
            }
            _ => None,
        };
        if tokens.is_empty() {
            return Err("a Bash pattern cannot be empty".to_string());
        }
        Ok(Self { tokens, bare })
    }

    /// Whether the pattern matches `text` as a whole.
    #[must_use]
    pub fn matches_text(&self, text: &str) -> bool {
        if self.bare.as_deref() == Some(text) {
            return true;
        }
        wildcard(&self.tokens, text)
    }

    /// Whether the pattern matches a command in any form its wrappers strip to. `kind` decides
    /// what may be stripped and matched (see the module docs).
    #[must_use]
    pub fn matches_part(&self, part: &CommandPart, kind: RuleKind) -> bool {
        if part.dynamic {
            return kind != RuleKind::Allow;
        }
        part.candidates(kind).any(|text| self.matches_text(text))
    }
}

/// Whether `pattern`, where `*` stands for any text, matches all of `text`.
#[must_use]
pub fn star_match(pattern: &str, text: &str) -> bool {
    let mut tokens = Vec::new();
    for (index, piece) in pattern.split('*').enumerate() {
        if index > 0 && tokens.last() != Some(&Token::Star) {
            tokens.push(Token::Star);
        }
        if !piece.is_empty() {
            tokens.push(Token::Literal(piece.chars().collect()));
        }
    }
    wildcard(&tokens, text)
}

fn wildcard(tokens: &[Token], text: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let n = text.len();
    let mut states = vec![false; n + 1];
    states[0] = true;
    for token in tokens {
        let mut next = vec![false; n + 1];
        match token {
            Token::Star => {
                let mut open = false;
                for j in 0..=n {
                    open |= states[j];
                    next[j] = open;
                }
            }
            Token::Literal(literal) => {
                for j in 0..=n {
                    if states[j]
                        && j + literal.len() <= n
                        && text[j..j + literal.len()] == literal[..]
                    {
                        next[j + literal.len()] = true;
                    }
                }
            }
        }
        states = next;
    }
    states[n]
}

#[cfg(test)]
mod tests {
    use super::super::reader::{
        CommandAnalysis, Dialect, MAX_LINE, Redirect, RedirectKind, analyse as read,
    };
    use super::*;

    fn analyse(line: &str) -> CommandAnalysis {
        read(line, Dialect::Posix)
    }

    fn pattern(text: &str) -> CommandPattern {
        CommandPattern::parse(text).unwrap()
    }

    fn allows(rule: &str, line: &str) -> bool {
        let analysis = analyse(line);
        let pattern = pattern(rule);
        analysis.parseable
            && analysis.parts.iter().any(|part| !part.embedded)
            && analysis
                .parts
                .iter()
                .filter(|part| !part.embedded)
                .all(|part| pattern.matches_part(part, RuleKind::Allow))
    }

    fn denies(rule: &str, line: &str) -> bool {
        let analysis = analyse(line);
        let pattern = pattern(rule);
        analysis
            .parts
            .iter()
            .any(|part| pattern.matches_part(part, RuleKind::Deny))
    }

    #[test]
    fn the_wildcard_table() {
        // (rule, matches, does not match)
        let table: &[(&str, &[&str], &[&str])] = &[
            (
                "npm run build",
                &["npm run build"],
                &["npm run build --watch"],
            ),
            (
                "npm run *",
                &["npm run build", "npm run test --watch", "npm run"],
                &["npm install"],
            ),
            (
                "git log * main",
                &[
                    "git log --oneline main",
                    "git log -5 main",
                    "git log --output=f main",
                ],
                &["git log main", "git push origin main"],
            ),
            (
                "git * main",
                &[
                    "git merge main",
                    "git push origin main",
                    "git -c core.fsmonitor=x diff main",
                ],
                &["git log"],
            ),
            (
                "* --version",
                &["node --version", "bash -c 'echo hi' --version"],
                &["node -v"],
            ),
            ("ls *", &["ls -la", "ls"], &["lsof"]),
            ("ls*", &["ls -la", "lsof"], &[]),
            ("* --help *", &["npm --help x"], &["npm --help"]),
            ("ls:*", &["ls -la", "ls"], &["lsof"]),
        ];
        for (rule, yes, no) in table {
            for line in *yes {
                assert!(allows(rule, line), "`{rule}` should match `{line}`");
            }
            for line in *no {
                assert!(!allows(rule, line), "`{rule}` should not match `{line}`");
            }
        }
    }

    #[test]
    fn colon_star_is_only_special_at_the_end() {
        assert!(!allows("git:* push", "git status push"));
        assert!(allows("git:* push", "git:a push"));
    }

    #[test]
    fn escaped_stars_are_literal() {
        assert!(allows(r"echo \*", "echo *"));
        assert!(!allows(r"echo \*", "echo hi"));
    }

    #[test]
    fn an_empty_pattern_is_an_error() {
        assert!(CommandPattern::parse("  ").is_err());
    }

    #[test]
    fn every_separator_splits_and_every_part_must_match() {
        for line in [
            "safe && other",
            "safe || other",
            "safe ; other",
            "safe | other",
            "safe |& other",
            "safe & other",
            "safe\nother",
        ] {
            assert_eq!(analyse(line).parts.len(), 2, "{line}");
            assert!(!allows("safe *", line), "{line}");
            assert!(denies("other", line), "{line}");
        }
        assert!(allows("safe *", "safe a && safe b | safe c"));
    }

    #[test]
    fn substitutions_and_bodies_are_commands_for_deny_and_ask() {
        for line in [
            "echo \"$(git clean -f)\"",
            "echo `git clean -f`",
            "cat <(git clean -f)",
            "(cd /tmp && git clean -f)",
            "for f in a b; do git clean -f; done",
            "if true; then git clean -f; fi",
            "while true; do git clean -f; done",
            "cd /tmp && git clean -f",
        ] {
            assert!(denies("git clean *", line), "{line}");
            assert!(analyse(line).parseable, "{line}");
        }
        assert!(!allows("echo *", "echo $(git clean -f)"));
        assert!(!denies("git clean *", "echo 'git clean -f'"));
    }

    #[test]
    fn a_for_loop_header_is_not_a_command() {
        let analysis = analyse("for f in $(ls); do echo $f; done");
        let texts: Vec<_> = analysis.parts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["ls", "echo $f"]);
    }

    #[test]
    fn dangling_operators_and_open_quotes_are_unparseable() {
        for line in [
            "npm test &&",
            "npm test ||",
            "npm test |",
            "npm test &&\n",
            "&& npm test",
            "echo 'open",
            "echo \"open",
            "echo $(open",
            "echo `open",
            "echo )",
            "a && && b",
        ] {
            let analysis = analyse(line);
            assert!(!analysis.parseable, "{line}");
            assert!(!allows("npm *", line), "{line}");
            assert!(!allows("echo *", line), "{line}");
        }
        // A deny rule still sees what could be read.
        assert!(denies("npm test", "npm test &&"));
        // A trailing `;` or `&`, and an operator continued on the next line, are fine.
        for line in [
            "npm test;",
            "npm test &",
            "npm test &&\n npm run x",
            "npm test \\\n --x",
        ] {
            assert!(analyse(line).parseable, "{line}");
        }
        let long = format!("echo {}", "a".repeat(MAX_LINE));
        assert!(!analyse(&long).parseable);
    }

    #[test]
    fn wrappers_are_stripped_before_matching() {
        for line in [
            "timeout 30 npm test",
            "timeout -k 5 30 npm test",
            "timeout --signal=KILL 30 npm test",
            "time npm test",
            "time -p npm test",
            "nice npm test",
            "nice -n 5 npm test",
            "nohup npm test",
            "stdbuf -o0 npm test",
            "stdbuf -o L npm test",
            "command npm test",
            "builtin npm test",
            "noglob npm test",
            "nohup timeout 5 nice -n 3 npm test",
            "NODE_ENV=test npm test",
            "CI=1 timeout 5 npm test",
        ] {
            assert!(allows("npm test *", line), "{line}");
        }
        assert!(allows("grep *", "xargs grep pattern"));
        assert!(!allows("grep *", "xargs -n1 grep pattern"));
        assert!(!allows("npm test *", "command -v npm test"));
        assert!(!allows("npm test *", "devbox run npm test"));
        assert!(!allows("npm test *", "npx npm test"));
        assert!(!allows("npm test *", "timeout 30"));
    }

    #[test]
    fn allow_rules_match_past_only_safe_assignments() {
        assert!(allows("npm test *", "NODE_ENV=test npm test"));
        assert!(allows("npm test *", "NODE_ENV=test CI=1 npm test"));
        assert!(!allows("npm test *", "FOO=bar npm test"));
        assert!(!allows("npm test *", "NODE_ENV=test FOO=bar npm test"));
        assert!(!allows("npm test *", "PATH=/evil:$PATH npm test"));
        assert!(!allows("npm test *", "LD_PRELOAD=/x.so npm test"));
        // Deny and ask match past any assignment.
        assert!(denies("rm *", "FOO=bar rm -rf tmp/"));
        assert!(denies("rm *", "FOO=bar timeout 5 rm -rf tmp/"));
        // A rule that names the assignment matches the line as written.
        assert!(allows("FOO=bar npm *", "FOO=bar npm test"));
        let part = &analyse("A=1 B=2 timeout 5 npm test").parts[0];
        assert_eq!(part.assigned, ["A", "B"]);
        assert_eq!(part.core, ["npm", "test"]);
    }

    #[test]
    fn deny_rules_also_match_a_program_written_with_a_path() {
        assert!(denies("rm *", "/bin/rm -rf build"));
        assert!(denies("rm *", "RM.EXE -rf build"));
        assert!(denies("curl *", "/usr/bin/curl https://example.com"));
        assert!(!allows("rm *", "/bin/rm build"));
        // A deny rule reads through `sh -c`, but not through `git -C`.
        assert!(denies("rm *", "bash -c 'rm -rf build/'"));
        assert!(!denies("git push *", "git -C . push origin main"));
    }

    #[test]
    fn redirections_are_removed_from_the_command_and_listed() {
        let analysis = analyse("npm test > out.txt 2>&1");
        assert_eq!(analysis.parts[0].text, "npm test");
        assert_eq!(
            analysis.redirects,
            [Redirect {
                kind: RedirectKind::Output,
                target: "out.txt".into(),
                uncertain: false
            }]
        );
        assert!(allows("npm test", "npm test > out.txt"));
        assert!(allows("npm test", "npm test 2>&1"));
        assert!(allows("npm test", "npm test>out.txt"));
    }

    #[test]
    fn every_redirect_form_is_found() {
        let cases: &[(&str, RedirectKind, &str)] = &[
            ("a > f", RedirectKind::Output, "f"),
            ("a >> f", RedirectKind::Output, "f"),
            ("a 2> f", RedirectKind::Output, "f"),
            ("a 2>> f", RedirectKind::Output, "f"),
            ("a &> f", RedirectKind::Output, "f"),
            ("a &>> f", RedirectKind::Output, "f"),
            ("a >| f", RedirectKind::Output, "f"),
            ("a >& f", RedirectKind::Output, "f"),
            ("a > 'my file'", RedirectKind::Output, "my file"),
            ("a < f", RedirectKind::Input, "f"),
            ("a 0< f", RedirectKind::Input, "f"),
        ];
        for (line, kind, target) in cases {
            let analysis = analyse(line);
            assert!(analysis.parseable, "{line}");
            assert_eq!(analysis.parts[0].text, "a", "{line}");
            assert_eq!(analysis.redirects.len(), 1, "{line}");
            assert_eq!(analysis.redirects[0].kind, *kind, "{line}");
            assert_eq!(analysis.redirects[0].target, *target, "{line}");
        }
    }

    #[test]
    fn redirects_that_name_no_file_are_not_listed() {
        for line in [
            "a > /dev/null",
            "a 2>&1",
            "a >&2",
            "a 2>/dev/null",
            "a <&3",
            "a <<< 'text'",
            "a >&-",
        ] {
            assert!(analyse(line).redirects.is_empty(), "{line}");
        }
    }

    #[test]
    fn uncertain_targets_are_flagged() {
        for line in [
            "a > ~/x",
            "a > *.log",
            "a > $OUT",
            "a > $(pwd)/x",
            "a < ~/in",
        ] {
            let analysis = analyse(line);
            assert!(
                analysis.redirects.iter().any(|r| r.uncertain),
                "{line}: {:?}",
                analysis.redirects
            );
        }
        assert!(!analyse("a > out.txt").redirects[0].uncertain);
    }

    #[test]
    fn tee_destinations_are_output_targets() {
        let analysis = analyse("make | tee build.log");
        assert_eq!(analysis.redirects.len(), 1);
        assert_eq!(analysis.redirects[0].target, "build.log");
        assert_eq!(analysis.redirects[0].kind, RedirectKind::Output);
        let analysis = analyse("make | tee -a one two");
        assert_eq!(
            analysis
                .redirects
                .iter()
                .map(|r| r.target.as_str())
                .collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert!(analyse("echo hi | tee").redirects.is_empty());
        assert!(analyse("timeout 5 tee ~/x").redirects[0].uncertain);
    }

    #[test]
    fn here_documents_are_skipped_and_their_substitutions_read() {
        let analysis = analyse("cat <<EOF\nline one\nrm -rf /\nEOF\nnpm test");
        let texts: Vec<_> = analysis.parts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["cat", "npm test"]);
        assert!(analysis.parseable);
        assert!(analysis.redirects.is_empty());

        let expanding = analyse("cat <<EOF\nhello $(git clean -f)\nEOF\n");
        assert!(denies(
            "git clean *",
            "cat <<EOF\nhello $(git clean -f)\nEOF\n"
        ));
        assert!(expanding.parseable);

        // A quoted delimiter does not expand.
        let quoted = analyse("cat <<'EOF'\nhello $(git clean -f)\nEOF\n");
        assert_eq!(quoted.parts.len(), 1);

        let tabs = analyse("cat <<-EOF\n\tbody\n\tEOF\nls");
        assert_eq!(tabs.parts.len(), 2);

        // A document that never ends is not fully read.
        assert!(!analyse("cat <<EOF\nbody\n").parseable);
    }

    #[test]
    fn quotes_hide_separators_and_comments_are_ignored() {
        let analysis = analyse("echo 'a && b' \"c ; d\" # && rm -rf /");
        assert_eq!(analysis.parts.len(), 1);
        assert!(analysis.parseable);
        assert!(!denies("rm *", "echo 'a ; rm x'"));
        assert!(denies("rm *", "echo 'a' ; rm x"));
    }

    #[test]
    fn arithmetic_is_not_a_command() {
        let analysis = analyse("echo $((1 + 2)) && ls");
        assert_eq!(analysis.parts.len(), 2);
        assert!(analysis.parseable);
        assert!(denies("git clean *", "echo $(( $(git clean -f) + 1 ))"));
    }
}

#[cfg(test)]
mod hardening {
    use super::super::reader::{CommandAnalysis, Dialect, RedirectKind, analyse};
    use super::*;

    const PAYLOAD: &str = "printf EXEC%s MARK";

    fn read(line: &str) -> CommandAnalysis {
        analyse(line, Dialect::Posix)
    }

    fn allows_with(rules: &[&str], line: &str, dialect: Dialect) -> bool {
        let analysis = analyse(line, dialect);
        let patterns: Vec<_> = rules
            .iter()
            .map(|rule| CommandPattern::parse(rule).unwrap())
            .collect();
        analysis.parseable
            && analysis.parts.iter().any(|part| !part.embedded)
            && analysis
                .parts
                .iter()
                .filter(|part| !part.embedded)
                .all(|part| {
                    patterns
                        .iter()
                        .any(|pattern| pattern.matches_part(part, RuleKind::Allow))
                })
    }

    fn allows(rule: &str, line: &str) -> bool {
        allows_with(&[rule], line, Dialect::Posix)
    }

    fn denies(rule: &str, line: &str) -> bool {
        let pattern = CommandPattern::parse(rule).unwrap();
        read(line)
            .parts
            .iter()
            .any(|part| pattern.matches_part(part, RuleKind::Deny))
    }

    /// Lines that hide a second command from a naive reader. Each runs `PAYLOAD` in bash.
    fn bypasses() -> Vec<String> {
        let pay = PAYLOAD;
        vec![
            format!("echo A $'\\' ';{pay} #'"),
            format!("echo x\r#; {pay}"),
            format!("echo \"${{x#'\"'}}\";{pay} #'"),
            format!("echo `echo \\`{pay}\\``"),
            format!("echo $(({pay}) )"),
            format!("echo $((`{pay}`))"),
            format!("cat <<$'EOF'\nx\nEOF\n{pay}\n"),
        ]
    }

    #[test]
    fn quoting_bypasses_are_never_allowed() {
        for line in bypasses() {
            assert!(
                !allows_with(&["echo *", "cat *"], &line, Dialect::Posix),
                "{line:?}"
            );
            assert!(!read(&line).parseable, "{line:?}");
        }
        // The deny side still sees what is readable.
        assert!(denies("printf *", "echo $((`printf x`))"));
        assert!(denies("rm *", "echo $(( $(rm -rf ~) + 1 ))"));
    }

    #[test]
    fn plain_forms_stay_readable() {
        for line in [
            "echo ${HOME}",
            "echo \"${HOME}/x\"",
            "echo $((1 + 2))",
            "echo $(((1 + 2) * 3))",
            "echo $x",
            "cat <<'EOF'\nbody\nEOF\n",
            "cat <<\"EOF\"\nbody\nEOF\n",
            "cat <<\\EOF\nbody\nEOF\n",
            "echo a\r\n",
        ] {
            assert!(read(line).parseable, "{line:?}");
        }
        for line in [
            "echo ${x:-y}",
            "echo ${x#a}",
            "echo ${#x}",
            "echo $'a'",
            "echo $((1 + $(echo 2)))",
            "cat <<E\"O\"F\nx\nEOF\n",
            "cat <<$EOF\nx\n",
            "echo a\rb",
        ] {
            assert!(!read(line).parseable, "{line:?}");
        }
    }

    #[test]
    fn a_line_continuation_joins_the_word() {
        assert!(denies("rm *", "r\\\nm -rf x"));
        assert_eq!(read("a\\\nb c").parts[0].text, "ab c");
    }

    /// Where `bash` is installed, every bypass is run for real: if bash executes the second
    /// command, the reader must not have allowed the line.
    #[test]
    fn differential_against_bash() {
        use std::process::Command;
        let available = Command::new("bash")
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success());
        if !available {
            // Windows runners may have no working `bash` on PATH (System32's WSL launcher
            // fails without a distribution); the test is required on Linux and macOS CI.
            assert!(
                cfg!(windows) || std::env::var_os("CI").is_none(),
                "bash must be installed where CI is set: the differential test cannot be skipped"
            );
            eprintln!("bash is not installed: differential test skipped");
            return;
        }
        for line in bypasses() {
            let Ok(out) = Command::new("bash").arg("-c").arg(&line).output() else {
                continue;
            };
            let mut shown = String::from_utf8_lossy(&out.stdout).into_owned();
            shown.push_str(&String::from_utf8_lossy(&out.stderr));
            if shown.contains("EXECMARK") {
                assert!(
                    !allows_with(&["echo *", "cat *"], &line, Dialect::Posix),
                    "bash ran the payload but the reader allowed {line:?}"
                );
            }
        }
    }

    #[test]
    fn cmd_treats_quotes_and_hashes_as_literal() {
        let cmd = |line: &str| allows_with(&["echo *"], line, Dialect::Cmd);
        assert!(!cmd(r"echo 'x & del /q /s %USERPROFILE%\*'"));
        assert!(!cmd("echo x # & calc"));
        let analysis = analyse("echo x # & calc", Dialect::Cmd);
        assert_eq!(analysis.parts.len(), 2);
        assert_eq!(analysis.parts[1].text, "calc");
        assert!(cmd("echo hello world"));
        assert!(cmd("echo 'quoted'"));
        // Separators.
        for line in [
            "echo a & echo b",
            "echo a && echo b",
            "echo a || echo b",
            "echo a | echo b",
        ] {
            assert_eq!(analyse(line, Dialect::Cmd).parts.len(), 2, "{line}");
            assert!(cmd(line));
        }
        assert!(!cmd("echo a & del x"));
        assert_eq!(analyse("echo a; echo b", Dialect::Cmd).parts.len(), 1);
    }

    #[test]
    fn cmd_marks_hidden_meaning_unparseable() {
        for line in [
            "echo ^& calc",
            "echo %PATH%",
            "echo !x!",
            "echo \"a & b\"",
            "echo \"open",
            "echo (a)",
            "echo a &&",
            "echo a |",
            "&& echo a",
        ] {
            assert!(!analyse(line, Dialect::Cmd).parseable, "{line}");
            assert!(!allows_with(&["echo *"], line, Dialect::Cmd), "{line}");
        }
        assert!(analyse("echo a &", Dialect::Cmd).parseable);
        assert!(analyse("echo \"a b\"", Dialect::Cmd).parseable);
    }

    #[test]
    fn cmd_redirects_and_programs() {
        let analysis = analyse("echo hi > out.txt 2>&1", Dialect::Cmd);
        assert_eq!(analysis.redirects.len(), 1);
        assert_eq!(analysis.redirects[0].target, "out.txt");
        assert_eq!(analysis.parts[0].text, "echo hi");
        let pattern = CommandPattern::parse("del *").unwrap();
        let part = &analyse(r"C:\Windows\DEL.EXE /q x", Dialect::Cmd).parts[0];
        assert!(pattern.matches_part(part, RuleKind::Deny));
        let shell = &analyse("powershell -c calc", Dialect::Cmd).parts[0];
        assert!(pattern.matches_part(shell, RuleKind::Ask));
        assert!(!pattern.matches_part(shell, RuleKind::Allow));
    }

    #[test]
    fn read_write_redirect_is_both_an_output_and_an_input() {
        let analysis = read("echo pwned 1<>.git/hooks/pre-commit");
        let kinds: Vec<_> = analysis.redirects.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [RedirectKind::Output, RedirectKind::Input]);
        assert!(
            analysis
                .redirects
                .iter()
                .all(|r| r.target == ".git/hooks/pre-commit")
        );
        assert_eq!(analysis.parts[0].text, "echo pwned");
    }

    #[test]
    fn deny_sees_every_spelling_of_a_program() {
        for line in [
            "r''m -rf x",
            "\"r\"m -rf x",
            "$'rm' -rf x",
            "r\\\nm -rf x",
            "RM -rf x",
            "{rm,-rf,~}",
            "/bin/r? -rf x",
            "rm${IFS}-rf x",
            "$CMD -rf x",
            "/bin/rm -rf x",
            "\"/bin/RM.EXE\" -rf x",
            "FOO=1 r''m -rf x",
        ] {
            assert!(denies("rm *", line), "{line:?}");
            // A line continuation really is `rm`, which an `rm *` allow may cover.
            if !line.contains('\\') {
                assert!(!allows("rm *", line), "{line:?}");
            }
        }
        assert!(!denies("rm *", "echo rm"));
        assert!(!denies("rm *", "NODE_ENV=$X echo hi"));
        assert!(!read("a${IFS}b").parts.is_empty());
    }

    #[test]
    fn deny_sees_through_launchers_and_scripts_but_allow_does_not() {
        for line in [
            "sudo rm -rf x",
            "sudo -u root rm -rf x",
            "doas rm -rf x",
            "env rm -rf x",
            "env -i FOO=1 rm -rf x",
            "env -u HOME rm -rf x",
            "exec rm -rf x",
            "exec -a name rm -rf x",
            "coproc rm -rf x",
            "nohup sudo env rm -rf x",
            "time rm -rf x",
            "sh -c 'rm -rf x'",
            "bash -lc \"rm -rf x\"",
            "zsh -c 'cd /tmp && rm -rf x'",
            "eval rm -rf x",
            "eval 'echo a; rm -rf x'",
            "env -S 'rm -rf x'",
            "xargs rm -rf",
            "xargs -n1 -P4 rm -f",
            r"find . -name a -exec rm {} \;",
            "find . -execdir rm {} +",
            "parallel -j2 rm ::: a b",
            "sudo bash -c 'rm x'",
        ] {
            assert!(denies("rm *", line), "{line:?}");
        }
        // Allow rules do not see through launchers.
        assert!(!allows("rm *", "sudo rm x"));
        assert!(!allows("rm *", "env rm x"));
        assert!(!allows("rm *", "exec rm x"));
        assert!(allows("rm *", "nohup rm x"));
        // A script that cannot be read is unparseable and forces deny and ask to match.
        let analysis = read("sh -c 'echo \"open'");
        assert!(!analysis.parseable);
        assert!(denies("git push *", "sh -c 'echo \"open'"));
        assert!(denies("git push *", "eval \"$X\""));
    }

    #[test]
    fn embedded_commands_do_not_need_an_allow_rule_of_their_own() {
        assert!(allows("* --version", "bash -c 'echo hi' --version"));
        assert!(!allows("echo *", "bash -c 'echo hi'"));
        assert!(allows("bash *", "bash -c 'echo hi'"));
    }

    #[test]
    fn wrappers_that_write_files_are_outputs() {
        let analysis = read("time -o out.log make");
        assert_eq!(analysis.redirects.len(), 1);
        assert_eq!(analysis.redirects[0].target, "out.log");
        assert_eq!(analysis.redirects[0].kind, RedirectKind::Output);
        assert_eq!(
            read("time --output=a.log make").redirects[0].target,
            "a.log"
        );
        assert_eq!(read("time -p -f %e make").redirects.len(), 0);
    }

    #[test]
    fn tee_is_found_by_its_unquoted_lowercase_name() {
        for line in [
            "make | /usr/bin/tee a",
            "make | TEE a",
            "make | 't'ee a",
            "make | tee.exe a",
        ] {
            let analysis = read(line);
            assert_eq!(analysis.redirects.len(), 1, "{line}");
            assert_eq!(analysis.redirects[0].target, "a", "{line}");
        }
    }

    fn denies_cmd(rule: &str, line: &str) -> bool {
        let pattern = CommandPattern::parse(rule).unwrap();
        analyse(line, Dialect::Cmd)
            .parts
            .iter()
            .any(|part| pattern.matches_part(part, RuleKind::Deny))
    }

    #[test]
    fn a_wrapper_with_a_path_or_quotes_is_not_stripped_for_allow() {
        for line in [
            "./nohup npm test",
            "/tmp/x/timeout 5 npm test",
            "\"./nice\" npm test",
            "'timeout' 5 npm test",
            "NOHUP npm test",
            "nohup.exe npm test",
            "./time npm test",
        ] {
            assert!(!allows("npm test *", line), "{line}");
            assert!(denies("npm test *", line), "{line}");
        }
        assert!(allows("npm test *", "nohup npm test"));
        assert!(allows("npm test *", "timeout 5 npm test"));
        assert!(allows("npm test *", "nice -n 5 npm test"));
    }

    #[test]
    fn cmd_programs_are_read_past_echo_switches_and_separators() {
        for line in [
            "@del /q x",
            "@@del /q x",
            "del,/q x",
            "del;/q x",
            "del=/q x",
            "DEL /q x",
        ] {
            assert!(denies_cmd("del *", line), "{line}");
        }
        assert!(denies_cmd("rd *", r"rd/s/q C:\x"));
        assert!(denies_cmd("rd *", r"@RD/S \tmp"));
        assert!(!denies_cmd("del *", "echo del"));
        for line in [
            "forfiles /c \"cmd /c del @file\"",
            "wscript x.vbs",
            "cscript x.vbs",
            "mshta x.hta",
            "rundll32 a,b",
            "schtasks /create",
            "runas /user:a b",
        ] {
            assert!(denies_cmd("del *", line), "{line}");
            assert!(!allows_with(&["*"], line, Dialect::Cmd), "{line}");
        }
    }

    #[test]
    fn deep_nesting_and_huge_lines_fail_closed() {
        for count in [100_000usize, 20_000, 9_000, 200] {
            let line = "(".repeat(count);
            assert!(!read(&line).parseable, "{count} parens");
            let line = "$(".repeat(count / 2);
            assert!(!read(&line).parseable, "{count} substitutions");
            let line = "`".repeat(count / 2);
            let _ = read(&line);
            let line = "(".repeat(count);
            assert!(!analyse(&line, Dialect::Cmd).parseable, "{count} cmd");
        }
        // A padded line is read as far as the limit: deny still sees the command.
        let padded = format!("rm x{}", " ".repeat(20_000));
        assert!(!read(&padded).parseable);
        assert!(denies("rm *", &padded));
        assert!(!allows("rm *", &padded));
    }

    fn allows_cmd(rule: &str, line: &str) -> bool {
        allows_with(&[rule], line, Dialect::Cmd)
    }

    #[test]
    fn cmd_slash_paths_are_one_program_for_allow_and_named_for_deny() {
        for line in [
            "git/../x.exe",
            r"git/..\evil",
            "git/../evil.exe status",
            "git,evil",
        ] {
            assert!(!allows_cmd("git *", line), "{line}");
        }
        assert!(allows_cmd("git *", "git status"));
        for line in [
            "C:/Windows/System32/curl.exe https://x",
            "\"C:/Windows/System32/curl.exe\" https://x",
            r"C:\Windows\System32\curl.exe https://x",
            "@C:/Windows/System32/CURL.EXE https://x",
        ] {
            assert!(denies_cmd("curl *", line), "{line}");
            assert!(!allows_cmd("curl *", line), "{line}");
        }
        let launcher = analyse("\"C:/Windows/System32/cmd.exe\" /c del x", Dialect::Cmd);
        assert!(launcher.parts[0].dynamic);
        assert!(analyse("C:/Windows/System32/cmd.exe /c del x", Dialect::Cmd).parts[0].dynamic);
        assert!(analyse(r"C:\Windows\System32\WScript.EXE x.vbs", Dialect::Cmd).parts[0].dynamic);
        // The split names still work.
        assert!(denies_cmd("del *", "del,/q x"));
        assert!(denies_cmd("rd *", r"rd/s/q C:\x"));
    }

    #[test]
    fn cmd_escapes_variables_and_script_extensions_do_not_hide_a_program() {
        assert!(denies_cmd("curl *", "cu^rl https://x"));
        assert!(denies_cmd("curl *", "c^u^r^l.exe https://x"));
        assert!(denies_cmd("format *", "format.com c:"));
        assert!(denies_cmd("tool *", "tool.ps1 x"));
        assert!(denies_cmd("tool *", "tool.vbs x"));
        assert!(denies_cmd("tool *", "tool.js x"));
        assert!(denies_cmd("tool *", "tool.msc x"));
        assert!(analyse("%ComSpec% /c del x", Dialect::Cmd).parts[0].dynamic);
        assert!(analyse("!x! /c del x", Dialect::Cmd).parts[0].dynamic);
        assert!(!allows_cmd("curl *", "cu^rl https://x"));
        assert!(!analyse("%ComSpec% /c del x", Dialect::Cmd).parseable);
    }
}
