//! Conversions between the wire's server configs and the settings' shapes.

use super::*;

pub(super) fn to_wire(server: &McpServerSettings) -> McpServerConfig {
    McpServerConfig {
        command: server.command.clone(),
        args: server.args.clone(),
        env: server.env.clone(),
        secret_env: server
            .secret_env
            .iter()
            .map(|(key, reference)| (key.clone(), reference.secret.to_string()))
            .collect(),
        url: server.url.clone(),
        headers: server.headers.clone(),
        bearer_secret: server
            .bearer_token
            .as_ref()
            .map(|reference| reference.secret.to_string()),
        allow: server.allow.clone(),
        enabled: server.enabled,
        timeout_s: server.timeout_s,
        catalog: server.catalog.clone(),
    }
}

pub(super) fn secret_ref(name: &str) -> Result<SecretRef, ErrorObject> {
    let secret = name
        .parse::<SecretName>()
        .map_err(|error| invalid(error.to_string()))?;
    Ok(SecretRef { secret })
}

pub(super) fn from_wire(config: &McpServerConfig) -> Result<McpServerSettings, ErrorObject> {
    let blank = |text: &Option<String>| {
        text.as_ref()
            .filter(|text| !text.trim().is_empty())
            .cloned()
    };
    Ok(McpServerSettings {
        command: blank(&config.command),
        args: config.args.clone(),
        env: config.env.clone(),
        secret_env: config
            .secret_env
            .iter()
            .map(|(key, name)| Ok((key.clone(), secret_ref(name)?)))
            .collect::<Result<_, ErrorObject>>()?,
        url: blank(&config.url),
        headers: config.headers.clone(),
        bearer_token: blank(&config.bearer_secret)
            .map(|name| secret_ref(&name))
            .transpose()?,
        allow: config.allow.clone(),
        enabled: config.enabled,
        timeout_s: config.timeout_s,
        // Not a connector form field: `save` keeps what the config file says.
        sampling: false,
        catalog: blank(&config.catalog),
    })
}

/// Every secret `server` names (its bearer token and `secret_env`) is its own: an
/// `mcp.<name>.…` secret, or a reference the saved server already had (one the user wrote in
/// their own file). Anything else is refused, so a connector saved over the protocol never names
/// another owner's secret, which its URL or command would carry away; the configuration's own
/// rule ([`imperium_config::foreign_reference`]) still applies to what is kept.
pub(super) fn own_references(
    name: &str,
    server: &McpServerSettings,
    existing: Option<&McpServerSettings>,
) -> Result<(), ErrorObject> {
    let references = |server: &McpServerSettings| -> Vec<SecretName> {
        server
            .bearer_token
            .iter()
            .chain(server.secret_env.values())
            .map(|reference| reference.secret.clone())
            .collect()
    };
    let had = existing.map(references).unwrap_or_default();
    for secret in references(server) {
        if let Some(why) = imperium_config::foreign_reference(
            imperium_config::SecretUser::Connector(name),
            &secret,
        ) {
            return Err(invalid(why));
        }
        if !imperium_config::connector_owns(name, secret.as_str()) && !had.contains(&secret) {
            return Err(invalid(format!(
                "{secret} is not {name}'s secret: a connector names only its own secrets, mcp.{name}.…"
            )));
        }
    }
    Ok(())
}
