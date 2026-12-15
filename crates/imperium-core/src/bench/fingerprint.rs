//! The hardware and server fingerprint a result is kept under.

use super::*;

/// What identifies the `llama-server` in use: the label for the fingerprint's words, and what
/// else goes into its hash. An installed build is told by the release folder it is in (the
/// pinned release, or an earlier one used until it installs) and its pack; a `custom` or
/// `detected` server by its file name, size and modification time, since it can be replaced
/// without notice. A server that is not there yet is the pinned release's build to come.
pub(super) fn server_identity(pack: &str, server: &Path) -> (String, String) {
    let Ok(meta) = std::fs::metadata(server) else {
        return (
            format!("llama.cpp {} {pack}", llama_cpp_ref()),
            String::new(),
        );
    };
    if pack != "custom" && pack != "detected" {
        // <releases>/<release>/<archive>/bin/llama-server
        if let Some(release) = server
            .ancestors()
            .nth(3)
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
        {
            return (format!("llama.cpp {release} {pack}"), String::new());
        }
    }
    let name = server
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("llama-server");
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs());
    (
        format!("llama.cpp {pack} {name}"),
        format!("{} bytes, modified {modified}", meta.len()),
    )
}

/// A short hash of the hardware and the runtime build the numbers belong to, and the same in
/// words. A llama.cpp model is tied to the actual `llama-server` in use ([`server_identity`]:
/// its release and pack, or the identity of a `custom` or `detected` binary); a vLLM model is
/// tied to vLLM alone, since llama.cpp does not serve it.
pub(crate) fn fingerprint(
    hardware: &Hardware,
    runtime: &str,
    pack: &str,
    server: &Path,
) -> (String, String) {
    const GIB: u64 = 1024 * 1024 * 1024;
    let mut gpus: Vec<String> = hardware
        .gpus
        .iter()
        .map(|gpu| format!("{} {} GB", gpu.name, gpu.vram_total_bytes.div_ceil(GIB)))
        .collect();
    gpus.sort();
    let mut parts = if gpus.is_empty() {
        vec!["no GPU".to_string()]
    } else {
        gpus
    };
    let ram = hardware.ram_total_bytes.div_ceil(GIB);
    let memory = if hardware.unified_memory {
        format!("{ram} GB unified memory")
    } else {
        format!("{ram} GB RAM")
    };
    parts.push(memory);
    parts.push(format!("{} cores", hardware.cpu_cores));
    let mut hashed = String::new();
    parts.push(if runtime == "vllm" {
        "vLLM".to_string()
    } else {
        let (label, extra) = server_identity(pack, server);
        hashed = extra;
        label
    });
    let label = parts.join(", ");
    let digest = Sha256::digest(format!("{label}{hashed}").as_bytes());
    let hash: String = digest
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    (hash, label)
}

/// The fingerprint and description for models of `runtime` on this machine.
pub(super) fn current_fingerprints(state: &DaemonState, runtime: &str) -> (String, String) {
    match state.local_runtime() {
        Some(local) => {
            let (pack, server) = local.server();
            fingerprint(local.hardware(), runtime, &pack, &server)
        }
        None => ("none".into(), "no local models".into()),
    }
}
