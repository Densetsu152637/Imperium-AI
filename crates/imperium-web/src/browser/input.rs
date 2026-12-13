//! Input to the page: clicks, hovering, dragging, wheel scrolling, typing, key chords and form
//! values, all as the browser's own input events (`Input.dispatchMouseEvent` and
//! `Input.dispatchKeyEvent`), so a page sees what it would see from a person: pointer and mouse
//! events in order, focus, `isTrusted` events, hover styles.
//!
//! An element is named by the ref a read gave it (`ref_12`), which is resolved to the point the
//! element is drawn at, or by a point of the viewport (`x` and `y`, in CSS pixels from its top
//! left corner). There are no CSS selectors: a selector is page-controlled script input, and
//! an agent that has read the page does not need one.
//!
//! The key table here serves the agent's `browser_key` and `browser_type` and the user's
//! keys in the Browser panel (`session.browser_act`), so the two press the same keys.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::page_model::parse_ref;
use super::session::Browser;

/// The most characters one `browser_type` call types.
pub(crate) const MAX_TYPED: usize = 4_096;
/// The most chords one `browser_key` call presses, before `repeat`.
const MAX_CHORDS: usize = 50;
/// The most times `browser_key` repeats its chords.
const MAX_REPEAT: u32 = 100;
/// The longest `browser_wait`, in seconds.
pub(crate) const MAX_WAIT: f64 = 30.0;
/// How far one wheel tick scrolls, in CSS pixels.
const WHEEL_TICK: f64 = 100.0;
/// The most wheel ticks one `browser_scroll` call turns.
const MAX_TICKS: f64 = 50.0;
/// How many moves a drag takes between its press and its release.
const DRAG_STEPS: u32 = 8;
/// The smallest area, in square pixels, an element needs on screen to be clicked.
const MIN_AREA: f64 = 1.0;

const ALT: u32 = 1;
const CTRL: u32 = 2;
const META: u32 = 4;
const SHIFT: u32 = 8;

/// What `selector` was, and what to pass instead.
const NO_SELECTOR: &str = "browser tools no longer take a selector: name the element with ref \
(from browser_read_page or browser_find) or with x and y (a point of the viewport in CSS pixels)";

// ---- The key table ----

/// One key as the browser's key events describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Key {
    /// The `KeyboardEvent.key`.
    key: String,
    /// The `KeyboardEvent.code`.
    code: String,
    /// The Windows virtual key code.
    virtual_key: u32,
    /// What the key types, when pressed without ctrl, alt or meta.
    text: String,
    /// The key needs shift held to be this character (an uppercase letter, `!`).
    shifted: bool,
}

impl Key {
    fn named(key: &str, code: &str, virtual_key: u32, text: &str) -> Key {
        Key {
            key: key.into(),
            code: code.into(),
            virtual_key,
            text: text.into(),
            shifted: false,
        }
    }
}

/// The keys by name, as `KeyboardEvent.key` spells them, with the other names people use.
fn named_key(name: &str) -> Option<Key> {
    let folded = name.to_ascii_lowercase();
    let key = match folded.as_str() {
        "enter" | "return" => Key::named("Enter", "Enter", 13, "\r"),
        "tab" => Key::named("Tab", "Tab", 9, ""),
        "backspace" => Key::named("Backspace", "Backspace", 8, ""),
        "delete" | "del" => Key::named("Delete", "Delete", 46, ""),
        "escape" | "esc" => Key::named("Escape", "Escape", 27, ""),
        "space" | "spacebar" => Key::named(" ", "Space", 32, " "),
        "insert" => Key::named("Insert", "Insert", 45, ""),
        "arrowup" | "up" => Key::named("ArrowUp", "ArrowUp", 38, ""),
        "arrowdown" | "down" => Key::named("ArrowDown", "ArrowDown", 40, ""),
        "arrowleft" | "left" => Key::named("ArrowLeft", "ArrowLeft", 37, ""),
        "arrowright" | "right" => Key::named("ArrowRight", "ArrowRight", 39, ""),
        "home" => Key::named("Home", "Home", 36, ""),
        "end" => Key::named("End", "End", 35, ""),
        "pageup" => Key::named("PageUp", "PageUp", 33, ""),
        "pagedown" => Key::named("PageDown", "PageDown", 34, ""),
        "plus" => Key {
            shifted: true,
            ..Key::named("+", "Equal", 187, "+")
        },
        _ => {
            let digits = folded.strip_prefix('f')?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let number = digits.parse::<u32>().ok()?;
            if !(1..=12).contains(&number) {
                return None;
            }
            let name = format!("F{number}");
            return Some(Key::named(&name, &name, 111 + number, ""));
        }
    };
    Some(key)
}

/// The punctuation of a US keyboard: the character, its key's code and virtual key, and the
/// character with shift held.
const PUNCTUATION: [(char, char, &str, u32); 11] = [
    ('`', '~', "Backquote", 192),
    ('-', '_', "Minus", 189),
    ('=', '+', "Equal", 187),
    ('[', '{', "BracketLeft", 219),
    (']', '}', "BracketRight", 221),
    ('\\', '|', "Backslash", 220),
    (';', ':', "Semicolon", 186),
    ('\'', '"', "Quote", 222),
    (',', '<', "Comma", 188),
    ('.', '>', "Period", 190),
    ('/', '?', "Slash", 191),
];

/// The digits' shifted characters on a US keyboard.
const SHIFTED_DIGITS: [char; 10] = [')', '!', '@', '#', '$', '%', '^', '&', '*', '('];

/// The key that types `c`, for the characters of a US keyboard.
fn char_key(c: char) -> Option<Key> {
    let text = c.to_string();
    let key = |code: String, virtual_key: u32, shifted: bool| Key {
        key: text.clone(),
        code,
        virtual_key,
        text: text.clone(),
        shifted,
    };
    if c.is_ascii_alphabetic() {
        let upper = c.to_ascii_uppercase();
        return Some(key(
            format!("Key{upper}"),
            u32::from(upper),
            c.is_ascii_uppercase(),
        ));
    }
    if let Some(digit) = c.to_digit(10).filter(|_| c.is_ascii_digit()) {
        return Some(key(format!("Digit{digit}"), 0x30 + digit, false));
    }
    if let Some(digit) = SHIFTED_DIGITS.iter().position(|shifted| *shifted == c) {
        return Some(key(format!("Digit{digit}"), 0x30 + digit as u32, true));
    }
    if c == ' ' {
        return named_key("space");
    }
    PUNCTUATION
        .iter()
        .find_map(|(plain, shifted, code, virtual_key)| {
            (c == *plain || c == *shifted).then(|| key((*code).into(), *virtual_key, c == *shifted))
        })
}

/// One key pressed with modifiers held, as `ctrl+shift+Tab` or `Enter` writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chord {
    modifiers: u32,
    key: Key,
}

/// The modifier a name stands for, with the key events that press it.
fn modifier(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(CTRL),
        "alt" | "option" => Some(ALT),
        "shift" => Some(SHIFT),
        "meta" | "cmd" | "command" | "win" | "super" => Some(META),
        _ => None,
    }
}

/// The key events for pressing a modifier itself: its `key`, `code` and virtual key.
fn modifier_key(bit: u32) -> (&'static str, &'static str, u32) {
    match bit {
        CTRL => ("Control", "ControlLeft", 17),
        ALT => ("Alt", "AltLeft", 18),
        SHIFT => ("Shift", "ShiftLeft", 16),
        _ => ("Meta", "MetaLeft", 91),
    }
}

impl Chord {
    /// `ctrl+a`, `Shift+Tab`, `Enter`, `F5`, `a`, `+`: modifiers (ctrl, alt, shift, meta) then
    /// one key, joined by `+`. A letter is lowercase unless shift is held (or it is written
    /// uppercase on its own).
    pub(crate) fn parse(text: &str) -> Result<Chord, String> {
        let bad = || {
            format!(
                "{:?} is not a key chord; write keys like Enter, Tab, ArrowDown, F5, a, or \
                 chords like ctrl+a and shift+Tab",
                super::escaped(&text.chars().take(40).collect::<String>())
            )
        };
        let (held, last) = match text.rfind('+') {
            // A lone `+`, or one after a `+` (`ctrl++`), is the plus key.
            Some(at) if text[at + 1..].is_empty() => match text[..at].strip_suffix('+') {
                Some(head) => (head, "+"),
                None if at == 0 => ("", "+"),
                None => return Err(bad()),
            },
            Some(at) => (&text[..at], &text[at + 1..]),
            None => ("", text),
        };
        let mut modifiers = 0;
        for name in held.split('+').filter(|name| !name.is_empty()) {
            modifiers |= modifier(name).ok_or_else(bad)?;
        }
        if modifiers == 0 && !held.is_empty() {
            return Err(bad());
        }
        let mut chars = last.chars();
        let key = match (chars.next(), chars.next()) {
            (Some(c), None) => {
                let mut key = char_key(c).ok_or_else(bad)?;
                if c.is_ascii_alphabetic() && modifiers & SHIFT != 0 {
                    key = char_key(c.to_ascii_uppercase()).ok_or_else(bad)?;
                } else if c.is_ascii_alphabetic() && modifiers & (CTRL | ALT | META) != 0 {
                    // `ctrl+A` means ctrl+a.
                    key = char_key(c.to_ascii_lowercase()).ok_or_else(bad)?;
                } else if key.shifted {
                    // An uppercase letter or a symbol on its own is typed with shift.
                    modifiers |= SHIFT;
                }
                key
            }
            (Some(_), Some(_)) => named_key(last).ok_or_else(bad)?,
            _ => return Err(bad()),
        };
        Ok(Chord { modifiers, key })
    }

    /// Chords separated by spaces: `ctrl+a Delete`.
    pub(crate) fn parse_all(text: &str) -> Result<Vec<Chord>, String> {
        let chords = text
            .split_whitespace()
            .map(Chord::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if chords.is_empty() {
            return Err("keys is empty: name the keys to press, like Enter or ctrl+a".into());
        }
        if chords.len() > MAX_CHORDS {
            return Err(format!("press at most {MAX_CHORDS} chords in one call"));
        }
        Ok(chords)
    }
}

// ---- What a tool asks for ----

/// Where on the page an action happens.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Spot {
    /// An element, by the ref a read gave it.
    Ref(String),
    /// A point of the viewport, in CSS pixels.
    At(f64, f64),
}

/// Names what a ref is, from the tab's last read: its role and name, as `button "Submit"`.
pub(crate) type Names<'a> = &'a dyn Fn(&str) -> Option<String>;

impl Spot {
    /// For an approval: the element's role and name where known, with its ref.
    fn describe(&self, names: Names<'_>) -> String {
        match self {
            Spot::Ref(reference) => match names(reference) {
                Some(name) => format!("{} ({})", super::escaped(&name), super::escaped(reference)),
                None => super::escaped(reference),
            },
            at => at.label(),
        }
    }

    fn label(&self) -> String {
        match self {
            Spot::Ref(reference) => super::escaped(reference),
            Spot::At(x, y) => format!("({}, {})", x.round(), y.round()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    fn name(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
            Button::Middle => "middle",
        }
    }

    /// The bit of `buttons` while it is held.
    fn bit(self) -> u32 {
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
        /// The keys as written, for the approval.
        keys: String,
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
            super::escaped(&reference.chars().take(40).collect::<String>())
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
        let reference = args.reference.as_deref();
        Ok(match name {
            "browser_click" => {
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
                Action::Click {
                    at: spot(reference, args.x, args.y, "what to click")?,
                    button,
                    clicks,
                }
            }
            "browser_hover" => Action::Hover {
                at: spot(reference, args.x, args.y, "what to hover over")?,
            },
            "browser_drag" => Action::Drag {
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
            },
            "browser_scroll" => {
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
                let at = if reference.is_some_and(|r| !r.trim().is_empty())
                    || args.x.is_some()
                    || args.y.is_some()
                {
                    Some(spot(reference, args.x, args.y, "where to scroll")?)
                } else {
                    None
                };
                Action::Scroll {
                    at,
                    dx,
                    dy,
                    ticks,
                    direction,
                }
            }
            "browser_scroll_to" => Action::ScrollTo {
                reference: check_ref(
                    reference.ok_or("name the element to scroll to with ref (from browser_read_page or browser_find)")?,
                )?,
            },
            "browser_type" => {
                let text = args.text.clone().unwrap_or_default();
                let submit = args.submit.unwrap_or(false);
                if text.is_empty() && !submit {
                    return Err("text is empty: give the text to type".into());
                }
                if text.chars().count() > MAX_TYPED {
                    return Err(format!("type at most {MAX_TYPED} characters in one call"));
                }
                Action::Type {
                    text,
                    into: reference
                        .filter(|reference| !reference.trim().is_empty())
                        .map(check_ref)
                        .transpose()?,
                    submit,
                }
            }
            "browser_key" => {
                let repeat = args.repeat.unwrap_or(1);
                if !(1..=MAX_REPEAT).contains(&repeat) {
                    return Err(format!("repeat is from 1 to {MAX_REPEAT}"));
                }
                let keys = args.keys.clone().unwrap_or_default();
                Action::Key {
                    chords: Chord::parse_all(&keys)?,
                    keys: keys.split_whitespace().collect::<Vec<_>>().join(" "),
                    repeat,
                }
            }
            "browser_form_input" => {
                let value = args
                    .value
                    .clone()
                    .filter(|value| value.is_string() || value.is_boolean() || value.is_number())
                    .ok_or("value is the text, number, true or false to set")?;
                Action::FormInput {
                    reference: check_ref(reference.ok_or(
                        "name the field to set with ref (from browser_read_page or browser_find)",
                    )?)?,
                    value,
                }
            }
            "browser_wait" => {
                let seconds = args.seconds.unwrap_or(1.0);
                if !(seconds.is_finite() && (0.0..=MAX_WAIT).contains(&seconds)) {
                    return Err(format!("seconds is from 0 to {MAX_WAIT}"));
                }
                Action::Wait { seconds }
            }
            _ => return Err(format!("{name} is not an input tool")),
        })
    }

    /// What the approval says, without the element's name.
    #[cfg(test)]
    pub(crate) fn summary(&self) -> String {
        self.summary_with(&|_| None)
    }

    /// What the approval says: the element acted on (its role and name from the tab's last
    /// read, or its point), never the text typed or the value set, which may be a secret.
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
            Action::Drag { from, to } => {
                format!(
                    "drag from {} to {} in the browser",
                    from.describe(names),
                    to.describe(names)
                )
            }
            Action::Scroll {
                direction, ticks, ..
            } => format!("scroll the browser page {direction} by {ticks} ticks"),
            Action::ScrollTo { reference } => {
                format!(
                    "scroll {} into view in the browser",
                    Spot::Ref(reference.clone()).describe(names)
                )
            }
            Action::Type { text, into, submit } => {
                let count = text.chars().count();
                let target = into
                    .as_ref()
                    .map_or("the focused element".to_string(), |r| {
                        Spot::Ref(r.clone()).describe(names)
                    });
                format!(
                    "type {count} characters into {target} in the browser{}",
                    if *submit { " and press Enter" } else { "" }
                )
            }
            Action::Key { keys, repeat, .. } => format!(
                "press {} in the focused element of the browser{}",
                super::escaped(&keys.chars().take(60).collect::<String>()),
                if *repeat > 1 {
                    format!(" {repeat} times")
                } else {
                    String::new()
                }
            ),
            Action::FormInput { reference, .. } => {
                format!(
                    "set the value of {} in the browser",
                    Spot::Ref(reference.clone()).describe(names)
                )
            }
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

// ---- Doing it ----

/// The pointer's place, as one number pair to move to.
type Point = (f64, f64);

impl Browser {
    /// Does an input action on the active tab and says what happened.
    pub(crate) async fn input(&mut self, action: &Action) -> Result<String, String> {
        match action {
            Action::Click { at, button, clicks } => {
                let point = self.locate(at).await?;
                self.click_at(point, *button, *clicks).await?;
                self.settle().await;
                Ok(format!(
                    "Clicked {} at ({}, {}).",
                    at.label(),
                    point.0.round(),
                    point.1.round()
                ))
            }
            Action::Hover { at } => {
                let point = self.locate(at).await?;
                self.mouse("mouseMoved", point, None, 0, 0).await?;
                tokio::time::sleep(Duration::from_millis(120)).await;
                Ok(format!(
                    "Hovered over {} at ({}, {}).",
                    at.label(),
                    point.0.round(),
                    point.1.round()
                ))
            }
            Action::Drag { from, to } => {
                let start = self.locate(from).await?;
                // Scrolling to the end can move the start; the end is placed after the press.
                self.mouse("mouseMoved", start, None, 0, 0).await?;
                self.mouse("mousePressed", start, Some(Button::Left), 1, 1)
                    .await?;
                let end = match self.locate(to).await {
                    Ok(end) => end,
                    Err(error) => {
                        // Never leave the button held.
                        let _ = self
                            .mouse("mouseReleased", start, Some(Button::Left), 0, 1)
                            .await;
                        return Err(error);
                    }
                };
                for step in 1..=DRAG_STEPS {
                    let fraction = f64::from(step) / f64::from(DRAG_STEPS);
                    let point = (
                        start.0 + (end.0 - start.0) * fraction,
                        start.1 + (end.1 - start.1) * fraction,
                    );
                    self.mouse("mouseMoved", point, Some(Button::Left), 1, 0)
                        .await?;
                }
                self.mouse("mouseReleased", end, Some(Button::Left), 0, 1)
                    .await?;
                self.settle().await;
                Ok(format!("Dragged from {} to {}.", from.label(), to.label()))
            }
            Action::Scroll {
                at,
                dx,
                dy,
                ticks,
                direction,
            } => {
                let point = match at {
                    Some(at) => self.locate(at).await?,
                    None => {
                        let (width, height) = self.viewport_size().await?;
                        (width / 2.0, height / 2.0)
                    }
                };
                self.mouse("mouseMoved", point, None, 0, 0).await?;
                self.call(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": "mouseWheel", "x": point.0, "y": point.1,
                        "deltaX": dx, "deltaY": dy,
                    }),
                )
                .await?;
                self.wait_for_scroll().await;
                let place = self.scroll_place().await;
                Ok(format!("Scrolled {direction} {ticks} ticks.{place}"))
            }
            Action::ScrollTo { reference } => {
                let backend = self.node_of(reference).await?;
                self.reveal(reference, backend).await?;
                self.wait_for_scroll().await;
                let place = self.scroll_place().await;
                Ok(format!(
                    "Scrolled {} into view.{place}",
                    super::escaped(reference)
                ))
            }
            Action::Type { text, into, submit } => {
                if let Some(reference) = into {
                    self.focus(reference).await?;
                }
                self.type_text(text).await?;
                if *submit {
                    self.press_keys("Enter", 1).await?;
                }
                self.settle().await;
                Ok(format!(
                    "Typed {} characters{}.",
                    text.chars().count(),
                    if *submit { " and pressed Enter" } else { "" }
                ))
            }
            Action::Key { chords, repeat, .. } => {
                for _ in 0..*repeat {
                    for chord in chords {
                        self.press(chord).await?;
                    }
                }
                self.settle().await;
                Ok(format!(
                    "Pressed {} key{}{}.",
                    chords.len(),
                    if chords.len() == 1 { "" } else { "s" },
                    if *repeat > 1 {
                        format!(" {repeat} times")
                    } else {
                        String::new()
                    }
                ))
            }
            Action::FormInput { reference, value } => {
                self.form_input(reference, value).await?;
                self.settle().await;
                Ok(format!("Set {}.", super::escaped(reference)))
            }
            Action::Wait { seconds } => {
                tokio::time::sleep(Duration::from_secs_f64(*seconds)).await;
                let _ = self.wait_until_loaded().await;
                Ok(format!("Waited {seconds} seconds."))
            }
        }
    }

    /// Lets what an input started (a navigation, a script) take a moment, then waits for the
    /// page to load.
    pub(super) async fn settle(&mut self) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = self.wait_until_loaded().await;
    }

    /// The visible part of the page in CSS pixels, as (width, height).
    pub(super) async fn viewport_size(&mut self) -> Result<(f64, f64), String> {
        let metrics = self.call("Page.getLayoutMetrics", json!({})).await?;
        let view = if metrics["cssVisualViewport"].is_object() {
            &metrics["cssVisualViewport"]
        } else {
            &metrics["visualViewport"]
        };
        let width = view["clientWidth"].as_f64().unwrap_or(0.0);
        let height = view["clientHeight"].as_f64().unwrap_or(0.0);
        if width <= 0.0 || height <= 0.0 {
            return Err("the browser reported no visible page".into());
        }
        Ok((width, height))
    }

    /// The DOM node a ref stands for, if the tab still shows the page it was made on.
    async fn node_of(&mut self, reference: &str) -> Result<i64, String> {
        let loader = self.loader().await?;
        self.refs_mut().resolve(reference, &loader)
    }

    /// Scrolls the element into view if it is not.
    async fn reveal(&mut self, reference: &str, backend: i64) -> Result<(), String> {
        self.call(
            "DOM.scrollIntoViewIfNeeded",
            json!({"backendNodeId": backend}),
        )
        .await
        .map(|_| ())
        .map_err(|_| {
            format!(
                "{} is not on the page any more or has nothing to show; read the page again \
                     with browser_read_page",
                super::escaped(reference)
            )
        })
    }

    /// The point to click for a spot: for a ref, the centre of the part of the element that is
    /// in the viewport (scrolling it into view first); for a point, itself, which must be in
    /// the viewport.
    async fn locate(&mut self, spot: &Spot) -> Result<Point, String> {
        let (width, height) = self.viewport_size().await?;
        match spot {
            Spot::At(x, y) => {
                if *x >= width || *y >= height {
                    return Err(format!(
                        "({}, {}) is outside the viewport, which is {} by {} pixels; scroll first",
                        x.round(),
                        y.round(),
                        width.round(),
                        height.round()
                    ));
                }
                Ok((*x, *y))
            }
            Spot::Ref(reference) => {
                let backend = self.node_of(reference).await?;
                self.reveal(reference, backend).await?;
                let quads = self
                    .call("DOM.getContentQuads", json!({"backendNodeId": backend}))
                    .await
                    .map_err(|_| {
                        format!(
                            "{} has no box on the page; read the page again",
                            super::escaped(reference)
                        )
                    })?;
                // Scrolling may have changed what is visible.
                let (width, height) = self.viewport_size().await.unwrap_or((width, height));
                centre_in_view(&quads, width, height).ok_or_else(|| {
                    format!(
                        "{} is not visible: it has no part inside the viewport (it may be hidden, \
                         covered by size 0, or off the page); read the page again",
                        super::escaped(reference)
                    )
                })
            }
        }
    }

    /// One mouse event. `button` is the one the event is about; `held` the bit set of buttons
    /// down during it.
    async fn mouse(
        &mut self,
        kind: &str,
        point: Point,
        button: Option<Button>,
        held: u32,
        clicks: u32,
    ) -> Result<(), String> {
        let mut params = json!({
            "type": kind, "x": point.0, "y": point.1, "buttons": held,
            "button": button.map_or("none", Button::name),
        });
        if clicks > 0 {
            params["clickCount"] = json!(clicks);
        }
        self.call("Input.dispatchMouseEvent", params)
            .await
            .map(|_| ())
    }

    /// Moves the pointer to `point` and clicks `clicks` times in a row (a double click is two
    /// presses with click counts 1 and 2).
    pub(super) async fn click_at(
        &mut self,
        point: Point,
        button: Button,
        clicks: u32,
    ) -> Result<(), String> {
        self.mouse("mouseMoved", point, None, 0, 0).await?;
        for count in 1..=clicks {
            self.mouse("mousePressed", point, Some(button), button.bit(), count)
                .await?;
            self.mouse("mouseReleased", point, Some(button), 0, count)
                .await?;
        }
        Ok(())
    }

    /// A left click at a fraction of the visible page (the Browser panel's click).
    pub(super) async fn click_fraction(&mut self, x: f64, y: f64) -> Result<(), String> {
        let (width, height) = self.viewport_size().await?;
        let point = (x.clamp(0.0, 1.0) * width, y.clamp(0.0, 1.0) * height);
        self.click_at(point, Button::Left, 1).await
    }

    /// Focuses the element a ref names, scrolled into view.
    async fn focus(&mut self, reference: &str) -> Result<(), String> {
        let backend = self.node_of(reference).await?;
        self.reveal(reference, backend).await?;
        self.call("DOM.focus", json!({"backendNodeId": backend}))
            .await
            .map(|_| ())
            .map_err(|_| {
                format!(
                    "{} cannot take the keyboard focus; click it instead",
                    super::escaped(reference)
                )
            })
    }

    /// Presses one chord: its modifiers down, the key down and up, the modifiers up.
    async fn press(&mut self, chord: &Chord) -> Result<(), String> {
        let bits: Vec<u32> = [CTRL, ALT, SHIFT, META]
            .into_iter()
            .filter(|bit| chord.modifiers & bit != 0)
            .collect();
        let mut held = 0;
        for bit in &bits {
            held |= bit;
            let (key, code, virtual_key) = modifier_key(*bit);
            self.key_event("rawKeyDown", key, code, virtual_key, held, "", false)
                .await?;
        }
        let key = &chord.key;
        // Ctrl, alt and meta make a key a command, not text.
        let types = !key.text.is_empty() && chord.modifiers & (CTRL | ALT | META) == 0;
        let select_all = chord.modifiers & (CTRL | META) != 0 && key.key == "a";
        self.key_event(
            if types { "keyDown" } else { "rawKeyDown" },
            &key.key,
            &key.code,
            key.virtual_key,
            chord.modifiers,
            if types { &key.text } else { "" },
            select_all,
        )
        .await?;
        self.key_event(
            "keyUp",
            &key.key,
            &key.code,
            key.virtual_key,
            chord.modifiers,
            "",
            false,
        )
        .await?;
        for bit in bits.iter().rev() {
            held &= !bit;
            let (key, code, virtual_key) = modifier_key(*bit);
            self.key_event("keyUp", key, code, virtual_key, held, "", false)
                .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn key_event(
        &mut self,
        kind: &str,
        key: &str,
        code: &str,
        virtual_key: u32,
        modifiers: u32,
        text: &str,
        select_all: bool,
    ) -> Result<(), String> {
        let mut params = json!({
            "type": kind, "key": key, "code": code,
            "windowsVirtualKeyCode": virtual_key, "nativeVirtualKeyCode": virtual_key,
            "modifiers": modifiers,
        });
        if !text.is_empty() {
            params["text"] = json!(text);
            params["unmodifiedText"] = json!(text);
        }
        if select_all {
            params["commands"] = json!(["selectAll"]);
        }
        self.call("Input.dispatchKeyEvent", params)
            .await
            .map(|_| ())
    }

    /// Presses the chords `keys` names (space separated), `repeat` times.
    pub(super) async fn press_keys(&mut self, keys: &str, repeat: u32) -> Result<(), String> {
        let chords = Chord::parse_all(keys).map_err(|_| {
            format!(
                "{} is not a key the browser can press",
                super::escaped(&keys.chars().take(40).collect::<String>())
            )
        })?;
        for _ in 0..repeat {
            for chord in &chords {
                self.press(chord).await?;
            }
        }
        Ok(())
    }

    /// Types text into the focused element, a key at a time. A character the keyboard has no key
    /// for (anything outside US ASCII) is inserted as text.
    pub(super) async fn type_text(&mut self, text: &str) -> Result<(), String> {
        if text.chars().count() > MAX_TYPED {
            return Err(format!("type at most {MAX_TYPED} characters in one call"));
        }
        for c in text.chars() {
            match c {
                '\n' | '\r' => self.press_keys("Enter", 1).await?,
                '\t' => self.press_keys("Tab", 1).await?,
                _ => match char_key(c) {
                    Some(key) => {
                        let modifiers = if key.shifted { SHIFT } else { 0 };
                        self.press(&Chord { modifiers, key }).await?;
                    }
                    None => {
                        self.call("Input.insertText", json!({"text": c.to_string()}))
                            .await?;
                    }
                },
            }
        }
        Ok(())
    }

    /// Waits until the page has stopped scrolling (the wheel scrolls smoothly), within a second.
    async fn wait_for_scroll(&mut self) {
        let mut last = String::new();
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let now = self
                .evaluate("JSON.stringify([scrollX, scrollY])")
                .await
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default();
            if now == last {
                return;
            }
            last = now;
        }
    }

    /// ` The page is at x, y of w by h.` for the end of a scroll's result.
    async fn scroll_place(&mut self) -> String {
        self.evaluate(
            "JSON.stringify([Math.round(scrollX), Math.round(scrollY), \
             document.documentElement.scrollWidth, document.documentElement.scrollHeight])",
        )
        .await
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .and_then(|text| serde_json::from_str::<[i64; 4]>(&text).ok())
        .map(|[x, y, width, height]| {
            format!(" The page is scrolled to x={x}, y={y} of {width} by {height} pixels.")
        })
        .unwrap_or_default()
    }

    /// Goes `step` entries through the tab's history and waits for the page.
    pub(crate) async fn navigate_history(&mut self, step: i64) -> Result<(), String> {
        if !self.go_in_history(step).await? {
            return Err(format!(
                "this tab has no {} page in its history",
                if step < 0 { "earlier" } else { "later" }
            ));
        }
        // The navigation may not have replaced the old document yet.
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.wait_until_loaded().await
    }

    // ---- Form values ----

    /// Sets a field to `value`: text typed into it (after selecting what it held), a checkbox
    /// clicked to the state asked for, a select's option chosen, and the fields typing does not
    /// fit (a slider, a date) set with their `input` and `change` events fired.
    async fn form_input(&mut self, reference: &str, value: &Value) -> Result<(), String> {
        let backend = self.node_of(reference).await?;
        self.reveal(reference, backend).await?;
        let kind = self.on_element(backend, KIND, Value::Null).await?;
        let kind = kind.as_str().unwrap_or_default().to_string();
        let name = super::escaped(reference);
        match kind.as_str() {
            "text" => {
                let text = match value {
                    Value::String(text) => text.clone(),
                    Value::Number(number) => number.to_string(),
                    _ => {
                        return Err(format!("{name} takes text: give value as a string"));
                    }
                };
                if text.chars().count() > MAX_TYPED {
                    return Err(format!("set at most {MAX_TYPED} characters in one call"));
                }
                self.on_element(backend, SELECT_CONTENTS, Value::Null)
                    .await?;
                if text.is_empty() {
                    self.press_keys("Delete", 1).await
                } else {
                    self.call("Input.insertText", json!({"text": text}))
                        .await
                        .map(|_| ())
                }
            }
            "checkbox" | "radio" => {
                let want = match value {
                    Value::Bool(want) => *want,
                    Value::String(text) if text == "true" => true,
                    Value::String(text) if text == "false" => false,
                    _ => return Err(format!("{name} is a {kind}: give value true or false")),
                };
                let now = self.on_element(backend, CHECKED, Value::Null).await?;
                if now.as_bool() == Some(want) {
                    return Ok(());
                }
                if kind == "radio" && !want {
                    return Err(format!(
                        "{name} is a radio button, which cannot be unchecked: check another one \
                         of its group"
                    ));
                }
                let point = self.locate(&Spot::Ref(reference.to_string())).await?;
                self.click_at(point, Button::Left, 1).await?;
                let after = self.on_element(backend, CHECKED, Value::Null).await?;
                if after.as_bool() == Some(want) {
                    Ok(())
                } else {
                    Err(format!("{name} did not change when clicked"))
                }
            }
            "select" => {
                let text = value_text(value);
                let outcome = self.on_element(backend, CHOOSE, json!(text)).await?;
                match outcome.as_str() {
                    Some("ok") => Ok(()),
                    Some("disabled") => Err(format!("that option of {name} is disabled")),
                    _ => Err(format!(
                        "no option of {name} has that value or label; read it with \
                         browser_read_page (ref {name}) to see its options"
                    )),
                }
            }
            "value" => {
                let text = value_text(value);
                let outcome = self.on_element(backend, SET_VALUE, json!(text)).await?;
                if outcome.as_str() == Some("ok") {
                    Ok(())
                } else {
                    Err(format!("{name} did not accept that value"))
                }
            }
            "disabled" => Err(format!("{name} is disabled")),
            "readonly" => Err(format!("{name} is read-only")),
            _ => Err(format!(
                "{name} is not a field that takes a value: use browser_click for buttons and \
                 links"
            )),
        }
    }

    /// Calls `function` with the element as `this` in the browser's own isolated world (the
    /// page's scripts and prototypes are not there), and returns its value.
    async fn on_element(
        &mut self,
        backend: i64,
        function: &str,
        argument: Value,
    ) -> Result<Value, String> {
        let tree = self.call("Page.getFrameTree", json!({})).await?;
        let frame = tree["frameTree"]["frame"]["id"]
            .as_str()
            .ok_or("the browser did not say which frame the tab shows")?
            .to_string();
        let world = self
            .call(
                "Page.createIsolatedWorld",
                json!({"frameId": frame, "worldName": "imperium", "grantUniveralAccess": false}),
            )
            .await?;
        let context = world["executionContextId"]
            .as_i64()
            .ok_or("the browser made no world to run the script in")?;
        let node = self
            .call(
                "DOM.resolveNode",
                json!({"backendNodeId": backend, "executionContextId": context}),
            )
            .await
            .map_err(|_| {
                "the element is not on the page any more; read the page again".to_string()
            })?;
        let object = node["object"]["objectId"]
            .as_str()
            .ok_or("the element is not on the page any more; read the page again")?
            .to_string();
        let reply = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object,
                    "functionDeclaration": function,
                    "arguments": [{"value": argument}],
                    "returnByValue": true,
                }),
            )
            .await?;
        let _ = self
            .call("Runtime.releaseObject", json!({"objectId": object}))
            .await;
        if reply.get("exceptionDetails").is_some() {
            return Err("the page script failed".into());
        }
        Ok(reply["result"]["value"].clone())
    }
}

/// The text of a value that is a string, number or boolean.
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// What kind of field the element is.
const KIND: &str = "function () {
  const tag = this.localName || '';
  if (this.disabled) return 'disabled';
  if (tag === 'select') return 'select';
  if (tag === 'textarea') return this.readOnly ? 'readonly' : 'text';
  if (tag === 'input') {
    const type = (this.type || 'text').toLowerCase();
    if (type === 'checkbox' || type === 'radio') return type;
    if (['text', 'search', 'email', 'url', 'tel', 'number', 'password'].includes(type)) {
      return this.readOnly ? 'readonly' : 'text';
    }
    if (['range', 'color', 'date', 'time', 'datetime-local', 'month', 'week'].includes(type)) {
      return 'value';
    }
    return 'other';
  }
  return this.isContentEditable ? 'text' : 'other';
}";

/// Focuses the element and selects what it holds, so typing replaces it.
const SELECT_CONTENTS: &str = "function () {
  this.focus();
  if (typeof this.select === 'function') { this.select(); return; }
  const range = document.createRange();
  range.selectNodeContents(this);
  const selection = getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
}";

const CHECKED: &str = "function () { return this.checked === true; }";

/// Chooses the option whose value, label or text is the argument.
const CHOOSE: &str = "function (wanted) {
  const options = Array.from(this.options);
  const fold = (text) => String(text).trim().toLowerCase();
  const option = options.find((o) => o.value === wanted)
    || options.find((o) => o.label.trim() === wanted)
    || options.find((o) => fold(o.text) === fold(wanted));
  if (!option) return 'none';
  if (option.disabled) return 'disabled';
  for (const other of options) other.selected = other === option;
  this.dispatchEvent(new Event('input', {bubbles: true}));
  this.dispatchEvent(new Event('change', {bubbles: true}));
  return 'ok';
}";

/// Sets a value the keyboard does not type (a slider, a date) and fires its events.
const SET_VALUE: &str = "function (wanted) {
  this.value = wanted;
  if (this.value !== String(wanted)) return 'rejected';
  this.dispatchEvent(new Event('input', {bubbles: true}));
  this.dispatchEvent(new Event('change', {bubbles: true}));
  return 'ok';
}";

/// The centre of the largest part of any of the element's quads that is inside the viewport.
fn centre_in_view(quads: &Value, width: f64, height: f64) -> Option<Point> {
    quads["quads"]
        .as_array()?
        .iter()
        .filter_map(|quad| {
            let numbers: Vec<f64> = quad.as_array()?.iter().filter_map(Value::as_f64).collect();
            if numbers.len() != 8 {
                return None;
            }
            let xs = numbers.iter().step_by(2);
            let ys = numbers.iter().skip(1).step_by(2);
            let left = xs.clone().copied().fold(f64::INFINITY, f64::min).max(0.0);
            let right = xs.copied().fold(f64::NEG_INFINITY, f64::max).min(width);
            let top = ys.clone().copied().fold(f64::INFINITY, f64::min).max(0.0);
            let bottom = ys.copied().fold(f64::NEG_INFINITY, f64::max).min(height);
            let area = (right - left) * (bottom - top);
            (right > left && bottom > top && area >= MIN_AREA)
                .then_some((area, ((left + right) / 2.0, (top + bottom) / 2.0)))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, point)| point)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    #[test]
    fn keys_chords_and_characters_have_one_table() {
        let enter = chord("Enter");
        assert_eq!(
            (
                enter.key.key.as_str(),
                enter.key.virtual_key,
                enter.key.text.as_str()
            ),
            ("Enter", 13, "\r")
        );
        // The names the pane has always sent still work, whatever their case.
        for name in [
            "Tab",
            "Backspace",
            "Delete",
            "Escape",
            "ArrowUp",
            "ArrowDown",
            "ArrowLeft",
            "ArrowRight",
            "Home",
            "End",
            "PageUp",
            "PageDown",
            "arrowdown",
            "F1",
            "F12",
        ] {
            assert!(Chord::parse(name).is_ok(), "{name}");
        }
        for name in [
            "F13",
            "F0",
            "Nope",
            "",
            "ctrl+",
            "ctrl+shift",
            "foo+a",
            "ctrl+Nope",
        ] {
            assert!(Chord::parse(name).is_err(), "{name:?}");
        }
        let select_all = chord("Ctrl+A");
        assert_eq!(select_all.modifiers, CTRL);
        assert_eq!(select_all.key.key, "a");
        let shift_tab = chord("shift+Tab");
        assert_eq!(
            (shift_tab.modifiers, shift_tab.key.key.as_str()),
            (SHIFT, "Tab")
        );
        let shift_a = chord("shift+a");
        assert_eq!((shift_a.modifiers, shift_a.key.key.as_str()), (SHIFT, "A"));
        let capital = chord("A");
        assert_eq!((capital.modifiers, capital.key.key.as_str()), (SHIFT, "A"));
        let plain = chord("a");
        assert_eq!((plain.modifiers, plain.key.text.as_str()), (0, "a"));
        let plus = chord("ctrl++");
        assert_eq!((plus.modifiers & CTRL, plus.key.key.as_str()), (CTRL, "+"));
        assert_eq!(chord("+").key.key, "+");
        let many = Chord::parse_all("ctrl+a Delete  Enter").unwrap();
        assert_eq!(many.len(), 3);
        assert!(Chord::parse_all("   ").is_err());
        assert!(Chord::parse_all(&"a ".repeat(MAX_CHORDS + 1)).is_err());
    }

    #[test]
    fn every_typeable_ascii_character_has_a_key() {
        for c in (0x20u8..0x7f).map(char::from) {
            let key = char_key(c).unwrap_or_else(|| panic!("no key for {c:?}"));
            assert_eq!(key.text, c.to_string());
            assert!(key.virtual_key > 0, "{c:?}");
        }
        assert_eq!(
            char_key('!').map(|key| (key.code, key.shifted)),
            Some(("Digit1".into(), true))
        );
        assert!(char_key('é').is_none());
    }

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
    fn writes_ask_and_looking_around_does_not() {
        let parse = |name: &str, arguments: Value| {
            Action::parse(name, &serde_json::from_value(arguments).unwrap()).unwrap()
        };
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
    fn the_click_point_is_the_centre_of_what_is_in_the_viewport() {
        // A box of 100 by 40 at (200, 300).
        let quads = json!({"quads": [[200, 300, 300, 300, 300, 340, 200, 340]]});
        assert_eq!(centre_in_view(&quads, 1000.0, 800.0), Some((250.0, 320.0)));
        // Half of it below the fold: the visible half's centre.
        assert_eq!(centre_in_view(&quads, 1000.0, 320.0), Some((250.0, 310.0)));
        // None of it visible, or no area at all.
        assert_eq!(centre_in_view(&quads, 1000.0, 300.0), None);
        let flat = json!({"quads": [[10, 10, 50, 10, 50, 10, 10, 10]]});
        assert_eq!(centre_in_view(&flat, 100.0, 100.0), None);
        // The largest of an inline element's quads.
        let two = json!({"quads": [
            [0, 0, 10, 0, 10, 10, 0, 10], [0, 20, 100, 20, 100, 40, 0, 40]
        ]});
        assert_eq!(centre_in_view(&two, 200.0, 200.0), Some((50.0, 30.0)));
    }
}
