//! `imperium pet`: the daemon's pet in this terminal.
//!
//! The daemon decides what the pet does; this draws it. The frame follows from `pet.state` and
//! the daemon's clock alone, so every client shows the same one. Text from a pet package reaches
//! the terminal only through [`sanitize`].

use std::collections::HashMap;
use std::io::{self, IsTerminal, Read, Write};
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Args, Subcommand, ValueEnum};
use imperium_pets::term::{
    Cell, Colour, MAX_SCALE, Rgba, TermError, clock_offset, daemon_now, decode_strip_base64, frame,
    frame_at_offset, half_blocks, kitty, sanitize, scale, sixel, text_label, until_next_frame,
};
use imperium_protocol::jsonrpc::Notification;
use imperium_protocol::methods::{
    EventsSubscribe, EventsSubscribeParams, PET_STATE, PetInteract, PetInteractParams, PetList,
    PetListParams, PetListResult, PetStateInfo, PetStrip, PetStripParams,
};
use tokio::sync::mpsc;

use crate::client::{Caller, Client};

/// How long the terminal has to say what it can draw.
const ATTRIBUTES_TIMEOUT: Duration = Duration::from_millis(300);
/// How far behind `pet.list`, in time sent and in time received, a `pet.state` that was on its
/// way while the list was answered may be.
const IN_FLIGHT_MS: u64 = 5_000;

#[derive(Debug, Args)]
pub struct PetArgs {
    /// How to draw the pet. `auto` asks the terminal and uses the best it has; `text` prints a
    /// line for each change instead.
    #[arg(long, value_enum, default_value_t)]
    graphics: Graphics,
    /// How many times larger than its pixels to draw the pet (default: 1 for `blocks`, 4 for
    /// `kitty` and `sixel`).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_SCALE)))]
    scale: Option<u32>,
    #[command(subcommand)]
    command: Option<PetCommand>,
}

#[derive(Debug, Subcommand)]
enum PetCommand {
    /// List the installed pets; `*` marks the one shown.
    List,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum Graphics {
    /// Kitty graphics or Sixel where the terminal has them, else half blocks.
    #[default]
    Auto,
    /// The Kitty graphics protocol.
    Kitty,
    /// Sixel graphics.
    Sixel,
    /// Coloured half-block characters.
    Blocks,
    /// No picture: one line for each change.
    Text,
}

/// How the pet is drawn, decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drawing {
    Kitty,
    Sixel,
    Blocks(Colour),
    Text,
}

/// Runs the command over a connected `client`.
pub async fn run(client: Client, args: PetArgs) -> anyhow::Result<()> {
    match show(client, args).await {
        // Whoever read the output has enough of it (`imperium pet | head`).
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        outcome => outcome,
    }
}

async fn show(client: Client, args: PetArgs) -> anyhow::Result<()> {
    let mut out = io::stdout();
    let Opening {
        clock,
        caller,
        listing,
        first,
        states,
    } = open(client).await?;
    if let Some(PetCommand::List) = args.command {
        return Ok(write_list(&mut out, &listing)?);
    }
    if listing.selected.is_none() {
        let message = if listing.pets.is_empty() {
            "No pet is installed."
        } else {
            "Pets are off (pets.enabled)."
        };
        return Ok(writeln!(out, "{message}")?);
    }
    // Only to be spared the other notifications: a daemon that refuses sends them all.
    let topics = vec![PET_STATE.to_string()];
    let _ = caller
        .call::<EventsSubscribe>(EventsSubscribeParams { topics })
        .await;
    let drawing = drawing_without_asking(args.graphics, out.is_terminal(), &variable);
    if drawing == Drawing::Text {
        return follow_in_text(&mut out, first, states).await;
    }

    // `stty` runs in there: on this thread it would hold up the states that arrive meanwhile.
    let mut keys = tokio::task::spawn_blocking(Keys::open).await?;
    let drawing = match drawing {
        Drawing::Blocks(_) if args.graphics == Graphics::Auto && keys.unbuffered() => {
            let reply = keys.ask_attributes(&mut out).await?;
            with_attributes(drawing, reply.as_deref())
        }
        drawing => drawing,
    };
    let viewer = Viewer {
        screen: Screen::enter(out, drawing == Drawing::Kitty)?,
        cells: cells(&listing),
        strips: HashMap::new(),
        caller,
        drawing,
        scale: args.scale.unwrap_or(match drawing {
            Drawing::Kitty | Drawing::Sixel => 4,
            Drawing::Blocks(_) | Drawing::Text => 1,
        }),
        last: None,
    };
    viewer.follow(clock, first, states, keys).await
}

fn write_list(out: &mut impl Write, listing: &PetListResult) -> io::Result<()> {
    if listing.pets.is_empty() {
        return writeln!(out, "No pet is installed.");
    }
    for pet in &listing.pets {
        let mark = if listing.selected.as_ref() == Some(&pet.id) {
            '*'
        } else {
            ' '
        };
        writeln!(
            out,
            "{mark} {}  {}  {} (by {}, {})",
            sanitize(&pet.id),
            sanitize(&pet.display_name),
            sanitize(&pet.description),
            sanitize(&pet.author),
            sanitize(&pet.license),
        )?;
    }
    Ok(())
}

// ----------------------------------------------------------------------------------------------
// What the terminal can draw

/// An environment variable that is set and not empty.
fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// The drawing for `graphics`, as far as it is known without asking the terminal. `auto` gives
/// half blocks for a terminal that [`with_attributes`] may still find better graphics for.
fn drawing_without_asking(
    graphics: Graphics,
    terminal: bool,
    variable: &dyn Fn(&str) -> Option<String>,
) -> Drawing {
    if !terminal {
        return Drawing::Text;
    }
    match graphics {
        Graphics::Text => Drawing::Text,
        Graphics::Kitty => Drawing::Kitty,
        Graphics::Sixel => Drawing::Sixel,
        Graphics::Blocks => Drawing::Blocks(colour(variable)),
        Graphics::Auto => detect(variable),
    }
}

/// What the environment says about the terminal.
fn detect(variable: &dyn Fn(&str) -> Option<String>) -> Drawing {
    let term = variable("TERM").unwrap_or_default();
    let program = variable("TERM_PROGRAM").unwrap_or_default();
    // Nothing says that this terminal understands escape sequences (an old Windows console).
    let unknown = term.is_empty() && program.is_empty() && variable("WT_SESSION").is_none();
    if term == "dumb" || unknown {
        return Drawing::Text;
    }
    // A multiplexer passes on the outer terminal's variables but not its Kitty graphics.
    let multiplexed =
        variable("TMUX").is_some() || term.starts_with("screen") || term.starts_with("tmux");
    let speaks_kitty = variable("KITTY_WINDOW_ID").is_some()
        || matches!(term.as_str(), "xterm-kitty" | "xterm-ghostty")
        || matches!(program.as_str(), "ghostty" | "WezTerm");
    if speaks_kitty && !multiplexed {
        return Drawing::Kitty;
    }
    Drawing::Blocks(colour(variable))
}

fn colour(variable: &dyn Fn(&str) -> Option<String>) -> Colour {
    let named = variable("COLORTERM").is_some_and(|value| value == "truecolor" || value == "24bit");
    if named || variable("WT_SESSION").is_some() {
        Colour::True
    } else {
        Colour::Palette256
    }
}

/// `drawing`, or Sixel instead of half blocks when the terminal's reply to a primary
/// device-attributes request (`ESC [ c`) lists it.
fn with_attributes(drawing: Drawing, reply: Option<&[u8]>) -> Drawing {
    match drawing {
        Drawing::Blocks(_) if reply.is_some_and(lists_sixel) => Drawing::Sixel,
        drawing => drawing,
    }
}

/// Whether a reply `ESC [ ? <class> ; <attribute> ; ... c` has attribute 4, Sixel graphics.
fn lists_sixel(reply: &[u8]) -> bool {
    let text = String::from_utf8_lossy(reply);
    text.split_once("\x1b[?")
        .and_then(|(_, rest)| rest.split_once('c'))
        .is_some_and(|(attributes, _)| attributes.split(';').skip(1).any(|one| one == "4"))
}

// ----------------------------------------------------------------------------------------------
// The keyboard

/// What is typed, as bytes. Dropping it gives the terminal its input settings back.
struct Keys {
    /// `None` once the input ended, or when it is not a terminal.
    bytes: Option<mpsc::UnboundedReceiver<u8>>,
    /// Set while the terminal hands over each key at once, without showing it.
    raw: Option<raw::RawMode>,
}

impl Keys {
    fn open() -> Self {
        if !io::stdin().is_terminal() {
            return Keys {
                bytes: None,
                raw: None,
            };
        }
        let raw = raw::enter();
        let (sender, bytes) = mpsc::unbounded_channel();
        // A thread of its own: a read of the terminal cannot be cancelled, and the process does
        // not wait for this one to end.
        std::thread::spawn(move || {
            let mut buffer = [0u8; 64];
            while let Ok(count @ 1..) = io::stdin().read(&mut buffer) {
                if buffer[..count].iter().any(|&b| sender.send(b).is_err()) {
                    return;
                }
            }
        });
        Keys {
            bytes: Some(bytes),
            raw,
        }
    }

    /// Whether a key, or a reply of the terminal, arrives without Enter.
    fn unbuffered(&self) -> bool {
        self.raw.is_some()
    }

    /// The next byte; waits for ever once the input ended.
    async fn next(&mut self) -> u8 {
        if let Some(bytes) = &mut self.bytes {
            if let Some(byte) = bytes.recv().await {
                return byte;
            }
            self.bytes = None;
        }
        std::future::pending().await
    }

    /// Asks the terminal for its attributes; `None` when it does not answer in time.
    async fn ask_attributes(&mut self, out: &mut impl Write) -> io::Result<Option<Vec<u8>>> {
        out.write_all(b"\x1b[c")?;
        out.flush()?;
        let reply = async {
            let mut reply = Vec::new();
            loop {
                let byte = self.next().await;
                reply.push(byte);
                if byte == b'c' {
                    return reply;
                }
            }
        };
        Ok(tokio::time::timeout(ATTRIBUTES_TIMEOUT, reply).await.ok())
    }
}

/// Reading keys without Enter, through `stty`: this crate has no unsafe code, and so no terminal
/// calls of its own.
#[cfg(unix)]
mod raw {
    use std::process::{Command, Stdio};

    /// Puts back the settings it holds when dropped.
    pub(super) struct RawMode(String);

    pub(super) fn enter() -> Option<RawMode> {
        let saved = RawMode(stty(&["-g"])?.trim().to_string());
        // Ctrl+C still interrupts (`isig` is left on).
        stty(&["-icanon", "-echo", "min", "1", "time", "0"])?;
        Some(saved)
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            let _ = stty(&[&self.0]);
        }
    }

    fn stty(arguments: &[&str]) -> Option<String> {
        let output = Command::new("stty")
            .args(arguments)
            .stdin(Stdio::inherit())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// Windows has no `stty`: keys arrive a line at a time and the terminal is not asked anything.
#[cfg(not(unix))]
mod raw {
    pub(super) type RawMode = std::convert::Infallible;

    pub(super) fn enter() -> Option<RawMode> {
        None
    }
}

// ----------------------------------------------------------------------------------------------
// The screen

/// The alternate screen with the cursor hidden.
const ENTER: &str = "\x1b[?1049h\x1b[?25l";
/// Ends an unfinished frame, then undoes any colour and [`ENTER`].
const LEAVE: &str = "\x1b[?2026l\x1b[0m\x1b[?25h\x1b[?1049l";
/// Deletes every Kitty image shown, and its data.
const FORGET_IMAGES: &str = "\x1b_Ga=d,d=A,q=2\x1b\\";

/// What restores the terminal, wherever the output stopped: first the end of a control string.
/// Images go before the alternate screen does, so none on the normal screen is touched.
fn restore(kitty: bool) -> String {
    let forget = if kitty { FORGET_IMAGES } else { "" };
    format!("\x1b\\{forget}{LEAVE}")
}

/// The terminal while the pet is on it. Dropping it restores the terminal, so that happens on
/// every way out: a normal end, an error and a panic.
struct Screen<W: Write> {
    out: W,
    kitty: bool,
}

impl<W: Write> Screen<W> {
    fn enter(out: W, kitty: bool) -> io::Result<Self> {
        // Made first, so a write that fails half-way is undone too.
        let mut screen = Screen { out, kitty };
        screen.out.write_all(ENTER.as_bytes())?;
        screen.out.flush()?;
        Ok(screen)
    }

    /// Replaces what is shown with `label` over `picture`, in one step where the terminal can.
    fn draw(&mut self, label: &str, picture: &str) -> io::Result<()> {
        let forget = if self.kitty { FORGET_IMAGES } else { "" };
        let picture = picture.replace('\n', "\r\n");
        write!(
            self.out,
            "\x1b[?2026h{forget}\x1b[0m\x1b[2J\x1b[H{label}\r\n{picture}\x1b[?2026l"
        )?;
        self.out.flush()
    }
}

impl<W: Write> Drop for Screen<W> {
    fn drop(&mut self) {
        let _ = self.out.write_all(restore(self.kitty).as_bytes());
        let _ = self.out.flush();
    }
}

// ----------------------------------------------------------------------------------------------
// Following the pet

/// This process's clock, in milliseconds: one that nobody sets while the pet is shown.
#[derive(Debug, Clone, Copy)]
struct Clock(Instant);

impl Clock {
    fn start() -> Self {
        Clock(Instant::now())
    }

    fn now(self) -> u64 {
        u64::try_from(self.0.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// A `pet.state` and how the daemon's clock relates to this process's.
#[derive(Debug, Clone)]
struct Showing {
    state: PetStateInfo,
    /// When it arrived, on this process's clock.
    received: u64,
    since: u64,
    offset: i64,
}

impl Showing {
    /// `state`, received at `local` on this process's clock. From a daemon that sends no clock
    /// the animation is taken to start now.
    fn new(state: PetStateInfo, local: u64) -> Self {
        let (since, offset) = match state.now_unix_ms {
            Some(now) => (state.since_unix_ms, clock_offset(now, local)),
            None => (local, 0),
        };
        Showing {
            state,
            received: local,
            since,
            offset,
        }
    }

    fn frame(&self, local: u64) -> usize {
        let state = &self.state;
        frame_at_offset(
            &state.durations,
            state.looping,
            self.since,
            local,
            self.offset,
        )
        .0
    }

    fn until_next_frame(&self, local: u64) -> Option<Duration> {
        let now = daemon_now(local, self.offset);
        until_next_frame(&self.state.durations, self.state.looping, self.since, now)
            .map(Duration::from_millis)
    }
}

/// The connection once `pet.list` was answered.
struct Opening {
    clock: Clock,
    caller: Caller,
    listing: PetListResult,
    /// The state in `listing`.
    first: Option<Showing>,
    states: States,
}

/// Asks for the pets. Every state, the listed one too, is tied to the clock as it arrives, so
/// nothing done before it is drawn puts the animation behind the daemon's.
async fn open(client: Client) -> anyhow::Result<Opening> {
    let clock = Clock::start();
    let (caller, notifications) = client.into_split();
    let receiver = received(notifications.into_receiver(), clock);
    let listing = caller.call::<PetList>(PetListParams {}).await?;
    let answered = clock.now();
    let first = listing
        .state
        .clone()
        .map(|state| Showing::new(state, answered));
    Ok(Opening {
        clock,
        caller,
        listing,
        states: States::new(receiver, first.as_ref()),
        first,
    })
}

/// Reads the `pet.state` notifications in a task of their own, so each gets the time it arrived
/// and not the time somebody looked at it.
fn received(
    mut notifications: mpsc::UnboundedReceiver<Notification>,
    clock: Clock,
) -> mpsc::UnboundedReceiver<Showing> {
    let (sender, receiver) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(notification) = notifications.recv().await {
            if notification.method != PET_STATE {
                continue;
            }
            let Ok(state) = serde_json::from_value(notification.params) else {
                continue;
            };
            if sender.send(Showing::new(state, clock.now())).is_err() {
                return;
            }
        }
    });
    receiver
}

/// The states that follow the one `pet.list` gave.
struct States {
    receiver: mpsc::UnboundedReceiver<Showing>,
    /// When the listed state was sent and received, until a later one arrives.
    listed: Option<(u64, u64)>,
}

impl States {
    fn new(receiver: mpsc::UnboundedReceiver<Showing>, first: Option<&Showing>) -> Self {
        let listed = first.and_then(|first| Some((first.state.now_unix_ms?, first.received)));
        States { receiver, listed }
    }

    /// The next state to show; `None` once the connection ended.
    async fn next(&mut self) -> Option<Showing> {
        loop {
            let showing = self.receiver.recv().await?;
            if !self.overtaken(&showing) {
                self.listed = None;
                return Some(showing);
            }
        }
    }

    /// Whether `showing` was on its way while `pet.list` answered, and so is older than what the
    /// list said. Only then can that be: the connection keeps the order. A state sent much
    /// earlier, or one that arrives later, is a new one from a daemon whose clock was set back.
    fn overtaken(&self, showing: &Showing) -> bool {
        let (Some((listed, answered)), Some(sent)) = (self.listed, showing.state.now_unix_ms)
        else {
            return false;
        };
        sent < listed
            && listed - sent <= IN_FLIGHT_MS
            && showing.received.saturating_sub(answered) <= IN_FLIGHT_MS
    }
}

fn hidden_mark(state: &PetStateInfo) -> &'static str {
    if state.hidden { " hidden" } else { "" }
}

/// Prints `<time> <pet> <animation>[ hidden]` for each change until Ctrl+C.
async fn follow_in_text(
    out: &mut impl Write,
    first: Option<Showing>,
    mut states: States,
) -> anyhow::Result<()> {
    let stop = tokio::signal::ctrl_c();
    tokio::pin!(stop);
    if let Some(first) = &first {
        write_change(out, &first.state)?;
    }
    loop {
        let showing = tokio::select! {
            _ = &mut stop => return Ok(()),
            showing = states.next() => showing.context(CLOSED)?,
        };
        write_change(out, &showing.state)?;
    }
}

const CLOSED: &str = "imperium-core closed the connection";

fn write_change(out: &mut impl Write, state: &PetStateInfo) -> io::Result<()> {
    writeln!(
        out,
        "{} {} {}{}",
        chrono::Local::now().format("%H:%M:%S"),
        sanitize(&state.pet_id),
        sanitize(&state.animation),
        hidden_mark(state),
    )?;
    out.flush()
}

/// Each pet's frame size, by id.
fn cells(listing: &PetListResult) -> HashMap<String, Cell> {
    listing
        .pets
        .iter()
        .map(|pet| {
            let cell = Cell {
                width: pet.cell_width,
                height: pet.cell_height,
            };
            (pet.id.clone(), cell)
        })
        .collect()
}

struct Viewer<W: Write> {
    screen: Screen<W>,
    cells: HashMap<String, Cell>,
    /// Decoded strips by pet and animation; `None` for one there is no picture for.
    strips: HashMap<(String, String), Option<Rgba>>,
    caller: Caller,
    drawing: Drawing,
    scale: u32,
    /// The animation start and frame on the screen; `None` when it must be drawn again.
    last: Option<(u64, usize)>,
}

impl<W: Write> Viewer<W> {
    async fn follow(
        mut self,
        clock: Clock,
        first: Option<Showing>,
        mut states: States,
        mut keys: Keys,
    ) -> anyhow::Result<()> {
        let stop = tokio::signal::ctrl_c();
        tokio::pin!(stop);
        let mut showing = first;
        loop {
            let mut wait = None;
            if let Some(showing) = &showing {
                let drawn = self.draw(showing, clock).await?;
                // Drawing took some of the frame's time.
                let spent = Duration::from_millis(clock.now().saturating_sub(drawn));
                wait = showing
                    .until_next_frame(drawn)
                    .map(|left| left.saturating_sub(spent));
            }
            tokio::select! {
                _ = &mut stop => return Ok(()),
                next = states.next() => {
                    showing = Some(next.context(CLOSED)?);
                    self.last = None;
                }
                key = keys.next() => {
                    let hidden = showing.as_ref().is_some_and(|showing| showing.state.hidden);
                    match key {
                        b'p' => self.interact("pat").await?,
                        b'h' => self.interact(if hidden { "show" } else { "hide" }).await?,
                        // Ctrl+D arrives as a byte where keys are not read by the line.
                        b'q' | 4 => return Ok(()),
                        _ => {}
                    }
                    // A terminal that shows what is typed has written over the picture.
                    self.last = None;
                }
                () = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {}
            }
        }
    }

    async fn interact(&self, kind: &str) -> anyhow::Result<()> {
        let kind = kind.to_string();
        self.caller
            .call::<PetInteract>(PetInteractParams { kind })
            .await?;
        Ok(())
    }

    /// Draws the frame of now, and returns when that was on `clock`.
    async fn draw(&mut self, showing: &Showing, clock: Clock) -> anyhow::Result<u64> {
        let state = &showing.state;
        self.fetch(state).await?;
        // Read only here: the daemon may have taken a while to send the strip.
        let local = clock.now();
        let index = showing.frame(local);
        if self.last == Some((showing.since, index)) {
            return Ok(local);
        }
        let key = (state.pet_id.clone(), state.animation.clone());
        let strip = self.strips.get(&key).and_then(Option::as_ref);
        let picture = match (strip, self.cells.get(&state.pet_id)) {
            // A strip shorter than the animation says has no such frame: the label says what
            // the pet does.
            (Some(strip), Some(cell)) if !state.hidden => {
                match picture(strip, *cell, index, self.scale, self.drawing) {
                    Err(TermError::FrameOutOfRange { .. }) => String::new(),
                    drawn => drawn?,
                }
            }
            _ => String::new(),
        };
        let label = text_label(&state.pet_id, &state.animation) + hidden_mark(state);
        self.screen.draw(&label, &picture)?;
        self.last = Some((showing.since, index));
        Ok(local)
    }

    /// Gets the strip of `state`'s animation, once. A pet need not draw every animation, and
    /// one that cannot be drawn is shown as its label.
    async fn fetch(&mut self, state: &PetStateInfo) -> anyhow::Result<()> {
        let key = (state.pet_id.clone(), state.animation.clone());
        if self.strips.contains_key(&key) {
            return Ok(());
        }
        let params = PetStripParams {
            animation: state.animation.clone(),
            pet_id: Some(state.pet_id.clone()),
        };
        let strip = match self.caller.call::<PetStrip>(params).await {
            Ok(strip) => decode_strip_base64(&strip.png_base64).ok(),
            Err(error) if self.caller.is_closed() => return Err(error.into()),
            Err(_) => None,
        };
        self.strips.insert(key, strip);
        Ok(())
    }
}

/// One frame of `strip` as what the terminal is sent for it.
fn picture(
    strip: &Rgba,
    cell: Cell,
    index: usize,
    factor: u32,
    drawing: Drawing,
) -> Result<String, TermError> {
    let image = scale(&frame(strip, cell, index)?, factor)?;
    match drawing {
        Drawing::Kitty => kitty(&image),
        Drawing::Sixel => Ok(sixel(&image)),
        Drawing::Blocks(colour) => Ok(half_blocks(&image, colour)),
        Drawing::Text => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
    use imperium_protocol::discovery::DaemonEndpoint;
    use imperium_protocol::methods::{Peer, PetInfo};
    use serde_json::{Value, json};

    use super::*;

    /// A terminal that keeps what it is sent, and fails one write when `failing` is set.
    #[derive(Clone)]
    struct Captured {
        sent: Arc<Mutex<Vec<u8>>>,
        failing: Arc<Mutex<bool>>,
    }

    impl Captured {
        fn new() -> Self {
            Captured {
                sent: Arc::default(),
                failing: Arc::default(),
            }
        }

        fn text(&self) -> String {
            String::from_utf8(self.sent.lock().unwrap().clone()).unwrap()
        }
    }

    impl Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if std::mem::take(&mut *self.failing.lock().unwrap()) {
                return Err(io::Error::other("the write failed"));
            }
            self.sent.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_error_while_drawing_restores_the_terminal() {
        let terminal = Captured::new();
        let shown = || -> anyhow::Result<()> {
            let mut screen = Screen::enter(terminal.clone(), false)?;
            screen.draw("pet: idle", "one\n")?;
            assert!(!terminal.text().contains(LEAVE), "restored too early");
            *terminal.failing.lock().unwrap() = true;
            screen.draw("pet: idle", "two\n")?;
            Ok(())
        };
        assert!(shown().is_err());
        let sent = terminal.text();
        assert!(sent.starts_with(ENTER));
        assert!(sent.ends_with(&restore(false)), "{sent:?}");
        assert!(LEAVE.contains("\x1b[?25h") && LEAVE.contains("\x1b[?1049l"));
    }

    #[test]
    fn a_failed_start_and_a_panic_restore_the_terminal_too() {
        let terminal = Captured::new();
        *terminal.failing.lock().unwrap() = true;
        assert!(Screen::enter(terminal.clone(), false).is_err());
        assert_eq!(terminal.text(), restore(false));

        let terminal = Captured::new();
        let inside = terminal.clone();
        let panicked = std::thread::spawn(move || {
            let _screen = Screen::enter(inside, true).unwrap();
            panic!("on purpose");
        })
        .join();
        assert!(panicked.is_err());
        assert_eq!(terminal.text(), format!("{ENTER}{}", restore(true)));
    }

    fn found(variables: &[(&str, &str)]) -> Drawing {
        let variables: HashMap<String, String> = variables
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        drawing_without_asking(Graphics::Auto, true, &|name| variables.get(name).cloned())
    }

    #[test]
    fn the_environment_names_the_graphics() {
        let blocks = Drawing::Blocks;
        for (variables, expected) in [
            (&[("TERM", "xterm-kitty")][..], Drawing::Kitty),
            (
                &[("TERM", "xterm-256color"), ("KITTY_WINDOW_ID", "1")],
                Drawing::Kitty,
            ),
            (
                &[("TERM", "xterm-256color"), ("TERM_PROGRAM", "WezTerm")],
                Drawing::Kitty,
            ),
            // Kitty's variable leaks into tmux, its graphics do not.
            (
                &[("TERM", "tmux-256color"), ("KITTY_WINDOW_ID", "1")],
                blocks(Colour::Palette256),
            ),
            (&[("TERM", "xterm-256color")], blocks(Colour::Palette256)),
            (
                &[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")],
                blocks(Colour::True),
            ),
            (&[("WT_SESSION", "x")], blocks(Colour::True)),
            (
                &[("TERM", "dumb"), ("COLORTERM", "truecolor")],
                Drawing::Text,
            ),
            (&[], Drawing::Text),
        ] {
            assert_eq!(found(variables), expected, "{variables:?}");
        }
    }

    #[test]
    fn a_choice_wins_over_the_environment_but_a_file_gets_text() {
        let none = |_: &str| None;
        for (graphics, expected) in [
            (Graphics::Kitty, Drawing::Kitty),
            (Graphics::Sixel, Drawing::Sixel),
            (Graphics::Blocks, Drawing::Blocks(Colour::Palette256)),
            (Graphics::Text, Drawing::Text),
        ] {
            assert_eq!(drawing_without_asking(graphics, true, &none), expected);
            assert_eq!(
                drawing_without_asking(graphics, false, &none),
                Drawing::Text
            );
        }
    }

    /// Keys as a terminal that answers `reply` sends them.
    fn answering(reply: &[u8]) -> (mpsc::UnboundedSender<u8>, Keys) {
        let (sender, bytes) = mpsc::unbounded_channel();
        for &byte in reply {
            sender.send(byte).unwrap();
        }
        let keys = Keys {
            bytes: Some(bytes),
            raw: None,
        };
        (sender, keys)
    }

    #[tokio::test]
    async fn the_attributes_reply_turns_on_sixel() {
        let blocks = Drawing::Blocks(Colour::True);
        for (reply, expected) in [
            (&b"\x1b[?62;4;22c"[..], Drawing::Sixel),
            (b"\x1b[?61;4;6;7;14;21;22;23;24;28;32;42c", Drawing::Sixel),
            // The first number is the terminal's class, and 24 and 42 are not 4.
            (b"\x1b[?4;6c", blocks),
            (b"\x1b[?62;24;42c", blocks),
            (b"\x1b[?1;2c", blocks),
            // Typed ahead of an answer that never comes.
            (b"4;4", blocks),
            (b"", blocks),
        ] {
            let mut asked = Vec::new();
            let (_open, mut keys) = answering(reply);
            let answer = keys.ask_attributes(&mut asked).await.unwrap();
            assert_eq!(asked, b"\x1b[c");
            assert_eq!(with_attributes(blocks, answer.as_deref()), expected);
        }
        // Only half blocks are replaced.
        let reply = Some(&b"\x1b[?62;4c"[..]);
        assert_eq!(with_attributes(Drawing::Kitty, reply), Drawing::Kitty);
    }

    const HOSTILE: &str = "x\x1b]52;c;aGk=\x07\x1bPq\x1b\\\u{9b}2J\r\n";

    fn state(name: &str, animation: &str) -> PetStateInfo {
        PetStateInfo {
            pet_id: name.into(),
            animation: animation.into(),
            frames: 3,
            durations: vec![100, 200, 300],
            looping: true,
            since_unix_ms: 1_000_000,
            hidden: false,
            now_unix_ms: Some(1_000_150),
        }
    }

    #[test]
    fn package_text_brings_no_control_character() {
        let listing = PetListResult {
            pets: vec![PetInfo {
                id: HOSTILE.into(),
                display_name: HOSTILE.into(),
                description: HOSTILE.into(),
                author: HOSTILE.into(),
                license: HOSTILE.into(),
                cell_width: 16,
                cell_height: 16,
                drawn: vec![HOSTILE.into()],
                pet_json: HOSTILE.into(),
            }],
            selected: Some(HOSTILE.into()),
            state: None,
        };
        let mut out = Vec::new();
        write_list(&mut out, &listing).unwrap();
        write_change(&mut out, &state(HOSTILE, HOSTILE)).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2, "{text:?}");
        assert!(text.chars().all(|c| c == '\n' || !c.is_control()));

        // On the screen the only sequences are the frame's own.
        let terminal = Captured::new();
        let mut screen = Screen::enter(terminal.clone(), false).unwrap();
        screen.draw(&text_label(HOSTILE, HOSTILE), "").unwrap();
        drop(screen);
        let plain = Captured::new();
        let mut screen = Screen::enter(plain.clone(), false).unwrap();
        screen.draw("label", "").unwrap();
        drop(screen);
        let escapes = |sent: &Captured| sent.text().matches('\x1b').count();
        assert_eq!(escapes(&terminal), escapes(&plain));
    }

    #[test]
    fn the_frame_follows_the_daemons_clock_not_this_ones() {
        // The animation was 150 ms old when it was sent: frame 1, whatever this clock reads.
        for local in [0, 7, 5_000_000_000] {
            let showing = Showing::new(state("pet", "idle"), local);
            assert_eq!(showing.frame(local), 1);
            assert_eq!(
                showing.until_next_frame(local),
                Some(Duration::from_millis(150))
            );
            assert_eq!(showing.frame(local + 150), 2);
            assert_eq!(showing.frame(local + 450), 0);
        }
        // A daemon that sends no clock: the animation starts when it is received.
        let older = PetStateInfo {
            now_unix_ms: None,
            ..state("pet", "idle")
        };
        assert_eq!(Showing::new(older, 40).frame(139), 0);
    }

    /// `idle`, 100 ms before its second frame, whose turn then lasts long enough for any machine.
    fn about_to_change() -> PetStateInfo {
        PetStateInfo {
            durations: vec![10_000, 60_000, 60_000],
            now_unix_ms: Some(1_009_900),
            ..state("pet", "idle")
        }
    }

    /// Longer than [`about_to_change`] has left.
    const DELAY: Duration = Duration::from_millis(200);

    /// A daemon that shows [`about_to_change`] and answers `pet.strip` after [`DELAY`], with no
    /// picture.
    async fn daemon() -> Client {
        async fn answer(mut socket: WebSocket) {
            while let Some(Ok(Message::Text(text))) = socket.recv().await {
                let request: Value = serde_json::from_str(text.as_str()).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "system.handshake" => json!({
                        "daemon": {"name": "imperium-core", "version": "test"},
                        "protocol": imperium_protocol::PROTOCOL_VERSION,
                        "server": false,
                    }),
                    "pet.list" => serde_json::to_value(PetListResult {
                        pets: Vec::new(),
                        selected: Some("pet".into()),
                        state: Some(about_to_change()),
                    })
                    .unwrap(),
                    _ => {
                        tokio::time::sleep(DELAY).await;
                        json!({})
                    }
                };
                let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
                if socket
                    .send(Message::Text(reply.to_string().into()))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }

        let app = axum::Router::new().route(
            "/rpc",
            axum::routing::get(
                |upgrade: WebSocketUpgrade| async move { upgrade.on_upgrade(answer) },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = DaemonEndpoint {
            url: format!("ws://{}/rpc", listener.local_addr().unwrap()),
            token: "token".into(),
            pid: std::process::id(),
            socket: None,
            protocol: imperium_protocol::PROTOCOL_VERSION,
        };
        tokio::spawn(async move { axum::serve(listener, app).await });
        let peer = Peer {
            name: "test".into(),
            version: "0".into(),
        };
        Client::connect(&endpoint, peer).await.unwrap()
    }

    /// A viewer on `terminal` of a pet one pixel large, whose `idle` strip is there already.
    fn viewer(terminal: &Captured, caller: Caller) -> Viewer<Captured> {
        let cell = Cell {
            width: 1,
            height: 1,
        };
        let strip = [[10u8, 10, 10, 255], [20, 20, 20, 255], [30, 30, 30, 255]].concat();
        let strip = Rgba::new(3, 1, strip).unwrap();
        Viewer {
            screen: Screen::enter(terminal.clone(), false).unwrap(),
            cells: HashMap::from([("pet".into(), cell)]),
            strips: HashMap::from([(("pet".into(), "idle".into()), Some(strip))]),
            caller,
            drawing: Drawing::Blocks(Colour::True),
            scale: 1,
            last: None,
        }
    }

    #[tokio::test]
    async fn time_between_the_list_and_the_first_frame_does_not_delay_the_animation() {
        let opening = open(daemon().await).await.unwrap();
        // The subscription, `stty` and a terminal that does not say what it can draw.
        tokio::time::sleep(DELAY).await;
        let (sender, bytes) = mpsc::unbounded_channel();
        sender.send(b'q').unwrap();
        let keys = Keys {
            bytes: Some(bytes),
            raw: None,
        };
        let terminal = Captured::new();
        viewer(&terminal, opening.caller)
            .follow(opening.clock, opening.first, opening.states, keys)
            .await
            .unwrap();
        let sent = terminal.text();
        assert!(sent.contains("38;2;20;20;20m"), "{sent:?}");
        assert!(!sent.contains("38;2;10;10;10m"), "{sent:?}");
    }

    #[tokio::test]
    async fn a_strip_that_takes_long_does_not_delay_the_animation() {
        let opening = open(daemon().await).await.unwrap();
        let mut viewer = viewer(&Captured::new(), opening.caller);
        viewer.strips.clear();
        let first = opening.first.unwrap();
        viewer.draw(&first, opening.clock).await.unwrap();
        assert_eq!(viewer.last, Some((first.since, 1)));
    }

    #[tokio::test]
    async fn a_state_that_waits_to_be_read_does_not_delay_the_animation() {
        let clock = Clock::start();
        let (sender, notifications) = mpsc::unbounded_channel();
        let mut states = States::new(received(notifications, clock), None);
        let sent = serde_json::to_value(about_to_change()).unwrap();
        sender
            .send(Notification::new("session.updated", json!({})))
            .unwrap();
        sender.send(Notification::new(PET_STATE, sent)).unwrap();
        tokio::time::sleep(DELAY).await;
        assert_eq!(states.next().await.unwrap().frame(clock.now()), 1);
        drop(sender);
        assert!(states.next().await.is_none());
    }

    /// The times sent of the states shown, when `pet.list` gave one sent at 10 000 000 and
    /// received at 1 000 and then those of `later` (sent, received) arrive.
    async fn shown_after_the_list(later: &[(u64, u64)]) -> Vec<u64> {
        let showing = |&(sent, received): &(u64, u64)| {
            let state = PetStateInfo {
                now_unix_ms: Some(sent),
                ..state("pet", "waiting")
            };
            Showing::new(state, received)
        };
        let (sender, receiver) = mpsc::unbounded_channel();
        let mut states = States::new(receiver, Some(&showing(&(10_000_000, 1_000))));
        for times in later {
            sender.send(showing(times)).unwrap();
        }
        drop(sender);
        let mut shown = Vec::new();
        while let Some(showing) = states.next().await {
            shown.push(showing.state.now_unix_ms.unwrap());
        }
        shown
    }

    #[tokio::test]
    async fn a_state_on_its_way_while_the_list_was_answered_is_skipped() {
        let later = [(9_999_990, 999), (9_999_999, 1_001), (10_000_001, 1_002)];
        assert_eq!(shown_after_the_list(&later).await, [10_000_001]);
    }

    #[tokio::test]
    async fn a_daemon_whose_clock_is_set_back_is_still_followed() {
        // By an hour, right after the list.
        assert_eq!(
            shown_after_the_list(&[(6_400_000, 1_100)]).await,
            [6_400_000]
        );
        // By two seconds, a minute later.
        assert_eq!(
            shown_after_the_list(&[(9_998_000, 61_000)]).await,
            [9_998_000]
        );
        // By a second, after a state that was newer than the list's.
        let later = [(10_000_100, 1_100), (9_999_100, 1_200)];
        assert_eq!(shown_after_the_list(&later).await, [10_000_100, 9_999_100]);
    }
}
