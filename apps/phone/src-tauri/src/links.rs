//! Links in session content are written by agents, so none is followed inside the app: the web
//! view stays on the app's own page, and an address the user taps goes to the system browser.

use tauri::{AppHandle, Runtime, Url};

use crate::bridge::{BridgeError, ErrorKind};

/// Whether the web view may load `url`: the app's own page, and in a development build also the
/// development server.
pub fn may_load(url: &Url) -> bool {
    is_own_page(url) || tauri::is_dev()
}

/// `tauri://localhost` on iOS, `http://tauri.localhost` on Android.
fn is_own_page(url: &Url) -> bool {
    let host = url.host_str();
    (url.scheme() == "tauri" && host == Some("localhost"))
        || (matches!(url.scheme(), "http" | "https") && host == Some("tauri.localhost"))
}

/// The address to hand to the browser: `http` or `https`, with no user name or password in it.
fn web_address(url: &str) -> Result<Url, BridgeError> {
    let refuse = |message: &str| BridgeError::new(ErrorKind::Invalid, message);
    let url = Url::parse(url).map_err(|_| refuse("this link is not a web address"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(refuse("only web addresses can be opened"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse("a link with a password in it is not opened"));
    }
    Ok(url)
}

/// Opens `url` in the system browser.
pub fn open<R: Runtime>(app: &AppHandle<R>, url: &str) -> Result<(), BridgeError> {
    open_in_browser(app, &web_address(url)?)
}

#[cfg(mobile)]
fn open_in_browser<R: Runtime>(app: &AppHandle<R>, url: &Url) -> Result<(), BridgeError> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|_| BridgeError::new(ErrorKind::Failed, "the browser could not be opened"))
}

/// The desktop build only serves checks and tests.
#[cfg(not(mobile))]
fn open_in_browser<R: Runtime>(_app: &AppHandle<R>, _url: &Url) -> Result<(), BridgeError> {
    Err(BridgeError::new(
        ErrorKind::Failed,
        "links open on a phone only",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_web_addresses_are_opened() {
        for good in ["https://example.com/a?b=c#d", "http://example.com"] {
            assert!(web_address(good).is_ok(), "{good}");
        }
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "intent://x#Intent;end",
            "tel:123",
            "https://user:pass@example.com",
            "/relative",
            "",
        ] {
            assert!(web_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_web_view_stays_on_the_apps_own_page() {
        let own = |url: &str| is_own_page(&Url::parse(url).unwrap());
        assert!(own("tauri://localhost/index.html"));
        assert!(own("http://tauri.localhost/"));
        assert!(!own("https://example.com/"));
        assert!(!own("https://tauri.localhost.example.com/"));
        assert!(!own("tauri://example.com/"));
    }
}
