//! What the approval of an input action says, and whether it asks. The approval shows every
//! effect an action has: the element acted on, every key a key action presses, and every Enter
//! or Tab that typing a text presses, never the text typed or the value set, which may be a
//! secret.

use super::action::{Action, Spot};
use super::keys::{Chord, Stroke, strokes};
use crate::browser::escaped;

/// Names what a ref is, from the tab's last read: its role and name, as `button "Submit"`.
pub(crate) type Names<'a> = &'a dyn Fn(&str) -> Option<String>;

impl Spot {
    /// For an approval: the element's role and name where known, with its ref.
    fn describe(&self, names: Names<'_>) -> String {
        match self {
            Spot::Ref(reference) => match names(reference) {
                Some(name) => format!("{} ({})", escaped(&name), escaped(reference)),
                None => escaped(reference),
            },
            at => at.label(),
        }
    }

    /// For a result: the ref, or the point.
    pub(super) fn label(&self) -> String {
        match self {
            Spot::Ref(reference) => escaped(reference),
            Spot::At(x, y) => format!("({}, {})", x.round(), y.round()),
        }
    }
}

impl Action {
    /// What the approval says, without the element's name.
    #[cfg(test)]
    pub(crate) fn summary(&self) -> String {
        self.summary_with(&|_| None)
    }

    /// What the approval says: the element acted on (its role and name from the tab's last
    /// read, or its point) and every key pressed, never the text typed or the value set.
    pub(crate) fn summary_with(&self, names: Names<'_>) -> String {
        match self {
            Action::Click { at, button, clicks } => format!(
                "{}{} click {} in the browser",
                if *clicks > 1 {
                    format!("{clicks}x ")
                } else {
                    String::new()
                },
                button.name(),
                at.describe(names)
            ),
            Action::Hover { at } => {
                format!("hover over {} in the browser", at.describe(names))
            }
            Action::Drag { from, to } => format!(
                "drag from {} to {} in the browser",
                from.describe(names),
                to.describe(names)
            ),
            Action::Scroll {
                direction, ticks, ..
            } => format!("scroll the browser page {direction} by {ticks} ticks"),
            Action::ScrollTo { reference } => format!(
                "scroll {} into view in the browser",
                Spot::Ref(reference.clone()).describe(names)
            ),
            Action::Type { text, into, submit } => {
                let target = into
                    .as_ref()
                    .map_or("the focused element".to_string(), |r| {
                        Spot::Ref(r.clone()).describe(names)
                    });
                typing_summary(text, &target, *submit)
            }
            Action::Key { chords, repeat } => format!(
                "press {} in the focused element of the browser{}",
                chord_list(chords),
                if *repeat > 1 {
                    format!(", all of it {repeat} times")
                } else {
                    String::new()
                }
            ),
            Action::FormInput { reference, .. } => format!(
                "set the value of {} in the browser",
                Spot::Ref(reference.clone()).describe(names)
            ),
            Action::Wait { seconds } => format!("wait {seconds} seconds in the browser"),
        }
    }

    /// Whether the call asks the user first. Every action that does something on the page
    /// does, as clicking and typing always have (the guard for consequential actions is a later
    /// stage's); looking at the page, scrolling it and waiting do not.
    pub(crate) fn asks(&self) -> bool {
        !matches!(
            self,
            Action::Scroll { .. } | Action::ScrollTo { .. } | Action::Wait { .. }
        )
    }
}

/// `type 12 characters into <target> in the browser`, with the Enter and Tab presses the text
/// makes (a line break presses Enter, which can submit a form) and the Enter `submit` adds.
fn typing_summary(text: &str, target: &str, submit: bool) -> String {
    let (mut characters, mut enters, mut tabs) = (0, 0, 0);
    for stroke in strokes(text) {
        match stroke {
            Stroke::Enter => enters += 1,
            Stroke::Tab => tabs += 1,
            Stroke::Key(_) | Stroke::Insert(_) => characters += 1,
        }
    }
    let presses: Vec<String> = [("Enter", enters), ("Tab", tabs)]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(key, count)| format!("{key} ×{count}"))
        .collect();
    let within = if presses.is_empty() {
        String::new()
    } else {
        format!(", pressing {} within the text", presses.join(" and "))
    };
    let then = match (submit, presses.is_empty()) {
        (false, _) => "",
        (true, true) => " and press Enter",
        (true, false) => ", then press Enter",
    };
    format!("type {characters} characters into {target} in the browser{within}{then}")
}

/// Every chord, by its label, in order; a run of the same chord is written once with its count
/// (`Tab ×3`). Nothing is cut: a call presses at most 50 chords.
fn chord_list(chords: &[Chord]) -> String {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for chord in chords {
        let label = chord.label();
        match runs.last_mut() {
            Some((last, count)) if *last == label => *count += 1,
            _ => runs.push((label, 1)),
        }
    }
    runs.into_iter()
        .map(|(label, count)| {
            if count > 1 {
                format!("{label} ×{count}")
            } else {
                label
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::super::MAX_CHORDS;
    use super::*;
    use serde_json::{Value, json};

    fn parse(name: &str, arguments: Value) -> Action {
        Action::parse(name, &serde_json::from_value(arguments).unwrap()).unwrap()
    }

    #[test]
    fn writes_ask_and_looking_around_does_not() {
        for (name, arguments) in [
            ("browser_click", json!({"x": 1, "y": 1})),
            ("browser_hover", json!({"x": 1, "y": 1})),
            (
                "browser_drag",
                json!({"from_x": 1, "from_y": 1, "to_x": 2, "to_y": 2}),
            ),
            ("browser_type", json!({"text": "a"})),
            ("browser_key", json!({"keys": "Enter"})),
            ("browser_form_input", json!({"ref": "ref_1", "value": "a"})),
        ] {
            assert!(parse(name, arguments).asks(), "{name}");
        }
        for (name, arguments) in [
            ("browser_scroll", json!({})),
            ("browser_scroll_to", json!({"ref": "ref_1"})),
            ("browser_wait", json!({})),
        ] {
            assert!(!parse(name, arguments).asks(), "{name}");
        }
    }

    #[test]
    fn typing_shows_every_enter_and_tab_it_presses_but_never_the_text() {
        let summary = |arguments: Value| parse("browser_type", arguments).summary();
        assert_eq!(
            summary(json!({"text": "hunter2", "ref": "ref_4"})),
            "type 7 characters into ref_4 in the browser"
        );
        assert_eq!(
            summary(json!({"text": "hunter2", "submit": true})),
            "type 7 characters into the focused element in the browser and press Enter"
        );
        // A line break in the text presses Enter, which can submit a form: it is shown, and
        // counted apart from the characters ("\r\n" is one line break).
        let broken = summary(json!({"text": "user\nhunter2\r\n", "ref": "ref_4"}));
        assert_eq!(
            broken,
            "type 11 characters into ref_4 in the browser, pressing Enter ×2 within the text"
        );
        assert!(!broken.contains("hunter2"));
        assert_eq!(
            summary(json!({"text": "a\tb\nc", "submit": true})),
            "type 3 characters into the focused element in the browser, pressing Enter ×1 and \
             Tab ×1 within the text, then press Enter"
        );
    }

    #[test]
    fn a_key_approval_names_every_chord_however_many() {
        let summary = |arguments: Value| parse("browser_key", arguments).summary();
        assert_eq!(
            summary(json!({"keys": "ctrl+a  Delete"})),
            "press ctrl+a, Delete in the focused element of the browser"
        );
        assert_eq!(
            summary(json!({"keys": "Tab", "repeat": 3})),
            "press Tab in the focused element of the browser, all of it 3 times"
        );
        // Long ways of writing a chord cannot push a key out of sight: chords are named as
        // the key table names them, and every one is shown, the last Enter included.
        let padded = format!("{} Enter", "control+control+control+a ".repeat(10).trim());
        assert_eq!(
            summary(json!({ "keys": padded })),
            "press ctrl+a ×10, Enter in the focused element of the browser"
        );
        let mut most: Vec<&str> = ["a", "b"].repeat(MAX_CHORDS / 2 - 1);
        most.extend(["ctrl+shift+PageDown", "Enter"]);
        let shown = summary(json!({ "keys": most.join(" ") }));
        assert!(
            shown.ends_with("ctrl+shift+PageDown, Enter in the focused element of the browser"),
            "{shown}"
        );
        assert_eq!(shown.matches(", ").count(), MAX_CHORDS - 1, "{shown}");
    }
}
