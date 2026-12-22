//! Android: the token is encrypted with a key made inside the Android Keystore, which never
//! leaves it; only the ciphertext is stored, in the app's private preferences (`TokenStore.kt`).
//! The Kotlin side is a plugin without permissions: only this module calls it, never the page.

use imperium_phone_link::{Credential, CredentialError, Token};
use serde::{Deserialize, Serialize};
use tauri::Runtime;
use tauri::plugin::{PluginApi, PluginHandle};

const PACKAGE: &str = "io.github.densetsu152637.imperium.phone";
const CLASS: &str = "TokenStore";

pub struct KeystoreCredential<R: Runtime>(PluginHandle<R>);

#[derive(Serialize)]
struct Save<'a> {
    computer: &'a str,
    token: &'a str,
}

#[derive(Serialize)]
struct Named<'a> {
    computer: &'a str,
}

#[derive(Deserialize)]
struct Loaded {
    token: Option<String>,
}

/// The reason the platform gave is left out: it could repeat what it was given.
fn failed(what: &str) -> CredentialError {
    CredentialError(format!("the Android Keystore could not {what} this key"))
}

impl<R: Runtime> KeystoreCredential<R> {
    /// Loads the Kotlin side. Called while the shell plugin is set up.
    pub fn register<C: serde::de::DeserializeOwned>(
        api: PluginApi<R, C>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(KeystoreCredential(
            api.register_android_plugin(PACKAGE, CLASS)?,
        ))
    }
}

impl<R: Runtime> Credential for KeystoreCredential<R> {
    fn store(&self, computer: &str, token: Token) -> Result<(), CredentialError> {
        let save = Save {
            computer,
            token: token.expose(),
        };
        self.0
            .run_mobile_plugin::<()>("save", save)
            .map_err(|_| failed("save"))
    }

    fn load(&self, computer: &str) -> Result<Option<Token>, CredentialError> {
        self.0
            .run_mobile_plugin::<Loaded>("load", Named { computer })
            .map(|loaded| loaded.token.map(Token::new))
            .map_err(|_| failed("read"))
    }

    fn delete(&self, computer: &str) -> Result<(), CredentialError> {
        self.0
            .run_mobile_plugin::<()>("remove", Named { computer })
            .map_err(|_| failed("delete"))
    }
}
