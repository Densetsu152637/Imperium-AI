use super::pull_requests::forbidden;
use super::*;

/// Whether `key` is a setting only the user may change through `config.set` (the same rule as
/// the methods below): the phone listener (`phone.…`) and the OpenAI-compatible API (`api.…`).
/// Setting keys are matched exactly by the registry, so a prefix test covers every spelling the
/// daemon would write.
pub(super) fn user_only_setting(key: &str) -> bool {
    ["phone", "api"].iter().any(|group| {
        key == *group
            || key
                .strip_prefix(group)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// For tests in other crates that drive the daemon over loopback TCP standing in for the user's
/// own command (the CLI's): every caller passes [`Connection::user_only`]. There is no such
/// switch in a release build.
#[cfg(feature = "testing")]
static EVERY_CALLER_IS_THE_USER: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Turns [`EVERY_CALLER_IS_THE_USER`] on or off, for the whole process.
#[cfg(feature = "testing")]
pub fn treat_every_caller_as_the_user_for_tests(on: bool) {
    EVERY_CALLER_IS_THE_USER.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// What a refused caller is told to do instead.
const USE_YOUR_OWN: &str = "run the `imperium` command from your own terminal, or use the \
     desktop app";

impl Connection {
    /// The `access` methods: `None` for a method of another group.
    ///
    /// Every one but `api.get` hands out or changes a way into this machine (a pairing code, a
    /// paired device, the OpenAI-compatible API and its token), so each is the user's own call:
    /// it is answered only to a process of the user's own on the local socket
    /// ([`Self::user_only`]). `api.get` says whether the API is on and where; it holds no token.
    pub(super) fn dispatch_access(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            PhonePair::NAME => call::<PhonePair>(c.params.take(), |_: PhonePairParams| {
                self.user_only("pair a phone")?;
                Ok(PhonePairResult {
                    pairing: self.state.devices().new_code(),
                    url: self.state.phone_url(),
                })
            }),
            PhoneDevices::NAME => call::<PhoneDevices>(c.params.take(), |_: PhoneDevicesParams| {
                self.user_only("list the paired phones")?;
                Ok(PhoneDevicesResult {
                    devices: self.state.devices().list(),
                })
            }),
            PhoneRevoke::NAME => {
                call::<PhoneRevoke>(c.params.take(), |params: PhoneRevokeParams| {
                    self.user_only("unpair a phone")?;
                    let found = self
                        .state
                        .devices()
                        .revoke(&params.id)
                        .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
                    Ok(PhoneRevokeResult { found })
                })
            }
            ApiGet::NAME => call::<ApiGet>(c.params.take(), |_: ApiGetParams| {
                Ok(crate::openai::status(&self.state))
            }),
            ApiSet::NAME => call_later::<ApiSet, _>(c.params.take(), c.later, |params| {
                let admitted = self.user_only("change the OpenAI-compatible API");
                let state = Arc::clone(&self.state);
                async move {
                    admitted?;
                    crate::openai::set(state, params).await
                }
            }),
            ApiToken::NAME => call::<ApiToken>(c.params.take(), |params| {
                self.user_only("read or rotate the API token")?;
                crate::openai::token(&self.state, params)
            }),
            _ => return None,
        })
    }

    /// Whether this connection is a process of the user's own on the local socket
    /// ([`crate::peer::may_grant`]): refused (`-32005`) for a paired device, for a connection
    /// that is not on the local socket (loopback TCP, which a mod's page or anything holding the
    /// token can open, or a client forwarded from another machine), for a process an agent ran
    /// (`run_command`, a hook, an MCP server or a plugin's process, which carry the spawn mark),
    /// for one under `sshd`, and for everyone on a server, where nobody makes grants. `what`
    /// finishes "a paired device cannot ...".
    pub(super) fn user_only(&self, what: &str) -> Result<(), ErrorObject> {
        if self.allowed.is_some() {
            return Err(forbidden(format!("a paired device cannot {what}")));
        }
        #[cfg(feature = "testing")]
        if self.desktop_app_for_tests
            || EVERY_CALLER_IS_THE_USER.load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(());
        }
        let Some((pid, accepted_at)) = self.peer else {
            return Err(forbidden(format!(
                "only a process of your own on the local socket may {what}, and this connection \
                 is not on it (loopback TCP or a forwarded client): {USE_YOUR_OWN}"
            )));
        };
        crate::peer::may_grant(&self.state, pid, accepted_at).map_err(|refused| {
            forbidden(match refused {
                crate::peer::Refused::Server => {
                    format!("nobody may {what} on a daemon in server mode")
                }
                crate::peer::Refused::NotAPerson => format!(
                    "only a process of your own may {what}, not one an agent ran (a command, a \
                     hook, an MCP server) or one over SSH: {USE_YOUR_OWN}"
                ),
            })
        })
    }
}
