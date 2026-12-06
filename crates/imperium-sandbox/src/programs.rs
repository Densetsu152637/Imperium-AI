//! The system's program folders, which a sandbox may read, and the `PATH` they give.

use std::path::PathBuf;

fn existing(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    paths.into_iter().filter(|path| path.exists()).collect()
}

/// The system program folders a sandboxed command may read (those that exist).
#[must_use]
pub fn system_program_folders() -> Vec<PathBuf> {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let mut folders = vec![root];
        for name in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(folder) = std::env::var_os(name) {
                folders.push(PathBuf::from(folder));
            }
        }
        existing(folders)
    } else if cfg!(target_os = "macos") {
        existing(
            [
                "/usr",
                "/bin",
                "/sbin",
                "/System",
                "/Library",
                "/private/etc",
                "/opt/homebrew",
                "/usr/local",
            ]
            .map(PathBuf::from),
        )
    } else {
        existing(
            [
                "/usr",
                "/bin",
                "/sbin",
                "/lib",
                "/lib32",
                "/lib64",
                "/libx32",
                "/etc",
                "/opt",
                "/nix/store",
            ]
            .map(PathBuf::from),
        )
    }
}

/// The folders on a sandboxed command's `PATH` before any read grant: the system's program
/// folders that hold programs (those that exist).
#[must_use]
pub fn default_path_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        existing([root.join("System32"), root])
    } else if cfg!(target_os = "macos") {
        existing(
            [
                "/usr/local/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
            ]
            .map(PathBuf::from),
        )
    } else {
        existing(["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from))
    }
}
