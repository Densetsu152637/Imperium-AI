//! Front matter: the YAML subset agent files use.

use std::collections::BTreeMap;

/// A front matter value: text, a list of text, or (for `harness_settings` only) a table of
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Value {
    Text(String),
    List(Vec<String>),
    Map(Vec<(String, String)>),
}

/// The fields of a front matter, in file order.
type Fields = Vec<(String, Value)>;

/// Splits `text` into its front matter fields (in file order) and its body.
pub(super) fn front_matter(text: &str) -> Result<(Fields, &str), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
    else {
        return Err("it has no front matter (the file must start with a --- line)".into());
    };
    let mut offset = 0;
    let mut closed = None;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            closed = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((yaml_end, body_start)) = closed else {
        return Err("the front matter is not closed by a --- line".into());
    };
    let fields = parse_yaml(&rest[..yaml_end])?;
    Ok((fields, &rest[body_start..]))
}

/// Front matter for files that are not agents (a skill's `SKILL.md`): the same YAML subset, with
/// every field as text (a list is joined with `, `, which is how `allowed-tools` is written
/// either way) and the body without its leading blank lines. An error means the front matter
/// is missing or is not the subset, and the caller may fall back to a lenient reading.
pub(crate) fn text_front_matter(text: &str) -> Result<(BTreeMap<String, String>, &str), String> {
    let (fields, body) = front_matter(text)?;
    let fields = fields
        .into_iter()
        .map(|(key, value)| match value {
            Value::Text(text) => (key, text.trim().to_string()),
            Value::List(items) => (key, items.join(", ")),
            Value::Map(entries) => (
                key,
                entries
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        })
        .collect();
    Ok((fields, body.trim_start_matches(['\r', '\n'])))
}

fn parse_yaml(yaml: &str) -> Result<Fields, String> {
    let lines: Vec<&str> = yaml.lines().collect();
    let mut fields: Fields = Vec::new();
    // Where each key is in `fields`, so a repeated key replaces its value in one step.
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let number = index + 1;
        index += 1;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            return Err(format!(
                "front matter line {number}: unexpected indentation"
            ));
        }
        let Some((key, rest)) = line.split_once(':') else {
            return Err(format!("front matter line {number}: expected `key: value`"));
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(format!("front matter line {number}: {key:?} is not a key"));
        }
        let rest = rest.trim();
        let value = if key == "harness_settings" {
            if !rest.is_empty() && rest != "{}" {
                return Err(format!(
                    "front matter line {number}: harness_settings takes indented `key: value` lines"
                ));
            }
            Value::Map(block_map(&lines, &mut index)?)
        } else if rest.is_empty() {
            block_value(&lines, &mut index)
        } else if rest.starts_with(['|', '>']) {
            Value::Text(block_scalar(&lines, &mut index, rest.starts_with('>')))
        } else if rest.starts_with('[') {
            Value::List(inline_list(rest).map_err(|e| format!("front matter line {number}: {e}"))?)
        } else if rest.starts_with(['"', '\'']) {
            Value::Text(
                quoted(rest, &lines, &mut index)
                    .map_err(|e| format!("front matter line {number}: {e}"))?,
            )
        } else {
            Value::Text(plain(rest, &lines, &mut index))
        };
        match positions.get(key) {
            Some(&at) => fields[at].1 = value,
            None => {
                positions.insert(key.to_string(), fields.len());
                fields.push((key.to_string(), value));
            }
        }
    }
    Ok(fields)
}

fn is_indented(line: &str) -> bool {
    line.starts_with([' ', '\t'])
}

/// The indented `key: value` lines after a key with nothing on its line; each value plain or
/// quoted text on its line.
fn block_map(lines: &[&str], index: &mut usize) -> Result<Vec<(String, String)>, String> {
    let mut entries = Vec::new();
    while *index < lines.len() && (is_indented(lines[*index]) || lines[*index].trim().is_empty()) {
        let number = *index + 1;
        let line = lines[*index].trim();
        *index += 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(format!("front matter line {number}: expected `key: value`"));
        };
        entries.push((key.trim().to_owned(), unquote(value.trim())));
    }
    Ok(entries)
}

/// The value after `key:` with nothing on the line: a list (indented or not), or an indented
/// plain text, or empty.
fn block_value(lines: &[&str], index: &mut usize) -> Value {
    let mut items = Vec::new();
    let mut cursor = *index;
    while cursor < lines.len() {
        let line = lines[cursor];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            cursor += 1;
            continue;
        }
        let Some(item) = trimmed.strip_prefix('-') else {
            break;
        };
        if !item.is_empty() && !item.starts_with([' ', '\t']) {
            break;
        }
        items.push(unquote(item.trim()));
        cursor += 1;
    }
    if !items.is_empty() {
        *index = cursor;
        return Value::List(items);
    }
    let mut parts = Vec::new();
    while *index < lines.len() && is_indented(lines[*index]) {
        let part = lines[*index].trim();
        if !part.is_empty() {
            parts.push(part);
        }
        *index += 1;
    }
    Value::Text(parts.join(" "))
}

/// A `|` (literal) or `>` (folded) block: the indented lines after the key.
fn block_scalar(lines: &[&str], index: &mut usize, folded: bool) -> String {
    let mut block: Vec<&str> = Vec::new();
    while *index < lines.len() && (is_indented(lines[*index]) || lines[*index].trim().is_empty()) {
        block.push(lines[*index]);
        *index += 1;
    }
    let indent = block
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    let dedented: Vec<&str> = block
        .iter()
        .map(|line| line.get(indent..).unwrap_or("").trim_end())
        .collect();
    let text = if folded {
        // Folded: lines join with a space, a blank line between them becomes a newline.
        dedented
            .iter()
            .fold((String::new(), false), |(mut out, break_pending), line| {
                if line.is_empty() {
                    return (out, true);
                }
                if !out.is_empty() {
                    out.push(if break_pending { '\n' } else { ' ' });
                }
                out.push_str(line);
                (out, false)
            })
            .0
    } else {
        dedented.join("\n")
    };
    text.trim_end().to_string()
}

/// `[a, b, "c"]` on one line.
fn inline_list(text: &str) -> Result<Vec<String>, String> {
    let inner = text
        .strip_prefix('[')
        .and_then(|rest| rest.trim_end().strip_suffix(']'))
        .ok_or("a list opened with [ is not closed by ] on the same line")?;
    Ok(inner
        .split(',')
        .map(|item| unquote(item.trim()))
        .filter(|item| !item.is_empty())
        .collect())
}

/// A quoted value, which may continue on the following indented lines. Each line is scanned
/// once.
fn quoted(first: &str, lines: &[&str], index: &mut usize) -> Result<String, String> {
    let quote = first.chars().next().unwrap_or('"');
    let mut text = first.to_string();
    let mut value = String::new();
    let mut from = quote.len_utf8();
    loop {
        if let Some(end) = scan_quote(&text, from, quote, &mut value) {
            let after = text[end..].trim();
            if !after.is_empty() && !after.starts_with('#') {
                return Err(format!("text after the closing {quote}"));
            }
            return Ok(value);
        }
        from = text.len();
        if *index < lines.len() && (is_indented(lines[*index]) || lines[*index].trim().is_empty()) {
            text.push(' ');
            text.push_str(lines[*index].trim());
            *index += 1;
        } else {
            return Err(format!("a value opened with {quote} is never closed"));
        }
    }
}

/// Reads the value of a quoted text from byte `from` of `text` into `value`: the index just past
/// the closing quote, or `None` when the text ends first (the caller continues from its end).
fn scan_quote(text: &str, from: usize, quote: char, value: &mut String) -> Option<usize> {
    let mut chars = text[from..].char_indices();
    while let Some((offset, c)) = chars.next() {
        let position = from + offset;
        if quote == '"' && c == '\\' {
            let Some((_, escaped)) = chars.next() else {
                break;
            };
            value.push(match escaped {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '0' => '\0',
                other => other,
            });
        } else if c == quote {
            if quote == '\'' && text[position + 1..].starts_with('\'') {
                value.push('\'');
                chars.next();
            } else {
                return Some(position + 1);
            }
        } else {
            value.push(c);
        }
    }
    None
}

/// A plain value, which may continue on the following indented lines.
fn plain(first: &str, lines: &[&str], index: &mut usize) -> String {
    let mut text = first.to_string();
    while *index < lines.len() && is_indented(lines[*index]) && !lines[*index].trim().is_empty() {
        text.push(' ');
        text.push_str(lines[*index].trim());
        *index += 1;
    }
    text
}

/// `"x"` or `'x'` without its quotes; anything else as it is.
fn unquote(text: &str) -> String {
    for quote in ['"', '\''] {
        if text.len() >= 2 && text.starts_with(quote) && text.ends_with(quote) {
            let mut value = String::new();
            if scan_quote(text, quote.len_utf8(), quote, &mut value) == Some(text.len()) {
                return value;
            }
        }
    }
    text.to_string()
}
