//! What the model reads back: the printed output (bounded), how the program ended and a
//! one-line summary of its calls.

use super::*;

/// One tool call a program made, for the summary line.
pub(super) struct Made {
    pub(super) tool: String,
    pub(super) ok: bool,
}

/// How a program ended.
pub(super) enum Ended {
    /// The program ran to its end or raised; its worker is gone.
    Done(Result<(), ScriptError>),
    Stopped,
    /// The user answered one of its calls with a bare No, and it made another.
    Declined,
    TooManyCalls(usize),
    /// The wall budget ran out while the program's call of this tool ran; the call was stopped.
    OutOfTime(String),
}

/// A program's printed text, bounded: the first two thirds and the last third of the output
/// cap are kept, the middle of anything longer is left out.
pub(super) struct Printed {
    head: String,
    tail: String,
    head_cap: usize,
    tail_cap: usize,
    cut: bool,
}

impl Printed {
    /// An empty buffer that keeps at most `cap` characters: two thirds from the start of the
    /// output and the rest from its end.
    pub(super) fn new(cap: usize) -> Self {
        let head_cap = cap * 2 / 3;
        Self {
            head: String::new(),
            tail: String::new(),
            head_cap,
            tail_cap: cap - head_cap,
            cut: false,
        }
    }

    /// Adds printed text, keeping only what the head and the tail can hold and noting a cut.
    pub(super) fn push(&mut self, text: &str) {
        let have = self.head.chars().count();
        let rest = if have < self.head_cap && self.tail.is_empty() {
            let room = self.head_cap - have;
            let split = text
                .char_indices()
                .nth(room)
                .map_or(text.len(), |(index, _)| index);
            self.head.push_str(&text[..split]);
            &text[split..]
        } else {
            text
        };
        self.tail.push_str(rest);
        // Keep the tail from growing without bound: only its last third-of-the-cap matters.
        let chars = self.tail.chars().count();
        if chars > self.tail_cap * 2 {
            let drop = chars - self.tail_cap;
            let at = self
                .tail
                .char_indices()
                .nth(drop)
                .map_or(self.tail.len(), |(index, _)| index);
            self.tail.drain(..at);
            self.cut = true;
        }
    }

    /// The text for the model.
    pub(super) fn render(&self) -> String {
        let cap = self.head_cap + self.tail_cap;
        let tail_chars = self.tail.chars().count();
        if !self.cut && self.head.chars().count() + tail_chars <= cap {
            return format!("{}{}", self.head, self.tail);
        }
        let drop = tail_chars.saturating_sub(self.tail_cap);
        let at = self
            .tail
            .char_indices()
            .nth(drop)
            .map_or(self.tail.len(), |(index, _)| index);
        format!(
            "{}\n[...]\n{}\n(output cut to {cap} characters; print a summary instead)",
            self.head,
            &self.tail[at..]
        )
    }
}

/// The text the model reads: the printed output, how the program ended when it did not finish,
/// and a summary line of its tool calls.
pub(super) fn assemble(ended: &Ended, printed: Printed, made: &[Made]) -> (bool, String) {
    let mut parts: Vec<String> = Vec::new();
    let output = printed.render();
    if !output.is_empty() {
        parts.push(output.trim_end_matches('\n').to_string());
    }
    let ok = matches!(ended, Ended::Done(Ok(())));
    match ended {
        Ended::Done(Ok(())) => {}
        Ended::Done(Err(ScriptError::Program { rendered, .. })) => {
            parts.push(truncate(rendered, TRACEBACK_CHARS));
        }
        Ended::Done(Err(other)) => parts.push(format!("The program did not finish: {other}")),
        Ended::Stopped => {
            parts.push("The session was stopped; the program did not finish.".to_string());
        }
        Ended::Declined => parts.push(
            "The user declined one of the program's calls and stopped the turn; the program was \
             ended at its next call."
                .to_string(),
        ),
        Ended::TooManyCalls(limit) => parts.push(format!(
            "The program made more than {limit} tool calls (harness.script_calls) and was stopped."
        )),
        Ended::OutOfTime(tool) => parts.push(format!(
            "The program did not finish: it ran out of time (harness.script_wall_secs) while \
             {tool} ran, and that call was stopped."
        )),
    }
    parts.push(truncate(&summary_line(made), SUMMARY_CHARS));
    (ok, parts.join("\n"))
}

/// `(12 tool calls: read_file ×10, grep ×2; 1 failed: grep, #7)`.
fn summary_line(made: &[Made]) -> String {
    if made.is_empty() {
        return "(no tool calls)".to_string();
    }
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for call in made {
        match counts.iter_mut().find(|(tool, _)| *tool == call.tool) {
            Some((_, count)) => *count += 1,
            None => counts.push((call.tool.as_str(), 1)),
        }
    }
    let by_name: Vec<String> = counts
        .iter()
        .map(|(tool, count)| format!("{tool} ×{count}"))
        .collect();
    let failed: Vec<String> = made
        .iter()
        .enumerate()
        .filter(|(_, call)| !call.ok)
        .map(|(index, call)| format!("{}, #{}", call.tool, index + 1))
        .collect();
    let noun = if made.len() == 1 {
        "tool call"
    } else {
        "tool calls"
    };
    if failed.is_empty() {
        format!("({} {noun}: {})", made.len(), by_name.join(", "))
    } else {
        format!(
            "({} {noun}: {}; {} failed: {})",
            made.len(),
            by_name.join(", "),
            failed.len(),
            failed.join("; ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printed_output_within_the_cap_is_kept_whole() {
        let mut printed = Printed::new(30);
        printed.push("hello\n");
        printed.push("world\n");
        assert_eq!(printed.render(), "hello\nworld\n");
    }

    #[test]
    fn printed_output_past_the_cap_keeps_the_head_and_the_tail() {
        let mut printed = Printed::new(30);
        printed.push(&"a".repeat(200));
        printed.push(&"z".repeat(200));
        let text = printed.render();
        assert!(text.starts_with(&"a".repeat(20)), "{text}");
        assert!(text.contains(&"z".repeat(10)), "{text}");
        assert!(!text.contains(&"a".repeat(21)), "{text}");
        assert!(text.contains("output cut to 30 characters"), "{text}");
    }

    #[test]
    fn a_long_print_does_not_grow_the_buffer_without_bound() {
        let mut printed = Printed::new(30);
        for _ in 0..1_000 {
            printed.push(&"é".repeat(50));
        }
        assert!(printed.head.chars().count() <= 20);
        assert!(printed.tail.chars().count() <= 20 + 50);
        assert!(printed.cut);
    }

    #[test]
    fn the_summary_counts_calls_by_name_and_names_the_failed_ones() {
        let made = |tool: &str, ok| Made {
            tool: tool.into(),
            ok,
        };
        assert_eq!(summary_line(&[]), "(no tool calls)");
        assert_eq!(
            summary_line(&[
                made("read_file", true),
                made("read_file", true),
                made("grep", false)
            ]),
            "(3 tool calls: read_file ×2, grep ×1; 1 failed: grep, #3)"
        );
        assert_eq!(
            summary_line(&[made("grep", true)]),
            "(1 tool call: grep ×1)"
        );
    }
}
