use super::*;

/// A model endpoint with a tokenizer that counts words.
struct Counting;

impl std::fmt::Debug for Counting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Counting")
    }
}

impl ChatClient for Counting {
    fn stream<'a>(
        &'a self,
        _request: ChatRequest<'a>,
        _on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async { Ok(Completion::default()) })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        Some(self)
    }
}

impl Tokenizer for Counting {
    fn server(&self) -> &str {
        "counting"
    }

    fn count_tokens<'a>(&'a self, text: &'a str) -> TokenFuture<'a, u64> {
        Box::pin(async move { Ok(text.split_whitespace().count() as u64) })
    }

    fn template_tokens<'a>(
        &'a self,
        _messages: &'a serde_json::Value,
        _tools: &'a [serde_json::Value],
    ) -> TokenFuture<'a, u64> {
        Box::pin(async { Ok(0) })
    }

    fn context_window(&self) -> TokenFuture<'_, Option<u64>> {
        Box::pin(async { Ok(None) })
    }
}

fn counted(rt: &tokio::runtime::Runtime, model: &str, what: Countable) -> ratio::host::TokenCount {
    let scope = session_scope();
    let host = host_with(
        rt,
        scope.clone(),
        vec![
            entry("probe", Arc::new(Counting), Location::Local, local_card()),
            entry("other", Arc::new(Counting), Location::Local, local_card()),
        ],
    );
    ratio::block_on(host.count_tokens(root_frame(&scope), None, ModelRef(Arc::from(model)), what))
        .expect("a count")
}

fn text(t: &str) -> Countable {
    Countable::Text(ratio::host::Labelled::new(t.to_owned(), Labels::NONE))
}

#[test]
fn text_for_the_frames_own_model_is_counted_exactly() {
    let rt = runtime();
    let count = counted(&rt, "probe", text("one two three"));
    assert_eq!((count.tokens, count.method), (3, CountMethod::Exact));
}

#[test]
fn a_rendered_request_is_only_ever_estimated() {
    let rt = runtime();
    let rendered = Countable::Rendered(Arc::new(Rendered {
        system: vec![Part {
            section: "system",
            text: "one two three".to_owned(),
            trusted: true,
            labels: Labels::NONE,
        }],
        messages: Vec::new(),
    }));
    let count = counted(&rt, "probe", rendered);
    assert_eq!(count.method, CountMethod::Estimated);
}

#[test]
fn a_count_for_another_model_is_only_an_estimate() {
    let rt = runtime();
    let count = counted(&rt, "other", text("one two three"));
    assert_eq!(count.method, CountMethod::Estimated);
    let unknown = counted(&rt, "nobody", text("one two three"));
    assert_eq!(unknown.method, CountMethod::Estimated);
}

/// Ratio v0.7.0 reads tape versions 8 and 9 only: a version 3 tape is refused, with the versions named.
#[test]
fn a_tape_of_an_older_version_is_refused() {
    let rt = runtime();
    let host = host_with(
        &rt,
        session_scope(),
        vec![entry(
            "probe",
            Arc::new(Counting),
            Location::Local,
            local_card(),
        )],
    );
    let input = TurnInput {
        message: "Is it on?".to_owned(),
        index: 0,
        resumed: false,
    };
    let old = r#"{"tape":3,"ratio":"0.5.2","ir":2,"mode":"default","headless":true}"#;
    let refused = ratio::block_on(run_turn_with(
        &host,
        &probe("probe", PROBE),
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: None,
            tape: Some(TapeMode::Replay {
                tape: old.to_owned(),
                key: Keys::derive(&[7; 32]).tape(),
            }),
        },
    ))
    .expect_err("the old tape is refused");
    assert!(refused.contains("the tape was refused"), "{refused}");
    assert!(refused.contains("reads versions [8, 9, 10]"), "{refused}");
}

/// RatioHost stage 4: a labelled value the host shows (an event's argument) leaves it only as
/// `[secret: <digest>]` under the session's `k_redact`, the same digest for the same value
/// and another under another session's key; an unlabelled one is shown as it is.
#[test]
fn a_labelled_event_argument_is_shown_by_its_k_redact_digest() {
    let rt = runtime();
    let shown = |key: [u8; 32]| {
        let mut config = HostConfig::new(rt.handle().clone(), Scope::session());
        config.redact_key = Some(key);
        let host = RatioHost::new(config);
        let secret = Value::text("hunter2").with_labels(Labels::source(0));
        let event = ratio::host::RatioEvent {
            builtin: Arc::from("log.info"),
            key: effect(&CancelToken::new()).key,
            args: vec![
                (Arc::from("plain"), Value::text("visible")),
                (Arc::from("pw"), secret),
            ],
            secret: true,
        };
        host.emit(&root_frame(&Scope::session()), event)
            .expect("a log takes a labelled value, redacted");
        host.events().join("\n")
    };
    let key = Keys::derive(&[3; 32]).redact();
    let first = shown(key);
    assert!(!first.contains("hunter2"), "{first}");
    assert!(first.contains("plain=visible"), "{first}");
    let digest = imperium_engine::ratio::redacted(&key, "hunter2");
    assert!(digest.starts_with("[secret: ") && digest.len() == "[secret: ]".len() + 64);
    assert!(first.contains(&format!("pw={digest}")), "{first}");
    assert_eq!(shown(key), first, "the same value, the same digest");
    let other = shown(Keys::derive(&[4; 32]).redact());
    assert_ne!(other, first, "another session's key, another digest");
}
