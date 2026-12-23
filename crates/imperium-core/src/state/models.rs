use super::*;

impl DaemonState {
    /// Resolves a model a client asked a session to switch to: a model table id or an
    /// `<endpoint>:<model>` spec, or `None` for `models.default`.
    pub fn resolve_model(&self, requested: Option<&str>) -> Result<ResolvedModel, ModelError> {
        let settings = self.settings();
        // A default the installed server cannot run counts as no default: nothing else is picked
        // in its place, and the error says why.
        if requested.is_none()
            && let Some(local) = self.local_runtime()
            && let Some((spec, problem)) = local.unsupported_default(&settings)
        {
            return Err(ModelError::UnsupportedDefault(spec, problem));
        }
        let spec = requested.map(|requested| settings.models.spec_of(requested));
        resolve_model(&settings, spec, |name| self.endpoint_secret(name))
    }

    /// The secret an endpoint's key resolves to. `resolve_model` asks only for the name
    /// `imperium_config::endpoint_key_secret` allowed that endpoint, so Imperium Cloud's key is
    /// read here for the `imperium` endpoint on its locked host and for nothing else; the general
    /// store refuses its name.
    pub(crate) fn endpoint_secret(
        &self,
        name: &imperium_config::SecretName,
    ) -> Result<Option<String>, imperium_config::SecretError> {
        if name.as_str() == imperium_config::CLOUD_KEY_SECRET {
            imperium_config::CloudSecrets::new(Arc::clone(&self.secrets))
                .load(imperium_config::CloudSecret::Key)
        } else {
            self.secrets.load(name)
        }
    }

    /// [`DaemonState::resolve_model`] for a model a session is going to run on: a model the
    /// user switched off ("Use this model", `models.disabled`) is refused, whether it was named
    /// or is `models.default`.
    pub fn resolve_usable_model(
        &self,
        requested: Option<&str>,
    ) -> Result<ResolvedModel, ModelError> {
        let model = self.resolve_model(requested)?;
        if self.settings().models.is_disabled(&model.spec) {
            return Err(ModelError::Disabled(model.spec));
        }
        Ok(model)
    }

    /// Checks, without loading or starting anything, that a model a client picked for a session
    /// can be asked for: it must not be switched off, and a local model needs the local runtime
    /// and must be among the models it found. Whether it loads (its server, the memory it
    /// needs) is found out when the session first sends it a message.
    pub fn check_selectable(&self, model: &ResolvedModel) -> Result<(), String> {
        if self.settings().models.is_disabled(&model.spec) {
            return Err(ModelError::Disabled(model.spec.clone()).to_string());
        }
        if !model.local {
            return Ok(());
        }
        let Some(local) = self.local.get() else {
            return Err(format!(
                "{} is a local model, but no local models are set up; add a model folder in \
                 Settings → Models",
                model.spec
            ));
        };
        if !LocalModels::has_model(&*local.supervisor, &model.model) {
            return Err(format!(
                "{} was not found in the model folders; rescan them, or pick another model",
                model.spec
            ));
        }
        Ok(())
    }

    /// Resolves `[[models.catalog]]` for routing subagents. Entries that cannot be used (an
    /// unknown endpoint, a missing key) are skipped with a warning rather than failing the session.
    pub(super) fn catalog(&self) -> Vec<CatalogModel> {
        let settings = self.settings();
        settings
            .models
            .catalog
            .iter()
            .filter(|entry| settings.models.row_enabled(entry))
            .filter_map(|entry| {
                match resolve_model(&settings, Some(&entry.spec), |name| {
                    self.endpoint_secret(name)
                }) {
                    Ok(model) => Some(CatalogModel {
                        id: entry.id.clone(),
                        model,
                        tier: entry.tier,
                        location: entry.location,
                        tags: entry.tags.clone(),
                        named_only: entry.placement == ModelPlacement::Cpu,
                        cpu_lane: entry.placement == ModelPlacement::Cpu,
                    }),
                    Err(error) => {
                        tracing::warn!(model = %entry.spec, %error, "skipping catalog model");
                        None
                    }
                }
            })
            .collect()
    }

    /// Records a completed model call's speed for the model's card.
    pub(crate) fn record_model_call(
        &self,
        spec: &str,
        tokens_per_s: Option<f64>,
        first_token_ms: Option<u64>,
    ) {
        self.measurements.record(spec, tokens_per_s, first_token_ms);
    }

    /// The configured model table, with prices from each endpoint's pricing.
    pub fn model_table(&self) -> ModelListResult {
        let settings = self.settings();
        let models = settings
            .models
            .catalog
            .iter()
            .map(|entry| {
                let (endpoint_id, model) = entry.spec.split_once(':').unwrap_or((&entry.spec, ""));
                let endpoint = settings.endpoints.get(endpoint_id);
                let pricing = endpoint.and_then(|endpoint| endpoint.pricing.get(model));
                ModelRow {
                    id: entry.id.clone(),
                    spec: entry.spec.clone(),
                    alias: entry.alias.clone(),
                    location: entry.location.as_str().into(),
                    tier: entry.tier.as_str().into(),
                    tags: entry.tags.clone(),
                    input_usd_per_mtok: pricing.map(|p| p.input_usd_per_mtok),
                    output_usd_per_mtok: pricing.map(|p| p.output_usd_per_mtok),
                    endpoint_configured: endpoint.is_some(),
                    context_window: entry.context_window,
                    enabled: settings.models.row_enabled(entry),
                    reasoning: self.model_reasons(&entry.spec),
                }
            })
            .collect();
        ModelListResult {
            models,
            prefer: self.settings().routing.prefer.as_str().into(),
            rules: u32::try_from(self.settings().routing.rules.len()).unwrap_or(u32::MAX),
        }
    }
}
