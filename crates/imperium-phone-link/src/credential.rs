use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

/// A device token. It has no `Display`, no serialisation and a redacted `Debug`, so it cannot
/// reach a log or an error string by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    pub fn new(value: impl Into<String>) -> Self {
        Token(value.into())
    }

    /// The token's text, for the one place that writes it to the computer.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct CredentialError(pub String);

/// Where a device keeps one token per paired computer. The phone app implements it over the
/// platform's keychain or keystore; [`MemoryCredential`] is for tests.
pub trait Credential: Send + Sync {
    fn store(&self, computer: &str, token: Token) -> Result<(), CredentialError>;
    fn load(&self, computer: &str) -> Result<Option<Token>, CredentialError>;
    fn delete(&self, computer: &str) -> Result<(), CredentialError>;
}

/// A [`Credential`] that keeps tokens in memory only.
#[derive(Debug, Default)]
pub struct MemoryCredential {
    tokens: Mutex<HashMap<String, Token>>,
}

impl MemoryCredential {
    pub fn new() -> Self {
        Self::default()
    }

    fn tokens(&self) -> std::sync::MutexGuard<'_, HashMap<String, Token>> {
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Credential for MemoryCredential {
    fn store(&self, computer: &str, token: Token) -> Result<(), CredentialError> {
        self.tokens().insert(computer.to_string(), token);
        Ok(())
    }

    fn load(&self, computer: &str) -> Result<Option<Token>, CredentialError> {
        Ok(self.tokens().get(computer).cloned())
    }

    fn delete(&self, computer: &str) -> Result<(), CredentialError> {
        self.tokens().remove(computer);
        Ok(())
    }
}
