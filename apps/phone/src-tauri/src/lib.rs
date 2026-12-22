//! The Imperium phone app's native side: a Tauri 2 mobile project whose web view shows the React
//! page. This Rust core owns the connections to the paired computers and the device tokens; the
//! page reaches it only through the commands listed in `build.rs`, and its CSP allows no network
//! origin. The commands here only pass their arguments on:
//!
//! - `bridge`: the command layer, one link per paired computer, tested without Tauri;
//! - `pairing`: what the user entered to pair, and the pinned TLS behind the bridge;
//! - `computers`: the list of paired computers;
//! - `credential`: the device tokens, in the Android Keystore and the iOS Keychain;
//! - `links`: links open in the system browser, never in the web view.

mod bridge;
mod computers;
mod credential;
#[cfg(feature = "e2e")]
mod e2e;
mod links;
mod pairing;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use imperium_phone_link::Credential;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::plugin::{PluginApi, TauriPlugin};
use tauri::{AppHandle, Manager, State, Wry};

use bridge::{Bridge, BridgeError, BridgeEvent, ComputerView};
use computers::ComputerStore;
use pairing::{PairingEntry, PinnedDialer};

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

/// The Unix time, which a pairing link's expiry is checked against.
fn now() -> u64 {
    // A clock before 1970 reads as the end of time, so every link has expired.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |since| since.as_secs())
}

// The commands are async so that they run off the main thread: the Android credential store
// answers on that thread, and a command waiting on it there would wait for itself.

/// The paired computers and where their links stand.
#[tauri::command]
async fn computers(bridge: State<'_, Bridge>) -> Result<Vec<ComputerView>, BridgeError> {
    Ok(bridge.computers())
}

/// Pairs with a computer from a link or typed details, as the phone named `device`.
#[tauri::command]
async fn pair(
    bridge: State<'_, Bridge>,
    entry: PairingEntry,
    device: String,
) -> Result<ComputerView, BridgeError> {
    bridge.pair(entry, &device, now()).await
}

/// Forgets a computer and deletes its token.
#[tauri::command]
async fn unpair(bridge: State<'_, Bridge>, computer: String) -> Result<(), BridgeError> {
    bridge.unpair(&computer)
}

/// Tries a computer again now.
#[tauri::command]
async fn reconnect(bridge: State<'_, Bridge>, computer: String) -> Result<(), BridgeError> {
    bridge.reconnect(&computer)
}

/// Calls a method on a computer.
#[tauri::command]
async fn rpc_call(
    bridge: State<'_, Bridge>,
    computer: String,
    method: String,
    params: Value,
) -> Result<Value, BridgeError> {
    bridge.call(&computer, method, params).await
}

/// Sends every computer's notifications and link changes to `events`, replacing any earlier
/// subscription, and starts the links.
#[tauri::command]
async fn rpc_subscribe(
    bridge: State<'_, Bridge>,
    events: Channel<BridgeEvent>,
) -> Result<(), BridgeError> {
    bridge.subscribe(Box::new(move |event| {
        // A page that is gone needs no events; its successor subscribes again.
        let _ = events.send(event);
    }));
    Ok(())
}

/// Opens a web address in the system browser.
#[tauri::command]
async fn open_link(app: AppHandle, url: String) -> Result<(), BridgeError> {
    links::open(&app, &url)
}

#[cfg(target_os = "android")]
fn credentials(api: PluginApi<Wry, ()>) -> Result<Arc<dyn Credential>, Box<dyn std::error::Error>> {
    Ok(Arc::new(credential::android::KeystoreCredential::register(
        api,
    )?))
}

#[cfg(target_os = "ios")]
fn credentials(
    _api: PluginApi<Wry, ()>,
) -> Result<Arc<dyn Credential>, Box<dyn std::error::Error>> {
    Ok(Arc::new(credential::ios::KeychainCredential))
}

/// The desktop build only serves checks and tests: its tokens are gone when it closes.
#[cfg(desktop)]
fn credentials(
    _api: PluginApi<Wry, ()>,
) -> Result<Arc<dyn Credential>, Box<dyn std::error::Error>> {
    Ok(Arc::new(imperium_phone_link::MemoryCredential::new()))
}

/// Makes the bridge, before any window exists that could call it, and keeps the web view on the
/// app's own page.
fn shell() -> TauriPlugin<Wry> {
    tauri::plugin::Builder::new("phone-shell")
        .on_navigation(|_, url| links::may_load(url))
        .setup(|app, api| {
            let computers = ComputerStore::open(&app.path().app_data_dir()?)?;
            app.manage(Bridge::new(
                Arc::new(PinnedDialer),
                credentials(api)?,
                computers,
            ));
            Ok(())
        })
        .build()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("ImperiumPhone"),
    );

    let builder = tauri::Builder::default().plugin(shell());
    #[cfg(mobile)]
    let builder = builder.plugin(
        tauri_plugin_opener::Builder::new()
            .open_js_links_on_click(false)
            .build(),
    );
    #[cfg(feature = "e2e")]
    let builder = builder.setup(|app| {
        e2e::start(app.handle().clone());
        Ok(())
    });
    builder
        .invoke_handler(tauri::generate_handler![
            app_ready,
            computers,
            open_link,
            pair,
            reconnect,
            rpc_call,
            rpc_subscribe,
            unpair
        ])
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
