//! Opening a URL in the user's browser.

/// Opens a URL for the user. The daemon's is [`SystemBrowser`]; tests put a recorder in its
/// place.
pub trait OpenUrl: Send + Sync + std::fmt::Debug {
    /// Opens `url`; an error says why it could not.
    fn open(&self, url: &str) -> Result<(), String>;
}

/// The operating system's default browser: never the app's own Browser panel, which an agent
/// can drive.
#[derive(Debug, Default)]
pub struct SystemBrowser;

/// Whether `url` may go to the system opener: `https`, or `http` to exactly `127.0.0.1` with a
/// port, and in either case no user name or password (`http://127.0.0.1:x@evil.com/` is a
/// request to evil.com) and nothing a shell or an argument parser could take for more.
pub(super) fn is_openable(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => parsed.host_str() == Some("127.0.0.1") && parsed.port().is_some(),
        _ => false,
    }
}

impl OpenUrl for SystemBrowser {
    fn open(&self, url: &str) -> Result<(), String> {
        // Only a web address goes to the operating system's opener, as one argument (no shell).
        if !is_openable(url) {
            return Err(format!("not a web address: {url}"));
        }
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("rundll32");
            command.args(["url.dll,FileProtocolHandler", url]);
            command
        } else if cfg!(target_os = "macos") {
            let mut command = std::process::Command::new("open");
            command.arg(url);
            command
        } else {
            let mut command = std::process::Command::new("xdg-open");
            command.arg(url);
            command
        };
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // The browser is the user's, and stays open when the daemon exits (see
        // `state::workspaces::open_with_system`).
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if command
                .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW)
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("could not open the browser: {error}"))
    }
}
