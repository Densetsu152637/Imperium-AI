//! PH/0 throwaway spike: the app's Rust core. The page (React, under D2's CSP) calls `ping` and
//! then `run_selftest`; the core runs items (c) to (f) natively and writes the results where CI
//! can read them (`<app data dir>/ph0-results.json` and a `PH0RESULT` log line).

mod credential;

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, Runtime};

const RESULTS_FILE: &str = "ph0-results.json";

/// (b) The simplest round trip from the page into Rust.
#[tauri::command]
fn ping(msg: String) -> String {
    format!("pong:{msg}")
}

/// What the page observed about itself.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageReport {
    rendered: bool,
    user_agent: String,
    location: String,
    ping_reply: String,
    /// `securitypolicyviolation` events: `directive blockedURI`.
    csp_violations: Vec<String>,
    fetch_blocked: bool,
    ws_blocked: bool,
}

#[tauri::command]
async fn run_selftest(app: AppHandle, page: PageReport) -> Result<Value, String> {
    let a = json!({
        "pass": page.rendered,
        "user_agent": page.user_agent,
        "location": page.location,
    });

    let saw = |needle: &str| page.csp_violations.iter().any(|v| v.contains(needle));
    let fetch_by_csp = page.fetch_blocked && saw("example.com");
    let ws_by_csp = page.ws_blocked && saw("8443");
    let b = json!({
        "pass": page.ping_reply == "pong:ph0" && fetch_by_csp && ws_by_csp,
        "ping_reply": page.ping_reply,
        "fetch_blocked_by_csp": fetch_by_csp,
        "ws_blocked_by_csp": ws_by_csp,
        "csp_violations": page.csp_violations,
        "csp": app.config().app.security.csp.as_ref().map(ToString::to_string),
    });

    let c = wss_pin_probe().await;
    let d = credential::roundtrip(&app);
    let e = plugins_runtime(&app);
    let f = json!({
        "pass": true,
        "provider": ph0_core::PROVIDER_NAME,
        "target_arch": std::env::consts::ARCH,
        "target_os": std::env::consts::OS,
    });

    let results = json!({
        "stage": "complete",
        "platform": std::env::consts::OS,
        "a_render": a,
        "b_command_csp": b,
        "c_wss_pin": c,
        "d_credential": d,
        "e_plugins": e,
        "f_crypto": f,
    });
    write_results(&app, &results);
    Ok(results)
}

/// (c) Pinned TLS 1.3 WSS to the CI job's self-signed server: right pin echoes, a wrong pin is
/// `PinMismatch`, and the impostor (same certificate, another key) fails the signature check.
async fn wss_pin_probe() -> Value {
    let Some(pin) = option_env!("PH0_PIN") else {
        return json!({"pass": false, "error": "built without PH0_PIN"});
    };
    let host = option_env!("PH0_HOST").unwrap_or("127.0.0.1");
    let good: u16 = option_env!("PH0_GOOD_PORT").and_then(|p| p.parse().ok()).unwrap_or(8443);
    let bad: u16 = option_env!("PH0_IMPOSTOR_PORT").and_then(|p| p.parse().ok()).unwrap_or(8444);
    let t = Duration::from_secs(20);

    let right = ph0_core::probe(host, good, pin, t).await;
    let mut wrong_pin = pin.as_bytes().to_vec();
    wrong_pin[0] = if wrong_pin[0] == b'0' { b'1' } else { b'0' };
    let wrong_pin = String::from_utf8(wrong_pin).unwrap_or_default();
    let wrong = ph0_core::probe(host, good, &wrong_pin, t).await;
    let impostor = ph0_core::probe(host, bad, pin, t).await;

    let right_ok = matches!(&right, Ok(ok) if ok.tls_version == "Some(TLSv1_3)" && ok.echo == "ph0-echo");
    let wrong_ok = matches!(&wrong, Err(ph0_core::LinkError::PinMismatch));
    let impostor_ok = matches!(&impostor, Err(ph0_core::LinkError::Tls(_)));
    json!({
        "pass": right_ok && wrong_ok && impostor_ok,
        "server": format!("{host}:{good}"),
        "pin": pin,
        "right_pin": match &right {
            Ok(ok) => json!({"ok": true, "tls_version": ok.tls_version, "cipher_suite": ok.cipher_suite, "echo": ok.echo}),
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        },
        "wrong_pin": format!("{wrong:?}"),
        "impostor_same_cert_other_key": format!("{impostor:?}"),
    })
}

/// (e) Runtime evidence that the three plugins loaded their native halves.
fn plugins_runtime<R: Runtime>(app: &AppHandle<R>) -> Value {
    use tauri_plugin_notification::NotificationExt;
    let notification = app.notification().permission_state().map(|s| format!("{s:?}"));
    #[cfg(mobile)]
    {
        use tauri_plugin_barcode_scanner::BarcodeScanner;
        use tauri_plugin_biometric::BiometricExt;
        let barcode = app.try_state::<BarcodeScanner<R>>().is_some();
        let biometric = app.biometric().status().map(|s| format!("{s:?}"));
        json!({
            "pass": notification.is_ok() && barcode && biometric.is_ok(),
            "notification_permission_state": format!("{notification:?}"),
            "barcode_scanner_registered": barcode,
            "biometric_status": format!("{biometric:?}"),
        })
    }
    #[cfg(not(mobile))]
    {
        json!({
            "pass": false,
            "notification_permission_state": format!("{notification:?}"),
            "note": "barcode-scanner and biometric are mobile-only",
        })
    }
}

fn write_results<R: Runtime>(app: &AppHandle<R>, v: &Value) {
    let line = v.to_string();
    #[cfg(target_os = "android")]
    log::info!("PH0RESULT {line}");
    #[cfg(not(target_os = "android"))]
    println!("PH0RESULT {line}");
    match app.path().app_data_dir() {
        Ok(dir) => {
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(RESULTS_FILE);
            match std::fs::write(&path, &line) {
                Ok(()) => log_line(&format!("PH0 wrote {}", path.display())),
                Err(e) => log_line(&format!("PH0 write {} failed: {e}", path.display())),
            }
        }
        Err(e) => log_line(&format!("PH0 no app data dir: {e}")),
    }
}

fn log_line(s: &str) {
    #[cfg(target_os = "android")]
    log::info!("{s}");
    #[cfg(not(target_os = "android"))]
    println!("{s}");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("PH0"),
    );

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_securestore::init());
    #[cfg(mobile)]
    let builder = builder
        .plugin(tauri_plugin_barcode_scanner::init())
        .plugin(tauri_plugin_biometric::init());

    builder
        .setup(|app| {
            // Marks that the Rust core started even if the page never calls back.
            write_results(
                app.handle(),
                &json!({"stage": "core-started", "provider": ph0_core::PROVIDER_NAME}),
            );
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![ping, run_selftest])
        .run(tauri::generate_context!())
        .expect("error while running the PH/0 spike");
}
