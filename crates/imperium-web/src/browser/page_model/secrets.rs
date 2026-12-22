//! Which nodes of a page may not be seen in an image of it: the ones whose text a read masks
//! (credential fields, card numbers, Imperium keys), found without asking whether a person could
//! see them. A read leaves out what looks hidden; here that question is answered by the
//! screenshot, so a field the visibility rules misjudge is still blacked out.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};

use serde_json::Value;

use super::{Ax, Dom, MASK, Node, card_spans, credential_field, lookup};

/// The nodes of a page to black out of an image of it, by the browser's id for each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Hidden {
    /// Fields and text that hold a secret.
    pub secrets: BTreeSet<i64>,
    /// Embedded documents. The page model does not read them (one of another site is not even in
    /// the snapshot), so whether they show a secret, such as a payment form, is not known.
    pub frames: BTreeSet<i64>,
}

/// Whether `text` shows a card number or an Imperium key.
fn holds_secret(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    !card_spans(&chars).is_empty() || matches!(imperium_api::mask_keys(text), Cow::Owned(_))
}

/// The nodes of the snapshot's main document to black out. `nodes` are the ones a read keeps,
/// already masked: what is masked there is hidden here too.
pub(super) fn hidden_nodes(dom: &Dom, ax: &[Ax], nodes: &[Node], snapshot: &Value) -> Hidden {
    let mut found = BTreeSet::new();
    let mut frames = BTreeSet::new();
    for index in 0..dom.kind.len() {
        if dom.kind[index] != 1 || dom.layout[index].is_none() {
            continue;
        }
        let name = dom.name[index].as_str();
        if matches!(
            name,
            "iframe" | "frame" | "object" | "embed" | "fencedframe"
        ) {
            frames.insert(dom.backend[index]);
        } else if credential_field(
            name,
            &dom.attrs[index],
            dom.attr(index, "role").unwrap_or_default(),
            "",
        ) {
            found.insert(index);
        }
    }
    // The accessibility tree knows a field's label and value.
    for node in ax {
        let Some(&index) = dom.by_backend.get(&node.backend) else {
            continue;
        };
        if credential_field(&dom.name[index], &dom.attrs[index], &node.role, &node.name)
            || node.value.as_deref().is_some_and(holds_secret)
        {
            found.insert(index);
        }
    }
    let masked = nodes.iter().filter(|node| {
        node.value.as_deref() == Some(MASK)
            || (node.text && node.name == MASK)
            || node.states.iter().any(|state| state == "credential field")
    });
    found.extend(masked.filter_map(|node| dom.by_backend.get(&node.backend)));
    found.extend(typed_secrets(snapshot));
    found.extend(drawn_secrets(dom, snapshot));
    Hidden {
        secrets: found
            .into_iter()
            .map(|index| dom.backend[carrier(dom, index)])
            .collect(),
        frames,
    }
}

/// The fields (by index) whose typed value holds a secret, as the snapshot records values.
fn typed_secrets(snapshot: &Value) -> Vec<usize> {
    let strings = strings(snapshot);
    let nodes = &snapshot["documents"][0]["nodes"];
    let count = nodes["backendNodeId"].as_array().map_or(0, Vec::len);
    let mut found = Vec::new();
    for key in ["inputValue", "textValue"] {
        let indexes = nodes[key]["index"].as_array().into_iter().flatten();
        for (slot, index) in indexes.enumerate() {
            let index = index
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .filter(|index| *index < count);
            if let Some(index) = index
                && holds_secret(lookup(&strings, &nodes[key]["value"][slot]))
            {
                found.push(index);
            }
        }
    }
    found
}

/// The nodes (by index) whose drawn text holds a secret, on its own or with the pieces beside
/// it in the same block (a number written in spans). Text the page's styles make (`::before`)
/// is drawn text too.
fn drawn_secrets(dom: &Dom, snapshot: &Value) -> Vec<usize> {
    let strings = strings(snapshot);
    let layout = &snapshot["documents"][0]["layout"];
    let slots = layout["nodeIndex"].as_array().into_iter().flatten();
    let mut blocks: HashMap<usize, (Vec<char>, Vec<usize>)> = HashMap::new();
    for (slot, node) in slots.enumerate() {
        let Some(index) = node
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .filter(|index| *index < dom.kind.len())
        else {
            continue;
        };
        let drawn = lookup(&strings, &layout["text"][slot]);
        let text = if drawn.trim().is_empty() && dom.kind[index] == 3 {
            dom.text[index].as_str()
        } else {
            drawn
        };
        // One space between pieces, as between the groups of a card number.
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            continue;
        }
        let (chars, owners) = blocks.entry(dom.block_of(index)).or_default();
        if !chars.is_empty() {
            chars.push(' ');
            owners.push(index);
        }
        chars.extend(text.chars());
        owners.resize(chars.len(), index);
    }
    let mut found = Vec::new();
    for (chars, owners) in blocks.values() {
        for (from, to) in card_spans(chars) {
            found.extend(&owners[from..to]);
        }
        // A key has no spaces, so it is whole in one piece.
        let mut start = 0;
        while start < chars.len() {
            let end = owners[start..]
                .iter()
                .position(|owner| *owner != owners[start])
                .map_or(chars.len(), |more| start + more);
            let piece: String = chars[start..end].iter().collect();
            if holds_secret(&piece) {
                found.push(owners[start]);
            }
            start = end;
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

fn strings(snapshot: &Value) -> Vec<&str> {
    snapshot["strings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|string| string.as_str().unwrap_or_default())
        .collect()
}

/// The node a page script can be handed to measure `index` by: the field around the text a
/// browser draws a value with, the element a pseudo-element belongs to, or the node itself.
fn carrier(dom: &Dom, index: usize) -> usize {
    let mut carrier = index;
    let mut at = Some(index);
    while let Some(node) = at {
        at = dom.parent[node];
        let name = dom.name[node].as_str();
        if matches!(name, "input" | "textarea" | "select") {
            carrier = node;
        } else if name.starts_with("::") {
            carrier = dom.parent[node].unwrap_or(node);
        }
    }
    carrier
}

#[cfg(test)]
mod tests {
    use super::super::parse_ax;
    use super::*;
    use serde_json::json;

    /// A page of one block: a password field shown as text, a card number in two spans, a field
    /// with a card number typed in, a frame, and harmless text.
    fn hidden() -> Hidden {
        let strings = json!([
            "",
            "block",
            "inline",
            "visible",
            "BODY",
            "INPUT",
            "SPAN",
            "#text",
            "IFRAME",
            "name",
            "password",
            "4111 1111",
            "1111 1111",
            "note",
            "5500 0000 0000 0004",
            "Total 12"
        ]);
        let style = |display: usize| {
            let mut row = vec![0; super::super::STYLES.len()];
            row[0] = display;
            row[1] = 3;
            row
        };
        let snapshot = json!({
            "strings": strings,
            "documents": [{
                "documentURL": 0, "title": 0,
                "nodes": {
                    "parentIndex": [-1, 0, 0, 2, 0, 4, 0, 0, 0],
                    "nodeType": [1, 1, 1, 3, 1, 3, 1, 1, 3],
                    "nodeName": [4, 5, 6, 7, 6, 7, 5, 8, 7],
                    "nodeValue": [0, 0, 0, 11, 0, 12, 0, 0, 15],
                    "backendNodeId": [1, 2, 3, 4, 5, 6, 7, 8, 9],
                    "attributes": [[], [9, 10], [], [], [], [], [9, 13], [], []],
                    "inputValue": {"index": [6], "value": [14]}
                },
                "layout": {
                    "nodeIndex": [0, 1, 2, 3, 4, 5, 6, 7, 8],
                    "bounds": vec![[0, 0, 100, 20]; 9],
                    "text": [0, 0, 0, 11, 0, 12, 0, 0, 15],
                    "styles": [
                        style(1), style(2), style(2), style(2), style(2), style(2), style(2),
                        style(2), style(2)
                    ]
                }
            }]
        });
        let dom = Dom::from_snapshot(&snapshot).unwrap();
        hidden_nodes(&dom, &parse_ax(&[]), &[], &snapshot)
    }

    #[test]
    fn fields_split_numbers_typed_values_and_frames_are_hidden_and_nothing_else() {
        let hidden = hidden();
        assert_eq!(hidden.secrets, BTreeSet::from([2, 4, 6, 7]));
        assert_eq!(hidden.frames, BTreeSet::from([8]));
    }

    #[test]
    fn a_card_number_is_a_secret_and_other_text_is_not() {
        assert!(holds_secret("card 4111 1111 1111 1111 on file"));
        assert!(!holds_secret("order 1234 of 12 items"));
    }
}
