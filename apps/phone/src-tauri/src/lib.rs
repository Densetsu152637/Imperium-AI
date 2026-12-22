//! The Imperium phone app's native shell (node PH/2): a Tauri 2 mobile project whose web view
//! shows the React page. The page reaches this Rust core only through the commands listed in
//! `build.rs`; the core will own the daemon connection and the device token (plan D2), so the
//! page's CSP allows no network origin.

/// The line the smoke jobs wait for in logcat (Android) and in the simulator's unified log (iOS,
/// where Tauri redirects stderr to os_log).
pub const READY_LINE: &str = "IMPERIUM_PHONE_READY";

/// Written once the page has rendered and called `app_ready`.
fn announce(line: &str) {
    #[cfg(target_os = "android")]
    log::info!("{line}");
    #[cfg(not(target_os = "android"))]
    eprintln!("{line}");
}

/// The page calls this after its first render.
#[tauri::command]
fn app_ready() {
    announce(READY_LINE);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("ImperiumPhone"),
    );

    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![app_ready])
        .run(tauri::generate_context!())
        .expect("the Imperium phone app failed to start");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ready_line_is_the_one_the_smoke_scripts_wait_for() {
        let android = include_str!("../../test/ci/android-smoke.sh");
        let ios = include_str!("../../test/ci/ios-smoke.sh");
        assert!(android.contains(READY_LINE));
        assert!(ios.contains(READY_LINE));
    }
}
