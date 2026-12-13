// No commands are exposed to the web view: only the app's Rust core calls this plugin (D2).
const COMMANDS: &[&str] = &[];

fn main() {
    tauri_plugin::Builder::new(COMMANDS)
        .android_path("android")
        .build();
}
