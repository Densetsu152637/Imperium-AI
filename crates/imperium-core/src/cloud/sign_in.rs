//! The two sign-in flows and the state a sign-in is in.
//!
//! **Loopback** (RFC 8252): the daemon listens on `127.0.0.1` only, on a random port, for the
//! one redirect to the fixed path `/oauth/callback`. A request with the wrong `state` (or that is
//! not a well-formed redirect, or names another host) is answered `400` and ignored, and the
//! listener keeps waiting, so another local process cannot end the sign-in; the first request
//! with the right `state` is accepted and the listener closes, as it does after the timeout. Each
//! connection is read in its own task, so one that sends nothing holds nobody up. The code is
//! then exchanged, with the PKCE verifier, for the device key.
//!
//! **Device** (RFC 8628): the daemon asks for a device code and polls the token route at the
//! interval the gateway sets (five seconds more after each `slow_down`) until the user approves
//! or denies it in a browser, or it expires.
//!
//! Either way the key then waits in memory, in [`Phase::Confirm`], until the user confirms the
//! account; at the timeout it is revoked.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use imperium_cloud_client::key::ApiKey;
use imperium_cloud_client::oauth::{
    AccountInfo, AuthorizeQuery, CALLBACK_PATH, Callback, DeviceAuthorization, DeviceCodeRequest,
    DeviceKeyKind, OAuthError, OAuthErrorCode, SLOW_DOWN_STEP_SECS, TokenRequest, TokenResponse,
    generate_state, generate_verifier, percent_encode,
};
use imperium_cloud_client::routes;
use imperium_protocol::methods::{CloudSignInPollResult, CloudSignInState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use super::{lock, poll_result, post_form, revoke_or_queue};
use crate::DaemonState;

/// The client id of the loopback flow (the desktop app, and the CLI on a desktop).
const LOOPBACK_CLIENT_ID: &str = "imperium-desktop";
/// The client id of the device flow.
const DEVICE_CLIENT_ID: &str = "imperium-cli";
/// How long one connection to the listener may take to send its request.
const READ_WAIT: Duration = Duration::from_secs(5);
/// The most a request to the listener may be.
const MAX_HEAD: usize = 8 * 1024;
/// The most connections to the listener read at once; past it the oldest is dropped.
const MAX_READERS: usize = 64;

/// Where a sign-in is.
#[derive(Debug)]
pub(super) enum Phase {
    Pending,
    /// The key, held in memory until the user confirms the account.
    Confirm {
        key: ApiKey,
        account: AccountInfo,
    },
    /// Taken for confirmation, being stored.
    Storing(AccountInfo),
    SignedIn(AccountInfo),
    Declined,
    Failed(String),
}

/// One sign-in.
#[derive(Debug)]
pub(super) struct SignIn {
    pub(super) id: String,
    origin: String,
    phase: Mutex<Phase>,
    task: Mutex<Option<JoinHandle<()>>>,
    /// Set when a pending sign-in is declined: the flow stops waiting for the browser or the
    /// device code, but a token request already on its way is let finish, so a key it minted is
    /// revoked rather than lost.
    cancel: tokio::sync::watch::Sender<bool>,
}

impl SignIn {
    fn new(origin: String) -> Arc<Self> {
        Arc::new(SignIn {
            id: format!("signin-{}", &generate_state()[..16]),
            origin,
            phase: Mutex::new(Phase::Pending),
            task: Mutex::new(None),
            cancel: tokio::sync::watch::Sender::new(false),
        })
    }

    /// A sign-in holding `key` for confirmation, for tests.
    #[cfg(test)]
    pub(super) fn awaiting_for_tests(key: ApiKey, account: AccountInfo) -> Arc<Self> {
        let sign_in = SignIn::new("http://127.0.0.1:9".into());
        assert!(sign_in.offer(key, account).is_none());
        sign_in
    }

    /// The gateway this sign-in talks to.
    pub(super) fn origin(&self) -> &str {
        &self.origin
    }

    /// Stops the flow's task (the listener or the poller).
    pub(super) fn stop(&self) {
        if let Some(task) = lock(&self.task).take() {
            task.abort();
        }
    }

    /// The key and account when the sign-in waits for confirmation; it is then being stored.
    pub(super) fn take_for_confirmation(&self) -> Option<(ApiKey, AccountInfo)> {
        let mut phase = lock(&self.phase);
        match std::mem::replace(&mut *phase, Phase::Declined) {
            Phase::Confirm { key, account } => {
                *phase = Phase::Storing(account.clone());
                drop(phase);
                self.stop();
                Some((key, account))
            }
            other => {
                *phase = other;
                None
            }
        }
    }

    /// Declines a sign-in that has not ended: the key it holds, if any, for revoking.
    pub(super) fn decline(&self) -> Option<ApiKey> {
        let mut phase = lock(&self.phase);
        match std::mem::replace(&mut *phase, Phase::Declined) {
            Phase::Pending => {
                drop(phase);
                self.cancel.send_replace(true);
                None
            }
            Phase::Confirm { key, .. } => {
                drop(phase);
                self.stop();
                Some(key)
            }
            ended => {
                *phase = ended;
                None
            }
        }
    }

    /// Resolves once the sign-in is declined while pending.
    fn cancelled(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut receiver = self.cancel.subscribe();
        async move {
            let _ = receiver.wait_for(|cancelled| *cancelled).await;
        }
    }

    /// Offers a minted key for confirmation; when the sign-in is no longer pending (declined or
    /// cancelled meanwhile) the key comes back, for revoking.
    fn offer(&self, key: ApiKey, account: AccountInfo) -> Option<ApiKey> {
        let mut phase = lock(&self.phase);
        if matches!(*phase, Phase::Pending) {
            *phase = Phase::Confirm { key, account };
            None
        } else {
            Some(key)
        }
    }

    /// Sets the outcome of a confirmation.
    pub(super) fn finish(&self, outcome: Phase) {
        *lock(&self.phase) = outcome;
    }

    fn set(&self, next: Phase) -> bool {
        let mut phase = lock(&self.phase);
        if matches!(*phase, Phase::Pending) {
            *phase = next;
            true
        } else {
            false
        }
    }

    /// What `cloud.sign_in_poll` reports.
    pub(super) fn poll(&self) -> CloudSignInPollResult {
        match &*lock(&self.phase) {
            Phase::Pending => poll_result(CloudSignInState::Pending, None, None),
            Phase::Confirm { account, .. } => poll_result(
                CloudSignInState::AwaitingConfirmation,
                Some(account),
                Some(format!(
                    "Signed in as {} with {}. Store the key on this computer?",
                    account.email,
                    super::provider_name(account.provider)
                )),
            ),
            Phase::Storing(account) => {
                poll_result(CloudSignInState::AwaitingConfirmation, Some(account), None)
            }
            Phase::SignedIn(account) => poll_result(
                CloudSignInState::SignedIn,
                Some(account),
                Some(format!("Signed in to Imperium Cloud as {}.", account.email)),
            ),
            Phase::Declined => poll_result(
                CloudSignInState::Declined,
                None,
                Some("The sign-in was declined; any key it made was revoked.".into()),
            ),
            Phase::Failed(message) => {
                poll_result(CloudSignInState::Failed, None, Some(message.clone()))
            }
        }
    }
}

/// After the key arrived: waits for the confirmation until `deadline`, and revokes the key if
/// none came.
async fn await_confirmation(daemon: Weak<DaemonState>, sign_in: &SignIn, deadline: Instant) {
    tokio::time::sleep_until(deadline).await;
    let key = {
        let mut phase = lock(&sign_in.phase);
        if !matches!(*phase, Phase::Confirm { .. }) {
            return;
        }
        match std::mem::replace(
            &mut *phase,
            Phase::Failed(
                "the account was not confirmed in time, so the key was revoked; sign in again"
                    .into(),
            ),
        ) {
            Phase::Confirm { key, .. } => key,
            _ => return,
        }
    };
    if let Some(state) = daemon.upgrade() {
        revoke_or_queue(&state, &sign_in.origin, key).await;
    }
}

/// A token answer: the key and its account, after checking it is a computer's key.
async fn accept_token(
    daemon: &Weak<DaemonState>,
    origin: &str,
    body: &str,
) -> Result<(ApiKey, AccountInfo), String> {
    let token: TokenResponse = serde_json::from_str(body)
        .map_err(|_| "Imperium Cloud sent a token answer this daemon cannot read".to_string())?;
    if token.key_kind != DeviceKeyKind::Computer {
        if let Some(state) = daemon.upgrade() {
            revoke_or_queue(&state, origin, token.access_token).await;
        }
        return Err("Imperium Cloud minted a key that is not a computer's; it was revoked".into());
    }
    Ok((token.access_token, token.account))
}

/// The sentence for an OAuth error answer.
fn oauth_failure(status: u16, body: &str) -> String {
    match serde_json::from_str::<OAuthError>(body) {
        Ok(error) => format!(
            "Imperium Cloud refused the sign-in ({})",
            error.error.as_str()
        ),
        Err(_) => format!("Imperium Cloud answered {status}"),
    }
}

/// Starts the loopback flow: listens, and returns the authorization URL to open in the system
/// browser. The sign-in then goes on in a task.
pub(super) async fn start_loopback(
    daemon: Weak<DaemonState>,
    origin: String,
    device_name: String,
    timeout: Duration,
) -> Result<(Arc<SignIn>, String), String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|error| format!("could not listen on 127.0.0.1: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("could not read the listening port: {error}"))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let verifier = generate_verifier();
    let state = generate_state();
    let mut query = AuthorizeQuery::new(LOOPBACK_CLIENT_ID, &redirect, &state, &verifier);
    query.device_name = Some(device_name);
    let url = format!(
        "{origin}{}?{}",
        routes::OAUTH_AUTHORIZE,
        query
            .to_pairs()
            .iter()
            .map(|(name, value)| format!("{name}={}", percent_encode(value)))
            .collect::<Vec<_>>()
            .join("&")
    );
    let sign_in = SignIn::new(origin.clone());
    let deadline = Instant::now() + timeout;
    let task = {
        let sign_in = Arc::clone(&sign_in);
        tokio::spawn(async move {
            let cancelled = sign_in.cancelled();
            let code = match wait_for_code(listener, port, &state, deadline, cancelled).await {
                Ok(code) => code,
                Err(message) => {
                    sign_in.set(Phase::Failed(message));
                    return;
                }
            };
            let request = TokenRequest::AuthorizationCode {
                code,
                redirect_uri: redirect,
                code_verifier: verifier,
                client_id: LOOPBACK_CLIENT_ID.into(),
            };
            let outcome = match post_form(
                &format!("{origin}{}", routes::OAUTH_TOKEN),
                &request.to_form(),
            )
            .await
            {
                Ok((200, body)) => accept_token(&daemon, &origin, &body).await,
                Ok((status, body)) => Err(oauth_failure(status, &body)),
                Err(error) => Err(error),
            };
            match outcome {
                Ok((key, account)) => match sign_in.offer(key, account) {
                    None => await_confirmation(daemon, &sign_in, deadline).await,
                    Some(unwanted) => {
                        if let Some(state) = daemon.upgrade() {
                            revoke_or_queue(&state, &origin, unwanted).await;
                        }
                    }
                },
                Err(message) => {
                    sign_in.set(Phase::Failed(message));
                }
            }
        })
    };
    *lock(&sign_in.task) = Some(task);
    Ok((sign_in, url))
}

/// What one request to the listener was.
enum Verdict {
    /// Not the redirect we wait for (wrong `state`, malformed, another host or path): answered
    /// and ignored.
    Ignored,
    /// The redirect, with the code.
    Code(String),
    /// The redirect, refused at the authorization page.
    Refused(String),
}

/// Accepts connections until one brings the redirect with the right `state`, or `deadline`.
/// The listener closes when this returns.
async fn wait_for_code(
    listener: TcpListener,
    port: u16,
    state: &str,
    deadline: Instant,
    cancelled: impl std::future::Future<Output = ()>,
) -> Result<String, String> {
    let (verdicts, mut answers) = mpsc::channel::<Verdict>(16);
    tokio::pin!(cancelled);
    let mut readers = JoinSet::new();
    let mut order = std::collections::VecDeque::new();
    let outcome = loop {
        tokio::select! {
            () = &mut cancelled => break Err("the sign-in was declined".to_string()),
            () = tokio::time::sleep_until(deadline) => {
                break Err("no sign-in came back from the browser within 10 minutes; start it again".to_string());
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                // Connections that send nothing cannot pile up or crowd the browser out: past
                // the cap the oldest one still being read is dropped, and the new one is read.
                order.retain(|reader: &tokio::task::AbortHandle| !reader.is_finished());
                if order.len() >= MAX_READERS
                    && let Some(oldest) = order.pop_front()
                {
                    oldest.abort();
                }
                let verdicts = verdicts.clone();
                let state = state.to_string();
                order.push_back(readers.spawn(async move {
                    let verdict = answer(stream, port, &state).await;
                    let _ = verdicts.send(verdict).await;
                }));
            }
            Some(_) = readers.join_next() => {}
            Some(verdict) = answers.recv() => match verdict {
                Verdict::Ignored => {}
                Verdict::Code(code) => break Ok(code),
                Verdict::Refused(error) => break Err(format!(
                    "the sign-in was refused at the authorization page ({error})"
                )),
            },
        }
    };
    readers.abort_all();
    drop(listener);
    outcome
}

/// Reads one request, answers it, and says what it was.
async fn answer(mut stream: TcpStream, port: u16, state: &str) -> Verdict {
    let Some(head) = read_head(&mut stream).await else {
        return Verdict::Ignored;
    };
    let verdict = judge(&head, port, state);
    let (status, body) = match &verdict {
        Verdict::Ignored => (
            "400 Bad Request",
            "This sign-in response was not expected and was ignored.",
        ),
        Verdict::Code(_) => (
            "200 OK",
            "Signed in. Return to Imperium to confirm the account; you can close this tab.",
        ),
        Verdict::Refused(_) => (
            "200 OK",
            "The sign-in was refused. Return to Imperium to start it again.",
        ),
    };
    let text = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\ncontent-length: {}\r\n\
         cache-control: no-store\r\nreferrer-policy: no-referrer\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(text.as_bytes()).await;
    let _ = stream.shutdown().await;
    verdict
}

/// The request line and headers, or `None` when the connection sent nothing usable in time.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let read = async {
        loop {
            let count = stream.read(&mut chunk).await.ok()?;
            if count == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..count]);
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                return Some(());
            }
            if buffer.len() > MAX_HEAD {
                return None;
            }
        }
    };
    tokio::time::timeout(READ_WAIT, read).await.ok().flatten()?;
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

/// What a request is: only `GET /oauth/callback?...` with `Host: 127.0.0.1:<port>` (the address
/// Imperium gave out, so a page elsewhere cannot reach the listener through a name it controls)
/// and the right `state` counts.
fn judge(head: &str, port: u16, state: &str) -> Verdict {
    let mut lines = head.lines();
    let Some(first) = lines.next() else {
        return Verdict::Ignored;
    };
    let mut parts = first.split_whitespace();
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return Verdict::Ignored;
    };
    let expected_host = format!("127.0.0.1:{port}");
    let host_ok = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("host") && value.trim() == expected_host
        })
    });
    if !host_ok {
        return Verdict::Ignored;
    }
    let same = |sent: &str| constant_time_eq::constant_time_eq(sent.as_bytes(), state.as_bytes());
    match Callback::parse(target) {
        Callback::Approved { code, state: sent } if same(&sent) => Verdict::Code(code),
        Callback::Denied { error, state: sent } if same(&sent) => Verdict::Refused(error),
        _ => Verdict::Ignored,
    }
}

/// Starts the device flow: asks for a device code, and polls for the key in a task.
pub(super) async fn start_device(
    daemon: Weak<DaemonState>,
    origin: String,
    device_name: String,
    timeout: Duration,
) -> Result<(Arc<SignIn>, DeviceAuthorization), String> {
    let request = DeviceCodeRequest {
        client_id: DEVICE_CLIENT_ID.into(),
        device_name: Some(device_name),
        scope: None,
    };
    let (status, body) = post_form(
        &format!("{origin}{}", routes::OAUTH_DEVICE_CODE),
        &request.to_form(),
    )
    .await?;
    if status != 200 {
        return Err(oauth_failure(status, &body));
    }
    let device: DeviceAuthorization = serde_json::from_str(&body)
        .map_err(|_| "Imperium Cloud sent a device code this daemon cannot read".to_string())?;
    let sign_in = SignIn::new(origin.clone());
    let deadline = Instant::now() + timeout.min(Duration::from_secs(device.expires_in));
    let task = {
        let sign_in = Arc::clone(&sign_in);
        let device_code = device.device_code.clone();
        let mut interval = Duration::from_secs(device.interval.max(1));
        tokio::spawn(async move {
            let cancelled = sign_in.cancelled();
            tokio::pin!(cancelled);
            let poll = TokenRequest::DeviceCode {
                device_code,
                client_id: DEVICE_CLIENT_ID.into(),
            };
            let outcome = loop {
                if Instant::now() + interval > deadline {
                    break Err(
                        "the device code expired before it was approved; start again".to_string(),
                    );
                }
                tokio::select! {
                    () = tokio::time::sleep(interval) => {}
                    () = &mut cancelled => break Err("the sign-in was declined".to_string()),
                }
                match post_form(&format!("{origin}{}", routes::OAUTH_TOKEN), &poll.to_form()).await
                {
                    Ok((200, body)) => break accept_token(&daemon, &origin, &body).await,
                    Ok((status, body)) => match serde_json::from_str::<OAuthError>(&body) {
                        Ok(error) => match error.error {
                            OAuthErrorCode::AuthorizationPending => {}
                            OAuthErrorCode::SlowDown => {
                                interval += Duration::from_secs(SLOW_DOWN_STEP_SECS);
                            }
                            OAuthErrorCode::AccessDenied => {
                                break Err("the sign-in was denied in the browser".into());
                            }
                            OAuthErrorCode::ExpiredToken => {
                                break Err("the device code expired before it was approved; \
                                           start again"
                                    .into());
                            }
                            other => {
                                break Err(format!(
                                    "Imperium Cloud refused the sign-in ({})",
                                    other.as_str()
                                ));
                            }
                        },
                        Err(_) => break Err(format!("Imperium Cloud answered {status}")),
                    },
                    // A network blip: keep polling until the deadline.
                    Err(error) => tracing::info!(%error, "a device-code poll did not go through"),
                }
            };
            match outcome {
                Ok((key, account)) => match sign_in.offer(key, account) {
                    None => await_confirmation(daemon, &sign_in, deadline).await,
                    Some(unwanted) => {
                        if let Some(state) = daemon.upgrade() {
                            revoke_or_queue(&state, &origin, unwanted).await;
                        }
                    }
                },
                Err(message) => {
                    sign_in.set(Phase::Failed(message));
                }
            }
        })
    };
    *lock(&sign_in.task) = Some(task);
    Ok((sign_in, device))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(target: &str, host: &str) -> String {
        format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n\r\n")
    }

    #[test]
    fn only_the_redirect_with_the_right_state_on_the_given_address_counts() {
        let ok = head("/oauth/callback?code=c&state=s1", "127.0.0.1:9");
        assert!(matches!(judge(&ok, 9, "s1"), Verdict::Code(code) if code == "c"));
        for (request, why) in [
            (
                head("/oauth/callback?code=c&state=s2", "127.0.0.1:9"),
                "wrong state",
            ),
            (
                head("/oauth/callback?code=c&state=s1", "localhost:9"),
                "another host",
            ),
            (
                head("/oauth/callback?code=c&state=s1", "127.0.0.1:10"),
                "another port",
            ),
            (
                head("/other?code=c&state=s1", "127.0.0.1:9"),
                "another path",
            ),
            (
                head("/oauth/callback?code=c&code=d&state=s1", "127.0.0.1:9"),
                "malformed",
            ),
            (
                "POST /oauth/callback?code=c&state=s1 HTTP/1.1\r\nHost: 127.0.0.1:9\r\n\r\n".into(),
                "a POST",
            ),
            (
                "GET /oauth/callback?code=c&state=s1 HTTP/1.1\r\n\r\n".into(),
                "no host",
            ),
        ] {
            assert!(
                matches!(judge(&request, 9, "s1"), Verdict::Ignored),
                "{why}"
            );
        }
        let refused = head(
            "/oauth/callback?error=access_denied&state=s1",
            "127.0.0.1:9",
        );
        assert!(
            matches!(judge(&refused, 9, "s1"), Verdict::Refused(error) if error == "access_denied")
        );
        // A refusal with the wrong state is ignored too: nobody else can end the sign-in.
        let stray = head("/oauth/callback?error=access_denied&state=x", "127.0.0.1:9");
        assert!(matches!(judge(&stray, 9, "s1"), Verdict::Ignored));
    }
}
