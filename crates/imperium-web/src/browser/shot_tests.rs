//! `browser_screenshot` and `browser_zoom` against a real browser: the image's size, a click at a
//! point read off a scaled-down image, and what is black in its pixels. The image is decoded in
//! the browser itself.
//!
//! Each test runs where Chrome, Chromium or Edge is installed and is skipped elsewhere (on CI
//! the browser is required).

use std::path::Path;
use std::sync::Mutex;

use imperium_api::{MAX_TOOL_IMAGE_CHARS, ToolContext, ToolEvent, ToolImage, ToolProvider};
use serde_json::{Value, json};

use super::browser_for_tests;
use super::proxy::PortGrant;
use super::read_tests::{call, serve, tools_in, tools_without_browser};
use super::shot::{MAX_PIXELS, MAX_SIDE};
use super::tools::BrowserTools;

const FORM: &str = include_str!("../../tests/fixtures/browser/shot/form.html");
const NOISE: &str = include_str!("../../tests/fixtures/browser/shot/noise.html");

/// Runs a tool and returns its text and the images it handed over for the model.
async fn look(
    tools: &BrowserTools,
    name: &str,
    arguments: Value,
) -> Result<(String, Vec<ToolImage>), String> {
    let images = Mutex::new(Vec::new());
    let emit = |event: ToolEvent| {
        if let ToolEvent::ModelImage(image) = event {
            images.lock().unwrap().push(image);
        }
    };
    let context = ToolContext {
        root: Path::new("."),
        emit: &emit,
        sampler: None,
    };
    let text = tools.call(&context, name, &arguments.to_string()).await?;
    let images = std::mem::take(&mut *images.lock().unwrap());
    Ok((text, images))
}

/// Evaluates `script` in the tab, which finds the image as `pixels` (RGBA), `width` and `height`.
async fn inspect(tools: &BrowserTools, image: &ToolImage, script: &str) -> Value {
    let data = image.data_url().split(',').nth(1).unwrap();
    let mut guard = tools.setup.instance.lock().await;
    guard
        .as_mut()
        .unwrap()
        .evaluate(&format!(
            "(async () => {{
              const bytes = Uint8Array.from(atob('{data}'), (c) => c.charCodeAt(0));
              const picture = await createImageBitmap(new Blob([bytes], {{ type: 'image/jpeg' }}));
              const {{ width, height }} = picture;
              const canvas = new OffscreenCanvas(width, height);
              const draw = canvas.getContext('2d');
              draw.drawImage(picture, 0, 0);
              const pixels = draw.getImageData(0, 0, width, height).data;
              {script}
            }})()"
        ))
        .await
        .unwrap()
}

/// The brightest channel in the image of each element of `ids`, 8 CSS pixels in from its edge.
async fn brightest(tools: &BrowserTools, image: &ToolImage, ids: &[&str]) -> Vec<f64> {
    let script = format!(
        "const scale = width / innerWidth;
         return {ids}.map((id) => {{
           const box = document.getElementById(id).getBoundingClientRect();
           let most = 0;
           for (let y = Math.ceil((box.top + 8) * scale); y < (box.bottom - 8) * scale; y += 1) {{
             for (let x = Math.ceil((box.left + 8) * scale); x < (box.right - 8) * scale; x += 1) {{
               const at = (y * width + x) * 4;
               most = Math.max(most, pixels[at], pixels[at + 1], pixels[at + 2]);
             }}
           }}
           return most;
         }});",
        ids = json!(ids)
    );
    let found = inspect(tools, image, &script).await;
    found
        .as_array()
        .unwrap()
        .iter()
        .map(|most| most.as_f64().unwrap())
        .collect()
}

/// The size of an image in pixels.
async fn size(tools: &BrowserTools, image: &ToolImage) -> (f64, f64) {
    let size = inspect(tools, image, "return [width, height];").await;
    (size[0].as_f64().unwrap(), size[1].as_f64().unwrap())
}

/// The tools on `page`, in a window of `width` by `height` CSS pixels on a screen of `density`
/// device pixels each.
async fn on_page(
    page: &'static str,
    width: u32,
    height: u32,
    density: u32,
) -> Option<(BrowserTools, PortGrant, tempfile::TempDir)> {
    let program = browser_for_tests()?;
    let site = serve(vec![("/page", page.to_string())]).await;
    let dir = tempfile::tempdir().unwrap();
    let (tools, grant) = tools_in(&program, dir.path(), &site, None);
    call(
        &tools,
        "browser_navigate",
        json!({"url": format!("{site}/page")}),
    )
    .await
    .unwrap();
    tools
        .setup
        .instance
        .lock()
        .await
        .as_mut()
        .unwrap()
        .call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width, "height": height, "deviceScaleFactor": density, "mobile": false,
            }),
        )
        .await
        .unwrap();
    Some((tools, grant, dir))
}

#[tokio::test]
async fn a_point_of_a_scaled_down_image_clicks_what_the_image_shows_there() {
    let Some((tools, _grant, _dir)) = on_page(FORM, 2560, 1440, 1).await else {
        return;
    };
    let (text, images) = look(&tools, "browser_screenshot", json!({})).await.unwrap();
    let [image] = images.as_slice() else {
        panic!("{} images\n{text}", images.len());
    };
    let (width, height) = size(&tools, image).await;
    assert!(width < 2560.0 * 0.7, "the image is scaled down: {width}");
    assert!(
        text.contains(&format!("{width} by {height} pixels")),
        "{text}"
    );
    // Where the red button is, read off the image alone.
    let centre = inspect(
        &tools,
        image,
        "let [sumX, sumY, count] = [0, 0, 0];
         for (let at = 0; at < pixels.length; at += 4) {
           if (pixels[at] > 200 && pixels[at + 1] < 60 && pixels[at + 2] < 60) {
             sumX += (at / 4) % width; sumY += Math.floor(at / 4 / width); count += 1;
           }
         }
         return count ? [sumX / count, sumY / count] : null;",
    )
    .await;
    let (x, y) = (
        centre[0].as_f64().unwrap().round(),
        centre[1].as_f64().unwrap().round(),
    );
    let done = call(&tools, "browser_click", json!({"x": x, "y": y}))
        .await
        .unwrap();
    // The answer names the same point the call did.
    assert!(done.contains(&format!("at ({x}, {y})")), "{done}");
    let state = call(&tools, "browser_get_text", json!({})).await.unwrap();
    assert!(state.contains("clicks=1"), "{state}");
    // Taken as CSS pixels, the same numbers would be far from the button: this one misses.
    let scale = width / 2560.0;
    call(
        &tools,
        "browser_click",
        json!({"x": x * scale, "y": y * scale}),
    )
    .await
    .unwrap();
    let state = call(&tools, "browser_get_text", json!({})).await.unwrap();
    assert!(state.contains("clicks=1"), "{state}");
    // The edge of the page is the edge of the image.
    let error = call(&tools, "browser_click", json!({"x": width + 1.0, "y": 5}))
        .await
        .unwrap_err();
    assert!(error.contains("outside the viewport"), "{error}");
}

#[tokio::test]
async fn secrets_and_frames_are_black_in_the_pixels() {
    // At one device pixel each and at two, where boxes and pixels differ, and scaled down.
    for (width, height, density) in [(1200, 700, 1), (1200, 700, 2), (2560, 1440, 1)] {
        let Some((tools, _grant, _dir)) = on_page(FORM, width, height, density).await else {
            return;
        };
        let (text, images) = look(&tools, "browser_screenshot", json!({})).await.unwrap();
        let at = format!("{width} by {height} at {density}\n{text}");
        // The `-drawn` ones are empty boxes where a pseudo-element of another element draws.
        let ids = [
            "password",
            "card",
            "saved",
            "split",
            "dashed",
            "choice",
            "pay",
            "flex",
            "tip-drawn",
            "boxless-drawn",
            "badge-drawn",
        ];
        let found = brightest(&tools, &images[0], &ids).await;
        for (id, most) in ids.iter().zip(&found) {
            assert!(*most <= 8.0, "#{id} shows up to {most}, {at}");
        }
        let plain = brightest(&tools, &images[0], &["name"]).await;
        assert!(plain[0] > 200.0, "an ordinary field stays visible, {at}");
        assert!(text.contains("card numbers are blacked out"), "{at}");
        assert!(text.contains("1 embedded frame is blacked out"), "{at}");
        // The marker around the page's text holds the site's port and a random nonce, either of
        // which can spell one of these numbers: only those two are taken out of it.
        let said: Vec<_> = text.lines().map(without_port_and_nonce).collect();
        for secret in [
            "hunter2", "4111", "5500", "4012", "5555", "5200", "5105", "6011", "3782",
        ] {
            assert!(!said.join("\n").contains(secret), "{secret}: {at}");
        }
    }
}

/// A marker line of the page's text without the port in its address and without its nonce.
fn without_port_and_nonce(line: &str) -> String {
    if !line.starts_with("<page-content") && !line.starts_with("</page-content") {
        return line.to_owned();
    }
    let mut line = line.to_owned();
    for start in ["nonce=\"", "127.0.0.1:", "localhost:"] {
        if let Some(at) = line.find(start).map(|at| at + start.len()) {
            let value = line[at..].chars().take_while(char::is_ascii_alphanumeric);
            let end = at + value.count();
            line.replace_range(at..end, "");
        }
    }
    line
}

#[tokio::test]
async fn a_zoom_enlarges_a_region_with_its_secrets_still_black() {
    let Some((tools, _grant, _dir)) = on_page(FORM, 1200, 700, 1).await else {
        return;
    };
    // The password field and nothing else: all of it is black.
    let (text, images) = look(&tools, "browser_zoom", json!({"region": [48, 48, 248, 98]}))
        .await
        .unwrap();
    assert_eq!(size(&tools, &images[0]).await, (800.0, 200.0), "{text}");
    let most = inspect(
        &tools,
        &images[0],
        "return pixels.reduce((most, v, at) => at % 4 === 3 ? most : Math.max(most, v), 0);",
    )
    .await;
    assert!(most.as_f64().unwrap() <= 8.0, "{most}");
    assert!(text.contains("4.00 times"), "{text}");
    assert!(text.contains("x = 48 + a / 4.00"), "{text}");

    let error = look(
        &tools,
        "browser_zoom",
        json!({"region": [1300, 0, 1400, 100]}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("outside the image"), "{error}");
}

#[tokio::test]
async fn the_largest_window_makes_an_image_within_the_limits() {
    let Some((tools, _grant, _dir)) = on_page(NOISE, 3200, 2000, 1).await else {
        return;
    };
    for (name, arguments) in [
        ("browser_screenshot", json!({})),
        ("browser_zoom", json!({"region": [0, 0, 600, 600]})),
    ] {
        let (_, images) = look(&tools, name, arguments).await.unwrap();
        let (width, height) = size(&tools, &images[0]).await;
        assert!(width.max(height) <= MAX_SIDE, "{name}: {width} by {height}");
        assert!(width * height <= MAX_PIXELS, "{name}: {width} by {height}");
        let data = images[0].data_url().split(',').nth(1).unwrap();
        assert!(data.len() <= MAX_TOOL_IMAGE_CHARS, "{name}: {}", data.len());
    }
}

#[test]
fn a_picture_of_the_page_never_asks_and_a_bad_region_is_refused_first() {
    let tools = tools_without_browser();
    assert!(!tools.check("browser_screenshot", "{}").unwrap().ask);
    let zoom = json!({"region": [0, 0, 100, 100]}).to_string();
    assert!(!tools.check("browser_zoom", &zoom).unwrap().ask);
    assert!(tools.check("browser_zoom", "{}").is_err());
}
