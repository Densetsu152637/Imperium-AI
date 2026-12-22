use super::*;

/// `models.tune`: searches server settings for one installed llama.cpp model and keeps the
/// fastest that fits in memory as its tuned profile. The search loads the model many times, is
/// bounded in time and can be cancelled. The user's own settings are never searched. Only a
/// process of the user's own may call it.
#[derive(Debug)]
pub struct ModelTune;

impl Method for ModelTune {
    const NAME: &'static str = "models.tune";
    type Params = ModelTuneParams;
    type Result = TuneRun;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelTuneParams {
    /// The local model, by the id `models.local` lists.
    pub model: String,
    /// Longest the search may take, in minutes; 30 when absent, at most 1440.
    #[serde(default)]
    pub time_limit_min: Option<u32>,
}

/// The notification that carries a [`TuneRun`] each time it changes.
pub const MODEL_TUNE_PROGRESS: &str = "models.tune_progress";

/// One tuning run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TuneRun {
    /// Such as `tune-1`.
    pub run_id: String,
    pub model: String,
    /// `running`, `done`, `cancelled`, or `failed`.
    pub state: String,
    /// What the run is doing now, such as "configuration 4".
    #[serde(default)]
    pub step: Option<String>,
    /// Configurations loaded so far.
    pub trials: u32,
    /// Why the run failed, or a note on how it ended.
    #[serde(default)]
    pub message: Option<String>,
}

/// A model that has a tuned profile valid for its file, the runtime and this machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TunedModel {
    pub model: String,
    /// When it was tuned, RFC 3339.
    pub tuned_at: String,
    /// How much faster the profile ran the reference workload than the untuned settings, in
    /// percent; absent when the untuned settings could not be measured.
    #[serde(default)]
    pub gain_percent: Option<f64>,
}

/// `models.tune_status`: the tuned models and the tuning runs of this daemon session.
#[derive(Debug)]
pub struct ModelTuneStatus;

impl Method for ModelTuneStatus {
    const NAME: &'static str = "models.tune_status";
    type Params = ModelTuneStatusParams;
    type Result = ModelTuneStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelTuneStatusParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelTuneStatusResult {
    pub models: Vec<TunedModel>,
    /// Oldest first.
    pub runs: Vec<TuneRun>,
    /// Whether loads use the profiles (`models.local.tuned_profiles`).
    pub in_use: bool,
}

/// `models.tune_cancel`: stops a running tuning run. No profile is saved, and the model is
/// unloaded so it loads with its previous settings.
#[derive(Debug)]
pub struct ModelTuneCancel;

impl Method for ModelTuneCancel {
    const NAME: &'static str = "models.tune_cancel";
    type Params = ModelTuneCancelParams;
    type Result = ModelTuneCancelResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelTuneCancelParams {
    pub run_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelTuneCancelResult {
    /// False when no running tuning run has that id.
    pub found: bool,
}
