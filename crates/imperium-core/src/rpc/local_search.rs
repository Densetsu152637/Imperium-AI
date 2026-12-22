use imperium_protocol::methods::{
    LocalSearchInstall, LocalSearchInstallParams, LocalSearchRemove, LocalSearchRemoveParams,
    LocalSearchStatus, LocalSearchUpdate, LocalSearchUse, LocalSearchUseParams,
};

use super::*;
use crate::local_search::Action;

impl Connection {
    /// The `local_search` methods: `None` for a method of another group.
    ///
    /// Every one but `local_search.status` downloads, switches or deletes a program the daemon
    /// runs, so each is the user's own call ([`Self::user_only`]): a token holder, a paired phone,
    /// an agent's command and anyone on a server get `-32005`, before the params are looked at
    /// any further. `local_search.status` downloads and starts nothing.
    pub(super) fn dispatch_local_search(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            LocalSearchStatus::NAME => {
                call_later::<LocalSearchStatus, _>(c.params.take(), c.later, |_| {
                    let state = Arc::clone(&self.state);
                    async move { state.local_search_status().await.map_err(refused) }
                })
            }
            LocalSearchInstall::NAME => {
                call::<LocalSearchInstall>(c.params.take(), |params: LocalSearchInstallParams| {
                    self.user_only("install local search")?;
                    self.state
                        .install_local_search(Action::Install, &params.commit)
                        .map_err(refused)
                })
            }
            LocalSearchUpdate::NAME => {
                call::<LocalSearchUpdate>(c.params.take(), |params: LocalSearchInstallParams| {
                    self.user_only("update local search")?;
                    self.state
                        .install_local_search(Action::Update, &params.commit)
                        .map_err(refused)
                })
            }
            LocalSearchUse::NAME => call_later::<LocalSearchUse, _>(
                c.params.take(),
                c.later,
                |params: LocalSearchUseParams| {
                    let admitted = self.user_only("switch local search");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        state
                            .use_local_search(&params.commit)
                            .await
                            .map_err(refused)
                    }
                },
            ),
            LocalSearchRemove::NAME => call_later::<LocalSearchRemove, _>(
                c.params.take(),
                c.later,
                |_: LocalSearchRemoveParams| {
                    let admitted = self.user_only("remove local search");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        state.remove_local_search().await.map_err(refused)
                    }
                },
            ),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{Config, Layer, Paths};
    use imperium_protocol::jsonrpc::Outcome;

    fn connection(home: &tempfile::TempDir) -> Connection {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::new(Paths::under(home.path()), settings, None);
        Connection::new(state)
    }

    async fn call(connection: &mut Connection, method: &str, params: Value) -> Outcome {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let handled = connection.handle_text(&request.to_string());
        let response = match handled.deferred {
            Some(later) => later.await,
            None => handled.response.expect("an immediate reply"),
        };
        response.outcome
    }

    async fn greet(connection: &mut Connection) {
        let hello = json!({
            "client": {"name": "test", "version": "0"},
            "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
        });
        let greeted = call(connection, Handshake::NAME, hello).await;
        assert!(matches!(greeted, Outcome::Result(_)), "{greeted:?}");
    }

    #[track_caller]
    fn result(outcome: Outcome) -> Value {
        match outcome {
            Outcome::Result(result) => result,
            Outcome::Error(error) => panic!("{}", error.message),
        }
    }

    #[track_caller]
    fn code(outcome: Outcome) -> i32 {
        match outcome {
            Outcome::Error(error) => error.code,
            Outcome::Result(result) => panic!("it was answered: {result}"),
        }
    }

    #[tokio::test]
    async fn changing_the_install_is_the_users_own_call_and_looking_is_not() {
        let home = tempfile::tempdir().unwrap();
        let mut token_holder = connection(&home);
        greet(&mut token_holder).await;
        let status = result(call(&mut token_holder, LocalSearchStatus::NAME, json!({})).await);
        assert_eq!(status["state"], "not_installed");
        assert_eq!(status["selected"], true, "local is the default");
        let commit = status["offer"]["commit"].clone();
        assert_eq!(commit, status["pinned"]);
        for method in [
            LocalSearchInstall::NAME,
            LocalSearchUpdate::NAME,
            LocalSearchUse::NAME,
            LocalSearchRemove::NAME,
        ] {
            let params = if method == LocalSearchRemove::NAME {
                json!({})
            } else {
                json!({"commit": commit})
            };
            let refused = call(&mut token_holder, method, params).await;
            assert_eq!(code(refused), codes::FORBIDDEN, "{method}");
        }
        let status = result(call(&mut token_holder, LocalSearchStatus::NAME, json!({})).await);
        assert_eq!(status["job"], Value::Null, "nothing began");
    }

    #[tokio::test]
    async fn the_user_installs_only_the_pinned_commit_and_may_remove() {
        let home = tempfile::tempdir().unwrap();
        let mut user = connection(&home).as_desktop_app_for_tests();
        greet(&mut user).await;
        for method in [LocalSearchInstall::NAME, LocalSearchUpdate::NAME] {
            for commit in ["", "0123456789abcdef0123456789abcdef01234567"] {
                let refused = call(&mut user, method, json!({"commit": commit})).await;
                assert_eq!(code(refused), codes::INVALID_PARAMS, "{method} {commit}");
            }
        }
        let gone = result(call(&mut user, LocalSearchRemove::NAME, json!({})).await);
        assert_eq!(gone["state"], "not_installed");
        assert_eq!(gone["job"], Value::Null);
    }

    /// The user switches providers and back with `config.set` alone; an agent cannot.
    #[tokio::test]
    async fn the_search_provider_is_switched_by_the_user_and_nobody_else() {
        let home = tempfile::tempdir().unwrap();
        let mut token_holder = connection(&home);
        greet(&mut token_holder).await;
        let changes = [
            ("web", json!({"search": "none"})),
            ("web.search", json!("brave")),
            ("web.search", Value::Null),
            ("web.local.engines", json!(["bing"])),
        ];
        for (key, value) in changes {
            let params = json!({"key": key, "value": value});
            let refused = call(&mut token_holder, ConfigSet::NAME, params).await;
            assert_eq!(code(refused), codes::FORBIDDEN, "{key}");
        }

        let mut user = connection(&home).as_desktop_app_for_tests();
        greet(&mut user).await;
        for provider in ["none", "searxng", "brave", "tavily", "kagi", "exa", "local"] {
            let params = json!({"key": "web.search", "value": provider});
            let set = result(call(&mut user, ConfigSet::NAME, params).await);
            assert_eq!(set["restart"], false, "{provider}");
            assert_eq!(user.state.settings().web.search, provider);
            let status = result(call(&mut user, LocalSearchStatus::NAME, json!({})).await);
            assert_eq!(status["selected"], provider == "local", "{provider}");
        }
        let params = json!({"key": "web.local.engines", "value": ["bing"]});
        result(call(&mut user, ConfigSet::NAME, params).await);
        let status = result(call(&mut user, LocalSearchStatus::NAME, json!({})).await);
        let on: Vec<&Value> = status["engines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|engine| engine["enabled"] == true)
            .map(|engine| &engine["name"])
            .collect();
        assert_eq!(on, ["bing"]);
        let params = json!({"key": "web.local.engines", "value": ["startpage"]});
        match call(&mut user, ConfigSet::NAME, params).await {
            Outcome::Error(error) => {
                assert!(error.message.contains("startpage"), "{}", error.message);
            }
            Outcome::Result(set) => panic!("it was set: {set}"),
        }
    }
}
