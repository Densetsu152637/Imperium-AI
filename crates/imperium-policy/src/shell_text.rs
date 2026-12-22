//! How each shell reads a command line, for the safety floor ([`crate::floor`]): where a command
//! ends, which characters are quoted or escaped, and what is a comment. The floor cuts a line at
//! `;`, `&`, `|` and newlines wherever they stand; here a separator that the shell reads as part
//! of a word, or not at all, does not end the command.
//!
//! The floor does not know which shell runs a line, so it asks for every reading ([`readings`])
//! and judges each beside the line as written. A reading only ever adds a question or a refusal.

/// Characters with a meaning to a shell. Quoted or escaped they have none, and [`Reading::text`]
/// shows them as `_`.
const SPECIAL: &str = ";&|(){}<>*?[]@,$`'\"^";

/// Words of the `imperium` command line. After `; ` they tell a `cmd` line, where the `;` is an
/// ordinary character (`imperium --remote a; team push`), from a second command.
const CLI_WORDS: &[&str] = &[
    "accept", "add", "cloud", "config", "decline", "enable", "env", "ignore", "import", "install",
    "join", "leave", "mods", "models", "pack", "pin", "plugin", "push", "runtime", "secret",
    "session", "set", "signing", "team", "unset", "update",
];

/// A line as one shell reads it.
#[derive(Default, PartialEq, Eq)]
pub(crate) struct Reading {
    /// The line with quotes, escapes and comments resolved. Whitespace and special characters
    /// that were quoted or escaped are `_`, so every one that is left counts.
    pub text: String,
    /// The words of each command, with one level of quotes and escapes resolved.
    pub commands: Vec<Vec<String>>,
}

/// `line` as POSIX shells, fish, `cmd` and PowerShell read it, equal readings once. Each line of
/// a longer text is read on its own as well: a quote in a here-document is not closed where the
/// shell's own quotes are.
pub(crate) fn readings(line: &str) -> Vec<Reading> {
    let mut out = shells(line);
    if line.contains('\n') {
        let mut joined = line.to_string();
        for continuation in ["\\\n", "^\n", "`\n"] {
            joined = joined.replace(continuation, " ");
        }
        out.extend(joined.split('\n').flat_map(shells));
    }
    out
}

/// `line` as each shell reads it, equal readings once.
fn shells(line: &str) -> Vec<Reading> {
    let chars: Vec<char> = line.chars().collect();
    let mut out: Vec<Reading> = Vec::new();
    for reading in [
        posix(&chars, false),
        posix(&chars, true),
        cmd(&chars),
        cmd(&hide_expansions(&chars)),
        powershell(&chars),
    ] {
        if !out.contains(&reading) {
            out.push(reading);
        }
    }
    out
}

/// A [`Reading`] being built.
#[derive(Default)]
struct Builder {
    reading: Reading,
    command: Vec<String>,
    word: String,
    /// Whether a word has begun, also one that is still empty (`""`).
    in_word: bool,
}

impl Builder {
    /// A quoted or escaped character.
    fn literal(&mut self, c: char) {
        self.word.push(c);
        self.in_word = true;
        let hidden = c.is_whitespace() || SPECIAL.contains(c);
        self.reading.text.push(if hidden { '_' } else { c });
    }

    /// A character of a word that keeps its meaning.
    fn plain(&mut self, c: char) {
        self.word.push(c);
        self.in_word = true;
        self.reading.text.push(c);
    }

    fn end_word(&mut self) {
        let word = std::mem::take(&mut self.word);
        if !word.is_empty() {
            self.command.push(word);
        }
        self.in_word = false;
    }

    /// Ends the command at the separator `c`.
    fn end_command(&mut self, c: char) {
        self.end_word();
        if !self.command.is_empty() {
            self.reading
                .commands
                .push(std::mem::take(&mut self.command));
        }
        self.reading.text.push(c);
    }

    /// A character outside quotes that means the same in every shell.
    fn unquoted(&mut self, c: char, next: Option<char>) {
        // The `&` and `|` of a redirection (`2>&1`, `&>out`, `>|out`, and `>&|out` in zsh) end no
        // command.
        let text = &self.reading.text;
        let redirects = (c == '&' && (text.ends_with(['>', '<']) || next == Some('>')))
            || (c == '|' && (text.ends_with('>') || text.ends_with(">&")));
        if redirects {
            self.plain(c);
        } else if ";&|()\n\r".contains(c) {
            self.end_command(c);
        } else if c.is_whitespace() {
            self.end_word();
            self.reading.text.push(c);
        } else {
            self.plain(c);
        }
    }

    fn finish(mut self) -> Reading {
        self.end_word();
        if !self.command.is_empty() {
            self.reading.commands.push(self.command);
        }
        self.reading
    }
}

/// The index of the line end that closes the comment at `from`.
fn comment_end(chars: &[char], from: usize) -> usize {
    chars[from..]
        .iter()
        .position(|&c| matches!(c, '\n' | '\r'))
        .map_or(chars.len(), |at| from + at)
}

/// A line as `sh`, `bash` and the like read it, or as `fish`, where a backslash escapes inside
/// single quotes too.
fn posix(chars: &[char], fish: bool) -> Reading {
    let mut out = Builder::default();
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        at += 1;
        match c {
            '\\' => {
                if let Some(&escaped) = chars.get(at).filter(|&&next| next != '\n') {
                    out.literal(escaped);
                }
                at += 1;
            }
            '\'' => {
                // `$'…'` reads escapes.
                let escapes = fish || out.reading.text.ends_with('$');
                out.in_word = true;
                while let Some(&inner) = chars.get(at) {
                    at += 1;
                    match inner {
                        '\'' => break,
                        '\\' if escapes => {
                            if let Some(&escaped) = chars.get(at) {
                                out.literal(escaped);
                            }
                            at += 1;
                        }
                        _ => out.literal(inner),
                    }
                }
            }
            '"' => at = posix_double_quoted(&mut out, chars, at),
            // Opens or closes a command substitution.
            '`' => out.end_command(c),
            '#' if !out.in_word => at = comment_end(chars, at),
            _ => out.unquoted(c, chars.get(at).copied()),
        }
    }
    out.finish()
}

/// Reads the double-quoted span whose content starts at `at`; returns the index after it.
fn posix_double_quoted(out: &mut Builder, chars: &[char], mut at: usize) -> usize {
    out.in_word = true;
    while let Some(&c) = chars.get(at) {
        at += 1;
        match (c, chars.get(at)) {
            ('"', _) => break,
            ('\\', Some('\n')) => at += 1,
            ('\\', Some(&escaped)) if "\"\\$`".contains(escaped) => {
                out.literal(escaped);
                at += 1;
            }
            // Still expanded inside double quotes.
            ('$' | '`', _) => out.plain(c),
            _ => out.literal(c),
        }
    }
    at
}

/// `chars` with every special character and space inside a `%NAME%` or `%NAME:old=new%` made `_`:
/// `cmd` puts the value in before it looks for quotes and separators, so what stands between the
/// percent signs means nothing to it (`2>%TEMP:|=%`). A variable that is not set stays as it is
/// written, and its closing `%` may open the next one (`%a%OS:|=%`), so each `%` is tried as an
/// opening one, and the caller reads the line without this change as well. A name holds no space
/// here, which keeps the text between two expansions (`%A% && x %B%`) out.
fn hide_expansions(chars: &[char]) -> Vec<char> {
    let mut out = chars.to_vec();
    for open in (0..chars.len()).filter(|&at| chars[at] == '%') {
        let rest = &chars[open + 1..];
        let Some(length) = rest.iter().position(|&c| matches!(c, '%' | '\n')) else {
            break;
        };
        let inside = &rest[..length];
        let name = inside.split(|&c| c == ':').next().unwrap_or_default();
        if rest[length] == '\n' || name.is_empty() || name.iter().any(|c| c.is_whitespace()) {
            continue;
        }
        for c in &mut out[open + 1..open + 1 + length] {
            if c.is_whitespace() || SPECIAL.contains(*c) {
                *c = '_';
            }
        }
    }
    out
}

/// A line as `cmd` reads it. `cmd` finds the separators, by its own quotes and `^`, and hands the
/// rest to the program, which finds its words by the rules of [`cmd_words`].
fn cmd(chars: &[char]) -> Reading {
    // Each character, and whether it is a separator that `cmd` does not act on.
    let mut handed: Vec<(char, bool)> = Vec::with_capacity(chars.len());
    let mut quoted = false;
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        at += 1;
        match c {
            '^' if !quoted => {
                // The program still sees an escaped quote as a quote.
                if let Some(&escaped) = chars.get(at).filter(|&&next| next != '\n') {
                    handed.push((escaped, ";&|()<>".contains(escaped)));
                }
                at += 1;
                continue;
            }
            '"' => quoted = !quoted,
            // A quoted span ends with the line.
            '\n' => quoted = false,
            _ => {}
        }
        let inert = match c {
            ';' => keeps_semicolon(&chars[at..]),
            _ => quoted && "&|()<>".contains(c),
        };
        handed.push((c, inert));
    }
    cmd_words(&handed)
}

/// Whether the `;` before `rest` is read as part of the command it stands in. For `cmd` every
/// one is; but most lines come from someone who meant two commands, so `; ` ends one unless the
/// next word can only continue an `imperium` command line.
fn keeps_semicolon(rest: &[char]) -> bool {
    match rest.first() {
        None => false,
        Some(next) if !next.is_whitespace() => true,
        Some(_) => {
            let word: String = rest
                .iter()
                .skip_while(|c| c.is_whitespace() && **c != '\n')
                .take_while(|c| !c.is_whitespace())
                .filter(|c| !matches!(c, '"' | '^'))
                .collect();
            word.starts_with('-') || CLI_WORDS.contains(&word.to_ascii_lowercase().as_str())
        }
    }
}

/// The words a Windows program finds in what `cmd` hands it: only `"` quotes, a doubled one
/// inside quotes is a quote, and backslashes escape only before one. `cmd` expands no globs and
/// no `$`.
fn cmd_words(handed: &[(char, bool)]) -> Reading {
    let mut out = Builder::default();
    let mut quoted = false;
    let mut at = 0;
    while let Some(&(c, inert)) = handed.get(at) {
        at += 1;
        match c {
            '\\' => {
                let run = 1 + handed[at..].iter().take_while(|(c, _)| *c == '\\').count();
                at += run - 1;
                let before_quote = handed.get(at).is_some_and(|(c, _)| *c == '"');
                let backslashes = if before_quote { run / 2 } else { run };
                for _ in 0..backslashes {
                    out.literal('\\');
                }
                if before_quote && run % 2 == 1 {
                    out.literal('"');
                    at += 1;
                }
            }
            '"' if quoted && handed.get(at).is_some_and(|(c, _)| *c == '"') => {
                out.literal('"');
                at += 1;
            }
            '"' => {
                quoted = !quoted;
                out.in_word = true;
            }
            // A separator `cmd` acts on ends the command, whatever the program would have read.
            '&' | '|' | '\n' if !inert => {
                quoted = false;
                out.unquoted(c, handed.get(at).map(|(c, _)| *c));
            }
            _ if quoted || inert || "*?[]$'".contains(c) => out.literal(c),
            _ => out.unquoted(c, handed.get(at).map(|(c, _)| *c)),
        }
    }
    out.finish()
}

/// A line as PowerShell reads it: a backtick escapes, a doubled quote is a quote, `<# … #>` and
/// `#` are comments, and after `--%` a program's arguments are taken as they stand.
fn powershell(chars: &[char]) -> Reading {
    let mut out = Builder::default();
    // Whether a backtick that escapes nothing is open: it may be a POSIX substitution, and the
    // one that closes it (`` x=`cmd`; … ``) does not escape the `;`.
    let mut in_backticks = false;
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        at += 1;
        let next = chars.get(at).copied();
        match (c, next) {
            ('`', Some('\n')) => at += 1,
            ('`', Some(escaped)) if !in_backticks && !escaped.is_alphanumeric() => {
                out.literal(escaped);
                at += 1;
            }
            ('`', _) => {
                in_backticks = !in_backticks;
                out.reading.text.push(c);
            }
            ('\'' | '"', _) => at = powershell_quoted(&mut out, chars, at, c),
            ('@', Some('\'' | '"')) if chars.get(at + 1) == Some(&'\n') => {
                at = here_string(&mut out, chars, at);
            }
            // One that is never closed is an error, and nothing runs.
            ('<', Some('#')) => {
                out.end_word();
                out.reading.text.push(' ');
                at = chars[at + 1..]
                    .windows(2)
                    .position(|pair| pair == ['#', '>'])
                    .map_or(chars.len(), |end| at + 1 + end + 2);
            }
            ('#', _) if !out.in_word => at = comment_end(chars, at),
            _ => {
                let verbatim = c.is_whitespace() && c != '\n' && out.word == "--%";
                out.unquoted(c, next);
                if verbatim {
                    at = verbatim_arguments(&mut out, chars, at);
                }
            }
        }
    }
    out.finish()
}

/// Reads the span that `quote` opened, whose content starts at `at`; returns the index after it.
/// Windows PowerShell hands a program a `"` inside an argument unescaped, so the program ends its
/// own quotes there: whitespace between two of them parts words (`'a;" team push "b'`).
fn powershell_quoted(out: &mut Builder, chars: &[char], mut at: usize, quote: char) -> usize {
    out.in_word = true;
    let mut parts_words = false;
    while let Some(&c) = chars.get(at) {
        at += 1;
        let mut held = c;
        if c == quote {
            if chars.get(at) != Some(&quote) {
                break;
            }
            at += 1;
        } else if quote == '"' && c == '$' {
            out.plain(c);
            continue;
        } else if quote == '"'
            && c == '`'
            && let Some(&escaped) = chars.get(at)
        {
            held = escaped;
            at += 1;
        }
        parts_words ^= held == '"';
        if parts_words && held.is_whitespace() {
            out.word.push(held);
            out.reading.text.push(' ');
        } else {
            out.literal(held);
        }
    }
    at
}

/// Reads the here-string (`@'`, a newline, …, a newline, `'@`) whose quote is at `at`; returns
/// the index after it.
fn here_string(out: &mut Builder, chars: &[char], at: usize) -> usize {
    let close = ['\n', chars[at], '@'];
    // The newline after the opening quote may also be the one before the closing quote.
    let start = at + 1;
    let end = chars[start..]
        .windows(3)
        .position(|part| part == close)
        .map_or(chars.len(), |end| start + end);
    out.in_word = true;
    for &c in chars.get(start + 1..end).unwrap_or_default() {
        out.literal(c);
    }
    (end + close.len()).min(chars.len())
}

/// Reads what follows `--%`: up to a newline, or a `|` or `&&` outside double quotes, nothing has
/// a meaning to PowerShell. Returns the index of what ends it.
fn verbatim_arguments(out: &mut Builder, chars: &[char], mut at: usize) -> usize {
    let mut quoted = false;
    while let Some(&c) = chars.get(at) {
        let ends = c == '|' || (c == '&' && chars.get(at + 1) == Some(&'&'));
        if matches!(c, '\n' | '\r') || (ends && !quoted) {
            break;
        }
        at += 1;
        if c == '"' {
            quoted = !quoted;
            out.in_word = true;
        } else if c.is_whitespace() && !quoted {
            out.unquoted(c, None);
        } else {
            out.literal(c);
        }
    }
    at
}
