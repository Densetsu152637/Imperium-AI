use super::*;

#[test]
fn a_session_recorded_as_unattended_resumes_unattended() {
    let meta = serde_json::json!({"background": false, "unattended": true});
    // What resume_from_meta builds from the meta: nothing else says it was unattended
    // (an auto-fix session's pre-approved tools are not restored).
    let options = SessionOptions {
        background: meta["background"].as_bool().unwrap_or(false),
        unattended: recorded_unattended(&meta),
        ..SessionOptions::default()
    };
    assert!(!session_attended(&options));
}

#[test]
fn a_session_recorded_before_the_key_existed_resumes_attended() {
    let legacy = serde_json::json!({"background": false, "model": "a:b"});
    let options = SessionOptions {
        unattended: recorded_unattended(&legacy),
        ..SessionOptions::default()
    };
    assert!(session_attended(&options));
    // A background session is unattended whatever its meta says about the key.
    let background = SessionOptions {
        background: true,
        ..SessionOptions::default()
    };
    assert!(!session_attended(&background));
    assert!(!session_attended(&SessionOptions {
        pre_approved: vec!["run_command".into()],
        ..SessionOptions::default()
    }));
    assert!(!session_attended(&SessionOptions {
        initiative_agent: Some("agent".into()),
        ..SessionOptions::default()
    }));
}
