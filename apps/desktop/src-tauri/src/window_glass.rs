//! Native window glass: the operating system's own translucent material behind the interface
//! (Acrylic, else Mica, on Windows 11; vibrancy on macOS), so the desktop shows, blurred, through
//! the window. The interface asks for it once it has painted (`window_glass`), and paints its own
//! tint over it, so the window is never bare glass: it opens solid, in the palette's background
//! (`paint_background`), and becomes glass when the page is ready. Anywhere the effect is not to
//! be had (Linux, an older Windows, a detached panel's window, a failure) the window stays solid,
//! and the command says so, which is what the interface goes by.

use tauri::window::{Color, Effect, EffectState, EffectsBuilder};

/// The first Windows 11 build: Mica needs it, and Acrylic is only dependable from it.
const WINDOWS_11_BUILD: u32 = 22_000;

/// Whether a Windows build (the kernel version's text, such as `"22631"`) has the effects.
fn windows_build_has_glass(build: Option<&str>) -> bool {
    build
        .and_then(|text| text.trim().parse::<u32>().ok())
        .is_some_and(|number| number >= WINDOWS_11_BUILD)
}

/// Whether this machine can draw the window as glass.
fn supported() -> bool {
    if cfg!(target_os = "macos") {
        true
    } else if cfg!(target_os = "windows") {
        windows_build_has_glass(sysinfo::System::kernel_version().as_deref())
    } else {
        false
    }
}

/// Turns the window's native effect on or off; returns whether it is on afterwards. Off, and
/// after any failure, the window is solid again in the saved palette's background.
pub fn apply(window: &tauri::WebviewWindow, enabled: bool) -> bool {
    if enabled && supported() {
        // In order of preference; each platform takes the first it has.
        let effects = EffectsBuilder::new()
            .effects([Effect::Acrylic, Effect::Mica, Effect::UnderWindowBackground])
            .state(EffectState::Active)
            .build();
        // Nothing is painted under the page: the window layer stops filling its background, and
        // the webview's own becomes clear, so the material shows wherever the page is not opaque.
        let webview: &tauri::Webview = window.as_ref();
        let on = window.set_effects(effects).is_ok()
            && webview.window().set_background_color(None).is_ok()
            && webview
                .set_background_color(Some(Color(0, 0, 0, 0)))
                .is_ok();
        if on {
            return true;
        }
    }
    let _ = window.set_effects(None);
    crate::paint_background(window);
    false
}

/// From the interface: draw this window as glass (`enabled`) or solid. Only the main window may
/// be glass; a detached panel's window is always solid. Returns whether the effect is on.
#[tauri::command]
pub fn window_glass(window: tauri::WebviewWindow, enabled: bool) -> bool {
    window.label() == "main" && apply(&window, enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_11_builds_have_glass() {
        assert!(windows_build_has_glass(Some("22000")));
        assert!(windows_build_has_glass(Some("26300")));
        assert!(windows_build_has_glass(Some(" 22631\n")));
        assert!(!windows_build_has_glass(Some("19045")), "Windows 10");
        assert!(
            !windows_build_has_glass(Some("6.1.7601")),
            "not a build number"
        );
        assert!(!windows_build_has_glass(Some("")));
        assert!(!windows_build_has_glass(None));
    }
}
