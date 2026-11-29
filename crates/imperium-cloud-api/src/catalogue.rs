//! `GET /v1/models`: the OpenAI model list with Imperium's fields.

use serde::{Deserialize, Serialize};

use crate::currency::Currency;
use crate::policy::DataPolicy;

/// The list answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelList {
    /// Always `list`.
    pub object: String,
    /// The catalogue.
    pub data: Vec<ModelEntry>,
}

/// One catalogue entry: the OpenAI fields plus pricing, limits, capabilities and the data
/// policy of every provider route.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelEntry {
    /// The catalogue id, `<provider>/<model>`; the client sends it unchanged as `model`.
    pub id: String,
    /// Always `model`.
    pub object: String,
    /// Unix seconds.
    pub created: u64,
    /// The provider.
    pub owned_by: String,
    /// Prices in the account's currency.
    pub pricing: Pricing,
    /// The context window in tokens.
    pub context_window: u64,
    /// The largest output in tokens.
    pub max_output: u64,
    /// What the model supports.
    pub capabilities: Capabilities,
    /// One entry per provider route.
    pub data_policy: Vec<RoutePolicy>,
}

impl ModelEntry {
    /// Whether some route of the model can serve a request under `policy`: `zdr` needs a
    /// zero-retention route that does not train, `no_training` a route that does not train, `standard` any route.
    pub fn serves(&self, policy: DataPolicy) -> bool {
        self.data_policy.iter().any(|route| match policy {
            DataPolicy::Zdr => route.zdr && !route.trains_on_data,
            DataPolicy::NoTraining => !route.trains_on_data,
            DataPolicy::Standard => true,
        })
    }
}

/// Prices in micro-units of `currency` per million tokens, at one price version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pricing {
    /// The account's billing currency.
    pub currency: Currency,
    /// The daily price version these prices were converted at.
    pub price_version: String,
    /// Per million input tokens.
    pub input_micro_per_mtok: i64,
    /// Per million cached input tokens.
    pub cached_input_micro_per_mtok: i64,
    /// Per million output tokens.
    pub output_micro_per_mtok: i64,
    /// Per million reasoning tokens (the output price unless the provider prices them apart).
    pub reasoning_micro_per_mtok: i64,
}

/// What a model supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// Tool calls.
    pub tools: bool,
    /// Image input.
    pub vision: bool,
    /// Reasoning controls.
    pub reasoning: bool,
    /// Provider prompt caching.
    pub prompt_caching: bool,
}

/// What one provider route does with API data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutePolicy {
    /// The provider behind the route.
    pub provider: String,
    /// Whether the provider trains on API data.
    pub trains_on_data: bool,
    /// How many days the provider retains data (absent when unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention_days: Option<u32>,
    /// Whether a zero-data-retention arrangement covers the route.
    pub zdr: bool,
    /// Where the route processes data.
    pub regions: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(routes: Vec<RoutePolicy>) -> ModelEntry {
        ModelEntry {
            id: "p/m".into(),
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
            context_window: 1,
            max_output: 1,
            capabilities: Capabilities {
                tools: true,
                vision: false,
                reasoning: false,
                prompt_caching: false,
            },
            data_policy: routes,
        }
    }

    fn route(trains: bool, zdr: bool) -> RoutePolicy {
        RoutePolicy {
            provider: "p".into(),
            trains_on_data: trains,
            retention_days: None,
            zdr,
            regions: vec!["us".into()],
        }
    }

    #[test]
    fn a_model_serves_only_the_policies_a_route_meets() {
        let training_only = entry(vec![route(true, false)]);
        assert!(training_only.serves(DataPolicy::Standard));
        assert!(!training_only.serves(DataPolicy::NoTraining));
        assert!(!training_only.serves(DataPolicy::Zdr));
        let private = entry(vec![route(false, false), route(false, true)]);
        assert!(private.serves(DataPolicy::NoTraining));
        assert!(private.serves(DataPolicy::Zdr));
        // A route that trains on data is never zero-retention, whatever it claims.
        let contradictory = entry(vec![route(true, true)]);
        assert!(!contradictory.serves(DataPolicy::Zdr));
    }
}
