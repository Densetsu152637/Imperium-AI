#[test]
fn only_https_or_a_plain_loopback_address_without_credentials_is_opened() {
    for good in [
        "https://example.com/authorize?x=1",
        "http://127.0.0.1:8252/callback",
    ] {
        assert!(super::opener::is_openable(good), "{good}");
    }
    for bad in [
        "http://127.0.0.1:x@evil.com/",
        "http://127.0.0.1:80@evil.com/",
        "http://user@127.0.0.1:8252/",
        "https://user:pw@example.com/",
        "http://localhost:8252/",
        "http://127.0.0.1/",
        "http://127.0.0.1.evil.com:8252/",
        "file:///etc/passwd",
        "https://exa mple.com/",
    ] {
        assert!(!super::opener::is_openable(bad), "{bad}");
    }
}

use super::*;

/// A daemon that stops while a sign-in waits for its confirmation keeps the minted key only
/// to revoke it (`imperium.cloud.revoke_pending`), never as the device key.
#[test]
fn a_key_waiting_for_confirmation_is_queued_for_revoking_when_the_daemon_stops() {
    let store: Arc<dyn imperium_config::SecretStore> =
        Arc::new(imperium_config::MemorySecrets::new());
    let secrets = CloudSecrets::new(Arc::clone(&store));
    let key = ApiKey::from_body(
        imperium_cloud_client::key::KeyKind::Test,
        "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345",
    )
    .unwrap();
    let cloud = Cloud::new(secrets.clone());
    let sign_in = sign_in::SignIn::awaiting_for_tests(
        key.clone(),
        AccountInfo {
            email: "a@example.test".into(),
            provider: IdentityProvider::Google,
        },
    );
    lock(&cloud.sign_ins).insert(sign_in.id.clone(), sign_in);
    drop(cloud);
    assert_eq!(pending_revocations(&secrets), [key]);
    assert_eq!(secrets.load(CloudSecret::Key).unwrap(), None);
}
