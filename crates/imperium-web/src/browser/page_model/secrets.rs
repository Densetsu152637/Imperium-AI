//! Which nodes of a page may not be seen in an image of it: the ones whose text a read masks
//! (credential fields, card numbers, Imperium keys), found without asking whether a person could
//! see them. A read leaves out what looks hidden; here that question is answered by the
//! screenshot, so a field the visibility rules misjudge is still blacked out.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Value;

use super::{
    Ax, Dom, MASK, Node, card_spans, credential_field, lookup, split_cards, split_cards_where,
};

/// How far something is drawn past a box to the left, top, right and bottom, as parts of the
/// width of the page's root element: the snapshot's unit of length depends on the screen.
pub(crate) type Reach = [f64; 4];

/// The nodes of a page to black out of an image of it, by the browser's id for each.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Hidden {
    /// Fields and text that hold a secret.
    pub secrets: BTreeSet<i64>,
    /// Pseudo-elements (`::before`) that draw a secret, each with how far that reaches past its
    /// box (`None` if the snapshot does not tell). A page script cannot measure one, and it can
    /// be drawn anywhere, so the element it belongs to does not stand for it.
    pub generated: BTreeMap<i64, Option<Reach>>,
    /// Embedded documents. The page model does not read them (one of another site is not even in
    /// the snapshot), so whether they show a secret, such as a payment form, is not known.
    pub frames: BTreeSet<i64>,
}

/// Whether `text` shows a card number or an Imperium key.
fn holds_secret(text: &str) -> bool {
    let text = one_spaced(text);
    let chars: Vec<char> = text.chars().collect();
    !card_spans(&chars).is_empty() || matches!(imperium_api::mask_keys(&text), Cow::Owned(_))
}

/// `text` with one space for each run of whitespace and control characters, as a read shows it.
fn one_spaced(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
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
    let drawn = drawn_text(dom, snapshot);
    found.extend(drawn_secrets(dom, &drawn));
    found.extend(named_secrets(dom, ax, nodes));
    found.extend(detached_secrets(dom, ax, &found));
    found.extend(out_of_reach(dom, &drawn, &found));
    let mut hidden = Hidden {
        frames,
        ..Hidden::default()
    };
    for index in found {
        if pseudo(dom, index) {
            let reach = reach(dom, snapshot, index);
            hidden.generated.insert(dom.backend[index], reach);
        } else {
            hidden.secrets.insert(dom.backend[carrier(dom, index)]);
        }
    }
    hidden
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

/// The text each node draws, a piece at a time in the order it is laid out. Text the page's
/// styles make (`::before`) is drawn text too, of the pseudo-element.
fn drawn_text(dom: &Dom, snapshot: &Value) -> Vec<(usize, String)> {
    let strings = strings(snapshot);
    let layout = &snapshot["documents"][0]["layout"];
    layout_rows(dom, snapshot)
        .filter_map(|(slot, index)| {
            let drawn = lookup(&strings, &layout["text"][slot]);
            let text = if drawn.trim().is_empty() && dom.kind[index] == 3 {
                dom.text[index].as_str()
            } else {
                drawn
            };
            let text = one_spaced(text);
            (!text.is_empty()).then_some((index, text))
        })
        .collect()
}

/// The rows of the snapshot's layout, each with the node it is of. A pseudo-element has several:
/// its box, then what is drawn in it.
fn layout_rows<'s>(dom: &'s Dom, snapshot: &'s Value) -> impl Iterator<Item = (usize, usize)> + 's {
    snapshot["documents"][0]["layout"]["nodeIndex"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(move |(slot, node)| {
            let index = usize::try_from(node.as_u64()?).ok()?;
            (index < dom.kind.len()).then_some((slot, index))
        })
}

/// The nodes (by index) whose drawn text holds a secret, on its own or with the pieces beside
/// it: in the same block (a number written in spans), or in the same flex box, grid or table
/// row, whose children are blocks of their own drawn side by side.
fn drawn_secrets(dom: &Dom, drawn: &[(usize, String)]) -> Vec<usize> {
    let mut blocks: HashMap<usize, Vec<(usize, &str)>> = HashMap::new();
    let mut rows: HashMap<usize, Vec<(usize, &str)>> = HashMap::new();
    let mut found = Vec::new();
    for (index, text) in drawn {
        if holds_secret(text) {
            found.push(*index);
        }
        let piece = (*index, text.as_str());
        blocks.entry(dom.block_of(*index)).or_default().push(piece);
        let mut at = Some(*index);
        while let Some(node) = at {
            if side_by_side(dom, node) {
                rows.entry(node).or_default().push(piece);
            }
            at = dom.up(node);
        }
    }
    for pieces in blocks.values() {
        let (owners, texts): (Vec<usize>, Vec<&str>) = pieces.iter().copied().unzip();
        let cards = split_cards(&texts).into_iter().flatten();
        found.extend(cards.chain(split_keys(&texts)).map(|piece| owners[piece]));
    }
    for pieces in rows.values() {
        let (owners, texts): (Vec<usize>, Vec<&str>) = pieces.iter().copied().unzip();
        let cards = split_cards_where(&texts, written_as_card);
        found.extend(cards.into_iter().flatten().map(|piece| owners[piece]));
    }
    found
}

/// Whether the node lays its children out beside each other, each a block of its own.
fn side_by_side(dom: &Dom, index: usize) -> bool {
    dom.layout[index].as_ref().is_some_and(|layout| {
        layout.display.contains("flex")
            || layout.display.contains("grid")
            || layout.display == "table-row"
    })
}

/// Whether digit groups (the piece each is in, and its length) are laid out as a card number is
/// written: in its usual groups, whole, or a digit in each piece. What stands side by side is often
/// a row of a table or a calendar, and one in ten runs of its numbers passes the Luhn check by
/// chance, more where prices (`187.15`) offer several runs.
fn written_as_card(groups: &[(usize, usize)]) -> bool {
    let lengths: Vec<usize> = groups.iter().map(|(_, length)| *length).collect();
    match lengths.as_slice() {
        [_] | [4, 4, 4, 4] | [4, 4, 4, 4, 3] | [4, 6, 5] | [4, 6, 4] => true,
        lengths => {
            lengths.iter().all(|length| *length == 1)
                && groups.windows(2).all(|pair| pair[0].0 != pair[1].0)
        }
    }
}

/// Which of the `pieces` of a line hold part of an Imperium key written across them. A key has no
/// spaces, so the pieces are read with nothing between.
fn split_keys(pieces: &[&str]) -> Vec<usize> {
    let joined = pieces.concat();
    let Cow::Owned(masked) = imperium_api::mask_keys(&joined) else {
        return Vec::new();
    };
    // What masking changed, from the first key to the last: it keeps a key's prefix, and the
    // last characters of a whole one.
    let same = |a: &mut dyn Iterator<Item = u8>, b: &mut dyn Iterator<Item = u8>| {
        a.zip(b).take_while(|(a, b)| a == b).count()
    };
    let from = same(&mut joined.bytes(), &mut masked.bytes());
    let to = joined.len() - same(&mut joined.bytes().rev(), &mut masked.bytes().rev());
    let mut start = 0;
    let mut found = Vec::new();
    for (index, piece) in pieces.iter().enumerate() {
        let end = start + piece.len();
        if start < to && end > from {
            found.push(index);
        }
        start = end;
    }
    found
}

/// The nodes (by index) the accessibility tree or a read names with a secret, and the elements
/// such a name is taken from (a `<label>`, `aria-labelledby`), which draw it. A control's name is
/// all the text in it, so this finds a number whose pieces are in blocks of their own. The
/// document's name is its title, which is not on the page.
fn named_secrets(dom: &Dom, ax: &[Ax], nodes: &[Node]) -> Vec<usize> {
    let kept: HashSet<i64> = nodes
        .iter()
        .filter(|node| dom.by_backend.contains_key(&node.backend) && holds_secret(&node.name))
        .map(|node| node.backend)
        .collect();
    // The browser's own name is neither cut to a length nor limited to what looks visible.
    ax.iter()
        .filter(|node| !matches!(node.role.as_str(), "RootWebArea" | "WebArea"))
        .filter(|node| holds_secret(&node.name) || kept.contains(&node.backend))
        .flat_map(|node| std::iter::once(&node.backend).chain(node.related.iter().flatten()))
        .filter_map(|backend| dom.by_backend.get(backend).copied())
        .collect()
}

/// The nodes (by index) to hide for secret text the accessibility tree has but gives no DOM node
/// for: text a style makes that the layout does not show as drawn (`::before` as a flex box or
/// with `display: contents`). They are the pseudo-elements of the element it is in, or that
/// element where it has none. Text in no element of this document is a frame's.
fn detached_secrets(dom: &Dom, ax: &[Ax], found: &BTreeSet<usize>) -> Vec<usize> {
    let mut hidden = Vec::new();
    for node in ax {
        if dom.by_backend.contains_key(&node.backend)
            || matches!(node.role.as_str(), "RootWebArea" | "WebArea")
            || !holds_secret(&node.name)
        {
            continue;
        }
        let mut at = node.parent;
        let mut element = None;
        while let Some(above) = at {
            element = dom.by_backend.get(&ax[above].backend).copied();
            if element.is_some() {
                break;
            }
            at = ax[above].parent;
        }
        let Some(element) = element else {
            continue;
        };
        let pseudos: Vec<usize> = (0..dom.kind.len())
            .filter(|index| pseudo(dom, *index) && within(dom, *index, element))
            .collect();
        if pseudos.is_empty() {
            hidden.push(element);
        } else if !pseudos.iter().any(|index| found.contains(index)) {
            hidden.extend(pseudos);
        }
    }
    hidden
}

/// The nodes (by index) inside the `found` ones that draw text a page script measuring those
/// does not reach: pseudo-elements, and what is in a shadow tree. Either can be drawn away from
/// the element it belongs to.
fn out_of_reach(dom: &Dom, drawn: &[(usize, String)], found: &BTreeSet<usize>) -> Vec<usize> {
    let mut hidden = Vec::new();
    for (index, _) in drawn {
        let mut beyond = pseudo(dom, *index);
        let mut at = dom.parent[*index];
        while let Some(above) = at {
            beyond |= dom.kind[above] == 11;
            if beyond && found.contains(&above) {
                hidden.push(*index);
                break;
            }
            at = dom.parent[above];
        }
    }
    hidden
}

/// Whether the node is a pseudo-element.
fn pseudo(dom: &Dom, index: usize) -> bool {
    dom.name[index].starts_with("::")
}

/// Whether the node is `root` or inside it.
fn within(dom: &Dom, index: usize, root: usize) -> bool {
    let mut at = Some(index);
    while let Some(node) = at {
        if node == root {
            return true;
        }
        at = dom.parent[node];
    }
    false
}

/// How far what a pseudo-element draws reaches past its own box, from the snapshot's rows for
/// it. `None` when the snapshot does not say how wide the page is.
fn reach(dom: &Dom, snapshot: &Value, index: usize) -> Option<Reach> {
    let root =
        (0..dom.kind.len()).find(|node| dom.kind[*node] == 1 && dom.name[*node] == "html")?;
    let width = dom.layout[root].as_ref()?.bounds[2];
    if width <= 0.0 {
        return None;
    }
    let bounds = &snapshot["documents"][0]["layout"]["bounds"];
    let mut own: Option<[f64; 4]> = None;
    let mut past: Reach = [0.0; 4];
    for (slot, _) in layout_rows(dom, snapshot).filter(|(_, node)| *node == index) {
        let number = |at: usize| bounds[slot][at].as_f64();
        let (x, y, w, h) = (number(0)?, number(1)?, number(2)?, number(3)?);
        let row = [x, y, x + w, y + h];
        let [left, top, right, bottom] = *own.get_or_insert(row);
        let over = [left - row[0], top - row[1], row[2] - right, row[3] - bottom];
        for (past, over) in past.iter_mut().zip(over) {
            *past = past.max(over / width);
        }
    }
    Some(past)
}

fn strings(snapshot: &Value) -> Vec<&str> {
    snapshot["strings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|string| string.as_str().unwrap_or_default())
        .collect()
}

/// The field around the text a browser draws a value with, or the node itself: what a page
/// script can be handed to measure `index` by.
fn carrier(dom: &Dom, index: usize) -> usize {
    let mut carrier = index;
    let mut at = Some(index);
    while let Some(node) = at {
        if matches!(dom.name[node].as_str(), "input" | "textarea" | "select") {
            carrier = node;
        }
        at = dom.parent[node];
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

    /// A page built from rows of parent, node type, name, text and layout rows (display, bounds,
    /// drawn text), the ids counting from 1; `ax` is the browser's accessibility tree.
    fn hidden_in(rows: &[Row<'_>], ax: &[Value]) -> Hidden {
        let mut strings: Vec<String> = vec![String::new()];
        let mut string = |text: &str| {
            strings.push(text.to_string());
            strings.len() - 1
        };
        let mut nodes = json!({
            "parentIndex": [], "nodeType": [], "nodeName": [], "nodeValue": [],
            "backendNodeId": [], "attributes": []
        });
        let mut layout = json!({"nodeIndex": [], "bounds": [], "text": [], "styles": []});
        let push = |table: &mut Value, key: &str, value: Value| {
            table[key].as_array_mut().unwrap().push(value);
        };
        for (index, (parent, kind, name, text, drawn)) in rows.iter().enumerate() {
            push(&mut nodes, "parentIndex", json!(parent));
            push(&mut nodes, "nodeType", json!(kind));
            push(&mut nodes, "nodeName", json!(string(name)));
            push(&mut nodes, "nodeValue", json!(string(text)));
            push(&mut nodes, "backendNodeId", json!(index + 1));
            push(&mut nodes, "attributes", json!([]));
            for (display, bounds, text) in *drawn {
                let mut style = vec![0; super::super::STYLES.len()];
                style[0] = string(display);
                push(&mut layout, "nodeIndex", json!(index));
                push(&mut layout, "bounds", json!(bounds));
                push(&mut layout, "text", json!(string(text)));
                push(&mut layout, "styles", json!(style));
            }
        }
        let snapshot = json!({
            "strings": strings,
            "documents": [{"documentURL": 0, "title": 0, "nodes": nodes, "layout": layout}]
        });
        let dom = Dom::from_snapshot(&snapshot).unwrap();
        hidden_nodes(&dom, &parse_ax(ax), &[], &snapshot)
    }

    type Drawn<'a> = (&'a str, [i32; 4], &'a str);
    type Row<'a> = (i32, i32, &'a str, &'a str, &'a [Drawn<'a>]);

    const PAGE: [i32; 4] = [0, 0, 1000, 500];
    const ROOT: Row<'static> = (-1, 1, "HTML", "", &[("block", PAGE, "")]);

    fn ax(id: &str, role: &str, name: &str, backend: Option<i64>, children: &[&str]) -> Value {
        json!({
            "nodeId": id, "role": {"value": role}, "name": {"value": name},
            "backendDOMNodeId": backend, "childIds": children
        })
    }

    #[test]
    fn a_control_named_by_a_number_in_flex_pieces_is_hidden_and_the_title_is_not() {
        let number = "4111 1111 1111 1111";
        let rows: [Row<'_>; 6] = [
            ROOT,
            (0, 1, "BUTTON", "", &[("flex", [0, 0, 200, 20], "")]),
            (1, 1, "SPAN", "", &[("block", [0, 0, 90, 20], "")]),
            (2, 3, "#text", "", &[("block", [0, 0, 90, 20], "4111 1111")]),
            (1, 1, "SPAN", "", &[("block", [100, 0, 90, 20], "")]),
            (
                4,
                3,
                "#text",
                "",
                &[("block", [100, 0, 90, 20], "1111 1111")],
            ),
        ];
        let tree = [
            ax("1", "RootWebArea", number, Some(1), &["2"]),
            ax("2", "button", number, Some(2), &[]),
        ];
        let hidden = hidden_in(&rows, &tree);
        // The control, and the two text nodes that draw the number; not the page's title.
        assert_eq!(hidden.secrets, BTreeSet::from([2, 4, 6]));
        assert!(hidden.generated.is_empty());
    }

    #[test]
    fn a_secret_a_pseudo_element_draws_is_hidden_as_far_as_it_reaches() {
        let rows: [Row<'_>; 3] = [
            ROOT,
            (0, 1, "SPAN", "", &[("inline", [0, 0, 50, 20], "")]),
            (
                1,
                1,
                "::after",
                "",
                &[
                    ("block", [0, 20, 50, 20], ""),
                    ("block", [0, 15, 300, 30], "5105 1051 0510 5100"),
                ],
            ),
        ];
        let hidden = hidden_in(&rows, &[]);
        assert!(hidden.secrets.is_empty());
        let reach = Some([0.0, 0.005, 0.25, 0.005]);
        assert_eq!(hidden.generated, BTreeMap::from([(3, reach)]));
    }

    #[test]
    fn a_pseudo_element_whose_text_the_layout_does_not_show_is_still_hidden() {
        let rows: [Row<'_>; 4] = [
            ROOT,
            (0, 1, "SPAN", "", &[("inline", [0, 0, 50, 20], "")]),
            (1, 1, "::before", "", &[("flex", [0, 20, 300, 20], "")]),
            (
                0,
                1,
                "::before",
                "",
                &[("block", [0, 40, 300, 20], "Total")],
            ),
        ];
        let tree = [
            ax("1", "RootWebArea", "", Some(1), &["2"]),
            ax("2", "generic", "", Some(2), &["3"]),
            ax("3", "StaticText", "3782 822463 10005", None, &[]),
        ];
        let hidden = hidden_in(&rows, &tree);
        assert!(hidden.secrets.is_empty());
        assert_eq!(hidden.generated, BTreeMap::from([(3, Some([0.0; 4]))]));
    }

    #[test]
    fn what_a_hidden_element_draws_in_its_shadow_tree_is_hidden_on_its_own() {
        let rows: [Row<'_>; 4] = [
            ROOT,
            (0, 1, "X-CARD", "", &[]),
            (1, 11, "#document-fragment", "", &[]),
            (2, 3, "#text", "", &[("block", [0, 0, 90, 20], "4111 1111")]),
        ];
        let tree = [
            ax("1", "RootWebArea", "", Some(1), &["2"]),
            ax("2", "button", "4111 1111 1111 1111", Some(2), &[]),
        ];
        let hidden = hidden_in(&rows, &tree);
        assert_eq!(hidden.secrets, BTreeSet::from([2, 4]));
    }

    /// The nodes hidden of `pieces`, each the text of a `<span>` laid out as `item` in a `<div>`
    /// laid out as `container`: which pieces, counting from 0.
    fn hidden_pieces(container: &str, item: &str, pieces: &[&str]) -> Vec<usize> {
        let boxes = [(container, [0, 0, 400, 20], "")];
        let spans = [(item, [0, 0, 40, 20], "")];
        let texts: Vec<[Drawn<'_>; 1]> = pieces
            .iter()
            .map(|text| [("inline", [0, 0, 40, 20], *text)])
            .collect();
        let mut rows: Vec<Row<'_>> = vec![ROOT];
        rows.push((0, 1, "DIV", "", &boxes));
        for text in &texts {
            let span = i32::try_from(rows.len()).unwrap();
            rows.push((1, 1, "SPAN", "", &spans));
            rows.push((span, 3, "#text", "", text));
        }
        let hidden = hidden_in(&rows, &[]);
        assert!(hidden.generated.is_empty());
        (0..pieces.len())
            .filter(|piece| {
                let text = i64::try_from(piece * 2 + 4).unwrap();
                hidden.secrets.contains(&text)
            })
            .collect()
    }

    #[test]
    fn a_number_split_at_its_separators_is_hidden() {
        let ends = ["4111-", "1111-", "1111-", "1111"];
        assert_eq!(hidden_pieces("block", "inline", &ends), [0, 1, 2, 3]);
        assert_eq!(hidden_pieces("flex", "block", &ends), [0, 1, 2, 3]);
        let starts = ["Card 4111", "-1111", "-1111-1111", "is saved"];
        assert_eq!(hidden_pieces("block", "inline", &starts), [0, 1, 2]);
    }

    #[test]
    fn a_number_split_over_blocks_side_by_side_is_hidden_without_a_name() {
        let groups = ["Visa", "4111", "1111", "1111", "1111"];
        for (container, item) in [
            ("flex", "block"),
            ("inline-flex", "block"),
            ("grid", "block"),
            ("table-row", "table-cell"),
        ] {
            let hidden = hidden_pieces(container, item, &groups);
            assert_eq!(hidden, [1, 2, 3, 4], "{container}");
        }
        // Blocks below each other are lines of their own, in a read too.
        assert!(hidden_pieces("block", "block", &groups).is_empty());
        let digits: Vec<&str> = "4111111111111111"
            .split("")
            .filter(|d| !d.is_empty())
            .collect();
        assert_eq!(hidden_pieces("flex", "block", &digits).len(), 16);
    }

    #[test]
    fn the_days_of_a_calendar_are_not_a_card_number() {
        let days: Vec<String> = (1..=31).map(|day| day.to_string()).collect();
        let days: Vec<&str> = days.iter().map(String::as_str).collect();
        assert!(
            !split_cards(&days).is_empty(),
            "some of them pass the check"
        );
        assert!(hidden_pieces("grid", "block", &days).is_empty());
    }

    #[test]
    fn the_decimals_of_a_table_row_are_not_a_card_number() {
        for cells in [
            &["Jan 5", "187.15", "188.44", "183.89", "184.25"][..],
            // Read with nothing between them, these have groups of four digits.
            &["Jan 5", "18.70", "18.01", "18.87", "18.81", "18.59"],
            // Every group has one digit, but a piece has two.
            &["3.8", "2.1", "2.1", "1.0", "2.1", "1.7", "1.5", "2.1"],
        ] {
            assert!(!split_cards(cells).is_empty(), "{cells:?} pass the check");
            let hidden = hidden_pieces("table-row", "table-cell", cells);
            assert!(hidden.is_empty(), "{hidden:?} of {cells:?}");
        }
    }

    #[test]
    fn a_card_number_beside_decimals_is_hidden_without_them() {
        // The price and the card pass the check together too.
        let cells = ["1.00", "4111", "1111", "1111", "1111"];
        let hidden = hidden_pieces("table-row", "table-cell", &cells);
        assert_eq!(hidden, [1, 2, 3, 4]);
    }

    #[test]
    fn every_usual_grouping_of_a_card_number_is_hidden_side_by_side() {
        for groups in [
            &["3782", "822463", "10005"][..],
            &["3056", "930902", "5904"],
            &["4111", "1111", "1111", "1111", "003"],
        ] {
            let hidden = hidden_pieces("flex", "block", groups);
            let all: Vec<usize> = (0..groups.len()).collect();
            assert_eq!(hidden, all, "{groups:?}");
        }
    }

    #[test]
    fn a_key_split_over_spans_is_hidden() {
        let pieces = [
            "Key: ",
            "imk_live_",
            "abcdefghijkl",
            "mnopqrstuvwx",
            ". Keep it.",
        ];
        assert_eq!(hidden_pieces("block", "inline", &pieces), [2, 3]);
    }

    #[test]
    fn the_label_a_secret_name_is_taken_from_is_hidden_with_the_control() {
        let number = "4111 1111 1111 1111";
        let rows: [Row<'_>; 7] = [
            ROOT,
            (0, 1, "LABEL", "", &[("block", [0, 0, 200, 40], "")]),
            (1, 1, "INPUT", "", &[("inline-block", [0, 0, 20, 20], "")]),
            (1, 1, "DIV", "", &[("block", [20, 0, 90, 20], "")]),
            (
                3,
                3,
                "#text",
                "",
                &[("block", [20, 0, 90, 20], "4111 1111")],
            ),
            (1, 1, "DIV", "", &[("block", [20, 20, 90, 20], "")]),
            (
                5,
                3,
                "#text",
                "",
                &[("block", [20, 20, 90, 20], "1111 1111")],
            ),
        ];
        let mut radio = ax("2", "radio", number, Some(3), &[]);
        radio["name"]["sources"] = json!([{
            "type": "relatedElement",
            "value": {"type": "computedString", "value": number},
            "nativeSourceValue": {"relatedNodes": [{"backendDOMNodeId": 2}]}
        }]);
        let tree = [ax("1", "RootWebArea", "", Some(1), &["2"]), radio];
        let hidden = hidden_in(&rows, &tree);
        assert_eq!(hidden.secrets, BTreeSet::from([2, 3]));
    }

    #[test]
    fn a_card_number_is_a_secret_and_other_text_is_not() {
        assert!(holds_secret("card 4111 1111 1111 1111 on file"));
        assert!(!holds_secret("order 1234 of 12 items"));
    }
}
