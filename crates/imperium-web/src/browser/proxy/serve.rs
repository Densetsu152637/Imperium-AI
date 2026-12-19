//! One browser connection: a plain exchange or a `CONNECT` tunnel.

use super::answer::{forward_head, parse_answer};
use super::body::{BadBody, Body};
use super::head::{
    BAD_ANSWER, BUSY, HeadError, Kind, SLOW, TOO_LARGE, UNREACHABLE, parse_head, plan, read_head,
    refuse,
};
use super::route::{connect_any, route};
use super::{MAX_ANSWER_HEAD, MAX_HEAD, MAX_INTERIM, REFUSAL_WRITE, State};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep_until, timeout};

pub(super) async fn serve(state: Arc<State>, mut client: TcpStream) {
    let _ = client.set_nodelay(true);
    let head = timeout(
        state.limits.request_head,
        read_head(&mut client, Vec::new(), MAX_HEAD, None),
    )
    .await;
    let (head, early) = match head {
        Ok(Ok(parts)) => parts,
        Ok(Err(HeadError::Closed)) => return,
        Ok(Err(HeadError::TooLarge)) => return refuse(&mut client, TOO_LARGE).await,
        Err(_) => return refuse(&mut client, SLOW).await,
    };
    let request = match parse_head(&head) {
        Ok(request) => request,
        Err(fail) => return refuse(&mut client, fail).await,
    };
    let plan = match plan(&request) {
        Ok(plan) => plan,
        Err(fail) => return refuse(&mut client, fail).await,
    };
    let addresses = match route(&state, &plan.target).await {
        Ok(addresses) => addresses,
        Err(fail) => {
            tracing::debug!(
                port = plan.target.port,
                status = fail.0,
                "the browser proxy refused a request"
            );
            return refuse(&mut client, fail).await;
        }
    };
    let permit = timeout(
        state.limits.queue_wait,
        Arc::clone(&state.permits).acquire_owned(),
    )
    .await;
    let Ok(Ok(_permit)) = permit else {
        return refuse(&mut client, BUSY).await;
    };
    let Some(mut upstream) = connect_any(&state, &addresses).await else {
        return refuse(&mut client, UNREACHABLE).await;
    };
    let _ = upstream.set_nodelay(true);
    match plan.kind {
        Kind::Tunnel => {
            if client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .is_err()
            {
                return;
            }
            if !early.is_empty() && upstream.write_all(&early).await.is_err() {
                return;
            }
            let (client_read, client_write) = client.into_split();
            let (upstream_read, upstream_write) = upstream.into_split();
            tunnel(
                (client_read, client_write),
                (upstream_read, upstream_write),
                state.limits.idle,
            )
            .await;
        }
        Kind::Plain {
            authority,
            path,
            body,
        } => {
            let head = forward_head(&request, &authority, &path);
            if upstream.write_all(&head).await.is_err() {
                return;
            }
            let head_request = request.method == "HEAD";
            plain_exchange(
                client,
                upstream,
                (early, body),
                head_request,
                state.limits.idle,
            )
            .await;
        }
    }
}

/// One plain request's body, then its answer, then the end of both connections. Only the
/// request's own body goes up (what the browser sends after it is read and dropped), and only
/// the answer goes down, its head rewritten to `Connection: close`: neither connection carries
/// a second exchange.
pub(super) async fn plain_exchange(
    client: TcpStream,
    upstream: TcpStream,
    (early, body): (Vec<u8>, Body),
    head_request: bool,
    idle: Duration,
) {
    let (mut client_read, mut client_write) = client.into_split();
    let (upstream_read, mut upstream_write) = upstream.into_split();
    let activity = Activity::new();
    {
        let up = async {
            let sent = send_body(
                &mut client_read,
                &mut upstream_write,
                body,
                &early,
                &activity,
            )
            .await;
            if sent.is_err() {
                // The request did not arrive whole, or its body broke its framing.
                return;
            }
            // Read and dropped, so that closing does not reset the answer away. Not activity:
            // it keeps nothing open.
            let mut sink = vec![0_u8; 4096];
            while matches!(client_read.read(&mut sink).await, Ok(read) if read > 0) {}
            std::future::pending::<()>().await;
        };
        let down = answer(upstream_read, &mut client_write, head_request, &activity);
        tokio::select! {
            () = down => {}
            () = up => {}
            () = activity.idle_for(idle) => {}
        }
    }
    let _ = timeout(REFUSAL_WRITE, client_write.shutdown()).await;
}

/// Sends the request's body (its first bytes in `early`) and stops at its end.
pub(super) async fn send_body<R, W>(
    from: &mut R,
    to: &mut W,
    mut body: Body,
    early: &[u8],
    activity: &Activity,
) -> Result<(), BadBody>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let used = body.take(early)?;
    if used > 0 {
        to.write_all(&early[..used]).await.map_err(|_| BadBody)?;
        activity.touch();
    }
    let mut buffer = vec![0_u8; 16 * 1024];
    while !body.done() {
        let read = match from.read(&mut buffer).await {
            Ok(0) | Err(_) => return Err(BadBody),
            Ok(read) => read,
        };
        activity.touch();
        let used = body.take(&buffer[..read])?;
        to.write_all(&buffer[..used]).await.map_err(|_| BadBody)?;
        activity.touch();
    }
    Ok(())
}

/// Passes the upstream's answer to the browser: its interim answers and its final one, each
/// head rewritten, then the final one's body up to its end, and nothing after it. An answer
/// that cannot be parsed before anything was passed on is refused with a `502`.
pub(super) async fn answer<R, W>(mut from: R, to: &mut W, head_request: bool, activity: &Activity)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut pending = Vec::new();
    let mut passed = false;
    for _ in 0..=MAX_INTERIM {
        let parsed = match read_head(&mut from, pending, MAX_ANSWER_HEAD, Some(activity)).await {
            Ok((head, rest)) => parse_answer(&head, head_request).map(|answer| (answer, rest)),
            Err(_) => Err(BAD_ANSWER),
        };
        let (answer, rest) = match parsed {
            Ok(parsed) => parsed,
            Err(fail) => {
                if !passed {
                    refuse(to, fail).await;
                }
                return;
            }
        };
        if to.write_all(&answer.head).await.is_err() {
            return;
        }
        passed = true;
        activity.touch();
        if answer.interim {
            pending = rest;
            continue;
        }
        let mut body = answer.body;
        let Ok(used) = body.take(&rest) else {
            return;
        };
        if used > 0 && to.write_all(&rest[..used]).await.is_err() {
            return;
        }
        let mut buffer = vec![0_u8; 16 * 1024];
        while !body.done() {
            let read = match from.read(&mut buffer).await {
                Ok(0) | Err(_) => return,
                Ok(read) => read,
            };
            activity.touch();
            let Ok(used) = body.take(&buffer[..read]) else {
                return;
            };
            if to.write_all(&buffer[..used]).await.is_err() {
                return;
            }
            activity.touch();
        }
        return;
    }
    // Too many interim answers: what has been passed on stays, and the exchange ends.
}

/// When bytes last moved, for the idle limit.
pub(super) struct Activity {
    pub(super) base: Instant,
    pub(super) last: AtomicU64,
}

impl Activity {
    pub(super) fn new() -> Self {
        Activity {
            base: Instant::now(),
            last: AtomicU64::new(0),
        }
    }

    pub(super) fn touch(&self) {
        let elapsed = self.base.elapsed().as_millis();
        self.last.store(
            u64::try_from(elapsed).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    /// Returns once nothing has moved for `limit`.
    pub(super) async fn idle_for(&self, limit: Duration) {
        loop {
            let last = Duration::from_millis(self.last.load(Ordering::Relaxed));
            let due = self.base + last + limit;
            if Instant::now() >= due {
                return;
            }
            sleep_until(due).await;
        }
    }
}

pub(super) async fn pump<R, W>(mut from: R, mut to: W, activity: &Activity)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0_u8; 16 * 1024];
    loop {
        let read = match from.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        activity.touch();
        if to.write_all(&buffer[..read]).await.is_err() {
            return;
        }
        activity.touch();
    }
    let _ = to.shutdown().await;
}

/// Copies a tunnel's bytes both ways until both ends are done, or until nothing has moved for
/// `idle`.
pub(super) async fn tunnel<CR, CW, UR, UW>(
    (client_read, client_write): (CR, CW),
    (upstream_read, upstream_write): (UR, UW),
    idle: Duration,
) where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
    UR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    let activity = Activity::new();
    let up = pump(client_read, upstream_write, &activity);
    let down = pump(upstream_read, client_write, &activity);
    tokio::select! {
        _ = async { tokio::join!(up, down) } => {}
        () = activity.idle_for(idle) => {}
    }
}
