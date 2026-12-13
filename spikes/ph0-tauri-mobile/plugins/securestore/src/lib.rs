//! PH/0 spike: an Android Keystore-wrapped secret store. The Kotlin side generates an AES-256-GCM
//! key inside AndroidKeyStore, encrypts the secret with it, keeps only the ciphertext in app-private
//! preferences, then reads and decrypts it back. Only Rust calls it; the web view cannot.

use serde::{Deserialize, Serialize};
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{Manager, Runtime};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundtripReport {
    pub value: String,
    pub ciphertext_len: i64,
    /// `KeyInfo.getSecurityLevel()` on API 31+: 0 software, 1 TEE, 2 StrongBox, -1 unknown secure
    /// (this plugin also reports -2 below API 31).
    pub security_level: i64,
    pub inside_secure_hardware: bool,
}

#[derive(Serialize)]
struct RoundtripArgs<'a> {
    alias: &'a str,
    secret: &'a str,
}

pub struct SecureStore<R: Runtime> {
    #[cfg(target_os = "android")]
    handle: tauri::plugin::PluginHandle<R>,
    #[cfg(not(target_os = "android"))]
    _r: std::marker::PhantomData<fn() -> R>,
}

impl<R: Runtime> SecureStore<R> {
    /// Store `secret` under `alias`, read it back, and report what the Keystore says about the key.
    pub fn roundtrip(&self, alias: &str, secret: &str) -> Result<RoundtripReport, String> {
        #[cfg(target_os = "android")]
        {
            self.handle
                .run_mobile_plugin::<RoundtripReport>("roundtrip", RoundtripArgs { alias, secret })
                .map_err(|e| e.to_string())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = RoundtripArgs { alias, secret };
            Err("securestore: Android only".into())
        }
    }
}

pub trait SecureStoreExt<R: Runtime> {
    fn securestore(&self) -> &SecureStore<R>;
}

impl<R: Runtime, T: Manager<R>> SecureStoreExt<R> for T {
    fn securestore(&self) -> &SecureStore<R> {
        self.state::<SecureStore<R>>().inner()
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("securestore")
        .setup(|app, api| {
            #[cfg(target_os = "android")]
            let store = SecureStore {
                handle: api.register_android_plugin("app.tauri.securestore", "SecureStorePlugin")?,
            };
            #[cfg(not(target_os = "android"))]
            let store = {
                let _ = api;
                SecureStore::<R> { _r: std::marker::PhantomData }
            };
            app.manage(store);
            Ok(())
        })
        .build()
}
