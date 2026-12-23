//! A tool's arguments, checked into the [`Action`] it asks for before anything is asked or
//! run.

use serde::Deserialize;
use serde_json::Value;

use super::keys::Chord;
use super::{MAX_REPEAT, MAX_TICKS, MAX_TYPED, MAX_WAIT, NO_SELECTOR, WHEEL_TICK};
use crate::browser::escaped;
use crate::browser::page_model::parse_ref;

/// Where on the page an action happens.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Spot {
    /// An element, by the ref a read gave it.
    Ref(String),
    /// A point of the viewport, in screenshot pixels.
    At(f64, f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    pub(super) fn name(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
            Button::Middle => "middle",
        }
    }

    /// The bit of `buttons` while it is held.
    pub(super) fn bit(self) -> u32 {
        match self {
            Button::Left => 1,
            Button::Right => 2,
            Button::Middle => 4,
        }
    }
}

/// An input action the agent asked for, checked.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    Click {
        at: Spot,
        button: Button,
        clicks: u32,
    },
    Hover {
        at: Spot,
    },
    Drag {
        from: Spot,
        to: Spot,
    },
    Scroll {
        at: Option<Spot>,
        dx: f64,
        dy: f64,
        ticks: f64,
        direction: &'static str,
    },
    ScrollTo {
        reference: String,
    },
    Type {
        text: String,
        into: Option<String>,
        submit: bool,
    },
    Key {
        chords: Vec<Chord>,
        repeat: u32,
    },
    FormInput {
        reference: String,
        value: Value,
    },
    Wait {
        seconds: f64,
    },
}

/// The arguments the input tools take. Unknown ones are ignored, as for the other browser tools.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct InputArgs {
    /// Any `selector`: refused, naming what to pass.
    #[serde(default)]
    selector: Option<Value>,
    #[serde(default, rename = "ref")]
    reference: Option<String>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    button: Option<String>,
    #[serde(default)]
    clicks: Option<u32>,
    #[serde(default)]
    from_ref: Option<String>,
    #[serde(default)]
    from_x: Option<f64>,
    #[serde(default)]
    from_y: Option<f64>,
    #[serde(default)]
    to_ref: Option<String>,
    #[serde(default)]
    to_x: Option<f64>,
    #[serde(default)]
    to_y: Option<f64>,
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    amount: Option<f64>,
    #[serde(default)]
    keys: Option<String>,
    #[serde(default)]
    repeat: Option<u32>,
    #[serde(default)]
    value: Option<Value>,
    #[serde(default)]
    seconds: Option<f64>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    submit: Option<bool>,
}

impl InputArgs {
    /// Errors when the call passed a selector, naming what replaces it.
    pub(crate) fn refuse_selector(&self) -> Result<(), String> {
        match &self.selector {
            Some(_) => Err(NO_SELECTOR.into()),
            None => Ok(()),
        }
    }
}

fn check_ref(reference: &str) -> Result<String, String> {
    let reference = reference.trim();
    parse_ref(reference).ok_or_else(|| {
        format!(
            "{:?} is not a ref; refs look like ref_12 and come from browser_read_page or \
             browser_find",
            escaped(&reference.chars().take(40).collect::<String>())
        )
    })?;
    Ok(reference.to_string())
}

fn check_point(x: f64, y: f64) -> Result<Spot, String> {
    if !(x.is_finite() && y.is_finite() && x >= 0.0 && y >= 0.0) {
        return Err(
            "x and y are pixels from the viewport's top left corner: numbers of 0 or more".into(),
        );
    }
    Ok(Spot::At(x, y))
}

/// The spot named by `reference` or by `x` and `y`: exactly one way.
fn spot(
    reference: Option<&str>,
    x: Option<f64>,
    y: Option<f64>,
    what: &str,
) -> Result<Spot, String> {
    let reference = reference.filter(|reference| !reference.trim().is_empty());
    match (reference, x, y) {
        (Some(reference), None, None) => Ok(Spot::Ref(check_ref(reference)?)),
        (None, Some(x), Some(y)) => check_point(x, y),
        (Some(_), _, _) => Err(format!("name {what} with a ref or with x and y, not both")),
        _ => Err(format!(
            "name {what} with a ref (from browser_read_page or browser_find) or with both x and y"
        )),
    }
}

impl Action {
    /// The action tool `name` asks for.
    pub(crate) fn parse(name: &str, args: &InputArgs) -> Result<Action, String> {
        args.refuse_selector()?;
        match name {
            "browser_click" => click(args),
            "browser_hover" => Ok(Action::Hover {
                at: spot(
                    args.reference.as_deref(),
                    args.x,
                    args.y,
                    "what to hover over",
                )?,
            }),
            "browser_drag" => drag(args),
            "browser_scroll" => scroll(args),
            "browser_scroll_to" => Ok(Action::ScrollTo {
                reference: check_ref(args.reference.as_deref().ok_or(
                    "name the element to scroll to with ref (from browser_read_page or \
                     browser_find)",
                )?)?,
            }),
            "browser_type" => type_text(args),
            "browser_key" => key(args),
            "browser_form_input" => form_input(args),
            "browser_wait" => wait(args),
            _ => Err(format!("{name} is not an input tool")),
        }
    }
}

fn click(args: &InputArgs) -> Result<Action, String> {
    let button = match args.button.as_deref().map(str::trim) {
        None | Some("" | "left") => Button::Left,
        Some("right") => Button::Right,
        Some("middle") => Button::Middle,
        Some(_) => return Err("button is left, right or middle".into()),
    };
    let clicks = args.clicks.unwrap_or(1);
    if !(1..=3).contains(&clicks) {
        return Err("clicks is 1, 2 (a double click) or 3".into());
    }
    Ok(Action::Click {
        at: spot(args.reference.as_deref(), args.x, args.y, "what to click")?,
        button,
        clicks,
    })
}

fn drag(args: &InputArgs) -> Result<Action, String> {
    Ok(Action::Drag {
        from: spot(
            args.from_ref.as_deref(),
            args.from_x,
            args.from_y,
            "where to drag from (from_ref, or from_x and from_y)",
        )?,
        to: spot(
            args.to_ref.as_deref(),
            args.to_x,
            args.to_y,
            "where to drag to (to_ref, or to_x and to_y)",
        )?,
    })
}

fn scroll(args: &InputArgs) -> Result<Action, String> {
    let direction = match args.direction.as_deref().map(str::trim) {
        None | Some("" | "down") => "down",
        Some("up") => "up",
        Some("left") => "left",
        Some("right") => "right",
        Some(_) => return Err("direction is up, down, left or right".into()),
    };
    let ticks = args.amount.unwrap_or(3.0);
    if !(ticks.is_finite() && ticks > 0.0 && ticks <= MAX_TICKS) {
        return Err(format!(
            "amount is the number of wheel ticks, more than 0 and at most {MAX_TICKS}"
        ));
    }
    let (dx, dy) = match direction {
        "up" => (0.0, -ticks * WHEEL_TICK),
        "down" => (0.0, ticks * WHEEL_TICK),
        "left" => (-ticks * WHEEL_TICK, 0.0),
        _ => (ticks * WHEEL_TICK, 0.0),
    };
    let reference = args.reference.as_deref();
    let at = if reference.is_some_and(|r| !r.trim().is_empty())
        || args.x.is_some()
        || args.y.is_some()
    {
        Some(spot(reference, args.x, args.y, "where to scroll")?)
    } else {
        None
    };
    Ok(Action::Scroll {
        at,
        dx,
        dy,
        ticks,
        direction,
    })
}

fn type_text(args: &InputArgs) -> Result<Action, String> {
    let text = args.text.clone().unwrap_or_default();
    let submit = args.submit.unwrap_or(false);
    if text.is_empty() && !submit {
        return Err("text is empty: give the text to type".into());
    }
    if text.chars().count() > MAX_TYPED {
        return Err(format!("type at most {MAX_TYPED} characters in one call"));
    }
    // A line break presses Enter and a tab presses Tab (the approval says how many times);
    // any other control character is no key anyone types.
    if let Some(bad) = text
        .chars()
        .find(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(format!(
            "text has a control character (U+{:04X}) that typing cannot press; use browser_key \
             for keys",
            u32::from(bad)
        ));
    }
    Ok(Action::Type {
        text,
        into: args
            .reference
            .as_deref()
            .filter(|reference| !reference.trim().is_empty())
            .map(check_ref)
            .transpose()?,
        submit,
    })
}

fn key(args: &InputArgs) -> Result<Action, String> {
    let repeat = args.repeat.unwrap_or(1);
    if !(1..=MAX_REPEAT).contains(&repeat) {
        return Err(format!("repeat is from 1 to {MAX_REPEAT}"));
    }
    Ok(Action::Key {
        chords: Chord::parse_all(args.keys.as_deref().unwrap_or_default())?,
        repeat,
    })
}

fn form_input(args: &InputArgs) -> Result<Action, String> {
    let value = args
        .value
        .clone()
        .filter(|value| value.is_string() || value.is_boolean() || value.is_number())
        .ok_or("value is the text, number, true or false to set")?;
    Ok(Action::FormInput {
        reference: check_ref(
            args.reference
                .as_deref()
                .ok_or("name the field to set with ref (from browser_read_page or browser_find)")?,
        )?,
        value,
    })
}

fn wait(args: &InputArgs) -> Result<Action, String> {
    let seconds = args.seconds.unwrap_or(1.0);
    if !(seconds.is_finite() && (0.0..=MAX_WAIT).contains(&seconds)) {
        return Err(format!("seconds is from 0 to {MAX_WAIT}"));
    }
    Ok(Action::Wait { seconds })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_selector_is_refused_naming_the_new_parameters() {
        for (name, arguments) in [
            ("browser_click", json!({"selector": "#go"})),
            ("browser_type", json!({"selector": "#f", "text": "x"})),
            ("browser_hover", json!({"selector": ""})),
        ] {
            let args: InputArgs = serde_json::from_value(arguments).unwrap();
            let error = Action::parse(name, &args).unwrap_err();
            assert!(
                error.contains("ref") && error.contains("x and y") && error.contains("selector"),
                "{error}"
            );
        }
    }

    #[test]
    fn arguments_are_checked_before_anything_is_asked() {
        let parse = |name: &str, arguments: Value| {
            Action::parse(name, &serde_json::from_value(arguments).unwrap())
        };
        assert!(parse("browser_click", json!({})).is_err());
        assert!(parse("browser_click", json!({"ref": "ref_1", "x": 1, "y": 2})).is_err());
        assert!(parse("browser_click", json!({"x": 1})).is_err());
        assert!(parse("browser_click", json!({"x": -1, "y": 2})).is_err());
        assert!(parse("browser_click", json!({"ref": "div"})).is_err());
        assert!(parse("browser_click", json!({"ref": "ref_2", "clicks": 4})).is_err());
        assert!(parse("browser_click", json!({"ref": "ref_2", "button": "side"})).is_err());
        assert_eq!(
            parse(
                "browser_click",
                json!({"ref": "ref_2", "button": "right", "clicks": 2})
            )
            .unwrap()
            .summary(),
            "2x right click ref_2 in the browser"
        );
        assert!(parse("browser_drag", json!({"from_ref": "ref_1"})).is_err());
        assert!(
            parse(
                "browser_drag",
                json!({"from_x": 1, "from_y": 2, "to_ref": "ref_3"})
            )
            .is_ok()
        );
        assert!(parse("browser_scroll", json!({"direction": "sideways"})).is_err());
        assert!(parse("browser_scroll", json!({"amount": 0})).is_err());
        assert!(parse("browser_scroll", json!({})).is_ok());
        assert!(parse("browser_scroll_to", json!({})).is_err());
        assert!(parse("browser_type", json!({})).is_err());
        assert!(parse("browser_type", json!({"submit": true})).is_ok());
        assert!(parse("browser_key", json!({"keys": "ctrl+a", "repeat": 0})).is_err());
        assert!(parse("browser_form_input", json!({"ref": "ref_1"})).is_err());
        assert!(parse("browser_form_input", json!({"ref": "ref_1", "value": [1]})).is_err());
        assert!(
            parse(
                "browser_form_input",
                json!({"ref": "ref_1", "value": false})
            )
            .is_ok()
        );
        assert!(parse("browser_wait", json!({"seconds": 31})).is_err());
        assert!(parse("browser_wait", json!({"seconds": 2})).is_ok());
        // The approval never shows what is typed or set.
        let typed = parse("browser_type", json!({"text": "hunter2", "ref": "ref_4"})).unwrap();
        assert_eq!(
            typed.summary(),
            "type 7 characters into ref_4 in the browser"
        );
        let set = parse(
            "browser_form_input",
            json!({"ref": "ref_4", "value": "hunter2"}),
        )
        .unwrap();
        assert!(!set.summary().contains("hunter2"));
    }

    #[test]
    fn typed_text_may_break_lines_and_tab_but_holds_no_other_control_keys() {
        let parse = |text: &str| {
            Action::parse(
                "browser_type",
                &serde_json::from_value(json!({"text": text})).unwrap(),
            )
        };
        assert!(parse("one\ntwo\r\nthree\tfour").is_ok());
        for bad in ["a\u{8}b", "\u{1b}[A", "x\u{0}"] {
            let error = parse(bad).unwrap_err();
            assert!(
                error.contains("control character") && error.contains("browser_key"),
                "{error}"
            );
        }
    }
}
