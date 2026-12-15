//! The terminal renderer's contract: byte snapshots of each encoder for Pixel Clawd's `idle`
//! frame 2, the Kitty chunking, the Sixel palette and transparency, the frame clock and the
//! rule that package text cannot reach the terminal as a control sequence.
//!
//! Snapshots live in `tests/snapshots/`. `UPDATE_SNAPSHOTS=1 cargo test -p imperium-pets --test
//! term` rewrites them; review the diff before committing.

use std::path::{Path, PathBuf};

use imperium_pets::Pet;
use imperium_pets::term::{
    self, Cell, Colour, KITTY_CHUNK, Rgba, TermError, clock_offset, decode_strip, frame, frame_at,
    frame_at_offset, half_blocks, kitty, sanitize, scale, sixel, text_label,
};

fn bundled() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../pets/pixel-clawd")
        .canonicalize()
        .unwrap()
}

/// The decoded `idle` strip, its cell and frame 2 at `factor`.
fn idle_frame(factor: u32) -> Rgba {
    let dir = bundled();
    let pet = Pet::load(&dir).unwrap();
    let strip = decode_strip(&std::fs::read(pet.strip("idle").unwrap()).unwrap()).unwrap();
    let cell = Cell {
        width: pet.cell_width,
        height: pet.cell_height,
    };
    scale(&frame(&strip, cell, 2).unwrap(), factor).unwrap()
}

/// Snapshots are rewritten only when `UPDATE_SNAPSHOTS` is exactly `1`.
fn blessing(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

fn snapshot(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(name);
    if blessing(std::env::var_os("UPDATE_SNAPSHOTS").as_deref()) {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read(&path)
        .unwrap_or_else(|_| panic!("{name} is missing; run with UPDATE_SNAPSHOTS=1"));
    assert!(
        expected == actual.as_bytes(),
        "{name} differs from the encoder's output; run with UPDATE_SNAPSHOTS=1 and review"
    );
}

// ------------------------------------------------------------------------------------------
// Snapshots

#[test]
fn kitty_matches_its_snapshots_at_scale_1_and_2() {
    for factor in [1, 2] {
        snapshot(
            &format!("idle-2-kitty-x{factor}.txt"),
            &kitty(&idle_frame(factor)).unwrap(),
        );
    }
}

#[test]
fn sixel_matches_its_snapshots_at_scale_1_and_2() {
    for factor in [1, 2] {
        snapshot(
            &format!("idle-2-sixel-x{factor}.txt"),
            &sixel(&idle_frame(factor)),
        );
    }
}

#[test]
fn half_blocks_match_their_snapshots_at_scale_1_and_2() {
    for factor in [1, 2] {
        let image = idle_frame(factor);
        snapshot(
            &format!("idle-2-half-true-x{factor}.txt"),
            &half_blocks(&image, Colour::True),
        );
        snapshot(
            &format!("idle-2-half-256-x{factor}.txt"),
            &half_blocks(&image, Colour::Palette256),
        );
    }
}

// ------------------------------------------------------------------------------------------
// Kitty

fn unbase64(text: &str) -> Vec<u8> {
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        other => panic!("not base64: {other}"),
    };
    let mut out = Vec::new();
    for group in text.as_bytes().chunks(4) {
        let pad = group.iter().filter(|&&c| c == b'=').count();
        let n = group
            .iter()
            .take(4 - pad)
            .fold(0u32, |n, &c| (n << 6) | u32::from(value(c)))
            << (6 * pad);
        for i in 0..3 - pad {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

#[test]
fn kitty_splits_the_payload_into_4096_character_chunks_and_round_trips() {
    for factor in [1, 2] {
        let image = idle_frame(factor);
        let out = kitty(&image).unwrap();
        let chunks: Vec<&str> = out.split("\x1b\\").collect();
        assert_eq!(chunks.last(), Some(&""), "ends with the terminator");
        let chunks = &chunks[..chunks.len() - 1];
        assert!(
            chunks.len() >= 2,
            "scale {factor} needs more than one chunk"
        );
        let mut payload = String::new();
        for (i, chunk) in chunks.iter().enumerate() {
            let more = if i + 1 == chunks.len() { 0 } else { 1 };
            let head = if i == 0 {
                format!("\x1b_Ga=T,f=100,q=2,C=1,m={more};")
            } else {
                format!("\x1b_Gm={more};")
            };
            let body = chunk
                .strip_prefix(&head)
                .unwrap_or_else(|| panic!("chunk {i} starts with {head:?}"));
            assert!(body.len() <= KITTY_CHUNK);
            if more == 1 {
                assert_eq!(body.len(), KITTY_CHUNK, "only the last chunk is short");
            }
            payload.push_str(body);
        }
        assert_eq!(decode_strip(&unbase64(&payload)).unwrap(), image);
    }
}

#[test]
fn a_small_frame_is_one_chunk_with_m_0() {
    let image = Rgba::new(1, 1, vec![1, 2, 3, 255]).unwrap();
    let out = kitty(&image).unwrap();
    assert!(out.starts_with("\x1b_Ga=T,f=100,q=2,C=1,m=0;"));
    assert!(out.ends_with("\x1b\\"));
    assert_eq!(out.matches("\x1b_G").count(), 1);
}

// ------------------------------------------------------------------------------------------
// Sixel

/// Reads a Sixel stream back: `(palette, pixels)` where a pixel is the palette index or `None`.
fn read_sixel(text: &str) -> (Vec<[u32; 3]>, u32, u32, Vec<Option<usize>>) {
    let body = text
        .strip_prefix("\x1bP0;1;0q")
        .and_then(|t| t.strip_suffix("\x1b\\"))
        .expect("the DCS introducer with P2 = 1 and the string terminator");
    let (raster, mut rest) = body
        .strip_prefix("\"1;1;")
        .and_then(|t| t.split_once('#'))
        .map(|(raster, rest)| (raster, format!("#{rest}")))
        .unwrap();
    let (w, h) = raster.split_once(';').unwrap();
    let (width, height): (u32, u32) = (w.parse().unwrap(), h.parse().unwrap());
    let mut palette = Vec::new();
    let mut cursor = rest.as_str();
    // Palette definitions come first: `#n;2;r;g;b`.
    while let Some(def) = cursor.strip_prefix('#') {
        let end = def
            .find(|c: char| !(c.is_ascii_digit() || c == ';'))
            .unwrap_or(def.len());
        let numbers: Vec<u32> = def[..end].split(';').map(|n| n.parse().unwrap()).collect();
        if numbers.len() != 5 {
            break; // a colour selector, not a definition
        }
        assert_eq!(numbers[0] as usize, palette.len());
        assert_eq!(numbers[1], 2);
        palette.push([numbers[2], numbers[3], numbers[4]]);
        cursor = &def[end..];
    }
    rest = cursor.to_string();
    let mut pixels = vec![None; (width * height) as usize];
    let (mut band, mut x, mut colour) = (0u32, 0u32, 0usize);
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '#' => {
                let mut n = String::new();
                while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    n.push(*d);
                    chars.next();
                }
                colour = n.parse().unwrap();
            }
            '$' => x = 0,
            '-' => {
                band += 1;
                x = 0;
            }
            '!' => {
                let mut n = String::new();
                while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                    n.push(*d);
                    chars.next();
                }
                let count: u32 = n.parse().unwrap();
                let sixel = chars.next().unwrap();
                for _ in 0..count {
                    put(&mut pixels, width, height, band, x, colour, sixel);
                    x += 1;
                }
            }
            sixel => {
                put(&mut pixels, width, height, band, x, colour, sixel);
                x += 1;
            }
        }
    }
    (palette, width, height, pixels)
}

fn put(
    pixels: &mut [Option<usize>],
    width: u32,
    height: u32,
    band: u32,
    x: u32,
    colour: usize,
    sixel: char,
) {
    let bits = u32::from(sixel) - 63;
    assert!(bits < 64 && x < width, "sixel data stays inside the raster");
    for row in 0..6 {
        let y = band * 6 + row;
        if (bits >> row) & 1 == 1 {
            assert!(y < height);
            pixels[(y * width + x) as usize] = Some(colour);
        }
    }
}

#[test]
fn sixel_draws_every_opaque_pixel_and_no_transparent_one() {
    for factor in [1, 2] {
        let image = idle_frame(factor);
        let (palette, width, height, drawn) = read_sixel(&sixel(&image));
        assert_eq!((width, height), (image.width(), image.height()));
        assert!(palette.len() <= 256, "palette of {}", palette.len());
        let mut transparent = 0;
        for y in 0..height {
            for x in 0..width {
                let [r, g, b, a] = image.pixel(x, y);
                let got = drawn[(y * width + x) as usize];
                if a < term::OPAQUE_FROM {
                    transparent += 1;
                    assert_eq!(got, None, "({x}, {y}) is transparent and stays unset");
                } else {
                    let [pr, pg, pb] = palette[got.unwrap_or_else(|| panic!("({x}, {y}) unset"))];
                    for (percent, value) in [(pr, r), (pg, g), (pb, b)] {
                        let want = f64::from(value) * 100.0 / 255.0;
                        assert!((f64::from(percent) - want).abs() <= 0.51);
                    }
                }
            }
        }
        assert!(
            transparent > 0,
            "the frame must have transparency to prove it"
        );
    }
}

#[test]
fn sixel_reduces_a_frame_of_many_colours_to_256() {
    let mut data = Vec::new();
    for i in 0..(32 * 32) as u32 {
        data.extend_from_slice(&[
            (i % 32 * 8) as u8,
            (i / 32 * 8) as u8,
            (i % 7 * 30) as u8,
            255,
        ]);
    }
    let image = Rgba::new(32, 32, data).unwrap();
    let (palette, _, _, drawn) = read_sixel(&sixel(&image));
    assert!(palette.len() <= 256 && palette.len() > 8);
    assert!(drawn.iter().all(Option::is_some));
}

#[test]
fn sixel_runs_use_the_repeat_introducer_and_bands_are_six_rows() {
    let image = Rgba::new(10, 7, [200, 100, 50, 255].repeat(70)).unwrap();
    let out = sixel(&image);
    // Two bands: six rows of `~` (all six bits) repeated 10 times, then one row of `@`.
    assert!(out.contains("#0!10~-#0!10@"), "{out:?}");
    let (_, _, _, drawn) = read_sixel(&out);
    assert!(drawn.iter().all(Option::is_some));
}

// ------------------------------------------------------------------------------------------
// Half blocks

#[test]
fn half_blocks_in_256_colours_use_38_5_and_48_5() {
    let image = Rgba::new(1, 2, vec![255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
    assert_eq!(
        half_blocks(&image, Colour::Palette256),
        "\x1b[38;5;196m\x1b[48;5;21m▀\x1b[0m\n"
    );
}

#[test]
fn an_odd_pixel_row_is_the_top_of_a_last_text_row() {
    let image = Rgba::new(1, 3, [255, 0, 0, 255].repeat(3)).unwrap();
    let out = half_blocks(&image, Colour::True);
    assert_eq!(out.matches('\n').count(), 2);
    assert!(out.ends_with("\x1b[38;2;255;0;0m\x1b[49m▀\x1b[0m\n"));
}

// ------------------------------------------------------------------------------------------
// Frames and scaling

#[test]
fn a_strip_of_the_wrong_height_is_refused_not_cropped() {
    let cell = Cell {
        width: 4,
        height: 4,
    };
    for height in [3, 5] {
        let strip = Rgba::new(8, height, vec![255; 8 * height as usize * 4]).unwrap();
        assert_eq!(
            frame(&strip, cell, 0),
            Err(TermError::CellHeight {
                strip: height,
                cell: 4
            })
        );
    }
    let strip = Rgba::new(8, 4, vec![255; 8 * 4 * 4]).unwrap();
    assert_eq!(
        frame(&strip, cell, 2),
        Err(TermError::FrameOutOfRange {
            index: 2,
            frames: 2
        })
    );
    assert_eq!(
        frame(
            &strip,
            Cell {
                width: 0,
                height: 4
            },
            0
        ),
        Err(TermError::EmptyCell)
    );
}

#[test]
fn frame_takes_the_cell_at_its_index() {
    // Two 2 x 1 cells: red red | green green.
    let strip = Rgba::new(
        4,
        1,
        [
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
        ]
        .concat(),
    )
    .unwrap();
    let cell = Cell {
        width: 2,
        height: 1,
    };
    assert_eq!(
        frame(&strip, cell, 1).unwrap().pixel(1, 0),
        [0, 255, 0, 255]
    );
    assert_eq!(
        frame(&strip, cell, 0).unwrap().pixel(0, 0),
        [255, 0, 0, 255]
    );
}

#[test]
fn scaling_repeats_pixels_and_never_smooths() {
    let image = Rgba::new(2, 1, [[10, 20, 30, 255], [200, 100, 0, 0]].concat()).unwrap();
    let big = scale(&image, 3).unwrap();
    assert_eq!((big.width(), big.height()), (6, 3));
    for y in 0..3 {
        for x in 0..6 {
            assert_eq!(big.pixel(x, y), image.pixel(x / 3, 0));
        }
    }
    assert_eq!(scale(&image, 1).unwrap(), image);
    assert_eq!(scale(&image, 0), Err(TermError::Scale(0)));
    assert_eq!(scale(&image, 33), Err(TermError::Scale(33)));
    let wide = Rgba::new(4100, 1, vec![0; 4100 * 4]).unwrap();
    assert!(matches!(scale(&wide, 32), Err(TermError::TooLarge { .. })));
}

#[test]
fn decoding_handles_palette_grey_and_refuses_garbage_and_huge_images() {
    let encode = |color,
                  depth,
                  width,
                  height,
                  data: &[u8],
                  palette: Option<Vec<u8>>,
                  trns: Option<Vec<u8>>| {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(depth);
        if let Some(palette) = palette {
            encoder.set_palette(palette);
        }
        if let Some(trns) = trns {
            encoder.set_trns(trns);
        }
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(data).unwrap();
        writer.finish().unwrap();
        out
    };
    let indexed = encode(
        png::ColorType::Indexed,
        png::BitDepth::Eight,
        2,
        1,
        &[0, 1],
        Some(vec![255, 0, 0, 0, 0, 255]),
        Some(vec![255, 0]),
    );
    let image = decode_strip(&indexed).unwrap();
    assert_eq!(image.pixel(0, 0), [255, 0, 0, 255]);
    assert_eq!(image.pixel(1, 0), [0, 0, 255, 0]);

    let grey = encode(
        png::ColorType::Grayscale,
        png::BitDepth::Eight,
        1,
        1,
        &[77],
        None,
        None,
    );
    assert_eq!(decode_strip(&grey).unwrap().pixel(0, 0), [77, 77, 77, 255]);

    let sixteen = encode(
        png::ColorType::Rgba,
        png::BitDepth::Sixteen,
        1,
        1,
        &[0xff, 0xff, 0x80, 0x00, 0x00, 0x00, 0xff, 0xff],
        None,
        None,
    );
    assert_eq!(
        decode_strip(&sixteen).unwrap().pixel(0, 0),
        [255, 128, 0, 255]
    );

    assert!(matches!(decode_strip(b"not a png"), Err(TermError::Png(_))));
    let huge = encode(
        png::ColorType::Grayscale,
        png::BitDepth::One,
        2049,
        2048,
        &vec![0; 257 * 2048],
        None,
        None,
    );
    assert!(matches!(
        decode_strip(&huge),
        Err(TermError::TooLarge { .. })
    ));
}

// ------------------------------------------------------------------------------------------
// The frame clock

const IDLE: [u32; 6] = [280, 110, 110, 140, 140, 320];

#[test]
fn a_looping_animation_wraps() {
    let total: u64 = IDLE.iter().map(|&d| u64::from(d)).sum();
    assert_eq!(total, 1100);
    assert_eq!(frame_at(&IDLE, true, 1000, 1000), (0, false));
    assert_eq!(frame_at(&IDLE, true, 1000, 1279), (0, false));
    assert_eq!(frame_at(&IDLE, true, 1000, 1280), (1, false));
    assert_eq!(frame_at(&IDLE, true, 1000, 1000 + 1099), (5, false));
    assert_eq!(frame_at(&IDLE, true, 1000, 1000 + 1100), (0, false));
    assert_eq!(
        frame_at(&IDLE, true, 1000, 1000 + 1100 * 40 + 300),
        (1, false)
    );
}

#[test]
fn a_one_shot_finishes_and_holds_its_last_frame() {
    let wave = [140, 140, 140, 280];
    assert_eq!(frame_at(&wave, false, 0, 699), (3, false));
    assert_eq!(frame_at(&wave, false, 0, 700), (3, true));
    assert_eq!(frame_at(&wave, false, 0, 90_000), (3, true));
}

#[test]
fn a_start_in_the_future_shows_the_first_frame_and_empty_timings_are_finished() {
    assert_eq!(frame_at(&IDLE, true, 5000, 100), (0, false));
    assert_eq!(frame_at(&[], true, 0, 100), (0, true));
    assert_eq!(frame_at(&[0, 0], false, 0, 100), (0, true));
}

#[test]
fn a_skewed_client_clock_shows_the_daemons_frame() {
    // The daemon started the animation at 10_000 and sent the message at 10_450 on its clock.
    // The phone's clock is 11 minutes and 300 ms fast, so it receives the message at
    // 10_450 + 660_300.
    let (since, daemon_now) = (10_000u64, 10_450u64);
    let skew = 660_300u64;
    let receive = daemon_now + skew;
    let offset = clock_offset(daemon_now, receive);
    assert_eq!(offset, -(skew as i64));
    // 300 ms later on the phone, 750 ms into the animation on the daemon.
    let want = frame_at(&IDLE, true, since, daemon_now + 300);
    assert_eq!(want, (4, false));
    assert_eq!(
        frame_at_offset(&IDLE, true, since, receive + 300, offset),
        want
    );
    // Without the offset the phone is 660 s ahead and lands somewhere else.
    assert_ne!(frame_at_offset(&IDLE, true, since, receive + 300, 0), want);
    // A slow clock works the same way.
    let offset = clock_offset(daemon_now, daemon_now - 5000);
    assert_eq!(offset, 5000);
    assert_eq!(
        frame_at_offset(&IDLE, true, since, daemon_now - 5000 + 300, offset),
        want
    );
    // The offset cannot push the time below zero.
    assert_eq!(frame_at_offset(&IDLE, true, 0, 10, -1000), (0, false));
}

// ------------------------------------------------------------------------------------------
// Untrusted text

#[test]
fn sanitize_replaces_c0_c1_and_del_and_keeps_everything_else() {
    assert_eq!(
        sanitize("a\u{1b}b\u{7}c\u{7f}d\u{9b}e\u{85}f\n\t\r"),
        "a\u{fffd}b\u{fffd}c\u{fffd}d\u{fffd}e\u{fffd}f\u{fffd}\u{fffd}\u{fffd}"
    );
    // Bidi controls, zero-width and format characters, line and paragraph separators.
    for c in [
        '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200e}', '\u{200f}', '\u{061c}', '\u{2028}', '\u{2029}',
        '\u{200b}', '\u{200c}', '\u{200d}', '\u{feff}',
    ] {
        assert_eq!(
            sanitize(&format!("a{c}b")),
            "a\u{fffd}b",
            "U+{:04X}",
            c as u32
        );
    }
    assert_eq!(
        sanitize("Pixel Clawd - ピクセル ✓"),
        "Pixel Clawd - ピクセル ✓"
    );
}

fn controls(text: &str) -> usize {
    text.chars().filter(|c| c.is_control()).count()
}

#[test]
fn a_hostile_package_text_prints_no_control_character() {
    // A package whose name and description try the clipboard (OSC 52) and a DCS string.
    let dir = tempfile::tempdir().unwrap();
    let pet_dir = dir.path().join("evil");
    std::fs::create_dir_all(pet_dir.join("strips")).unwrap();
    std::fs::copy(
        bundled().join("strips/idle.png"),
        pet_dir.join("strips/idle.png"),
    )
    .unwrap();
    std::fs::write(
        pet_dir.join("pet.json"),
        r#"{"id": "evil", "spriteVersionNumber": 3, "cell": {"width": 32, "height": 32},
            "displayName": "\u001b]52;c;ZXZpbA==\u0007 Evil \u001bP1$r\u001b\\",
            "description": "\u009b2J \u001b[31m", "author": "\u001b]0;pwn\u0007"}"#,
    )
    .unwrap();
    let pet = Pet::load(&pet_dir).unwrap();
    assert!(
        pet.display_name.contains("\u{1b}]52;"),
        "the package really carries it"
    );

    for text in [&pet.display_name, &pet.description, &pet.author] {
        let clean = sanitize(text);
        assert_eq!(controls(&clean), 0);
        assert!(!clean.contains('\u{1b}') && !clean.contains('\u{9b}'));
    }
    let label = text_label(&pet.display_name, "wave\u{1b}[2J");
    assert_eq!(controls(&label), 0);
    assert!(label.contains("\u{fffd}]52;c;ZXZpbA=="));
    assert!(label.contains("\u{fffd}P1$r"));
    assert!(label.ends_with(": wave\u{fffd}[2J"));
}

#[test]
fn encoders_emit_only_their_own_escape_sequences() {
    let image = idle_frame(1);
    let esc_followers = |text: &str| -> Vec<char> {
        text.match_indices('\u{1b}')
            .map(|(i, _)| text[i + 1..].chars().next().unwrap())
            .collect()
    };
    // Half blocks: only CSI.
    for colour in [Colour::True, Colour::Palette256] {
        let out = half_blocks(&image, colour);
        assert!(esc_followers(&out).iter().all(|&c| c == '['));
        assert_eq!(controls(&out.replace(['\u{1b}', '\n'], "")), 0);
    }
    // Kitty: APC introducers and string terminators, in pairs.
    let out = kitty(&image).unwrap();
    let followers = esc_followers(&out);
    assert_eq!(followers.len() % 2, 0);
    assert!(followers.iter().all(|&c| c == '_' || c == '\\'));
    assert_eq!(controls(&out.replace('\u{1b}', "")), 0);
    // Sixel: one DCS and one string terminator.
    let out = sixel(&image);
    assert_eq!(esc_followers(&out), ['P', '\\']);
    assert_eq!(controls(&out.replace('\u{1b}', "")), 0);
}

#[test]
fn snapshots_are_blessed_only_when_the_variable_is_exactly_1() {
    use std::ffi::OsStr;
    assert!(blessing(Some(OsStr::new("1"))));
    for other in ["", "0", "true", "yes", "11", " 1"] {
        assert!(!blessing(Some(OsStr::new(other))), "{other:?}");
    }
    assert!(!blessing(None));
}

#[test]
fn kitty_chunks_split_exactly_at_multiples_of_4096() {
    // Find small images whose base64 payload is exactly 1 and 2 chunks long.
    let mut found = [false; 2];
    for (width, height) in (1..=2000u32).flat_map(|w| (1..=3u32).map(move |h| (w, h))) {
        let image = Rgba::new(width, height, vec![7; (width * height) as usize * 4]).unwrap();
        let out = kitty(&image).unwrap();
        let chunks: Vec<(&str, &str)> = out
            .split("\x1b\\")
            .filter(|c| !c.is_empty())
            .map(|c| c.split_once(';').unwrap())
            .collect();
        let total: usize = chunks.iter().map(|(_, body)| body.len()).sum();
        if !total.is_multiple_of(KITTY_CHUNK) {
            continue;
        }
        let n = total / KITTY_CHUNK;
        assert_eq!(chunks.len(), n, "no empty trailing chunk at {n} x 4096");
        assert!(chunks.iter().all(|(_, body)| body.len() == KITTY_CHUNK));
        for (i, (head, _)) in chunks.iter().enumerate() {
            let want = if i + 1 == n { "m=0" } else { "m=1" };
            assert!(head.ends_with(want), "chunk {i} of {n}: {head:?}");
        }
        if n <= 2 {
            found[n - 1] = true;
        }
    }
    assert_eq!(found, [true, true], "need exact 1x and 2x multiples");
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[test]
fn a_truncated_or_interlaced_png_does_not_panic() {
    let bytes = std::fs::read(bundled().join("strips/idle.png")).unwrap();
    for cut in [0, 4, 8, 20, 33, bytes.len() / 2, bytes.len() - 13] {
        assert!(decode_strip(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    // Flip the IHDR interlace byte (offset 28) to Adam7 and fix the chunk CRC. The image data
    // is still the non-interlaced stream, so the decoder may refuse or mis-read it; it must
    // never panic.
    let mut interlaced = bytes.clone();
    interlaced[28] = 1;
    let crc = crc32(&interlaced[12..29]);
    interlaced[29..33].copy_from_slice(&crc.to_be_bytes());
    if let Ok(image) = decode_strip(&interlaced) {
        assert!(image.width() > 0 && image.height() > 0);
    }
}
