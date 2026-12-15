//! `mcp.save`, `mcp.install`, `mcp.set_enabled` and `mcp.remove`.

use super::*;

/// `mcp.save`.
pub(crate) fn save(
    state: &DaemonState,
    params: McpSaveParams,
) -> Result<McpSaveResult, ErrorObject> {
    if !imperium_config::valid_server_name(&params.name) {
        return Err(invalid(format!(
            "{:?} cannot name a server: use up to {} lowercase letters, digits, '_' or '-'",
            params.name,
            imperium_config::MAX_SERVER_NAME
        )));
    }
    let mut server = from_wire(&params.config)?;
    let saved = current(state)?;
    // `mcp.<name>.…` secrets are matched with `_` and `-` alike, so two servers whose names
    // differ only there would own each other's secrets.
    let spelled = |name: &str| name.replace('_', "-");
    if let Some(other) = saved
        .mcp
        .servers
        .keys()
        .find(|other| *other != &params.name && spelled(other) == spelled(&params.name))
    {
        return Err(invalid(format!(
            "{:?} cannot name a server: it is {other:?} with '_' and '-' swapped, and the two \
             would share their secrets",
            params.name
        )));
    }
    let existing = saved.mcp.servers.get(&params.name).cloned();
    own_references(&params.name, &server, existing.as_ref())?;
    if params.create && existing.is_some() {
        return Err(invalid(format!(
            "a connector named {} already exists",
            params.name
        )));
    }
    // Sampling is set in the config file only; saving from the form keeps it.
    server.sampling = existing.is_some_and(|existing| existing.sampling);
    // Secrets are stored first, so the saved server never refers to a secret that was refused.
    let mut secrets = Vec::new();
    for (name, value) in &params.secrets {
        let reference = secret_ref(name)?;
        if !imperium_config::connector_owns(&params.name, name)
            || imperium_config::reserved_secret(name)
        {
            return Err(invalid(format!(
                "secret {name} is not {server}'s to store: a connector stores only its own secrets, named mcp.{server}.…",
                server = params.name
            )));
        }
        if value.is_empty() {
            return Err(invalid(format!("secret {name} is empty")));
        }
        secrets.push((reference.secret, value));
    }
    for (name, value) in secrets {
        state.secrets().store(&name, value).map_err(|error| {
            crate::rpc::errors::secret_failure(&error, "could not store the secret")
        })?;
    }
    let saved =
        imperium_config::save_mcp_server(state.paths(), &params.name, &server, std::env::vars())
            .map_err(set_error)?;
    state.connector_status().forget(&params.name);
    tracing::info!(server = %params.name, "a client saved an MCP server in the user config");
    Ok(McpSaveResult {
        server: info(state, &params.name, &saved),
    })
}

/// `mcp.install`: a catalogue entry, filled in and saved under a new name.
pub(crate) fn install(
    state: &DaemonState,
    params: McpInstallParams,
) -> Result<McpSaveResult, ErrorObject> {
    save(state, plan_install(state, params)?)
}

/// What `mcp.install` would save: the catalogue entry filled in, with the secrets it stores.
pub(crate) fn plan_install(
    state: &DaemonState,
    params: McpInstallParams,
) -> Result<McpSaveParams, ErrorObject> {
    let catalog = catalog(state);
    let entry = catalog
        .entries
        .iter()
        .find(|entry| entry.id == params.catalog_id)
        .ok_or_else(|| {
            invalid(format!(
                "no connector {:?} in the catalogue",
                params.catalog_id
            ))
        })?;
    let name = params
        .name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| entry.id.clone());
    let (config, secrets) = expand(entry, &name, &params.values).map_err(invalid)?;
    Ok(McpSaveParams {
        name,
        config,
        secrets,
        create: true,
    })
}

/// `mcp.set_enabled`.
pub(crate) fn set_enabled(
    state: &DaemonState,
    params: McpSetEnabledParams,
) -> Result<McpSaveResult, ErrorObject> {
    let saved = imperium_config::set_mcp_server_enabled(
        state.paths(),
        &params.name,
        params.enabled,
        std::env::vars(),
    )
    .map_err(set_error)?;
    Ok(McpSaveResult {
        server: info(state, &params.name, &saved),
    })
}

/// `mcp.remove`.
pub(crate) fn remove(
    state: &DaemonState,
    params: McpRemoveParams,
) -> Result<McpRemoveResult, ErrorObject> {
    let removed = imperium_config::remove_mcp_server(state.paths(), &params.name, std::env::vars())
        .map_err(set_error)?;
    state.connector_status().forget(&params.name);
    let Some(secrets) = removed else {
        return Ok(McpRemoveResult { removed: false });
    };
    // A removed server's sign-in goes with it: its tokens are not kept for a server that is gone.
    state.connector_status().cancel_sign_in(&params.name);
    let source = state
        .connector_status()
        .oauth_source(&params.name, state.secrets());
    state.connector_status().drop_source(&params.name);
    state.connector_status().forget_signed_in(&params.name);
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        // Under the source's refresh lock, so a refresh in flight cannot store tokens for a
        // server that is gone; then the token is revoked where the authorization server allows.
        let name = params.name.clone();
        runtime.spawn(async move {
            match source.forget_for_removal().await {
                Ok(Some(revocation)) => revocation.send().await,
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(server = %name, %error, "could not delete a connector's sign-in");
                }
            }
        });
    } else {
        let store = crate::mcp::KeychainCredentials(Arc::clone(state.secrets()));
        if let Err(error) = imperium_mcp::oauth::forget_for_removal(&store, &params.name) {
            tracing::warn!(server = %params.name, %error, "could not delete a connector's sign-in");
        }
    }
    if params.forget_secrets && state.secrets().read_only() {
        // Docker secrets are the stack's files, not the daemon's: the server is removed from the
        // config and its secret files are left for the operator to remove.
        tracing::info!(server = %params.name, "the removed server's secrets are Docker secrets and were left in place");
    } else if params.forget_secrets {
        for reference in secrets {
            if let Err(error) = state.secrets().delete(&reference.secret) {
                tracing::warn!(secret = %reference.secret, %error, "could not delete a connector's secret");
            }
        }
    }
    tracing::info!(server = %params.name, "a client removed an MCP server from the user config");
    Ok(McpRemoveResult { removed: true })
}
