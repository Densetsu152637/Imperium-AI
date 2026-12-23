//! The terminal renderer: pure functions from a pet strip to bytes a terminal can show, and the
//! frame clock. Nothing here performs I/O or queries the terminal; the client detects the
//! terminal's abilities, picks an encoder and writes the result.
//!
//! Pixel art is only ever scaled by an integer factor with nearest neighbour, never smoothed.
//! Pixels with an alpha below [`OPAQUE_FROM`] are transparent in the half-block and Sixel
//! encoders; the Kitty encoder passes alpha through in its PNG and leaves blending to the terminal.
//!
//! Text that comes from a pet package (name, description, author, animation names) is untrusted.
//! It reaches the terminal only through [`sanitize`] (and so through [`text_label`]); no encoder
//! builds an escape sequence from it. The escape bytes an encoder writes come from decoded pixels
//! and from the encoder's own constant framing.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Cursor;

/// The first alpha value drawn as a pixel; anything below it is transparent.
pub const OPAQUE_FROM: u8 = 128;

/// The most pixels a decoded strip or a scaled frame may hold. A 128 x 128 cell (the format's
/// largest) scaled by 16 stays within it.
pub const MAX_PIXELS: u64 = 1 << 22;

/// The largest scale factor [`scale`] accepts.
pub const MAX_SCALE: u32 = 32;

/// Base64 characters per Kitty chunk (the protocol's limit).
pub const KITTY_CHUNK: usize = 4096;

/// Why a strip could not be turned into bytes.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TermError {
    #[error("the strip is not a readable PNG: {0}")]
    Png(String),
    #[error("the image is {width} x {height}, more than {MAX_PIXELS} pixels")]
    TooLarge { width: u32, height: u32 },
    #[error("the strip is not base64")]
    Base64,
    #[error("the pixel buffer holds {actual} bytes, {expected} were expected")]
    BadBuffer { expected: usize, actual: usize },
    #[error("the strip is {strip} pixels high but the cell is {cell}")]
    CellHeight { strip: u32, cell: u32 },
    #[error("frame {index} is outside the strip (it holds {frames})")]
    FrameOutOfRange { index: usize, frames: usize },
    #[error("the cell must be at least 1 x 1")]
    EmptyCell,
    #[error("the scale must be between 1 and {MAX_SCALE}, not {0}")]
    Scale(u32),
}

/// A decoded image: 8-bit RGBA, row-major, not premultiplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Rgba {
    /// An image from `width * height * 4` bytes.
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Result<Self, TermError> {
        check_size(width, height)?;
        let expected = width as usize * height as usize * 4;
        if data.len() != expected {
            return Err(TermError::BadBuffer {
                expected,
                actual: data.len(),
            });
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// The bytes, four per pixel, row by row.
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// The pixel at `(x, y)` as `[r, g, b, a]`. Panics outside the image.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        assert!(x < self.width && y < self.height, "pixel outside the image");
        let at = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.data[at],
            self.data[at + 1],
            self.data[at + 2],
            self.data[at + 3],
        ]
    }

    /// The pixel's colour when it is drawn, `None` when it is transparent.
    fn opaque(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if y >= self.height {
            return None;
        }
        let [r, g, b, a] = self.pixel(x, y);
        (a >= OPAQUE_FROM).then_some([r, g, b])
    }
}

/// A frame's size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub width: u32,
    pub height: u32,
}

fn check_size(width: u32, height: u32) -> Result<(), TermError> {
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(TermError::TooLarge { width, height });
    }
    Ok(())
}

/// Decodes a strip PNG of any colour type and depth to 8-bit RGBA.
pub fn decode_strip(png: &[u8]) -> Result<Rgba, TermError> {
    let fail = |error: png::DecodingError| TermError::Png(error.to_string());
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(png),
        png::Limits {
            bytes: 4 * MAX_PIXELS as usize,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(fail)?;
    let (width, height) = {
        let info = reader.info();
        (info.width, info.height)
    };
    check_size(width, height)?;
    let size = reader
        .output_buffer_size()
        .ok_or(TermError::TooLarge { width, height })?;
    let mut raw = vec![0u8; size];
    let info = reader.next_frame(&mut raw).map_err(fail)?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(TermError::Png(format!(
            "unexpected {:?}-bit samples",
            info.bit_depth
        )));
    }
    let pixels = width as usize * height as usize;
    let mut data = Vec::with_capacity(pixels * 4);
    let line = info.line_size;
    for row in 0..height as usize {
        let row = &raw[row * line..(row + 1) * line];
        match info.color_type {
            png::ColorType::Rgba => data.extend_from_slice(&row[..width as usize * 4]),
            png::ColorType::Rgb => {
                for p in row[..width as usize * 3].as_chunks::<3>().0 {
                    data.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for p in row[..width as usize * 2].as_chunks::<2>().0 {
                    data.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
                }
            }
            png::ColorType::Grayscale => {
                for &g in &row[..width as usize] {
                    data.extend_from_slice(&[g, g, g, 255]);
                }
            }
            png::ColorType::Indexed => {
                return Err(TermError::Png("palette was not expanded".into()));
            }
        }
    }
    Rgba::new(width, height, data)
}

/// [`decode_strip`] for a strip as `pet.strip` sends it: the PNG in base64.
pub fn decode_strip_base64(text: &str) -> Result<Rgba, TermError> {
    decode_strip(&unbase64(text).ok_or(TermError::Base64)?)
}

/// Frame `index` of a strip of equal cells laid out left to right. A strip whose height is not
/// the cell height is refused.
pub fn frame(strip: &Rgba, cell: Cell, index: usize) -> Result<Rgba, TermError> {
    if cell.width == 0 || cell.height == 0 {
        return Err(TermError::EmptyCell);
    }
    if strip.height != cell.height {
        return Err(TermError::CellHeight {
            strip: strip.height,
            cell: cell.height,
        });
    }
    let frames = (strip.width / cell.width) as usize;
    if index >= frames {
        return Err(TermError::FrameOutOfRange { index, frames });
    }
    let left = index * cell.width as usize * 4;
    let span = cell.width as usize * 4;
    let stride = strip.width as usize * 4;
    let mut data = Vec::with_capacity(span * cell.height as usize);
    for y in 0..cell.height as usize {
        let start = y * stride + left;
        data.extend_from_slice(&strip.data[start..start + span]);
    }
    Rgba::new(cell.width, cell.height, data)
}

/// Scales by an integer factor with nearest neighbour.
pub fn scale(image: &Rgba, factor: u32) -> Result<Rgba, TermError> {
    if factor == 0 || factor > MAX_SCALE {
        return Err(TermError::Scale(factor));
    }
    let width = image.width.saturating_mul(factor);
    let height = image.height.saturating_mul(factor);
    check_size(width, height)?;
    let n = factor as usize;
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..image.height as usize {
        let start = data.len();
        for x in 0..image.width as usize {
            let at = (y * image.width as usize + x) * 4;
            for _ in 0..n {
                data.extend_from_slice(&image.data[at..at + 4]);
            }
        }
        let row = data[start..].to_vec();
        for _ in 1..n {
            data.extend_from_slice(&row);
        }
    }
    Rgba::new(width, height, data)
}

/// Replaces C0 and C1 control characters, DEL, and the invisible Unicode format characters with
/// U+FFFD, so text from a package cannot start an escape sequence, move the cursor, write to the
/// clipboard, reorder the text around it (bidi overrides and isolates) or hide itself (zero-width
/// characters, line and paragraph separators).
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| if is_unsafe(c) { '\u{fffd}' } else { c })
        .collect()
}

fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{061c}'
                | '\u{feff}'
                | '\u{2060}'..='\u{2064}'
                | '\u{206a}'..='\u{206f}'
                | '\u{00ad}'
                | '\u{180e}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// A one-line label, `name: animation`, for terminals that cannot draw pictures and for
/// captions. Both parts are sanitized; the result contains no control character.
pub fn text_label(name: &str, animation: &str) -> String {
    format!("{}: {}", sanitize(name), sanitize(animation))
}

// ----------------------------------------------------------------------------------------------
// Frame clock

/// The frame to show `now_ms - since_ms` after an animation started, and whether a one-shot has
/// finished (it then holds its last frame). A `now_ms` before `since_ms` shows the first frame.
/// Looping animations wrap; an animation with no duration shows frame 0 and counts as finished.
pub fn frame_at(durations: &[u32], looping: bool, since_ms: u64, now_ms: u64) -> (usize, bool) {
    let total: u64 = durations.iter().map(|&d| u64::from(d)).sum();
    if total == 0 {
        return (0, true);
    }
    let elapsed = now_ms.saturating_sub(since_ms);
    if !looping && elapsed >= total {
        return (durations.len() - 1, true);
    }
    let mut left = elapsed % total;
    for (index, &duration) in durations.iter().enumerate() {
        let duration = u64::from(duration);
        if left < duration {
            return (index, false);
        }
        left -= duration;
    }
    (durations.len() - 1, !looping)
}

/// The offset to add to the client's clock so it reads the daemon's: `now_unix_ms` is the
/// daemon's time in the message and `local_receive_ms` the client's when it arrived.
pub fn clock_offset(now_unix_ms: u64, local_receive_ms: u64) -> i64 {
    i64::try_from(i128::from(now_unix_ms) - i128::from(local_receive_ms)).unwrap_or(
        if now_unix_ms > local_receive_ms {
            i64::MAX
        } else {
            i64::MIN
        },
    )
}

/// [`frame_at`] on the daemon's clock: the client's `local_now_ms` moved by `offset_ms` (from
/// [`clock_offset`]; 0 for a daemon that sends no clock, when the client also starts the animation
/// at receipt).
pub fn frame_at_offset(
    durations: &[u32],
    looping: bool,
    since_ms: u64,
    local_now_ms: u64,
    offset_ms: i64,
) -> (usize, bool) {
    frame_at(
        durations,
        looping,
        since_ms,
        daemon_now(local_now_ms, offset_ms),
    )
}

/// The client's `local_now_ms` on the daemon's clock, with `offset_ms` from [`clock_offset`].
pub fn daemon_now(local_now_ms: u64, offset_ms: i64) -> u64 {
    if offset_ms >= 0 {
        local_now_ms.saturating_add(offset_ms.unsigned_abs())
    } else {
        local_now_ms.saturating_sub(offset_ms.unsigned_abs())
    }
}

/// How long until [`frame_at`] gives something else, for a client that sleeps between frames.
/// `None` when it never will: a finished one-shot, or a loop of one frame.
pub fn until_next_frame(
    durations: &[u32],
    looping: bool,
    since_ms: u64,
    now_ms: u64,
) -> Option<u64> {
    let total: u64 = durations.iter().map(|&d| u64::from(d)).sum();
    let elapsed = now_ms.saturating_sub(since_ms);
    let still = if looping {
        durations.iter().filter(|&&d| d > 0).count() < 2
    } else {
        elapsed >= total
    };
    if still {
        return None;
    }
    let left = elapsed % total;
    let mut end = 0;
    durations
        .iter()
        .map(|&duration| {
            end += u64::from(duration);
            end
        })
        .find(|&end| left < end)
        .map(|end| since_ms.saturating_sub(now_ms) + end - left)
}

// ----------------------------------------------------------------------------------------------
// Kitty

/// The Kitty graphics protocol: the frame as a PNG, base64, in [`KITTY_CHUNK`]-character chunks
/// (`ESC _G ... ESC \`). The first chunk carries `a=T,f=100,q=2,C=1` (transmit and display a PNG,
/// no replies from the terminal, leave the cursor); `m=1` marks every chunk but the last.
pub fn kitty(image: &Rgba) -> Result<String, TermError> {
    let encoded = base64(&encode_png(image)?);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 64 + 32);
    let chunks = encoded.as_bytes().chunks(KITTY_CHUNK).collect::<Vec<_>>();
    let last = chunks.len().saturating_sub(1);
    for (i, chunk) in chunks.iter().enumerate() {
        let more = u8::from(i != last);
        if i == 0 {
            let _ = write!(out, "\x1b_Ga=T,f=100,q=2,C=1,m={more};");
        } else {
            let _ = write!(out, "\x1b_Gm={more};");
        }
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push_str("\x1b\\");
    }
    Ok(out)
}

fn encode_png(image: &Rgba) -> Result<Vec<u8>, TermError> {
    let fail = |error: png::EncodingError| TermError::Png(error.to_string());
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    // Stored blocks: the bytes do not depend on a deflate implementation's tuning.
    encoder.set_compression(png::Compression::NoCompression);
    let mut writer = encoder.write_header().map_err(fail)?;
    writer.write_image_data(&image.data).map_err(fail)?;
    writer.finish().map_err(fail)?;
    Ok(out)
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The bytes of standard base64, padded or not; `None` for anything else.
fn unbase64(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(digits.len() / 4 * 3 + 2);
    for chunk in digits.chunks(4) {
        let mut n = 0u32;
        for (i, &digit) in chunk.iter().enumerate() {
            let value = match digit {
                b'A'..=b'Z' => digit - b'A',
                b'a'..=b'z' => digit - b'a' + 26,
                b'0'..=b'9' => digit - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            n |= u32::from(value) << (18 - 6 * i);
        }
        let [_, bytes @ ..] = n.to_be_bytes();
        // Two digits hold one byte, three hold two; one digit holds none.
        let whole = chunk.len().checked_sub(1).filter(|&whole| whole > 0)?;
        out.extend_from_slice(&bytes[..whole]);
    }
    Some(out)
}

// ----------------------------------------------------------------------------------------------
// Sixel

/// The most colours a Sixel palette holds here.
pub const SIXEL_COLOURS: usize = 256;

/// Sixel (`ESC P 0;1;0 q ... ESC \`). The palette is the frame's own colours; a frame with more
/// than 256 is reduced by dropping low bits. Transparent pixels set no bits, and the introducer's
/// `P2 = 1` leaves what is under them unchanged.
pub fn sixel(image: &Rgba) -> String {
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut index: HashMap<[u8; 3], usize> = HashMap::new();
    let mut keep = 8u32;
    let cells = loop {
        palette.clear();
        index.clear();
        let mut cells = Vec::with_capacity(image.width as usize * image.height as usize);
        for y in 0..image.height {
            for x in 0..image.width {
                cells.push(image.opaque(x, y).map(|rgb| {
                    let rgb = rgb.map(|v| quantise(v, keep));
                    *index.entry(rgb).or_insert_with(|| {
                        palette.push(rgb);
                        palette.len() - 1
                    })
                }));
            }
        }
        if palette.len() <= SIXEL_COLOURS || keep == 1 {
            break cells;
        }
        keep -= 1;
    };

    let mut out = String::from("\x1bP0;1;0q");
    let _ = write!(out, "\"1;1;{};{}", image.width, image.height);
    for (i, [r, g, b]) in palette.iter().enumerate() {
        let percent = |v: u8| (u32::from(v) * 100 + 127) / 255;
        let _ = write!(
            out,
            "#{i};2;{};{};{}",
            percent(*r),
            percent(*g),
            percent(*b)
        );
    }
    let width = image.width as usize;
    let bands = (image.height as usize).div_ceil(6);
    for band in 0..bands {
        let top = band * 6;
        let rows = 6usize.min(image.height as usize - top);
        let mut used: Vec<usize> = Vec::new();
        for y in top..top + rows {
            for x in 0..width {
                if let Some(c) = cells[y * width + x]
                    && !used.contains(&c)
                {
                    used.push(c);
                }
            }
        }
        used.sort_unstable();
        for (n, &colour) in used.iter().enumerate() {
            let _ = write!(out, "#{colour}");
            let mut run: Option<(char, usize)> = None;
            for x in 0..width {
                let mut bits = 0u8;
                for row in 0..rows {
                    if cells[(top + row) * width + x] == Some(colour) {
                        bits |= 1 << row;
                    }
                }
                let ch = char::from(63 + bits);
                run = match run {
                    Some((c, count)) if c == ch => Some((c, count + 1)),
                    Some((c, count)) => {
                        sixel_run(&mut out, c, count);
                        Some((ch, 1))
                    }
                    None => Some((ch, 1)),
                };
            }
            if let Some((c, count)) = run {
                sixel_run(&mut out, c, count);
            }
            out.push(if n + 1 == used.len() { '-' } else { '$' });
        }
        if used.is_empty() {
            out.push('-');
        }
    }
    if out.ends_with('-') {
        out.pop();
    }
    out.push_str("\x1b\\");
    out
}

fn quantise(value: u8, keep: u32) -> u8 {
    if keep >= 8 {
        return value;
    }
    let drop = 8 - keep;
    let high = value >> drop;
    // Spread the kept bits back over the whole range so white stays white.
    let mut v = u32::from(high) << drop;
    let mut shift = keep;
    while shift < 8 {
        v |= v >> shift;
        shift *= 2;
    }
    v as u8
}

fn sixel_run(out: &mut String, ch: char, count: usize) {
    if count > 3 {
        let _ = write!(out, "!{count}{ch}");
    } else {
        for _ in 0..count {
            out.push(ch);
        }
    }
}

// ----------------------------------------------------------------------------------------------
// Half blocks

/// How many colours the terminal shows in half-block mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    /// 24-bit `38;2` and `48;2`.
    True,
    /// The 256-colour palette, `38;5` and `48;5`.
    Palette256,
}

/// Half blocks: each text row shows two pixel rows with `▀` (upper half, foreground = top pixel,
/// background = bottom pixel), `▄` when only the bottom pixel is drawn, or a space. Transparent
/// pixels use the terminal's default background. Every row ends with a reset and `\n`; an odd
/// last pixel row is drawn as the top of a final text row.
pub fn half_blocks(image: &Rgba, colour: Colour) -> String {
    let mut out = String::new();
    let paint = |code: u8, rgb: [u8; 3]| match colour {
        Colour::True => format!("\x1b[{code};2;{};{};{}m", rgb[0], rgb[1], rgb[2]),
        Colour::Palette256 => format!("\x1b[{code};5;{}m", xterm_256(rgb)),
    };
    for pair in 0..(image.height).div_ceil(2) {
        let (top_y, bottom_y) = (pair * 2, pair * 2 + 1);
        for x in 0..image.width {
            let top = image.opaque(x, top_y);
            let bottom = image.opaque(x, bottom_y);
            match (top, bottom) {
                (Some(t), Some(b)) => {
                    out.push_str(&paint(38, t));
                    out.push_str(&paint(48, b));
                    out.push('▀');
                }
                (Some(t), None) => {
                    out.push_str(&paint(38, t));
                    out.push_str("\x1b[49m▀");
                }
                (None, Some(b)) => {
                    out.push_str(&paint(38, b));
                    out.push_str("\x1b[49m▄");
                }
                (None, None) => out.push_str("\x1b[0m "),
            }
        }
        out.push_str("\x1b[0m\n");
    }
    out
}

/// The xterm-256 index nearest to `rgb`: the 6 x 6 x 6 cube or the grey ramp, whichever is closer.
fn xterm_256([r, g, b]: [u8; 3]) -> u8 {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let nearest = |v: u8| {
        (0..6)
            .min_by_key(|&i| (LEVELS[i] - i32::from(v)).abs())
            .unwrap_or(0)
    };
    let (ri, gi, bi) = (nearest(r), nearest(g), nearest(b));
    let distance = |c: [i32; 3]| {
        (c[0] - i32::from(r)).pow(2) + (c[1] - i32::from(g)).pow(2) + (c[2] - i32::from(b)).pow(2)
    };
    let cube = distance([LEVELS[ri], LEVELS[gi], LEVELS[bi]]);
    let mean = (i32::from(r) + i32::from(g) + i32::from(b)) / 3;
    let step = ((mean - 8 + 5) / 10).clamp(0, 23);
    let grey = 8 + 10 * step;
    if distance([grey; 3]) < cube {
        232 + step as u8
    } else {
        (16 + 36 * ri + 6 * gi + bi) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Rgba {
        Rgba::new(width, height, rgba.repeat((width * height) as usize)).unwrap()
    }

    #[test]
    fn xterm_indexes_match_the_known_corners() {
        assert_eq!(xterm_256([0, 0, 0]), 16);
        assert_eq!(xterm_256([255, 255, 255]), 231);
        assert_eq!(xterm_256([255, 0, 0]), 196);
        assert_eq!(xterm_256([128, 128, 128]), 244);
    }

    #[test]
    fn base64_matches_the_rfc_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn base64_decodes_what_it_encodes_and_refuses_the_rest() {
        for bytes in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            &[0, 255, 254, 62, 63],
        ] {
            assert_eq!(unbase64(&base64(bytes)).as_deref(), Some(bytes));
        }
        for text in ["Z", "Zm9vY", "Zm9\n", "Zm-_"] {
            assert_eq!(unbase64(text), None, "{text:?}");
        }
    }

    #[test]
    fn the_next_frame_starts_when_the_wait_ends() {
        for looping in [true, false] {
            let durations = [100, 0, 50, 30];
            let mut now = 900;
            // It starts at 1000; the first wait runs over that.
            for expected in [2, 3] {
                now += until_next_frame(&durations, looping, 1_000, now).unwrap();
                assert_eq!(frame_at(&durations, looping, 1_000, now).0, expected);
                assert_ne!(frame_at(&durations, looping, 1_000, now - 1).0, expected);
            }
            assert_eq!(
                until_next_frame(&durations, looping, 1_000, 1_180),
                looping.then_some(100)
            );
        }
        assert_eq!(until_next_frame(&[100], true, 0, 5), None);
        assert_eq!(until_next_frame(&[], false, 0, 5), None);
    }

    #[test]
    fn quantising_keeps_the_ends_of_the_range() {
        for keep in 1..8 {
            assert_eq!(quantise(0, keep), 0);
            assert_eq!(quantise(255, keep), 255);
        }
    }

    #[test]
    fn a_two_pixel_sixel_is_exact() {
        let image = Rgba::new(2, 1, vec![255, 0, 0, 255, 0, 0, 0, 0]).unwrap();
        assert_eq!(sixel(&image), "\x1bP0;1;0q\"1;1;2;1#0;2;100;0;0#0@?\x1b\\");
    }

    #[test]
    fn half_blocks_cover_every_transparency_case() {
        let image = Rgba::new(
            4,
            2,
            [
                [1, 2, 3, 255],
                [1, 2, 3, 255],
                [0, 0, 0, 0],
                [0, 0, 0, 0],
                [4, 5, 6, 255],
                [0, 0, 0, 0],
                [4, 5, 6, 255],
                [0, 0, 0, 0],
            ]
            .concat(),
        )
        .unwrap();
        assert_eq!(
            half_blocks(&image, Colour::True),
            "\x1b[38;2;1;2;3m\x1b[48;2;4;5;6m▀\x1b[38;2;1;2;3m\x1b[49m▀\x1b[38;2;4;5;6m\x1b[49m▄\x1b[0m \x1b[0m\n"
        );
    }

    #[test]
    fn an_opaque_solid_decodes_through_the_encoder() {
        let image = solid(3, 2, [9, 8, 7, 255]);
        let png = encode_png(&image).unwrap();
        assert_eq!(decode_strip(&png).unwrap(), image);
    }
}
