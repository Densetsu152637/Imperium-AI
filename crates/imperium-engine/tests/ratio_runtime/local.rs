//! Ratio's calls to a local model: a lease per call under the turn's bounded holders, the
//! session's cap on the model, the reservation checked before the first byte, and the resend
//! rules that never repeat a delta.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use imperium_api::Usage;
use imperium_api::{
    AcquireFuture, Availability, LocalLease, LocalModels, LocalPresence, LocalRequest,
};
use imperium_models::ChatRequest as Request;
use ratio::host::Finish;

use super::*;

/// What a local model's client does with its next call.
#[derive(Debug, Clone)]
enum Step {
    /// Streams `text`, then ends with `finish`.
    Reply(&'static str, &'static str),
    /// Fails before any text: the context is full.
    Overflow,
    /// Streams `text`, then fails: the context filled mid-reply.
    ThenOverflow(&'static str),
    /// Never answers.
    Hang,
}

/// One request as the client saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    max_tokens: Option<u32>,
    slot: Option<u32>,
}

/// A client for the local model: a script of steps, a short delay on the rest, and a record.
#[derive(Debug, Default)]
struct Local {
    script: Mutex<VecDeque<Step>>,
    seen: Mutex<Vec<Seen>>,
}

impl ChatClient for Local {
    fn stream<'a>(
        &'a self,
        request: Request<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        self.seen.lock().unwrap().push(Seen {
            max_tokens: request.max_tokens,
            slot: request.slot,
        });
        let step = self.script.lock().unwrap().pop_front();
        Box::pin(async move {
            match step {
                None => {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    on_text("ok");
                    Ok(done("ok", "stop"))
                }
                Some(Step::Reply(text, finish)) => {
                    on_text(text);
                    Ok(done(text, finish))
                }
                Some(Step::Overflow) => Err(overflow()),
                Some(Step::ThenOverflow(text)) => {
                    on_text(text);
                    Err(overflow())
                }
                Some(Step::Hang) => std::future::pending().await,
            }
        })
    }
}

fn done(text: &str, finish: &str) -> Completion {
    Completion {
        text: text.into(),
        finish_reason: Some(finish.into()),
        usage: Some(Usage {
            prompt_tokens: 10,
            completion_tokens: 2,
            ..Usage::default()
        }),
        ..Completion::default()
    }
}

fn overflow() -> ModelError {
    ModelError::Status {
        status: 400,
        body: "Context size has been exceeded.".into(),
        retry_after_s: None,
    }
}

/// Counts a lease as held until it is dropped.
struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A runtime with `slots` slots whose leases reserve `reservation` tokens of reply (none when a
/// call asks for no cap), and that counts what it hands out.
#[derive(Debug)]
struct Runtime {
    slots: u32,
    reservation: Option<u32>,
    held: Arc<AtomicUsize>,
    peak: AtomicUsize,
    acquired: Mutex<Vec<(String, LocalRequest)>>,
    attached: AtomicUsize,
    /// Each attachment as (model, holder).
    attachments: Mutex<Vec<(String, String)>>,
    sleeping: Arc<AtomicUsize>,
    /// A token the next `acquire_with` cancels, then forgets.
    cancel_on_acquire: Mutex<Option<CancelToken>>,
}

impl Runtime {
    fn new(slots: u32, reservation: Option<u32>) -> Arc<Self> {
        Arc::new(Runtime {
            slots,
            reservation,
            held: Arc::default(),
            peak: AtomicUsize::new(0),
            acquired: Mutex::default(),
            attached: AtomicUsize::new(0),
            attachments: Mutex::default(),
            sleeping: Arc::default(),
            cancel_on_acquire: Mutex::default(),
        })
    }

    fn holders(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .acquired
            .lock()
            .unwrap()
            .iter()
            .map(|(holder, _)| holder.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn slots(&self, _model: &str) -> Option<u32> {
        Some(self.slots)
    }

    fn planned_context(&self, _model: &str) -> Option<u64> {
        Some(8_192)
    }

    fn attach(&self, model: &str, holder: &str) -> LocalPresence {
        self.attached.fetch_add(1, Ordering::SeqCst);
        self.attachments
            .lock()
            .unwrap()
            .push((model.to_owned(), holder.to_owned()));
        LocalPresence::untracked()
    }

    fn waiting(&self, _model: &str, _holder: &str) -> LocalPresence {
        self.sleeping.fetch_add(1, Ordering::SeqCst);
        let sleeping = Arc::clone(&self.sleeping);
        LocalPresence::new(Held(sleeping))
    }

    fn acquire<'a>(&'a self, model: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(model, holder, LocalRequest::default())
    }

    fn acquire_with<'a>(
        &'a self,
        _model: &'a str,
        holder: &'a str,
        request: LocalRequest,
    ) -> AcquireFuture<'a> {
        self.acquired
            .lock()
            .unwrap()
            .push((holder.to_owned(), request));
        if let Some(cancel) = self.cancel_on_acquire.lock().unwrap().take() {
            cancel.cancel();
        }
        let now = self.held.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        let room = if request.uncapped {
            None
        } else {
            self.reservation
        };
        let lease = LocalLease::new(
            "http://fake/v1".into(),
            Some(0),
            room,
            Held(Arc::clone(&self.held)),
        );
        Box::pin(async move { Ok(lease) })
    }
}

fn local_model() -> ResolvedModel {
    model("local:q", "q", "llamacpp", true)
}

/// A host over the local model, each of `names` an entry of its own agent's turn.
fn local_host(
    rt: &tokio::runtime::Runtime,
    runtime: &Arc<Runtime>,
    client: &Arc<Local>,
    agent: &str,
) -> (Arc<RatioHost>, Arc<LastUsage>, Events) {
    let mut clients = ChatClients::default();
    let served: Arc<dyn ChatClient> = Arc::clone(client) as Arc<dyn ChatClient>;
    clients.register("llamacpp", move |_http, _endpoint| Arc::clone(&served));
    let models = Arc::new(ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        Some(Arc::clone(runtime) as Arc<dyn LocalModels>),
    ));
    entry_host(rt, &models, agent)
}

fn entry_host(
    rt: &tokio::runtime::Runtime,
    models: &Arc<ModelRuntime>,
    agent: &str,
) -> (Arc<RatioHost>, Arc<LastUsage>, Events) {
    let events: Events = Arc::default();
    let usage = Arc::new(LastUsage::default());
    let mut config = HostConfig::new(rt.handle().clone(), scope());
    let told = Arc::clone(&events);
    config.models = vec![
        ModelEntry::new("m", local_model(), Arc::clone(models), card(true))
            .calling_as(
                agent,
                &format!("s/{agent}"),
                Priority::Interactive,
                Arc::new(move |event| told.lock().unwrap().push(event)),
            )
            .with_turn_holders(true),
    ];
    config.usage = Some(usage.clone() as Arc<dyn UsageSink>);
    (RatioHost::new(config), usage, events)
}

fn call(host: &Arc<RatioHost>, req: ModelRequest) -> Box<dyn ModelStream> {
    Arc::clone(host).stream(frame(&scope()), effect(&CancelToken::new()), req)
}

#[test]
fn a_local_call_runs_end_to_end_under_a_pool_holder_with_its_prompt_estimated() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(4, Some(500)), Arc::new(Local::default()));
    let (host, usage, events) = local_host(&rt, &runtime_, &client, "root");
    let (deltas, end) = drain(&mut call(&host, request("m")));
    assert_eq!(deltas, ["ok"]);
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");
    assert_eq!(
        runtime_.holders(),
        ["s/root/p0"],
        "a stateless call takes the pool"
    );
    let (_, asked) = runtime_.acquired.lock().unwrap()[0];
    assert!(asked.prompt_tokens.is_some_and(|n| n > 64), "{asked:?}");
    assert_eq!(
        runtime_.held.load(Ordering::SeqCst),
        0,
        "the slot was freed"
    );
    assert_eq!(
        client.seen.lock().unwrap()[0].slot,
        Some(0),
        "pinned to the lease's slot"
    );
    assert_eq!(usage.charges().len(), 1);
    assert_eq!(completed(&events).len(), 1);
    assert!(
        runtime_.attached.load(Ordering::SeqCst) >= 1,
        "the turn is attached"
    );
}

#[test]
fn parallel_calls_stay_within_the_sessions_cap_on_the_pool_holders() {
    let rt = runtime();
    // 4 slots: k = 2.
    let (runtime_, client) = (Runtime::new(4, Some(500)), Arc::new(Local::default()));
    let (host, _usage, _events) = local_host(&rt, &runtime_, &client, "root");
    let mut streams: Vec<_> = (0..8).map(|_| call(&host, request("m"))).collect();
    for stream in &mut streams {
        let (_, end) = drain(stream);
        assert!(matches!(end, StreamItem::End(_)), "{end:?}");
    }
    assert!(
        runtime_.peak.load(Ordering::SeqCst) <= 2,
        "{:?}",
        runtime_.peak
    );
    assert_eq!(runtime_.acquired.lock().unwrap().len(), 8);
    assert!(
        runtime_
            .holders()
            .iter()
            .all(|h| h == "s/root/p0" || h == "s/root/p1"),
        "{:?}",
        runtime_.holders()
    );
}

#[test]
fn two_agents_of_one_session_share_the_cap() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(4, Some(500)), Arc::new(Local::default()));
    let mut clients = ChatClients::default();
    let served: Arc<dyn ChatClient> = Arc::clone(&client) as Arc<dyn ChatClient>;
    clients.register("llamacpp", move |_http, _endpoint| Arc::clone(&served));
    let models = Arc::new(ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        Some(Arc::clone(&runtime_) as Arc<dyn LocalModels>),
    ));
    let (one, _, _) = entry_host(&rt, &models, "a");
    let (two, _, _) = entry_host(&rt, &models, "b");
    let mut streams: Vec<_> = (0..4)
        .flat_map(|_| [call(&one, request("m")), call(&two, request("m"))])
        .collect();
    for stream in &mut streams {
        drain(stream);
    }
    assert!(
        runtime_.peak.load(Ordering::SeqCst) <= 2,
        "both agents together hold at most k leases: {:?}",
        runtime_.peak
    );
    assert_eq!(runtime_.acquired.lock().unwrap().len(), 8);
}

#[test]
fn a_cancelled_call_frees_its_lease_holder_and_place() {
    let rt = runtime();
    // One slot: k = 1, so a place that was not freed would block the next call for good.
    let (runtime_, client) = (Runtime::new(1, Some(500)), Arc::new(Local::default()));
    client.script.lock().unwrap().push_back(Step::Hang);
    let (host, _usage, _events) = local_host(&rt, &runtime_, &client, "root");
    let cancel = CancelToken::new();
    let mut first = Arc::clone(&host).stream(frame(&scope()), effect(&cancel), request("m"));
    // Wait for the request itself, not only the lease: a cancel between the two sends nothing
    // and leaves `Hang` scripted for the second call.
    let deadline = Instant::now() + Duration::from_secs(10);
    while client.seen.lock().unwrap().is_empty() {
        assert!(
            Instant::now() < deadline,
            "the client did not see the request within 10 seconds"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    cancel.cancel();
    let (_, end) = drain(&mut first);
    assert!(
        matches!(end, StreamItem::End(ref e) if e.finish == Finish::Cancelled),
        "{end:?}"
    );
    drop(first);
    assert_eq!(
        runtime_.held.load(Ordering::SeqCst),
        0,
        "the lease dropped with the call"
    );
    let (_, end) = drain(&mut call(&host, request("m")));
    assert!(
        matches!(end, StreamItem::End(_)),
        "the place was freed: {end:?}"
    );
}

#[test]
fn a_call_cancelled_while_it_takes_its_lease_frees_it_and_its_place() {
    let rt = runtime();
    // One slot: k = 1, so a place that was not freed would block the next call for good.
    let (runtime_, client) = (Runtime::new(1, Some(500)), Arc::new(Local::default()));
    let (host, _usage, _events) = local_host(&rt, &runtime_, &client, "root");
    let cancel = CancelToken::new();
    *runtime_.cancel_on_acquire.lock().unwrap() = Some(cancel.clone());
    // No script: whether or not the request is sent before the cancel is seen, nothing hangs.
    let mut first = Arc::clone(&host).stream(frame(&scope()), effect(&cancel), request("m"));
    let (_, end) = drain(&mut first);
    assert!(
        matches!(end, StreamItem::End(ref e) if e.finish == Finish::Cancelled),
        "{end:?}"
    );
    assert!(
        runtime_.cancel_on_acquire.lock().unwrap().is_none(),
        "cancelled inside acquire_with"
    );
    drop(first);
    assert_eq!(
        runtime_.held.load(Ordering::SeqCst),
        0,
        "the lease dropped with the call"
    );
    let (_, end) = drain(&mut call(&host, request("m")));
    assert!(
        matches!(end, StreamItem::End(_)),
        "the place was freed: {end:?}"
    );
}

#[test]
fn a_labelled_request_reaches_a_local_model_and_is_refused_by_a_hosted_one() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(2, Some(500)), Arc::new(Local::default()));
    let (host, _, _) = local_host(&rt, &runtime_, &client, "root");
    let mut secret = request("m");
    secret.secret = true;
    let (_, end) = drain(&mut call(&host, secret));
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");

    let hosted = Gateway::new(0);
    let (host, _, _) = super::host(
        &rt,
        vec![("hosted", Arc::clone(&hosted))],
        vec![("m", model("e:m", "m-id", "hosted", false))],
    );
    let mut secret = request("m");
    secret.secret = true;
    let (_, end) = drain(&mut call(&host, secret));
    assert!(
        matches!(end, StreamItem::Failed(HostError::Denied { .. }, None)),
        "{end:?}"
    );
    assert_eq!(hosted.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn a_cap_above_the_reservation_opens_again_uncapped_before_sending_with_no_repeated_delta() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(2, Some(100)), Arc::new(Local::default()));
    let (host, _, _) = local_host(&rt, &runtime_, &client, "root");
    let mut req = request("m");
    req.max_tokens = Some(500);
    let (deltas, end) = drain(&mut call(&host, req));
    assert_eq!(deltas, ["ok"], "one call, no repeated delta");
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");
    let asked = runtime_.acquired.lock().unwrap();
    assert_eq!(asked.len(), 2, "opened again");
    assert!(!asked[0].1.uncapped && asked[1].1.uncapped);
    let seen = client.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "one request was sent");
    assert_eq!(seen[0].max_tokens, Some(500), "the program's own cap");
}

#[test]
fn a_context_overflow_before_any_delta_is_sent_once_more_with_two_charges() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(2, Some(100)), Arc::new(Local::default()));
    client.script.lock().unwrap().push_back(Step::Overflow);
    let (host, usage, _) = local_host(&rt, &runtime_, &client, "root");
    let (deltas, end) = drain(&mut call(&host, request("m")));
    assert_eq!(deltas, ["ok"]);
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");
    let asked = runtime_.acquired.lock().unwrap();
    assert_eq!(asked.len(), 2);
    assert!(asked[1].1.uncapped, "the resend is uncapped");
    assert_eq!(usage.charges().len(), 2, "a charge per attempt");
}

#[test]
fn a_reply_cut_by_the_reservation_after_deltas_is_max_tokens_with_a_notice_and_no_resend() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(2, Some(100)), Arc::new(Local::default()));
    client
        .script
        .lock()
        .unwrap()
        .push_back(Step::Reply("abc", "length"));
    let (host, _, events) = local_host(&rt, &runtime_, &client, "root");
    let (deltas, end) = drain(&mut call(&host, request("m")));
    assert_eq!(deltas, ["abc"]);
    assert!(
        matches!(end, StreamItem::End(ref e) if e.finish == Finish::MaxTokens),
        "{end:?}"
    );
    assert_eq!(client.seen.lock().unwrap().len(), 1, "not resent");
    assert_eq!(
        client.seen.lock().unwrap()[0].max_tokens,
        Some(100),
        "sent with the reservation, as the program set no cap"
    );
    let notices: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Notice { message } => Some(message.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        notices,
        [
            "the reply of the local model m was cut where the room reserved for it ended; ask for a longer reply with `max_tokens` to take more"
        ]
    );
}

#[test]
fn the_programs_own_cap_cutting_the_reply_is_max_tokens_without_a_notice() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(2, Some(500)), Arc::new(Local::default()));
    client
        .script
        .lock()
        .unwrap()
        .push_back(Step::Reply("abc", "length"));
    let (host, _, events) = local_host(&rt, &runtime_, &client, "root");
    let mut req = request("m");
    req.max_tokens = Some(50);
    let (_, end) = drain(&mut call(&host, req));
    assert!(
        matches!(end, StreamItem::End(ref e) if e.finish == Finish::MaxTokens),
        "{end:?}"
    );
    assert!(
        !events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, SessionEvent::Notice { .. }))
    );
}

#[test]
fn a_context_overflow_after_deltas_fails_the_call_and_is_not_resent() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(2, Some(100)), Arc::new(Local::default()));
    client
        .script
        .lock()
        .unwrap()
        .push_back(Step::ThenOverflow("abc"));
    let (host, _, _) = local_host(&rt, &runtime_, &client, "root");
    let (deltas, end) = drain(&mut call(&host, request("m")));
    assert_eq!(deltas, ["abc"]);
    assert!(
        matches!(
            end,
            StreamItem::Failed(HostError::ModelFailed { .. }, Some(_))
        ),
        "{end:?}"
    );
    assert_eq!(client.seen.lock().unwrap().len(), 1);
}

#[test]
fn a_call_is_never_opened_uncapped_twice() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(2, Some(100)), Arc::new(Local::default()));
    {
        let mut script = client.script.lock().unwrap();
        script.push_back(Step::Overflow);
        script.push_back(Step::Overflow);
    }
    let (host, _, _) = local_host(&rt, &runtime_, &client, "root");
    let mut req = request("m");
    req.max_tokens = Some(500);
    let (_, end) = drain(&mut call(&host, req));
    assert!(
        matches!(
            end,
            StreamItem::Failed(HostError::ModelFailed { .. }, Some(_))
        ),
        "{end:?}"
    );
    // Opened uncapped for the cap, so the overflow is not a reason to open it again.
    assert_eq!(runtime_.acquired.lock().unwrap().len(), 2);
    assert_eq!(client.seen.lock().unwrap().len(), 1);
}

#[test]
fn an_empty_reply_cut_by_the_reservation_is_sent_again_but_one_cut_by_the_programs_cap_is_not() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(2, Some(100)), Arc::new(Local::default()));
    client
        .script
        .lock()
        .unwrap()
        .push_back(Step::Reply("", "length"));
    let (host, _, _) = local_host(&rt, &runtime_, &client, "root");
    let (deltas, end) = drain(&mut call(&host, request("m")));
    assert_eq!(deltas, ["ok"], "the reservation's cut is made good once");
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");
    assert_eq!(client.seen.lock().unwrap().len(), 2);

    let (runtime_, client) = (Runtime::new(2, Some(500)), Arc::new(Local::default()));
    client
        .script
        .lock()
        .unwrap()
        .push_back(Step::Reply("", "length"));
    let (host, _, _) = local_host(&rt, &runtime_, &client, "root");
    let mut req = request("m");
    req.max_tokens = Some(50);
    let (deltas, end) = drain(&mut call(&host, req));
    assert!(deltas.is_empty());
    assert!(
        matches!(end, StreamItem::End(ref e) if e.finish == Finish::MaxTokens),
        "the program's own cap is its own to handle: {end:?}"
    );
    assert_eq!(client.seen.lock().unwrap().len(), 1, "not sent again");
}

#[test]
fn a_local_alias_keeps_the_roots_claim_and_gets_holders_of_its_own() {
    let rt = runtime();
    let (runtime_, client) = (Runtime::new(4, Some(500)), Arc::new(Local::default()));
    let mut clients = ChatClients::default();
    let served: Arc<dyn ChatClient> = Arc::clone(&client) as Arc<dyn ChatClient>;
    clients.register("llamacpp", move |_http, _endpoint| Arc::clone(&served));
    let models = Arc::new(ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        Some(Arc::clone(&runtime_) as Arc<dyn LocalModels>),
    ));
    let mut config = HostConfig::new(rt.handle().clone(), scope());
    let entry = |name: &str, model: ResolvedModel, own: bool| {
        ModelEntry::new(name, model, Arc::clone(&models), card(true))
            .calling_as("root", "s/root", Priority::Interactive, Arc::new(|_| {}))
            .with_turn_holders(own)
    };
    config.models = vec![
        entry("m", local_model(), true),
        entry("big", model("local:big", "big", "llamacpp", true), false),
    ];
    let host = RatioHost::new(config);
    let attachments = |runtime_: &Runtime| runtime_.attachments.lock().unwrap().clone();
    // The alias is declared but not called: only the root's holder is attached, to the root's
    // model.
    assert_eq!(
        attachments(&runtime_),
        [("q".to_owned(), "s/root".to_owned())]
    );

    let (_, end) = drain(&mut call(&host, request("big")));
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");
    // Called: its holders are its own, named after it, attached at the call; the root's holder
    // never moves to the alias's model.
    assert_eq!(runtime_.holders(), ["s/root/big/p0"]);
    let attached = attachments(&runtime_);
    assert!(attached.contains(&("big".to_owned(), "s/root/big/p0".to_owned())));
    assert!(
        !attached
            .iter()
            .any(|(model, holder)| model == "big" && holder == "s/root"),
        "{attached:?}"
    );
}
