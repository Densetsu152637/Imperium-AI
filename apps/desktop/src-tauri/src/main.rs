//! Native shell: opens the window, connects the interface to `imperium-core` (starting the bundled
//! daemon when none is running), and keeps the app up to date.
//!
//! Started with `--background-update` (the login entry for "Check for updates when the computer
//! starts"), it opens no window: it checks for an update, installs one if found, and exits.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auto_merge;
mod browser;
mod browser_takeover;
mod daemon;
mod mod_frames;
mod plugin_approval;
mod reveal;
mod runtime_call;
mod session_erase;
mod store;
mod terminal;
mod update;

use tauri::Manager;

/// `--bg` of a theme's palette (packages/ui styles/tokens.css; the names are those of
/// apps/desktop/src/settings/palettes.ts, and test/boot.test.ts holds the two together). A
/// palette this version does not know, or none, is the theme's default.
fn background(light: bool, palette: Option<&str>) -> tauri::window::Color {
    use tauri::window::Color;
    match (light, palette) {
        (true, Some("peach")) => Color(0xf8, 0xed, 0xe4, 0xff),
        (true, Some("mint")) => Color(0xe9, 0xf6, 0xf0, 0xff),
        (true, _) => Color(0xf1, 0xed, 0xfa, 0xff),
        (false, Some("aubergine")) => Color(0x0a, 0x05, 0x14, 0xff),
        (false, Some("teal")) => Color(0x03, 0x0c, 0x0d, 0xff),
        (false, Some("ember")) => Color(0x0e, 0x08, 0x06, 0xff),
        (false, _) => Color(0x04, 0x08, 0x13, 0xff),
    }
}

/// Colours the window's native background to the saved theme (the system's under "system") and
/// that theme's saved palette, matching `--bg` in packages/ui styles/tokens.css. The
/// configuration's dark colour covers the gap before this runs.
fn paint_background(window: &tauri::WebviewWindow) {
    let light = match store::saved_theme() {
        Some("light") => true,
        Some("dark") => false,
        _ => window
            .theme()
            .is_ok_and(|theme| theme == tauri::Theme::Light),
    };
    let palette = store::saved_palette(if light { "lightPalette" } else { "darkPalette" });
    let _ = window.set_background_color(Some(background(light, palette.as_deref())));
}

/// The app's configuration, capabilities and assets. The one place `generate_context!` is
/// expanded: each expansion embeds the Info.plist on macOS, so a second one (a test's) would
/// define its symbol twice and fail to link.
pub(crate) fn context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

fn main() {
    // First, before anything loads a DLL by name: search only the app directory and System32.
    // A failure is logged, not fatal: the app still runs, only without the narrower search.
    #[cfg(windows)]
    if let Err(error) = imperium_ipc::harden_dll_search() {
        eprintln!("could not narrow the DLL search path: {error}");
    }
    let background = update::background();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .app_name(update::LOGIN_ENTRY)
                .arg(update::BACKGROUND_FLAG)
                .build(),
        )
        .manage(daemon::DaemonControl::default())
        // The app's own environment, read at start (see `plugin_approval`).
        .manage(plugin_approval::Guard::capture())
        // The connection the Browser panel's takeover goes through (see `browser_takeover`).
        .manage(browser_takeover::Takeover::default())
        // The relay that carries terminal traffic for the windows (see `terminal`).
        .manage(terminal::Relay::new())
        // The trusted mods' modules the daemon vouched for in this run (see `mod_frames`).
        .manage(mod_frames::TrustedMods::default())
        .register_uri_scheme_protocol(mod_frames::SCHEME, |context, request| {
            mod_frames::serve(context.app_handle(), request)
        })
        .setup(move |app| {
            // The window is made here rather than from the configuration, so the login run
            // never shows one.
            if !background {
                for window in &app.config().app.windows {
                    // Built hidden and shown once its native background matches the theme, so
                    // the system's white never shows before the interface paints.
                    let mut builder = tauri::WebviewWindowBuilder::from_config(app.handle(), window)?
                        .visible(false);
                    // With no remembered theme in the webview (first launch after an upgrade,
                    // cleared data) the saved one is handed to boot.js before the first paint.
                    if let Some(theme) = store::saved_theme() {
                        builder = builder.initialization_script(format!(
                            "try{{if(window.top===window)localStorage.setItem(\"imperium.theme\",\"{theme}\")}}catch(e){{}}"
                        ));
                    }
                    let built = builder.build()?;
                    paint_background(&built);
                    built.show()?;
                    // Once, after the first show: the OS then gives the window keyboard focus, so
                    // shortcuts (Ctrl+,) work without a click first. Best effort.
                    let _ = built.set_focus();
                }
            }
            update::setup(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            // A window that closes detaches from its terminals.
            if matches!(event, tauri::WindowEvent::Destroyed) {
                terminal::window_closed(window.app_handle(), window.label());
            }
            // Closing the main window quits the app, taking any detached panel windows with it
            // (they are not docked, so they reopen at the next start). Exiting here runs the
            // `RunEvent::Exit` handling below.
            if window.label() == "main"
                && matches!(
                    event,
                    tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
                )
            {
                window.app_handle().exit(0);
            }
        })
        .invoke_handler(tauri::generate_handler![
            browser::open_external,
            daemon::daemon_endpoint,
            daemon::daemon_status,
            daemon::daemon_start,
            daemon::daemon_stop,
            daemon::daemon_restart,
            daemon::daemon_log,
            daemon::daemon_set_keep_running,
            store::store_read,
            store::store_write,
            store::store_folder,
            store::save_export,
            update::update_status,
            update::update_check,
            update::update_set_channel,
            update::update_set_schedule,
            update::update_restart,
            update::update_install_now,
            update::update_switch_install,
            plugin_approval::plugin_approve,
            auto_merge::auto_merge_enable,
            runtime_call::runtime_user_call,
            session_erase::session_erase,
            browser_takeover::browser_control,
            browser_takeover::browser_act,
            terminal::terminal_open,
            terminal::terminal_attach,
            terminal::terminal_detach,
            terminal::terminal_input,
            terminal::terminal_resize,
            terminal::terminal_close,
            terminal::terminal_list,
            mod_frames::mod_load_trusted,
            reveal::reveal_file,
        ])
        .build(context())
        .expect("the Imperium window could not start")
        .run(move |app, event| {
            if let tauri::RunEvent::Exit = event {
                // The daemon is not stopped here: the app's lease on it ends with the process,
                // and a daemon the app started exits once nothing else uses it. The login run
                // never started the daemon, so leaves it alone.
                if !background {
                    update::install_on_exit(app);
                }
            }
        });
}
