//! Bakes the CI test server's pin into the app. The environment variable wins when the build sees
//! it (Android: the Tauri CLI runs cargo directly); otherwise the pin comes from the server's own
//! `ci-out/server.json`, because on iOS cargo runs under xcodebuild, which did not pass the CI
//! step's environment through (run 49093719646).

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=PH0_PIN");
    let server_json = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"))
        .join("../ci-out/server.json");
    println!("cargo:rerun-if-changed={}", server_json.display());

    let from_env = std::env::var("PH0_PIN").ok().filter(|p| !p.is_empty());
    let from_file = std::fs::read_to_string(&server_json)
        .ok()
        .and_then(|s| pin_field(&s));
    match from_env.or(from_file) {
        Some(pin) => {
            println!("cargo:rustc-env=PH0_PIN={pin}");
            println!("cargo:warning=PH0_PIN baked in: {pin}");
        }
        None => println!("cargo:warning=no PH0_PIN: (c) will report 'built without PH0_PIN'"),
    }

    tauri_build::build();
}

/// The `"pin":"<64 hex>"` value from server.json, without a JSON dependency.
fn pin_field(json: &str) -> Option<String> {
    let rest = &json[json.find("\"pin\"")? + 5..];
    let rest = &rest[rest.find('"')? + 1..];
    let pin = &rest[..rest.find('"')?];
    (pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit())).then(|| pin.to_string())
}
