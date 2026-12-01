use super::*;
use imperium_cloud_api::catalogue::{Capabilities, Pricing, RoutePolicy};
use imperium_cloud_api::currency::Currency;
use imperium_config::{CloudSecret, CloudSecrets, Location, MemorySecrets, Paths, SecretStore};
use imperium_engine::{CatalogModel, ResolvedModel, TaskRequest, route_noted};

fn entry(id: &str) -> ModelEntry {
    ModelEntry {
        id: id.into(),
        object: "model".into(),
        created: 0,
        owned_by: "p".into(),
        pricing: Pricing {
            currency: Currency::Usd,
            price_version: "v".into(),
            input_micro_per_mtok: 1,
            cached_input_micro_per_mtok: 1,
            output_micro_per_mtok: 1,
            reasoning_micro_per_mtok: 1,
        },
        context_window: 128_000,
        max_output: 8_000,
        capabilities: Capabilities {
            tools: true,
            vision: false,
            reasoning: false,
            prompt_caching: false,
        },
        data_policy: vec![RoutePolicy {
            provider: "p".into(),
            trains_on_data: false,
            retention_days: None,
            zdr: false,
            regions: Vec::new(),
        }],
    }
}

#[test]
fn the_tier_is_suggested_from_the_output_price() {
    assert_eq!(suggested_tier(0), Tier::Basic);
    assert_eq!(suggested_tier(1_499_999), Tier::Basic);
    assert_eq!(suggested_tier(1_500_000), Tier::Standard);
    assert_eq!(suggested_tier(5_999_999), Tier::Standard);
    assert_eq!(suggested_tier(6_000_000), Tier::Strong);
    assert_eq!(suggested_tier(19_999_999), Tier::Strong);
    assert_eq!(suggested_tier(20_000_000), Tier::Frontier);
}

#[test]
fn tags_follow_the_capabilities() {
    let mut model = entry("p/m");
    assert!(tags_of(&model).is_empty());
    model.capabilities.vision = true;
    model.capabilities.reasoning = true;
    model.capabilities.tools = false;
    assert_eq!(tags_of(&model), ["vision", "reasoning", "no-tools"]);
}

#[test]
fn only_sane_ids_are_taken_and_row_ids_are_unique() {
    for good in ["anthropic/claude-test", "p/m:free", "a.b_c-d+e@f"] {
        assert!(valid_id(good), "{good}");
    }
    let long = "a".repeat(201);
    for bad in ["", "/x", "a b", "a\nb", "a\"b", "a]b", "x\u{202e}y", &long] {
        assert!(!valid_id(bad), "{bad:?}");
    }
    let model = entry("anthropic/claude-test");
    assert_eq!(row_id(&model, &[]), "claude-test");
    assert_eq!(
        row_id(&model, &["claude-test".into()]),
        "anthropic-claude-test"
    );
    assert_eq!(
        row_id(
            &model,
            &["claude-test".into(), "anthropic-claude-test".into()]
        ),
        "anthropic-claude-test-2"
    );
    let row = catalog_row(&model, Tier::Strong, "claude-test".into()).unwrap();
    assert_eq!(row.spec, "imperium:anthropic/claude-test");
    assert_eq!(row.location, Location::Cloud);
    assert_eq!(row.context_window, Some(128_000));
}

/// Every route the test tries: each tier, location and tag set, and each catalogue model asked
/// for by spec and by id.
fn route_everything(
    catalog: &[CatalogModel],
    routing: &imperium_config::RoutingSettings,
    fallback: &ResolvedModel,
    asked_for: &[CloudCatalogueModel],
) -> Vec<String> {
    let mut picked = Vec::new();
    for tier in [Tier::Basic, Tier::Standard, Tier::Strong, Tier::Frontier] {
        for location in [None, Some(Location::Cloud), Some(Location::Local)] {
            for tags in [vec![], vec!["vision".to_string()], vec!["code".to_string()]] {
                let request = TaskRequest {
                    tier,
                    location,
                    tags: &tags,
                    needs_tools: true,
                    ..TaskRequest::default()
                };
                picked.push(
                    route_noted(catalog, routing, fallback, request, None)
                        .model
                        .spec,
                );
            }
        }
    }
    for model in asked_for {
        for named in [model.spec.as_str(), model.id.as_str()] {
            let request = TaskRequest {
                named: Some(named),
                ..TaskRequest::default()
            };
            picked.push(
                route_noted(catalog, routing, fallback, request, None)
                    .model
                    .spec,
            );
        }
    }
    picked
}

/// Catalogue rows never enter routing on their own (cloud plan 1.3): with a fresh catalogue
/// fetched, `prefer = "cloud"` and a cheap catalogue model that would win on price, routing never
/// picks a model the user has not added, for any tier, tag or location; once the user adds it, it
/// is routable.
#[tokio::test]
async fn no_catalogue_row_is_routable_until_the_user_adds_it() {
    let fake = imperium_cloud_fake::FakeCloud::start().await;
    imperium_api::cloud_host::set_test_default(&fake.url());
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [routing]\nprefer = \"cloud\"\n\
         [endpoints.imperium]\nkind = \"imperium\"\napi_key = { secret = \"imperium.cloud\" }\n\
         [endpoints.hosted]\nbase_url = \"https://example.invalid/v1\"\n\
         [[models.catalog]]\nid = \"mine\"\nspec = \"hosted:big\"\nlocation = \"cloud\"\n\
         tier = \"standard\"\n",
    )
    .unwrap();
    let settings = imperium_config::load(&paths, None, Vec::new())
        .unwrap()
        .settings()
        .unwrap();
    let secrets = Arc::new(MemorySecrets::new());
    CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
        .store(CloudSecret::Key, fake.test_key().expose_secret())
        .unwrap();
    let state = DaemonState::with_secrets(paths, settings, None, secrets);

    let fresh = catalogue(Arc::clone(&state), CloudCatalogueParams { opened: true })
        .await
        .unwrap();
    assert!(fresh.models.len() >= 3, "{fresh:?}");
    assert!(fresh.models.iter().all(|model| !model.added));

    let routing = state.settings().routing.clone();
    assert_eq!(routing.prefer, imperium_config::Preference::Cloud);
    let catalog = state.session_catalog();
    assert_eq!(catalog.len(), 1, "only the user's own row is in the table");
    let fallback = catalog[0].model.clone();
    let before = route_everything(&catalog, &routing, &fallback, &fresh.models);
    assert!(
        before.iter().all(|spec| !spec.starts_with(SPEC_PREFIX)),
        "routing picked an un-added model: {before:?}"
    );

    // The user adds the cheapest (it would have won the ranking all along).
    let added = add_model(
        &state,
        &CloudAddModelParams {
            id: "community/open-test".into(),
            tier: "basic".into(),
        },
    )
    .unwrap();
    assert_eq!(added.spec, "imperium:community/open-test");
    let catalog = state.session_catalog();
    assert_eq!(catalog.len(), 2);
    let request = TaskRequest {
        named: Some(&added.row_id),
        ..TaskRequest::default()
    };
    assert_eq!(
        route_noted(&catalog, &routing, &fallback, request, None)
            .model
            .spec,
        "imperium:community/open-test"
    );
    // Only the one the user added is ever picked among the catalogue's models.
    let after = route_everything(&catalog, &routing, &fallback, &fresh.models);
    assert!(
        after
            .iter()
            .filter(|spec| spec.starts_with(SPEC_PREFIX))
            .all(|spec| spec == "imperium:community/open-test"),
        "{after:?}"
    );
}
