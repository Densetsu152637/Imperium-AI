//! `imperium config set` and `imperium config unset`: change one setting from the settings
//! registry (the same table the desktop Settings window uses). With a daemon running the change
//! goes through it, so settings it applies at once (such as `policy.personality`) take effect
//! for new sessions; otherwise the user's `config.toml` is written directly. A command run for
//! one of the daemon's agents, or one that cannot tell whether it is (usual on Windows), never
//! writes the file itself: the daemon judges such a caller's change, and with no daemon to ask
//! nothing is written ([`refuse_offline_for_agents`]).

use anyhow::{Context, anyhow, bail};
use imperium_config::{Paths, SettingDef, SettingKind};
use imperium_local::caller::Verdict;
use imperium_protocol::methods::{ConfigSet, ConfigSetParams};
use serde_json::Value as Json;

use crate::rpc::{REMOTE, block_on, connect};

/// Sets `key` to `values` (several only for a list setting).
pub fn set(key: &str, values: Vec<String>) -> anyhow::Result<()> {
    if imperium_config::local_model_key(key).is_some() {
        return apply_local_model(key, local_model_value(key, values)?);
    }
    let def = imperium_config::setting(key).ok_or_else(|| unknown(key))?;
    apply(key, value(def, values)?)
}

/// Removes `key` from the user's config file, so its default applies.
pub fn unset(key: &str) -> anyhow::Result<()> {
    if imperium_config::local_model_key(key).is_some() {
        return apply_local_model(key, Json::Null);
    }
    imperium_config::setting(key).ok_or_else(|| unknown(key))?;
    apply(key, Json::Null)
}

/// A local model's own setting (`runtime.llamacpp.models."<id>".<setting>`): the daemon saves it
/// in `models.toml` and applies it at once, so it goes through the daemon only.
fn apply_local_model(key: &str, value: Json) -> anyhow::Result<()> {
    let params = ConfigSetParams {
        key: key.into(),
        value,
    };
    let result = block_on(async {
        let Ok((mut client, _)) = connect().await else {
            return Ok(None);
        };
        Ok(Some(client.call::<ConfigSet>(params).await?))
    })?;
    let Some(result) = result else {
        bail!(
            "{key} is saved by the daemon in models.toml; start imperium-core (or use the              desktop's model settings) and try again"
        );
    };
    println!("{key} = {}", result.entry.value);
    Ok(())
}

/// The value of a local model's own setting: a list for several words, else `true`/`false`, a
/// whole number, a number, or the text as it is (`auto`, a cache type, an alias).
fn local_model_value(key: &str, values: Vec<String>) -> anyhow::Result<Json> {
    if values.len() > 1 {
        return Ok(Json::from(values));
    }
    let [text] = <[String; 1]>::try_from(values).map_err(|_| anyhow!("{key} takes a value"))?;
    Ok(if let Ok(flag) = text.parse::<bool>() {
        Json::from(flag)
    } else if let Ok(whole) = text.parse::<i64>() {
        Json::from(whole)
    } else if let Ok(number) = text.parse::<f64>() {
        Json::from(number)
    } else {
        Json::from(text)
    })
}

fn unknown(key: &str) -> anyhow::Error {
    anyhow!("{key} is not a setting that can be set here; see docs/10-configuration.md")
}

fn apply(key: &str, value: Json) -> anyhow::Result<()> {
    let params = ConfigSetParams {
        key: key.into(),
        value: value.clone(),
    };
    let through_daemon = block_on(async {
        match connect().await {
            Ok((mut client, _)) => Ok(Some(client.call::<ConfigSet>(params).await?)),
            // Only a daemon that is not running leaves the file to this command; a daemon that
            // answered and refused (or a failed handshake) changes nothing.
            Err(error) if daemon_not_running(&error) => Ok(None),
            Err(error) => Err(error),
        }
    })?;
    let (shown, restart) = match through_daemon {
        Some(result) => (result.entry.value, result.restart),
        None if REMOTE.get().and_then(Option::as_deref).is_some() => {
            bail!("the remote daemon did not answer, so nothing was changed")
        }
        None => {
            refuse_offline_for_agents(key, imperium_local::caller::verdict())?;
            let paths = Paths::from_env()?;
            let value = &offline_default(&paths, key, value)?;
            let state = imperium_config::set_user_setting(&paths, key, value, std::env::vars())
                .with_context(|| format!("could not set {key}"))?;
            // The offline path cannot refuse (only the daemon knows what is switched off), so it
            // says so after saving.
            if key == "models.default"
                && let Some(settings) = imperium_config::load(&paths, None, std::env::vars())
                    .ok()
                    .and_then(|config| config.settings().ok())
                && let Some(warning) = default_disabled_warning(&settings.models)
            {
                eprintln!("{warning}");
            }
            (state.value, state.def.restart)
        }
    };
    println!("{key} = {shown}");
    if restart {
        println!("Restart imperium-core for the change to apply.");
    }
    Ok(())
}

/// Whether `error` says no daemon is running (as opposed to one that answered and refused).
fn daemon_not_running(error: &anyhow::Error) -> bool {
    use imperium_cli::client::ClientError;
    use imperium_protocol::discovery::EndpointError;
    matches!(
        error.downcast_ref::<ClientError>(),
        Some(
            ClientError::Endpoint(EndpointError::NotRunning(_))
                | ClientError::Connect(_)
                | ClientError::Launch(_)
        )
    )
}

/// Refuses the offline write for a command that may be run for one of the daemon's agents (it,
/// or a process it descends from, carries the daemon's spawned mark, or an ancestor is the daemon,
/// or the walk could not tell): without the daemon nobody judges the
/// change, and a setting can widen what agents may do, so the file is the user's to edit. Fails
/// closed for every key: which settings widen access is the daemon's to know, not this command's.
fn refuse_offline_for_agents(key: &str, verdict: Verdict) -> anyhow::Result<()> {
    match verdict {
        Verdict::User => {}
        Verdict::Agent => bail!(
            "{key} was not changed: the daemon did not answer, and this command runs for an \
             agent of the daemon, so it does not write config.toml itself; set it from your own \
             terminal or in the app's Settings"
        ),
        Verdict::Unknown => bail!(
            "{key} was not changed: the daemon did not answer, and this command cannot tell \
             whether it runs for an agent; start imperium-core (or use the app's Settings) to \
             change settings, or, if it cannot start, edit config.toml by hand"
        ),
    }
    Ok(())
}

/// The value to save offline: `models.default` as a spec (a table id becomes its spec), or an
/// error naming the form that works. Offline the local models are unknown, so a bare local id
/// is refused; the daemon qualifies it when it is running. Other keys pass through.
fn offline_default(paths: &Paths, key: &str, value: Json) -> anyhow::Result<Json> {
    let (true, Some(named)) = (key == "models.default", value.as_str()) else {
        return Ok(value);
    };
    let models = imperium_config::load(paths, None, std::env::vars())
        .ok()
        .and_then(|config| config.settings().ok())
        .map(|settings| settings.models)
        .unwrap_or_default();
    models
        .qualify_default(named, None)
        .map(Json::from)
        .map_err(|message| anyhow!(message))
}

/// What the offline `settings set models.default` says after saving when the model it was set to
/// is switched off: the daemon would have refused, but offline only the saved settings know.
fn default_disabled_warning(models: &imperium_config::ModelSettings) -> Option<String> {
    let default = models.default.as_deref()?;
    if models.local_off_for(models.spec_of(default)) {
        return Some(
            concat!(
                "warning: that is a local model and local models are off (the default), ",
                "so new sessions cannot start on it until you turn them on with ",
                "`imperium config set models.local.enabled true`"
            )
            .to_string(),
        );
    }
    models.default_is_disabled().then(|| {
        concat!(
            "warning: that model is switched off (\"Use this model\" in Settings -> Models), ",
            "so new sessions cannot start on it until it is switched on or another default is ",
            "chosen"
        )
        .to_string()
    })
}

/// The JSON value `config.set` takes for `values` given the setting's kind.
fn value(def: &SettingDef, values: Vec<String>) -> anyhow::Result<Json> {
    if matches!(def.kind, SettingKind::PathList | SettingKind::StringList) {
        return Ok(Json::from(values));
    }
    let [text] =
        <[String; 1]>::try_from(values).map_err(|_| anyhow!("{} takes one value", def.key))?;
    Ok(match def.kind {
        SettingKind::Bool => Json::from(
            text.parse::<bool>()
                .map_err(|_| anyhow!("{} takes true or false", def.key))?,
        ),
        SettingKind::Integer => Json::from(
            text.parse::<i64>()
                .map_err(|_| anyhow!("{} takes a whole number", def.key))?,
        ),
        SettingKind::Number => Json::from(
            text.parse::<f64>()
                .map_err(|_| anyhow!("{} takes a number", def.key))?,
        ),
        // These take `auto` or a number; the registry reads both.
        _ if matches!(
            def.key,
            "runtime.llamacpp.context" | "runtime.llamacpp.initial_pool"
        ) =>
        {
            match text.parse::<u64>() {
                Ok(tokens) => Json::from(tokens),
                Err(_) => Json::from(text),
            }
        }
        _ => Json::from(text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(key: &str, values: &[&str]) -> anyhow::Result<Json> {
        value(
            imperium_config::setting(key).unwrap(),
            values.iter().map(|value| value.to_string()).collect(),
        )
    }

    #[test]
    fn an_unknown_caller_is_refused_with_its_own_message() {
        assert!(refuse_offline_for_agents("k", Verdict::User).is_ok());
        let agent = refuse_offline_for_agents("k", Verdict::Agent)
            .unwrap_err()
            .to_string();
        let unknown = refuse_offline_for_agents("k", Verdict::Unknown)
            .unwrap_err()
            .to_string();
        assert!(agent.contains("runs for an agent"), "{agent}");
        assert!(unknown.contains("cannot tell"), "{unknown}");
        assert!(unknown.contains("edit config.toml by hand"), "{unknown}");
        assert!(
            !agent.contains("  ") && !unknown.contains("  "),
            "{agent} / {unknown}"
        );
    }

    #[test]
    fn only_a_daemon_that_is_not_running_leaves_the_file_to_the_command() {
        use imperium_cli::client::ClientError;
        use imperium_protocol::discovery::EndpointError;
        let unreadable = anyhow::Error::new(ClientError::Endpoint(EndpointError::Unreadable {
            path: "endpoint.json".into(),
            reason: "bad".into(),
        }));
        assert!(!daemon_not_running(&unreadable));
        let absent = anyhow::Error::new(ClientError::Endpoint(EndpointError::NotRunning(
            "endpoint.json".into(),
        )));
        assert!(daemon_not_running(&absent));
        let refused = anyhow::Error::new(ClientError::Protocol("odd".into()));
        assert!(!daemon_not_running(&refused));
        let rejected = anyhow::Error::new(ClientError::LocalSocket("no".into()));
        assert!(!daemon_not_running(&rejected));
        let stopped = anyhow::Error::new(ClientError::Launch("x".into())).context("stopped");
        assert!(daemon_not_running(&stopped));
        assert!(!daemon_not_running(&anyhow!("something else")));
    }

    #[test]
    fn a_local_models_own_setting_takes_its_value_by_what_it_reads_as() {
        let key = r#"runtime.llamacpp.models."Qwen3.5-9B".context"#;
        assert!(imperium_config::local_model_key(key).is_some());
        let of = |values: &[&str]| {
            local_model_value(key, values.iter().map(|v| (*v).to_string()).collect()).unwrap()
        };
        assert_eq!(of(&["8192"]), Json::from(8192));
        assert_eq!(of(&["auto"]), Json::from("auto"));
        assert_eq!(of(&["true"]), Json::from(true));
        assert_eq!(of(&["--a", "--b"]), Json::from(vec!["--a", "--b"]));
    }

    #[test]
    fn an_agent_run_command_never_writes_the_config_file_offline() {
        for key in ["policy.personality", "pets.enabled", "models.default"] {
            let error = refuse_offline_for_agents(key, Verdict::Agent)
                .unwrap_err()
                .to_string();
            assert!(error.contains("not changed"), "{error}");
        }
        assert!(refuse_offline_for_agents("pets.enabled", Verdict::User).is_ok());
    }

    #[test]
    fn values_follow_the_setting_kind() {
        assert_eq!(
            of("policy.personality", &["luxion"]).unwrap(),
            Json::from("luxion")
        );
        assert_eq!(of("pets.enabled", &["false"]).unwrap(), Json::from(false));
        assert_eq!(of("daemon.port", &["7100"]).unwrap(), Json::from(7100));
        assert_eq!(
            of("models.folders", &["/a", "/b"]).unwrap(),
            serde_json::json!(["/a", "/b"])
        );
        assert_eq!(
            of("runtime.llamacpp.context", &["16384"]).unwrap(),
            Json::from(16384)
        );
        assert_eq!(
            of("runtime.llamacpp.initial_pool", &["auto"]).unwrap(),
            Json::from("auto")
        );
        assert!(of("pets.enabled", &["maybe"]).is_err());
        assert!(of("policy.personality", &["a", "b"]).is_err());
    }

    #[test]
    fn an_unqualified_default_is_refused_with_the_form_that_works() {
        let models = imperium_config::ModelSettings::default();
        let error = models.qualify_default("Qwen3.5-9B", None).unwrap_err();
        assert!(error.contains("<endpoint>:<model>"), "{error}");
        assert!(error.contains("llamacpp:Qwen3.5-9B"), "{error}");
        assert_eq!(
            models.qualify_default("llamacpp:Qwen3.5-9B", None).unwrap(),
            "llamacpp:Qwen3.5-9B"
        );
    }

    #[test]
    fn a_default_that_is_switched_off_is_warned_about_after_saving() {
        let mut models = imperium_config::ModelSettings::default();
        models.local.enabled = true;
        assert!(default_disabled_warning(&models).is_none());
        models.default = Some("llamacpp:gemma".into());
        assert!(default_disabled_warning(&models).is_none());
        models.disabled = vec!["llamacpp:gemma".into()];
        let warning = default_disabled_warning(&models).unwrap();
        assert!(warning.starts_with("warning: that model is switched off"));
        assert!(warning.contains("another default"));
        // Naming a different default that is on gives no warning.
        models.default = Some("llamacpp:other".into());
        assert!(default_disabled_warning(&models).is_none());
        // With local models off, a local default is warned about too, whatever else is set.
        models.local.enabled = false;
        let warning = default_disabled_warning(&models).unwrap();
        assert!(warning.contains("local models are off"), "{warning}");
        models.default = Some("cloud:model".into());
        assert!(default_disabled_warning(&models).is_none());
    }
}
