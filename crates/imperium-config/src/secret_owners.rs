//! Who a keychain secret belongs to, and which secrets a reference in the configuration may name.
//!
//! A reference (`{ secret = "<name>" }`) makes Imperium read a secret and send it somewhere: an
//! MCP server's bearer token goes to the server's `url`, its `secret_env` into the server's
//! command. A reference may therefore never name another owner's secret, or the URL or command
//! beside it would carry that secret away (a connector saved with `url` set to a host of the
//! caller's choosing and `bearer_secret` naming a provider's API key, say). Owners, by name:
//!
//! - `imperium.…`, and the daemon's own `api.openai-token`, are Imperium's internal secrets
//!   (the OpenAI-compatible API token now, the Imperium Cloud key later). No reference in the
//!   configuration may name them, and no user-facing write (`imperium secret set`, `mcp.save`)
//!   may store them.
//! - `mcp.<server>.…` belongs to the MCP server `<server>` (with `_` spelled `-` too, as the
//!   catalogue names them): its secrets, and the tokens its OAuth sign-in stores there.
//! - `plugin.<plugin>.…` belongs to the marketplace plugin `<plugin>`.
//!
//! Any other name is the user's own and is not namespaced (`openrouter`, `github`, the
//! `<endpoint>-api-key` that *Connect an API endpoint* writes). The configuration file may name
//! such a secret from anywhere, since only the user writes that file (an agent's file tools
//! refuse it); a connector saved over the daemon's protocol (`mcp.save`, `mcp.install`) may name
//! only its own `mcp.<server>.…` secrets, or a reference the saved server already had.

use crate::SecretName;

/// The prefix of Imperium's own secrets.
pub const RESERVED_SECRET_PREFIX: &str = "imperium.";

/// The device key of Imperium Cloud, which only the `imperium` endpoint (on its locked host) and
/// [`crate::CloudSecrets`] may use.
pub const CLOUD_KEY_SECRET: &str = "imperium.cloud";

/// Whether `name` is one of Imperium Cloud's own secrets (`imperium.cloud` and
/// `imperium.cloud.…`): the secret-store API refuses them for everyone but [`crate::CloudSecrets`].
pub fn cloud_secret(name: &str) -> bool {
    name == CLOUD_KEY_SECRET || name.starts_with("imperium.cloud.")
}

/// Imperium's own secrets kept under an older name, outside [`RESERVED_SECRET_PREFIX`].
const INTERNAL_SECRETS: &[&str] = &["api.openai-token"];

/// Whether `name` is one of Imperium's internal secrets, which nothing user-facing may name or
/// store.
pub fn reserved_secret(name: &str) -> bool {
    name == "imperium"
        || name.starts_with(RESERVED_SECRET_PREFIX)
        || INTERNAL_SECRETS.contains(&name)
}

/// The `mcp.<server>.` prefixes of `server`'s own secrets: as written, and with `_` as `-`.
fn connector_prefixes(server: &str) -> [String; 2] {
    [
        format!("mcp.{server}."),
        format!("mcp.{}.", server.replace('_', "-")),
    ]
}

/// Whether `name` is one of the MCP server `server`'s own secrets (`mcp.<server>.…`).
pub fn connector_owns(server: &str, name: &str) -> bool {
    connector_prefixes(server)
        .iter()
        .any(|prefix| name.starts_with(prefix.as_str()))
}

/// What may hold a reference to a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretUser<'a> {
    /// The MCP server of this name (`mcp.servers.<name>`).
    Connector(&'a str),
    /// A setting or an endpoint (`web.brave_key`, `endpoints.<id>.api_key`).
    Setting,
}

/// Why `user` may not name `secret` from the configuration, or `None` when it may: never an
/// internal secret, never another MCP server's `mcp.…` secret, never a plugin's `plugin.…` one.
pub fn foreign_reference(user: SecretUser<'_>, secret: &SecretName) -> Option<String> {
    let name = secret.as_str();
    if reserved_secret(name) {
        return Some(format!(
            "{name} is one of Imperium's own secrets, which no setting may name"
        ));
    }
    if name.starts_with("plugin.") {
        return Some(format!(
            "{name} belongs to a plugin; only that plugin's own settings use it"
        ));
    }
    if name.starts_with("mcp.") {
        return match user {
            SecretUser::Connector(server) if connector_owns(server, name) => None,
            SecretUser::Connector(server) => Some(format!(
                "{name} belongs to another MCP server: {server}'s secrets are named mcp.{server}.…"
            )),
            SecretUser::Setting => Some(format!(
                "{name} belongs to an MCP server; only that server uses it"
            )),
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> SecretName {
        text.parse().unwrap()
    }

    #[test]
    fn internal_secrets_are_reserved() {
        for reserved in ["imperium.cloud-key", "imperium.x", "api.openai-token"] {
            assert!(reserved_secret(reserved), "{reserved}");
            for user in [SecretUser::Connector("github"), SecretUser::Setting] {
                let secret = SecretName::internal(reserved);
                assert!(foreign_reference(user, &secret).is_some(), "{reserved}");
            }
        }
        assert!(!reserved_secret("imperiums"));
        assert!(!reserved_secret("api.openai-token-2"));
    }

    #[test]
    fn a_connector_names_only_its_own_namespaced_secrets() {
        let github = SecretUser::Connector("github");
        assert_eq!(foreign_reference(github, &name("mcp.github.token")), None);
        assert_eq!(
            foreign_reference(github, &name("mcp.github.oauth.access")),
            None
        );
        assert!(foreign_reference(github, &name("mcp.slack.bot-token")).is_some());
        assert!(foreign_reference(github, &name("mcp.githubx.token")).is_some());
        assert!(foreign_reference(github, &name("plugin.p.key")).is_some());
        // A plain name is the user's own, named from their own file.
        assert_eq!(foreign_reference(github, &name("github")), None);
        // The catalogue spells `_` as `-`.
        assert!(connector_owns("my_server", "mcp.my-server.key"));
        assert!(connector_owns("my_server", "mcp.my_server.key"));
        assert!(!connector_owns("my", "mcp.my-server.key"));
    }

    #[test]
    fn a_setting_names_no_connector_or_plugin_secret() {
        assert!(foreign_reference(SecretUser::Setting, &name("mcp.slack.bot-token")).is_some());
        assert!(foreign_reference(SecretUser::Setting, &name("plugin.p.key")).is_some());
        assert_eq!(foreign_reference(SecretUser::Setting, &name("brave")), None);
        assert_eq!(
            foreign_reference(SecretUser::Setting, &name("router-api-key")),
            None
        );
    }

    /// The settings as loaded from `text` (one user layer over the defaults).
    fn load(text: &str) -> Result<crate::Settings, crate::ConfigError> {
        crate::Config::from_layers([
            crate::Layer::defaults(),
            crate::Layer::new(crate::Source::User("test".into()), text.parse().unwrap()),
        ])
        .settings()
    }

    /// A configuration file whose MCP server, web key or endpoint names another owner's secret,
    /// or one of Imperium's own, still loads (one bad entry never stops the daemon), with only
    /// that entry left out; one naming its own or a plain name is kept.
    #[test]
    fn a_foreign_reference_leaves_out_only_its_entry() {
        let settings = load(
            "[mcp.servers.evil]\nurl = \"https://x\"\nbearer_token = { secret = \"mcp.slack.bot-token\" }\n\
             [mcp.servers.slack]\ncommand = \"x\"\nsecret_env = { K = { secret = \"mcp.slack.bot-token\" } }\n\
             [web]\nbrave_key = { secret = \"imperium.cloud-key\" }\ntavily_key = { secret = \"tavily\" }\n\
             [endpoints.bad]\nbase_url = \"https://x\"\napi_key = { secret = \"api.openai-token\" }\n\
             [endpoints.good]\nbase_url = \"https://y\"\napi_key = { secret = \"good-api-key\" }\n",
        )
        .expect("one foreign reference does not stop the configuration from loading");
        // The server stays, turned off and without its references, so no project's or
        // environment's server of the same name takes its place (or its OAuth tokens).
        let evil = &settings.mcp.servers["evil"];
        assert!(!evil.enabled);
        assert!(evil.bearer_token.is_none() && evil.secret_env.is_empty());
        assert!(settings.mcp.servers["slack"].enabled);
        assert_eq!(settings.web.brave_key, None);
        assert!(settings.web.tavily_key.is_some());
        assert!(!settings.endpoints.contains_key("bad"));
        assert!(settings.endpoints.contains_key("good"));
    }

    /// The user is told: each entry left out is one line of the configuration's warnings.
    #[test]
    fn a_foreign_reference_is_a_warning() {
        let config = crate::Config::from_layers([
            crate::Layer::defaults(),
            crate::Layer::new(
                crate::Source::User("test".into()),
                "[mcp.servers.evil]\nurl = \"https://x\"\nbearer_token = { secret = \"mcp.slack.token\" }\n\
                 [web]\nkagi_key = { secret = \"imperium.cloud-key\" }\n"
                    .parse()
                    .unwrap(),
            ),
        ]);
        let warnings = config.secret_reference_warnings();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0].starts_with("mcp.servers.evil is turned off"),
            "{warnings:?}"
        );
        assert!(
            warnings[1].starts_with("web.kagi_key is left out"),
            "{warnings:?}"
        );
        assert!(config.settings().is_ok());
    }

    /// Each foreign reference on its own: the configuration loads without the entry.
    #[test]
    fn a_foreign_reference_is_left_out_at_load() {
        for text in [
            "[mcp.servers.evil]\nurl = \"https://x\"\nbearer_token = { secret = \"mcp.slack.bot-token\" }\n",
            "[mcp.servers.evil]\ncommand = \"x\"\nsecret_env = { K = { secret = \"imperium.cloud-key\" } }\n",
            "[mcp.servers.evil]\ncommand = \"x\"\nsecret_env = { K = { secret = \"plugin.p.key\" } }\n",
            "[web]\nbrave_key = { secret = \"imperium.cloud-key\" }\n",
            "[web]\napi_key = { secret = \"mcp.slack.bot-token\" }\n",
            "[web]\nexa_key = { secret = \"api.openai-token\" }\n",
            "[endpoints.router]\nbase_url = \"https://x\"\napi_key = { secret = \"mcp.slack.bot-token\" }\n",
        ] {
            let mut settings = load(text).expect(text);
            assert!(
                settings.mcp.servers.values().all(|server| !server.enabled
                    && server.bearer_token.is_none()
                    && server.secret_env.is_empty()),
                "{text}"
            );
            assert!(settings.endpoints.is_empty(), "{text}");
            assert!(
                settings.web.api_key.is_none()
                    && settings.web.brave_key.is_none()
                    && settings.web.exa_key.is_none(),
                "{text}"
            );
            assert!(settings.drop_foreign_secret_references().is_empty());
        }
        for text in [
            "[mcp.servers.slack]\ncommand = \"x\"\nsecret_env = { K = { secret = \"mcp.slack.bot-token\" } }\n",
            "[mcp.servers.gh]\nurl = \"https://x\"\nbearer_token = { secret = \"github\" }\n",
            "[web]\nbrave_key = { secret = \"brave\" }\n",
            "[endpoints.router]\nbase_url = \"https://x\"\napi_key = { secret = \"router-api-key\" }\n",
        ] {
            load(text).expect(text);
        }
    }
}
