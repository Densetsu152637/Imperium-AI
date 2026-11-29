//! The contract suite of `imperium-cloud-api` run against the fake: the same suite the real
//! service in the cloud repository runs against itself.

use imperium_cloud_api::contract::{ContractOptions, run_contract};
use imperium_cloud_api::currency::Currency;
use imperium_cloud_fake::{FakeCloud, FakeConfig};

#[tokio::test(flavor = "multi_thread")]
async fn the_fake_passes_the_contract_suite() {
    let fake = FakeCloud::start().await;
    let report = run_contract(&fake.url(), fake.test_key(), ContractOptions::default()).await;
    println!("{report}");
    report.assert_ok();
    assert!(
        report.passed() >= 40,
        "only {} cases passed:\n{report}",
        report.passed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fake_passes_for_an_aud_account_with_a_zdr_default() {
    let fake = FakeCloud::start_with(FakeConfig {
        currency: Currency::Aud,
        data_policy: imperium_cloud_api::policy::DataPolicy::Zdr,
        slow_down_step_secs: 5,
        ..FakeConfig::default()
    })
    .await;
    let options = ContractOptions {
        device_flow: false,
        ..ContractOptions::default()
    };
    let report = run_contract(&fake.url(), fake.test_key(), options).await;
    println!("{report}");
    report.assert_ok();
}
