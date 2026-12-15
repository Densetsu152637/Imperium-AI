//! The `cmd /C` reader.

use super::{
    CommandAnalysis, CommandPart, Form, MAX_LINE, Redirect, RedirectKind, finish, name_of,
    uncertain,
};

// ---------------------------------------------------------------------------------------
// The cmd reader
// ---------------------------------------------------------------------------------------

/// Reads a line the way `cmd /C` runs it. `'` and `#` mean nothing; `&`, `&&`, `||`, `|` and
/// a newline separate commands; a `"` span hides separators. `^`, `%` and `!` (escape,
/// variable and delayed-expansion characters), parentheses, a `"` span that holds a
/// metacharacter, an open `"` and a dangling operator make the line unparseable. Commands that
/// start another shell (`cmd`, `powershell`, `pwsh`, `wsl`, `bash`, `sh`) are not read through:
/// they match every deny and ask rule.
pub(super) fn analyse_cmd(line: &str) -> CommandAnalysis {
    let mut ok = line.chars().count() <= MAX_LINE;
    let chars: Vec<char> = line.chars().take(MAX_LINE).collect();
    let mut parts = Vec::new();
    let mut redirects = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut has_word = false;
    let mut dangling = false;
    let mut left = false;
    let mut quoted = false;
    let mut i = 0;

    let end_word = |words: &mut Vec<String>, word: &mut String, has_word: &mut bool| {
        if *has_word {
            words.push(std::mem::take(word));
            *has_word = false;
        }
    };
    let end_part = |parts: &mut Vec<CommandPart>, words: &mut Vec<String>| {
        if !words.is_empty() {
            parts.push(cmd_part(words));
            words.clear();
        }
    };

    while i < chars.len() {
        let c = chars[i];
        if quoted {
            match c {
                '"' => quoted = false,
                '&' | '|' | '<' | '>' | '(' | ')' => ok = false,
                _ => {}
            }
            word.push(c);
            i += 1;
            continue;
        }
        match c {
            '^' | '%' | '!' | '(' | ')' => {
                ok = false;
                word.push(c);
                has_word = true;
                i += 1;
            }
            '"' => {
                quoted = true;
                word.push(c);
                has_word = true;
                i += 1;
            }
            ' ' | '\t' | '\r' => {
                end_word(&mut words, &mut word, &mut has_word);
                i += 1;
            }
            '\n' => {
                end_word(&mut words, &mut word, &mut has_word);
                if !words.is_empty() {
                    dangling = false;
                }
                end_part(&mut parts, &mut words);
                left = false;
                i += 1;
            }
            '&' | '|' => {
                end_word(&mut words, &mut word, &mut has_word);
                let doubled = chars.get(i + 1) == Some(&c);
                i += if doubled { 2 } else { 1 };
                if words.is_empty() && !left {
                    ok = false;
                }
                end_part(&mut parts, &mut words);
                // A lone `&` may end a line; the others need a command after them.
                dangling = doubled || c == '|';
                left = false;
            }
            '<' | '>' => {
                // A number right against the operator is the file descriptor.
                if has_word && word.chars().all(|d| d.is_ascii_digit()) {
                    word.clear();
                    has_word = false;
                } else {
                    end_word(&mut words, &mut word, &mut has_word);
                }
                i += 1;
                let kind = if c == '>' {
                    RedirectKind::Output
                } else {
                    RedirectKind::Input
                };
                if c == '>' && chars.get(i) == Some(&'>') {
                    i += 1;
                }
                let mut descriptor_dup = false;
                if chars.get(i) == Some(&'&') {
                    i += 1;
                    descriptor_dup = true;
                }
                while matches!(chars.get(i), Some(' ' | '\t')) {
                    i += 1;
                }
                let mut target = String::new();
                let mut in_quote = false;
                while let Some(&t) = chars.get(i) {
                    if !in_quote && matches!(t, ' ' | '\t' | '\r' | '\n' | '&' | '|' | '<' | '>') {
                        break;
                    }
                    if t == '"' {
                        in_quote = !in_quote;
                    } else {
                        target.push(t);
                    }
                    i += 1;
                }
                if in_quote {
                    ok = false;
                }
                let skip = (descriptor_dup
                    && (target == "-" || target.chars().all(|d| d.is_ascii_digit())))
                    || matches!(target.as_str(), "nul" | "NUL" | "/dev/null");
                if !skip {
                    redirects.push(Redirect {
                        kind,
                        uncertain: uncertain(&target),
                        target,
                    });
                }
            }
            _ => {
                word.push(c);
                has_word = true;
                i += 1;
            }
        }
        if has_word || !words.is_empty() {
            dangling = false;
            left = true;
        }
    }
    end_word(&mut words, &mut word, &mut has_word);
    let had_words = !words.is_empty();
    end_part(&mut parts, &mut words);
    if quoted || (dangling && !had_words) {
        ok = false;
    }
    finish(parts, ok, redirects)
}

/// A part of a `cmd` line: no wrappers or assignments, and the program compared without case,
/// folder or extension.
fn cmd_part(original: &[String]) -> CommandPart {
    // The only form an allow rule sees is the text as written: `cmd` runs `git/../evil.exe`
    // as a path, so the program is not cut at `/` for allow.
    let text = original.join(" ");
    // Deny and ask rules see two names for the program: the file name of the whole first
    // token (`C:/Windows/System32/curl.exe` is `curl`), and the name before the first `,`, `;`,
    // `=` or `/` (`del,/q` and `rd/s/q` run `del` and `rd`). A leading `@` only silences echo.
    let first = original[0].replace(['"', '^'], "");
    let first = first.trim_start_matches('@');
    let whole = name_of(first);
    let end = first.find([',', ';', '=', '/']).unwrap_or(first.len());
    let split = name_of(&first[..end]);
    let tail = first[end..].trim_start_matches([',', ';', '=']);
    let mut named_forms = Vec::new();
    let mut with_rest = |name: &str, extra: Option<&str>| {
        let words = std::iter::once(name)
            .chain(extra)
            .chain(original[1..].iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        if words != text && !named_forms.contains(&words) {
            named_forms.push(words);
        }
    };
    with_rest(&whole, None);
    with_rest(&split, (!tail.is_empty()).then_some(tail));
    let launches_shell = [&whole, &split].iter().any(|name| {
        matches!(
            name.as_str(),
            "cmd"
                | "powershell"
                | "pwsh"
                | "wsl"
                | "bash"
                | "sh"
                | "start"
                | "call"
                | "forfiles"
                | "wscript"
                | "cscript"
                | "mshta"
                | "rundll32"
                | "schtasks"
                | "runas"
        )
    });
    CommandPart {
        text: text.clone(),
        assigned: Vec::new(),
        core: original.to_vec(),
        dynamic: launches_shell || original[0].contains(['%', '!']),
        embedded: false,
        named_forms,
        forms: vec![Form { text, allow: true }],
        outputs: Vec::new(),
    }
}
