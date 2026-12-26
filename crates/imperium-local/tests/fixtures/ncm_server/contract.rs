pub(super) const VERSION: &str = "ncm-server fixture 1 cpu";
pub(super) const MODEL_FILE: &str = "fixture.safetensors";
pub(super) const MODEL_CONTENTS: &[u8] = b"synthetic NCM fixture";
pub(super) const CHAT_REQUEST: &str =
    r#"{"model":"fixture","messages":[{"role":"user","content":"Ping"}],"max_tokens":4}"#;
#[cfg(windows)]
pub(super) const SENTINEL_DLL: &str = "imperium-ncm-fixture-resource.dll";
