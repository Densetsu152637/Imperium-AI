//! iOS: the token is a Keychain item that stays on this device: it is not synchronised, not
//! restored to another device from a backup, and readable once the device has been unlocked after
//! a start (so the link can come back while the screen is locked).

/// The Keychain attributes a token's item must have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemAttributes {
    /// The stored form of the item's accessibility (`kSecAttrAccessible`).
    pub accessible: &'static str,
    /// `kSecAttrSynchronizable`: whether iCloud Keychain copies the item to other devices.
    pub synchronizable: bool,
}

/// `cku` is how the Keychain stores `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`.
pub const TOKEN_ITEM: ItemAttributes = ItemAttributes {
    accessible: "cku",
    synchronizable: false,
};

impl ItemAttributes {
    /// Whether an item read back from the Keychain has these attributes. `accessible` is what it
    /// was stored with; `None` when no item with the wanted `synchronizable` was found.
    pub fn hold_for(self, accessible: Option<&str>) -> bool {
        accessible == Some(self.accessible)
    }
}

#[cfg(target_os = "ios")]
pub use keychain::KeychainCredential;

#[cfg(target_os = "ios")]
mod keychain {
    use imperium_phone_link::{Credential, CredentialError, Token};
    use security_framework::access_control::{ProtectionMode, SecAccessControl};
    use security_framework::base::Error;
    use security_framework::item::{ItemClass, ItemSearchOptions};
    use security_framework::passwords::{
        PasswordOptions, delete_generic_password_options, generic_password,
        set_generic_password_options,
    };

    use super::TOKEN_ITEM;

    const SERVICE: &str = "io.github.densetsu152637.imperium.phone.device-token";
    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    pub struct KeychainCredential;

    fn failed(what: &str, error: &Error) -> CredentialError {
        CredentialError(format!(
            "the Keychain could not {what} this key (status {})",
            error.code()
        ))
    }

    fn item(computer: &str) -> PasswordOptions {
        let mut options = PasswordOptions::new_generic_password(SERVICE, computer);
        options.set_access_synchronized(Some(TOKEN_ITEM.synchronizable));
        options
    }

    /// The stored accessibility of the item, looking only among items as synchronisable as asked.
    fn stored_accessibility(computer: &str) -> Option<String> {
        let found = ItemSearchOptions::new()
            .class(ItemClass::generic_password())
            .service(SERVICE)
            .account(computer)
            .cloud_sync(Some(TOKEN_ITEM.synchronizable))
            .load_attributes(true)
            .limit(1)
            .search()
            .ok()?;
        found.first()?.simplify_dict()?.remove("pdmn")
    }

    impl Credential for KeychainCredential {
        /// Writes a new item and reads its attributes back: one that is not bound to this device
        /// is deleted and reported, never kept.
        fn store(&self, computer: &str, token: Token) -> Result<(), CredentialError> {
            self.delete(computer)?;
            let access = SecAccessControl::create_with_protection(
                Some(ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly),
                0,
            )
            .map_err(|error| failed("protect", &error))?;
            let mut options = item(computer);
            options.set_access_control(access);
            set_generic_password_options(token.expose().as_bytes(), options)
                .map_err(|error| failed("save", &error))?;
            if TOKEN_ITEM.hold_for(stored_accessibility(computer).as_deref()) {
                return Ok(());
            }
            self.delete(computer)?;
            Err(CredentialError(
                "the Keychain did not keep this key on this device only".into(),
            ))
        }

        fn load(&self, computer: &str) -> Result<Option<Token>, CredentialError> {
            match generic_password(item(computer)) {
                Ok(bytes) => String::from_utf8(bytes)
                    .map(|token| Some(Token::new(token)))
                    .map_err(|_| CredentialError("the key in the Keychain is damaged".into())),
                Err(error) if error.code() == NOT_FOUND => Ok(None),
                Err(error) => Err(failed("read", &error)),
            }
        }

        fn delete(&self, computer: &str) -> Result<(), CredentialError> {
            match delete_generic_password_options(item(computer)) {
                Ok(()) => Ok(()),
                Err(error) if error.code() == NOT_FOUND => Ok(()),
                Err(error) => Err(failed("delete", &error)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `store` writes the item with these attributes and reads them back against them, so a
    /// change here changes what the app accepts.
    #[test]
    fn a_token_stays_on_this_device_and_is_readable_after_the_first_unlock() {
        assert_eq!(
            TOKEN_ITEM,
            ItemAttributes {
                accessible: "cku",
                synchronizable: false
            }
        );
        assert!(TOKEN_ITEM.hold_for(Some("cku")));
        // After first unlock but not bound to the device, when unlocked, always, and not found.
        for other in [Some("ck"), Some("ak"), Some("aku"), Some("dk"), None] {
            assert!(!TOKEN_ITEM.hold_for(other), "{other:?}");
        }
    }

    /// The call site is compiled for iOS only, so its use of the attributes is checked as text.
    #[test]
    fn the_item_is_written_with_those_attributes() {
        let source = include_str!("ios.rs").split("#[cfg(test)]").next().unwrap();
        let store = source.split("fn store(").nth(1).unwrap();
        let store = store.split("fn load(").next().unwrap();
        for step in [
            "ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly",
            "item(computer)",
            "set_access_control(access)",
            "TOKEN_ITEM.hold_for(stored_accessibility(computer)",
        ] {
            assert!(store.contains(step), "{step}");
        }
        assert!(source.contains("set_access_synchronized(Some(TOKEN_ITEM.synchronizable))"));
    }
}
