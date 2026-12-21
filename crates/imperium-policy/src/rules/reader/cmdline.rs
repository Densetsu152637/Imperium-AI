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
    let mut reader = CmdReader {
        ok: line.chars().count() <= MAX_LINE,
        chars: line.chars().take(MAX_LINE).collect(),
        parts: Vec::new(),
        redirects: Vec::new(),
        words: Vec::new(),
        word: String::new(),
        has_word: false,
        dangling: false,
        left: false,
        quoted: false,
        i: 0,
    };
    while reader.i < reader.chars.len() {
        reader.step();
    }
    reader.finish()
}

/// The state of one `cmd` line being read.
struct CmdReader {
    chars: Vec<char>,
    i: usize,
    ok: bool,
    parts: Vec<CommandPart>,
    redirects: Vec<Redirect>,
    words: Vec<String>,
    word: String,
    has_word: bool,
    /// The last separator needs a command after it.
    dangling: bool,
    /// A command came before the cursor since the last separator.
    left: bool,
    /// Inside a `"` span.
    quoted: bool,
}

impl CmdReader {
    fn end_word(&mut self) {
        if self.has_word {
            self.words.push(std::mem::take(&mut self.word));
            self.has_word = false;
        }
    }

    fn end_part(&mut self) {
        if !self.words.is_empty() {
            self.parts.push(cmd_part(&self.words));
            self.words.clear();
        }
    }

    /// Reads the character at the cursor.
    fn step(&mut self) {
        let c = self.chars[self.i];
        if self.quoted {
            match c {
                '"' => self.quoted = false,
                '&' | '|' | '<' | '>' | '(' | ')' => self.ok = false,
                _ => {}
            }
            self.word.push(c);
            self.i += 1;
            return;
        }
        match c {
            '^' | '%' | '!' | '(' | ')' => {
                self.ok = false;
                self.word.push(c);
                self.has_word = true;
                self.i += 1;
            }
            '"' => {
                self.quoted = true;
                self.word.push(c);
                self.has_word = true;
                self.i += 1;
            }
            ' ' | '\t' | '\r' => {
                self.end_word();
                self.i += 1;
            }
            '\n' => {
                self.end_word();
                if !self.words.is_empty() {
                    self.dangling = false;
                }
                self.end_part();
                self.left = false;
                self.i += 1;
            }
            '&' | '|' => self.separator(c),
            '<' | '>' => self.redirect(c),
            _ => {
                self.word.push(c);
                self.has_word = true;
                self.i += 1;
            }
        }
        if self.has_word || !self.words.is_empty() {
            self.dangling = false;
            self.left = true;
        }
    }

    /// `&`, `&&`, `|` or `||`: ends the part.
    fn separator(&mut self, c: char) {
        self.end_word();
        let doubled = self.chars.get(self.i + 1) == Some(&c);
        self.i += if doubled { 2 } else { 1 };
        if self.words.is_empty() && !self.left {
            self.ok = false;
        }
        self.end_part();
        // A lone `&` may end a line; the others need a command after them.
        self.dangling = doubled || c == '|';
        self.left = false;
    }

    /// `<` or `>` with its target.
    fn redirect(&mut self, c: char) {
        // A number right against the operator is the file descriptor.
        if self.has_word && self.word.chars().all(|d| d.is_ascii_digit()) {
            self.word.clear();
            self.has_word = false;
        } else {
            self.end_word();
        }
        self.i += 1;
        let kind = if c == '>' {
            RedirectKind::Output
        } else {
            RedirectKind::Input
        };
        if c == '>' && self.chars.get(self.i) == Some(&'>') {
            self.i += 1;
        }
        let mut descriptor_dup = false;
        if self.chars.get(self.i) == Some(&'&') {
            self.i += 1;
            descriptor_dup = true;
        }
        while matches!(self.chars.get(self.i), Some(' ' | '\t')) {
            self.i += 1;
        }
        let mut target = String::new();
        let mut in_quote = false;
        while let Some(&t) = self.chars.get(self.i) {
            if !in_quote && matches!(t, ' ' | '\t' | '\r' | '\n' | '&' | '|' | '<' | '>') {
                break;
            }
            if t == '"' {
                in_quote = !in_quote;
            } else {
                target.push(t);
            }
            self.i += 1;
        }
        if in_quote {
            self.ok = false;
        }
        let skip = (descriptor_dup
            && (target == "-" || target.chars().all(|d| d.is_ascii_digit())))
            || matches!(target.as_str(), "nul" | "NUL" | "/dev/null");
        if !skip {
            self.redirects.push(Redirect {
                kind,
                uncertain: uncertain(&target),
                target,
            });
        }
    }

    /// The end of the line: a last part, and an error for an open span or a dangling operator.
    fn finish(mut self) -> CommandAnalysis {
        self.end_word();
        let had_words = !self.words.is_empty();
        self.end_part();
        if self.quoted || (self.dangling && !had_words) {
            self.ok = false;
        }
        finish(self.parts, self.ok, self.redirects)
    }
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
