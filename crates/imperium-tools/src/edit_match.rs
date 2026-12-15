//! The text matching behind `edit_file`: one unique occurrence of the model's `old_string`,
//! found exactly or, when the exact search fails on a CRLF file, with line endings normalised.

use crate::ToolError;

/// `text` with `old` replaced, and how many times. Without `replace_all` the one occurrence of
/// `old` is replaced and none or several is an error; with it every occurrence is replaced and
/// only none is an error.
///
/// A file that uses CRLF is edited without mixing endings. A model usually sends `\n` only, so
/// when the exact search finds nothing in a CRLF file the search is retried with `old` and
/// `new` converted to CRLF; the uniqueness rule applies to that search too. A replacement
/// written into a CRLF file always gets CRLF line ends, so the file never ends up with mixed
/// endings. A file that does not use CRLF is edited exactly as given.
pub(crate) fn replace_matches(
    text: &str,
    old: &str,
    new: &str,
    path: &str,
    replace_all: bool,
) -> Result<(String, usize), ToolError> {
    let crlf = uses_crlf(text);
    let new_here = if crlf { to_crlf(new) } else { new.to_owned() };
    let count = text.matches(old).count();
    if count > 0 {
        return replace_counted(text, old, &new_here, count, path, replace_all);
    }
    if crlf {
        let old_crlf = to_crlf(old);
        let count = text.matches(old_crlf.as_str()).count();
        if count > 0 {
            return replace_counted(text, &old_crlf, &new_here, count, path, replace_all);
        }
    }
    Err(ToolError::Invalid(format!(
        "old_string not found in {path}"
    )))
}

fn replace_counted(
    text: &str,
    old: &str,
    new: &str,
    count: usize,
    path: &str,
    replace_all: bool,
) -> Result<(String, usize), ToolError> {
    match count {
        1 => Ok((text.replacen(old, new, 1), 1)),
        n if replace_all => Ok((text.replace(old, new), n)),
        n => Err(ToolError::Invalid(format!(
            "old_string occurs {n} times in {path}; include more context so it is unique, or set replace_all to change every occurrence"
        ))),
    }
}

/// Whether most of the file's line ends are CRLF.
fn uses_crlf(text: &str) -> bool {
    let crlf = text.matches("\r\n").count();
    crlf > 0 && crlf * 2 > text.matches('\n').count()
}

/// `text` with every line end CRLF, whether it had LF, CRLF or a mix.
fn to_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(text: &str, old: &str, new: &str, all: bool) -> Result<(String, usize), ToolError> {
        replace_matches(text, old, new, "f", all)
    }

    #[test]
    fn an_lf_old_string_matches_a_crlf_file_and_the_replacement_keeps_crlf() {
        let text = "a\r\nb\r\nc\r\n";
        let (out, count) = edit(text, "a\nb", "x\ny\nz", false).unwrap();
        assert_eq!((out.as_str(), count), ("x\r\ny\r\nz\r\nc\r\n", 1));
    }

    #[test]
    fn a_single_line_match_in_a_crlf_file_gets_crlf_for_a_multi_line_replacement() {
        let (out, _) = edit("a\r\nb\r\n", "b", "b\nc", false).unwrap();
        assert_eq!(out, "a\r\nb\r\nc\r\n");
    }

    #[test]
    fn an_old_string_already_in_crlf_matches_exactly_and_is_not_doubled() {
        let (out, _) = edit("a\r\nb\r\n", "a\r\nb", "x\r\ny", false).unwrap();
        assert_eq!(out, "x\r\ny\r\n");
    }

    #[test]
    fn an_lf_file_is_edited_as_given() {
        let (out, _) = edit("a\nb\nc\n", "a\nb", "x\ny", false).unwrap();
        assert_eq!(out, "x\ny\nc\n");
        // A CRLF old_string does not match an LF file: nothing is converted for it.
        assert!(edit("a\nb\n", "a\r\nb", "x", false).is_err());
        // A carriage return the model put in its replacement stays as given.
        let (out, _) = edit("a\nb\n", "b", "b\r\nc", false).unwrap();
        assert_eq!(out, "a\nb\r\nc\n");
    }

    #[test]
    fn an_ambiguous_normalised_match_is_still_refused() {
        let text = "a\r\nb\r\nx\r\na\r\nb\r\n";
        let error = edit(text, "a\nb", "z", false).unwrap_err();
        assert!(matches!(error, ToolError::Invalid(m) if m.contains("2 times")));
        let (out, count) = edit(text, "a\nb", "z", true).unwrap();
        assert_eq!((out.as_str(), count), ("z\r\nx\r\nz\r\n", 2));
    }

    #[test]
    fn no_match_is_still_an_error_in_a_crlf_file() {
        assert!(edit("a\r\nb\r\n", "q\nr", "x", false).is_err());
    }
}
