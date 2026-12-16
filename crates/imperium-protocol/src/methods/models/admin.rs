use super::*;

/// `models.add_folder`: adds a folder to `models.folders` in the user's config file and scans
/// the model folders again at once (no restart). Returns the new listing.
#[derive(Debug)]
pub struct ModelFolderAdd;

impl Method for ModelFolderAdd {
    const NAME: &'static str = "models.add_folder";
    type Params = ModelFolderParams;
    type Result = LocalModelListResult;
}

/// `models.remove_folder`: removes a folder from `models.folders` and scans again. Nothing in
/// the folder is touched.
#[derive(Debug)]
pub struct ModelFolderRemove;

impl Method for ModelFolderRemove {
    const NAME: &'static str = "models.remove_folder";
    type Params = ModelFolderParams;
    type Result = LocalModelListResult;
}

/// `models.rescan`: scans the model folders (`models.folders` and the download folder) again
/// and says what was found. Nothing is turned on or started: with local models off
/// (`models.local.enabled`) the models are listed as off.
#[derive(Debug)]
pub struct ModelRescan;

impl Method for ModelRescan {
    const NAME: &'static str = "models.rescan";
    type Params = ModelRescanParams;
    type Result = ModelRescanResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelRescanParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelRescanResult {
    /// The listing after the scan, as `models.local` gives it.
    pub listing: LocalModelListResult,
    /// How many models the scan found.
    pub found: u32,
    /// Ids of models the scan found that the listing did not have before.
    pub added: Vec<String>,
    /// Ids of models the listing had before that the scan no longer finds.
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelFolderParams {
    /// An absolute path to a folder.
    pub path: String,
}

/// `models.use`: makes a model the default for new sessions (`models.default` in the user's
/// config file), applied at once.
#[derive(Debug)]
pub struct ModelUse;

impl Method for ModelUse {
    const NAME: &'static str = "models.use";
    type Params = ModelUseParams;
    type Result = ModelUseResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelUseParams {
    /// A local model's id (from `models.local`), a model-table id, or an `<endpoint>:<model>`
    /// spec.
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelUseResult {
    /// What `models.default` is now, such as `llamacpp:Qwen3-8B-Q4_K_M`.
    pub default: String,
}

/// `models.add_endpoint`: connects a hosted OpenAI-compatible API (`[endpoints.<id>]` in the
/// user's config file, its key in the OS keychain), applied at once.
#[derive(Debug)]
pub struct ModelAddEndpoint;

impl Method for ModelAddEndpoint {
    const NAME: &'static str = "models.add_endpoint";
    type Params = ModelAddEndpointParams;
    type Result = ModelAddEndpointResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelAddEndpointParams {
    /// A short name, such as `openrouter`: lowercase letters, digits, `_` or `-`.
    pub id: String,
    /// The URL before `/chat/completions`, such as `https://openrouter.ai/api/v1`.
    pub base_url: String,
    /// The API key, stored in the keychain as `<id>-api-key`; never written to a file.
    #[serde(default)]
    pub api_key: Option<String>,
    /// A model the endpoint serves, such as `openai/gpt-4.1-mini`.
    #[serde(default)]
    pub model: Option<String>,
    /// Make `<id>:<model>` the default for new sessions.
    #[serde(default)]
    pub make_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelAddEndpointResult {
    pub id: String,
    /// The new `models.default`, when the endpoint was made the default.
    pub default: Option<String>,
}

/// `models.test`: loads a model if needed and sends it one short prompt, reporting the reply
/// and its speed. For local and hosted models alike.
#[derive(Debug)]
pub struct ModelTest;

impl Method for ModelTest {
    const NAME: &'static str = "models.test";
    type Params = ModelTestParams;
    type Result = ModelTestResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelTestParams {
    /// As for `models.use`.
    pub model: String,
    /// The prompt; a short default asking for a one-line greeting when absent.
    #[serde(default)]
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelTestResult {
    /// The spec that was tested.
    pub model: String,
    pub ok: bool,
    /// The model's reply, when it answered.
    pub reply: String,
    /// Why the test failed, in words, when it did.
    pub message: Option<String>,
    /// Seconds spent waiting for and loading the model before the request was sent.
    pub load_seconds: f64,
    /// Seconds the request took.
    pub seconds: f64,
    pub completion_tokens: u32,
    /// Generation speed: the server's own measurement when it reports one, else completion
    /// tokens over the request's time.
    pub tokens_per_s: Option<f64>,
}
