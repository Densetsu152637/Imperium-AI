use super::*;

/// Media tools (see docs/09-media-generation.md).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct MediaSettings {
    #[serde(default)]
    pub image: Option<ImageSettings>,
    #[serde(default)]
    pub speech: Option<MediaServiceSettings>,
    #[serde(default)]
    pub transcription: Option<MediaServiceSettings>,
}

/// Image generation through an `[endpoints]` entry's OpenAI-compatible images API, or ComfyUI.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ImageSettings {
    /// `openai` (an images API) or `comfyui`.
    pub backend: String,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub comfyui_url: Option<String>,
    /// An API-format ComfyUI workflow containing `{{prompt}}`.
    #[serde(default)]
    pub workflow: Option<PathBuf>,
}

/// An OpenAI-compatible speech or transcription service from `[endpoints]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MediaServiceSettings {
    pub endpoint: String,
    pub model: String,
    /// Speech only.
    #[serde(default)]
    pub voice: Option<String>,
}

/// Where push-to-talk speech is transcribed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTranscription {
    /// The `[media.transcription]` endpoint, which may be hosted.
    #[default]
    Hosted,
    /// A whisper.cpp `whisper-server` the daemon runs on this machine ([`LocalWhisperSettings`]).
    Local,
}

/// `[voice]`: push-to-talk transcription (see docs/07-desktop-ui.md#attachments-and-voice-input-implemented).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub transcription: VoiceTranscription,
    pub local: LocalWhisperSettings,
}

/// `[voice.local]`: the supervised whisper.cpp server used when `voice.transcription = "local"`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalWhisperSettings {
    /// The `whisper-server` executable; found on `PATH` when unset.
    pub binary: Option<PathBuf>,
    /// The ggml model file (`ggml-base.en.bin`, ...). Unset, `download` decides.
    pub model: Option<PathBuf>,
    /// With no `model`, fetch `model_file` from `model_repo` through the Hugging Face download
    /// path the first time speech is transcribed. Off by default: nothing downloads unasked.
    pub download: bool,
    pub model_repo: String,
    pub model_file: String,
    /// `auto` offloads to the GPU when it has room beside the loaded models and falls back to
    /// the CPU when it has not; `off` always runs on the CPU.
    pub gpu: String,
    /// CPU threads; 0 lets whisper.cpp choose.
    pub threads: u32,
    /// A language code such as `en`, or `auto`.
    pub language: String,
    /// Seconds without a transcription before the server stops and gives its memory back; 0
    /// keeps it running.
    pub idle_stop_s: u64,
    /// Seconds the server may take to load its model before the start is abandoned.
    pub start_timeout_s: u64,
    /// Decode recordings with ffmpeg first (`--convert`): the app records WebM/Opus, which
    /// whisper.cpp reads only through ffmpeg.
    pub convert: bool,
    /// Extra arguments for `whisper-server`.
    pub extra_args: Vec<String>,
}

impl Default for LocalWhisperSettings {
    fn default() -> Self {
        LocalWhisperSettings {
            binary: None,
            model: None,
            download: false,
            model_repo: "ggerganov/whisper.cpp".into(),
            model_file: "ggml-base.en.bin".into(),
            gpu: "auto".into(),
            threads: 0,
            language: "auto".into(),
            idle_stop_s: 300,
            start_timeout_s: 120,
            convert: true,
            extra_args: Vec::new(),
        }
    }
}
