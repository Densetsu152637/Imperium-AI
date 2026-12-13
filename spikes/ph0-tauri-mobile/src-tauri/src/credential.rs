//! (d) Candidate credential stores, exercised from the Rust core only (D2: the page never sees
//! the secret).
//!
//! - iOS: candidate A is `keyring` as-is; candidate B is Security.framework from Rust with D3's
//!   attributes (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, not synchronizable). Both
//!   items' stored attributes are read back from the Keychain (`pdmn`, and a search restricted
//!   to non-synchronizable items) so the report shows what each candidate really wrote.
//! - Android: the Kotlin `securestore` plugin (AES-256-GCM key inside AndroidKeyStore).

use serde_json::{Value, json};
use tauri::{AppHandle, Runtime};

#[cfg(target_os = "android")]
pub fn roundtrip<R: Runtime>(app: &AppHandle<R>) -> Value {
    use tauri_plugin_securestore::SecureStoreExt;
    let secret = "ph0-secret-android";
    match app.securestore().roundtrip("ph0-spike-key", secret) {
        Ok(r) => json!({
            "pass": r.value == secret && r.ciphertext_len > 0,
            "store": "android-keystore-aes-gcm (Kotlin plugin)",
            "read_back_matches": r.value == secret,
            "ciphertext_len": r.ciphertext_len,
            "security_level": r.security_level,
            "inside_secure_hardware": r.inside_secure_hardware,
        }),
        Err(e) => json!({"pass": false, "store": "android-keystore-aes-gcm (Kotlin plugin)", "error": e}),
    }
}

#[cfg(target_os = "ios")]
pub fn roundtrip<R: Runtime>(_app: &AppHandle<R>) -> Value {
    let b = ios::security_framework_candidate();
    let a = ios::keyring_candidate();
    json!({
        "pass": b["pass"].as_bool().unwrap_or(false),
        "store": "ios-keychain via security-framework (Rust)",
        "security_framework": b,
        "keyring": a,
    })
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn roundtrip<R: Runtime>(_app: &AppHandle<R>) -> Value {
    json!({"pass": false, "note": "credential stores are exercised on Android and iOS only"})
}

#[cfg(target_os = "ios")]
mod ios {
    use std::collections::HashMap;

    use security_framework::access_control::{ProtectionMode, SecAccessControl};
    use security_framework::item::{ItemClass, ItemSearchOptions};
    use security_framework::passwords::{
        PasswordOptions, generic_password, set_generic_password_options,
    };
    use serde_json::{Value, json};

    const SERVICE: &str = "io.github.densetsu152637.imperium.ph0spike";
    /// `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` as stored in the `pdmn` attribute.
    const PDMN_AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY: &str = "cku";

    fn delete_any(account: &str) {
        let _ = ItemSearchOptions::new()
            .class(ItemClass::generic_password())
            .service(SERVICE)
            .account(account)
            .cloud_sync(None)
            .delete();
    }

    /// The item's attributes when searching only non-synchronizable items (`None` if not found).
    fn attributes_if_not_synced(account: &str) -> Option<HashMap<String, String>> {
        let found = ItemSearchOptions::new()
            .class(ItemClass::generic_password())
            .service(SERVICE)
            .account(account)
            .cloud_sync(Some(false))
            .load_attributes(true)
            .limit(1)
            .search()
            .ok()?;
        found.first()?.simplify_dict()
    }

    fn attrs_json(account: &str) -> Value {
        match attributes_if_not_synced(account) {
            Some(a) => json!({
                "found_as_not_synchronizable": true,
                "pdmn": a.get("pdmn"),
                "this_device_only_after_first_unlock": a.get("pdmn").map(String::as_str) == Some(PDMN_AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY),
            }),
            None => json!({"found_as_not_synchronizable": false}),
        }
    }

    pub fn security_framework_candidate() -> Value {
        let account = "ph0-sf";
        let secret = "ph0-secret-ios-sf";
        delete_any(account);
        let write = (|| -> Result<(), String> {
            let mut opts = PasswordOptions::new_generic_password(SERVICE, account);
            let ac = SecAccessControl::create_with_protection(
                Some(ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly),
                0,
            )
            .map_err(|e| e.to_string())?;
            opts.set_access_control(ac);
            opts.set_access_synchronized(Some(false));
            set_generic_password_options(secret.as_bytes(), opts).map_err(|e| e.to_string())
        })();
        let read = generic_password(PasswordOptions::new_generic_password(SERVICE, account))
            .map(|v| String::from_utf8_lossy(&v).into_owned())
            .map_err(|e| e.to_string());
        let attrs = attrs_json(account);
        let pass = write.is_ok()
            && read.as_deref() == Ok(secret)
            && attrs["this_device_only_after_first_unlock"].as_bool() == Some(true);
        json!({
            "pass": pass,
            "write": format!("{write:?}"),
            "read_back_matches": read.as_deref() == Ok(secret),
            "read_error": read.err(),
            "attributes": attrs,
        })
    }

    pub fn keyring_candidate() -> Value {
        let account = "ph0-keyring";
        let secret = "ph0-secret-ios-keyring";
        delete_any(account);
        let entry = match keyring::Entry::new(SERVICE, account) {
            Ok(e) => e,
            Err(e) => return json!({"pass": false, "error": e.to_string()}),
        };
        let write = entry.set_password(secret).map_err(|e| e.to_string());
        let read = entry.get_password().map_err(|e| e.to_string());
        let attrs = attrs_json(account);
        let attrs_ok = attrs["this_device_only_after_first_unlock"].as_bool() == Some(true);
        json!({
            "roundtrip_ok": write.is_ok() && read.as_deref() == Ok(secret),
            "required_attributes_set": attrs_ok,
            "attributes": attrs,
            "api_note": "keyring 3.6.3's iOS store calls set_generic_password(service, account, pw) and exposes no accessibility or synchronizable option",
        })
    }
}
