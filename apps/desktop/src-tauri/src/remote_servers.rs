//! Native desktop relay for authenticated remote daemon connections.
//! IPC identifies a connection by its renderer window and opaque attempt ID. Credentials never
//! cross IPC. Ownership of the subscription, lease and optional SSH child ends together.

mod connect;
mod records;
#[cfg(unix)]
mod ssh;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_client::{Caller, ClientError, Notifications};
use imperium_protocol::jsonrpc::ErrorObject;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager as _, Runtime, State, WebviewWindow, ipc::Channel};
use tokio::sync::watch;

use self::connect::{CONNECT_TIMEOUT, Connection, checked_value};
use self::records::ServerProfile;

const CLOSED: &str = "The server connection has closed.";
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const UNAVAILABLE: i32 = -32000;

#[derive(Clone, Default)]
pub(crate) struct RemoteServers(Arc<Mutex<HashMap<String, Slot>>>);

struct Slot {
    handle: String,
    closed: watch::Sender<()>,
    peer: Option<Relay>,
}

#[derive(Clone)]
struct Relay {
    caller: Caller,
    credential: Arc<str>,
}

impl RemoteServers {
    fn begin(&self, window: &str, handle: String) -> Result<watch::Receiver<()>, &'static str> {
        if handle.len() != 36 || !handle.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
            return Err("Invalid server connection handle.");
        }
        let (closed, rx) = watch::channel(());
        self.0.lock().map_err(|_| CLOSED)?.insert(
            window.into(),
            Slot {
                handle,
                closed,
                peer: None,
            },
        );
        Ok(rx)
    }

    fn ready(&self, window: &str, handle: &str, relay: Relay) -> Result<(), &'static str> {
        let mut windows = self.0.lock().map_err(|_| CLOSED)?;
        let slot = windows
            .get_mut(window)
            .filter(|slot| slot.handle == handle)
            .ok_or(CLOSED)?;
        slot.peer = Some(relay);
        Ok(())
    }

    fn connection(
        &self,
        window: &str,
        handle: &str,
    ) -> Result<(Relay, watch::Receiver<()>), ErrorObject> {
        let windows = self.0.lock().map_err(|_| unavailable(CLOSED))?;
        let slot = windows
            .get(window)
            .filter(|slot| slot.handle == handle)
            .ok_or_else(|| unavailable(CLOSED))?;
        let relay = slot.peer.clone().ok_or_else(|| unavailable(CLOSED))?;
        Ok((relay, slot.closed.subscribe()))
    }

    fn close(&self, window: &str, handle: Option<&str>) {
        if let Ok(mut windows) = self.0.lock()
            && windows
                .get(window)
                .is_some_and(|slot| handle.is_none_or(|handle| slot.handle == handle))
        {
            windows.remove(window);
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum CatalogAction {
    List,
    Add { profile: ServerProfile },
    Remove { name: String },
}

#[derive(Serialize)]
pub(crate) struct Catalog {
    ssh: bool,
    profiles: Vec<ServerProfile>,
}

#[tauri::command]
pub(crate) async fn remote_profiles(action: CatalogAction) -> Result<Catalog, &'static str> {
    tokio::task::spawn_blocking(move || {
        match action {
            CatalogAction::List => {}
            CatalogAction::Add { profile } => records::add(profile)?,
            CatalogAction::Remove { name } => records::remove(&name)?,
        }
        Ok(Catalog {
            ssh: cfg!(unix),
            profiles: records::list()?,
        })
    })
    .await
    .map_err(|_| "The server catalog is unavailable.")?
}

#[tauri::command]
pub(crate) async fn remote_test<R: Runtime>(
    app: AppHandle<R>,
    name: String,
) -> Result<Value, &'static str> {
    let connection = timed_open(name, app.package_info().version.to_string(), false).await?;
    let handshake = checked_value(connection.client.daemon(), &connection.credential)?;
    #[cfg(unix)]
    if let Some(tunnel) = connection.tunnel {
        tunnel.stop().await;
    }
    Ok(handshake)
}

async fn timed_open(
    name: String,
    version: String,
    hold_lease: bool,
) -> Result<Connection, &'static str> {
    tokio::time::timeout(CONNECT_TIMEOUT, connect::open(name, version, hold_lease))
        .await
        .map_err(|_| "The server took too long to answer.")?
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum RelayEvent {
    Notification { value: Value },
    Closed,
}

#[tauri::command]
pub(crate) async fn remote_open<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, RemoteServers>,
    name: String,
    handle: String,
    events: Channel<RelayEvent>,
) -> Result<Value, &'static str> {
    let mut closed = state.begin(window.label(), handle.clone())?;
    if window.label() == "main" {
        crate::daemon::release_lease(window.app_handle());
    }
    let opened = tokio::select! {
        biased;
        _ = closed.changed() => return Err(CLOSED),
        opened = timed_open(name, window.app_handle().package_info().version.to_string(), true) => opened,
    };
    let result = opened.and_then(|connection| {
        let handshake = checked_value(connection.client.daemon(), &connection.credential)?;
        let (caller, notifications) = connection.client.into_split();
        state.ready(
            window.label(),
            &handle,
            Relay {
                caller,
                credential: connection.credential.clone(),
            },
        )?;
        let state = state.inner().clone();
        let label = window.label().to_owned();
        let handle = handle.clone();
        tauri::async_runtime::spawn(async move {
            forward_notifications(notifications, closed, &connection.credential, &events).await;
            state.close(&label, Some(&handle));
            #[cfg(unix)]
            if let Some(tunnel) = connection.tunnel {
                tunnel.stop().await;
            }
        });
        Ok(handshake)
    });
    if result.is_err() {
        state.close(window.label(), Some(&handle));
    }
    result
}

async fn forward_notifications(
    mut notifications: Notifications,
    mut closed: watch::Receiver<()>,
    credential: &str,
    events: &Channel<RelayEvent>,
) {
    loop {
        let notification = tokio::select! {
            biased;
            _ = closed.changed() => return,
            notification = notifications.next() => notification,
        };
        let Some(notification) = notification else {
            let _ = events.send(RelayEvent::Closed);
            return;
        };
        let Ok(value) = checked_value(notification, credential) else {
            continue;
        };
        if events.send(RelayEvent::Notification { value }).is_err() {
            return;
        }
    }
}

#[tauri::command]
pub(crate) async fn remote_call<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, RemoteServers>,
    handle: String,
    method: String,
    params: Value,
) -> Result<Value, ErrorObject> {
    let (relay, mut closed) = state.connection(window.label(), &handle)?;
    let replied = tokio::select! {
        biased;
        _ = closed.changed() => return Err(unavailable(CLOSED)),
        replied = tokio::time::timeout(CALL_TIMEOUT, relay.caller.call_value(&method, params)) => replied,
    };
    match replied {
        Ok(Ok(value)) => checked_value(value, &relay.credential).map_err(unavailable),
        Ok(Err(ClientError::Rpc(error))) => checked_value(&error, &relay.credential)
            .map_or_else(|message| Err(unavailable(message)), |_| Err(error)),
        Ok(Err(_)) => Err(unavailable(CLOSED)),
        Err(_) => Err(unavailable("The server did not answer in time.")),
    }
}

fn unavailable(message: &str) -> ErrorObject {
    ErrorObject::new(UNAVAILABLE, message)
}

#[tauri::command]
pub(crate) fn remote_close<R: Runtime>(
    window: WebviewWindow<R>,
    state: State<'_, RemoteServers>,
    handle: String,
) {
    state.close(window.label(), Some(&handle));
}

pub(crate) fn window_closed<R: Runtime>(app: &AppHandle<R>, window: &str) {
    if let Some(state) = app.try_state::<RemoteServers>() {
        state.close(window, None);
    }
}

pub(crate) fn refuse_local<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), &'static str> {
    if let Some(state) = window.try_state::<RemoteServers>()
        && state
            .0
            .lock()
            .map_err(|_| CLOSED)?
            .contains_key(window.label())
    {
        return Err(
            "This window is attached to another imperium-core. Desktop-local calls are unavailable.",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_are_window_scoped_and_a_stale_close_cannot_take_a_current_connection() {
        let servers = RemoteServers::default();
        let first = "11111111-1111-1111-1111-111111111111";
        let second = "22222222-2222-2222-2222-222222222222";
        let original = servers.begin("main", first.into()).unwrap();
        let replacement = servers.begin("main", second.into()).unwrap();
        assert!(original.has_changed().is_err());
        servers.close("panel-1", Some(second));
        servers.close("main", Some(first));
        assert!(replacement.has_changed().is_ok());
        servers.close("main", Some(second));
        assert!(replacement.has_changed().is_err());
    }
}
