//! What `edit_file` answers with: the changed lines of the file as `read_file` shows them, so
//! the model does not read the file again to see what its edit did.

use std::ops::Range;

/// Unchanged lines shown before and after a change.
const CONTEXT: usize = 2;
/// Most file lines one result shows.
const MAX_LINES: usize = 20;
/// Most characters shown of one line, which bounds a result at about 1,000 tokens.
const MAX_LINE_CHARS: usize = 180;
/// Largest file, in bytes, whose changed lines are counted for `write_file`.
pub(crate) const MAX_DIFF_BYTES: usize = 1 << 20;

/// The regions of `text` around `places` (the byte ranges of the replacements, in order), as
/// numbered lines. At most [`MAX_LINES`] lines: a longer region loses its middle, and places
/// that no longer fit are counted in a note.
pub(crate) fn changed_regions(text: &str, places: &[Range<usize>]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return "[the file is now empty]\n".into();
    }
    // Line indices of each place with its context, joined where they touch.
    let mut regions: Vec<(Range<usize>, usize)> = Vec::new();
    let (mut counted, mut line) = (0, 0);
    for place in places {
        let mut line_of = |offset: usize| {
            line += text.as_bytes()[counted..offset]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count();
            counted = offset;
            line
        };
        let first = line_of(place.start);
        let last = line_of(place.end.saturating_sub(1).max(place.start));
        let start = first.saturating_sub(CONTEXT).min(lines.len() - 1);
        let end = (last + CONTEXT + 1).min(lines.len());
        match regions.last_mut() {
            Some((region, held)) if start <= region.end => {
                region.end = region.end.max(end);
                *held += 1;
            }
            _ => regions.push((start..end, 1)),
        }
    }
    let mut out = String::new();
    let mut room = MAX_LINES;
    let mut hidden = 0;
    for (index, (region, held)) in regions.iter().enumerate() {
        // A later region is shown whole or not at all; the first is cut to fit.
        if index > 0 && (hidden > 0 || region.len() > room) {
            hidden += held;
            continue;
        }
        if index > 0 {
            out.push_str("   ...\n");
        }
        if region.len() <= room {
            room -= region.len();
            number(&mut out, &lines, region.clone());
            continue;
        }
        let head = room.div_ceil(2);
        let tail = room - head;
        let cut = region.start + head..region.end - tail;
        number(&mut out, &lines, region.start..cut.start);
        out.push_str(&format!(
            "[lines {}-{} not shown; read_file with offset={} shows them]\n",
            cut.start + 1,
            cut.end,
            cut.start + 1
        ));
        number(&mut out, &lines, cut.end..region.end);
        room = 0;
    }
    if hidden > 0 {
        out.push_str(&format!("[{hidden} more changed places not shown]\n"));
    }
    out
}

/// Appends `lines[range]` in `read_file`'s form, with Imperium keys masked before any cut.
fn number(out: &mut String, lines: &[&str], range: Range<usize>) {
    for index in range {
        let numbered = format!("{:>6}\t{}", index + 1, lines[index]);
        let shown = imperium_api::mask_keys(&numbered);
        match shown.char_indices().nth(MAX_LINE_CHARS) {
            Some((end, _)) => {
                out.push_str(&shown[..end]);
                out.push_str(" [line cut]\n");
            }
            None => {
                out.push_str(&shown);
                out.push('\n');
            }
        }
    }
}

/// How many lines differ between `old` and `new` (a changed line counts once), or `None` when
/// either is too large to compare or `old` is not UTF-8.
pub(crate) fn changed_lines(old: &[u8], new: &str) -> Option<usize> {
    if old.len() > MAX_DIFF_BYTES || new.len() > MAX_DIFF_BYTES {
        return None;
    }
    let old = std::str::from_utf8(old).ok()?;
    let diff = similar::TextDiff::from_lines(old, new);
    Some(
        diff.ops()
            .iter()
            .filter(|op| op.tag() != similar::DiffTag::Equal)
            .map(|op| op.old_range().len().max(op.new_range().len()))
            .sum(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(count: usize) -> String {
        (1..=count).map(|n| format!("line {n}\n")).collect()
    }

    #[test]
    fn a_change_is_shown_with_two_lines_of_context() {
        let text = numbered(9);
        let start = text.find("line 5").unwrap();
        assert_eq!(
            changed_regions(&text, std::slice::from_ref(&(start..start + 6))),
            "     3\tline 3\n     4\tline 4\n     5\tline 5\n     6\tline 6\n     7\tline 7\n"
        );
    }

    #[test]
    fn a_long_change_loses_its_middle_and_stays_bounded() {
        let text = numbered(100);
        let out = changed_regions(&text, std::slice::from_ref(&(0..text.len())));
        assert!(out.contains("     1\tline 1\n"), "{out}");
        assert!(
            out.contains("[lines 11-90 not shown; read_file with offset=11"),
            "{out}"
        );
        assert!(out.ends_with("   100\tline 100\n"), "{out}");
        assert_eq!(out.lines().count(), MAX_LINES + 1);
    }

    #[test]
    fn places_that_do_not_fit_are_counted() {
        let text = numbered(100);
        let places: Vec<_> = [10, 30, 50, 70, 90]
            .iter()
            .map(|n| {
                let start = text.find(&format!("line {n}\n")).unwrap();
                start..start + 4
            })
            .collect();
        let out = changed_regions(&text, &places);
        assert!(
            out.contains("\tline 50\n") && !out.contains("\tline 90\n"),
            "{out}"
        );
        assert!(
            out.ends_with("[1 more changed places not shown]\n"),
            "{out}"
        );
    }

    #[test]
    fn a_long_line_is_cut() {
        let text = "x".repeat(5000);
        let out = changed_regions(&text, std::slice::from_ref(&(0..1)));
        assert!(out.ends_with(" [line cut]\n") && out.len() < 200, "{out}");
    }

    #[test]
    fn changed_lines_counts_each_differing_line() {
        assert_eq!(changed_lines(b"a\nb\nc\n", "a\nB\nc\nd\n"), Some(2));
        assert_eq!(changed_lines(b"a\n", "a\n"), Some(0));
    }
}
