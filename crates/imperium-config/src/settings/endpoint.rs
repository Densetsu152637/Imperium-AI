use super::*;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct EndpointSettings {
    /// Base URL ending before `/chat/completions`, for example `https://openrouter.ai/api/v1`.
    /// Required, except on the `imperium` endpoint, which defaults to the built-in Imperium Cloud
    /// host (and sends its key to no other).
    #[serde(default)]
    pub base_url: String,
    /// Keychain secret holding the API key, written as `api_key = { secret = "name" }`.
    #[serde(default)]
    pub api_key: Option<SecretRef>,
    /// Prices per model id, for cost accounting. Models without prices report no cost.
    #[serde(default)]
    pub pricing: BTreeMap<String, Pricing>,
    /// The API the endpoint speaks, naming its model client: `openai` (OpenAI-compatible Chat
    /// Completions, the default), `llamacpp` (the same, with llama.cpp's tokenizer) or
    /// `imperium` (the Imperium Cloud gateway, only as the endpoint `imperium`).
    #[serde(default = "default_endpoint_kind")]
    pub kind: String,
}

fn default_endpoint_kind() -> String {
    "openai".into()
}

/// A reference to a keychain secret by name. A configuration file's reference is read by the
/// name's form alone, so one naming one of Imperium's own secrets still loads, to be left out with
/// a warning ([`Settings::drop_foreign_secret_references`]) rather than stop the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SecretRef {
    #[serde(deserialize_with = "crate::secrets::deserialize_stored")]
    pub secret: SecretName,
}
