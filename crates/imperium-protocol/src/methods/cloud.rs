//! `cloud.*`: Imperium Cloud sign-in and sign-out, the account's status and usage, the local
//! caps and the portal's top-up page (docs/plans/imperium-cloud.md, 1.2).
//!
//! Who may call: `cloud.sign_in_start`, `cloud.sign_in_poll`, `cloud.sign_out`,
//! `cloud.open_top_up` and a `cloud.set_limits` that raises any cap are answered only to the
//! desktop app installed beside the daemon, or to a process of the user's own on the local
//! socket; everyone else (a paired phone, a mod's page, a plain token holder, an agent's
//! command) gets `-32005`. A `cloud.set_limits` that only lowers caps is answered to any local
//! caller but a paired phone. `cloud.status` and `cloud.usage` are read-only and open to every
//! authenticated client. On a server (`daemon.server`) sign-in and raising a cap are `-32010`
//! with the feature `cloud_sign_in`.

use super::*;

/// `cloud.status`: whether this computer is signed in to Imperium Cloud, as which account, its
/// local caps and the security notices seen so far. Never holds the key.
#[derive(Debug)]
pub struct CloudStatus;

impl Method for CloudStatus {
    const NAME: &'static str = "cloud.status";
    type Params = CloudStatusParams;
    type Result = CloudStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudStatusResult {
    /// A device key is stored in the keychain.
    pub signed_in: bool,
    /// The account the key belongs to, as the user confirmed it at sign-in.
    pub account: Option<CloudAccount>,
    /// The key's prefix and last four characters (`imk_live_...abcd`).
    pub key_hint: Option<String>,
    /// A sign-out happened while the gateway could not be reached: the key was deleted here,
    /// but it stays valid in the cloud until the queued revocation goes through or the user
    /// revokes it in the web portal.
    pub revocation_pending: bool,
    /// The local caps (enforced from stage C5).
    pub limits: CloudLimits,
    /// Security notices from the gateway, newest first.
    pub notices: Vec<CloudNotice>,
}

/// The account a device key belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudAccount {
    pub email: String,
    /// The sign-in provider: `google`, `github`, `microsoft` or `other`.
    pub provider: String,
}

/// A security notice from `GET /v1/account/notices` (a recovery attempt, a new key or device, a
/// cap change, ...). Also sent as the `cloud.notice` notification when it is new.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudNotice {
    pub id: String,
    /// `recovery_attempt`, `new_key`, `new_device`, `cap_change`, `auto_top_up_change`,
    /// `key_frozen`, `key_expired`, `deletion_request`, `developer_grant`, `trial_ending` or
    /// `other`.
    pub kind: String,
    pub message: String,
    /// RFC 3339 UTC time.
    pub created_at: String,
    /// Where the user can cancel or revoke, in the web portal.
    pub portal_url: Option<String>,
}

/// Sent to every client but a paired phone when the daemon reads a new security notice.
pub const CLOUD_NOTICE: &str = "cloud.notice";

/// How to sign in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CloudSignInFlow {
    /// The authorization page in the system browser, redirecting to a listener on
    /// `127.0.0.1` (the desktop app, and the CLI on a desktop).
    #[default]
    Loopback,
    /// A code the user enters in any browser (headless machines).
    Device,
}

/// `cloud.sign_in_start`: starts a sign-in (or account creation). The loopback flow opens the
/// authorization page in the system browser; the device flow returns a code to show. Either
/// ends in `awaiting_confirmation` (see `cloud.sign_in_poll`); nothing is stored before the user
/// confirms the account. The sign-in belongs to the connection that started it: it is declined
/// (and any key revoked) when that connection closes.
#[derive(Debug)]
pub struct CloudSignInStart;

impl Method for CloudSignInStart {
    const NAME: &'static str = "cloud.sign_in_start";
    type Params = CloudSignInStartParams;
    type Result = CloudSignInStarted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudSignInStartParams {
    #[serde(default)]
    pub flow: CloudSignInFlow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudSignInStarted {
    /// Names the sign-in in `cloud.sign_in_poll`.
    pub sign_in_id: String,
    pub flow: CloudSignInFlow,
    /// Loopback: the authorization page (already opened in the system browser when
    /// `browser_opened`).
    pub authorization_url: Option<String>,
    /// Loopback: whether the system browser was opened at `authorization_url`.
    pub browser_opened: bool,
    /// Device: the code the user enters.
    pub user_code: Option<String>,
    /// Device: where the user enters it.
    pub verification_uri: Option<String>,
    /// Device: the same with the code filled in.
    pub verification_uri_complete: Option<String>,
    /// Seconds until the sign-in gives up.
    #[ts(type = "number")]
    pub expires_in_s: u64,
}

/// `cloud.sign_in_poll`: where a sign-in is. While it is `awaiting_confirmation`, `confirm`
/// answers the question "Signed in as <email> with <provider>: store the key?": `true` stores
/// the key in the keychain and the `{ secret = "imperium.cloud" }` reference in `config.toml`;
/// `false` revokes the key at once and stores nothing. `false` also cancels a sign-in that is
/// still `pending`.
#[derive(Debug)]
pub struct CloudSignInPoll;

impl Method for CloudSignInPoll {
    const NAME: &'static str = "cloud.sign_in_poll";
    type Params = CloudSignInPollParams;
    type Result = CloudSignInPollResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudSignInPollParams {
    pub sign_in_id: String,
    #[serde(default)]
    pub confirm: Option<bool>,
}

/// Where a sign-in is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CloudSignInState {
    /// Waiting for the browser (or the device code's approval).
    Pending,
    /// A key was minted; it is held in memory until the user confirms `account`.
    AwaitingConfirmation,
    /// Confirmed: the key is in the keychain.
    SignedIn,
    /// The user declined (or the sign-in was cancelled); any key was revoked.
    Declined,
    /// It failed or timed out; `message` says why.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudSignInPollResult {
    pub state: CloudSignInState,
    /// The account to confirm, from `awaiting_confirmation` on.
    pub account: Option<CloudAccount>,
    pub message: Option<String>,
}

/// `cloud.sign_out`: revokes the device key at the gateway, then deletes it from the keychain
/// and `[endpoints.imperium]` from `config.toml`. When the gateway cannot be reached the key is
/// deleted anyway and the revocation is queued and retried (`revocation_pending`).
#[derive(Debug)]
pub struct CloudSignOut;

impl Method for CloudSignOut {
    const NAME: &'static str = "cloud.sign_out";
    type Params = CloudSignOutParams;
    type Result = CloudSignOutResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudSignOutParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudSignOutResult {
    /// A key was stored.
    pub was_signed_in: bool,
    /// The gateway confirmed the key no longer works.
    pub revoked: bool,
    /// The revocation is queued: the key stays valid in the cloud until it goes through.
    pub revocation_pending: bool,
}

/// `cloud.usage`: the gateway's charged usage (`GET /v1/account/usage`). Dates are
/// `YYYY-MM-DD` (UTC, inclusive); `group_by` is `model` (default), `day` or `key`.
#[derive(Debug)]
pub struct CloudUsage;

impl Method for CloudUsage {
    const NAME: &'static str = "cloud.usage";
    type Params = CloudUsageParams;
    type Result = CloudUsageResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudUsageParams {
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub group_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudUsageResult {
    /// `AUD` or `USD`.
    pub currency: String,
    pub group_by: String,
    pub rows: Vec<CloudUsageRow>,
    #[ts(type = "number")]
    pub total_charged_micro: i64,
    /// With `A$` or `US$`, never a bare `$`.
    pub total_charged_display: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudUsageRow {
    /// The model id, the day or the key label, by `group_by`.
    pub group: String,
    #[ts(type = "number")]
    pub requests: u64,
    #[ts(type = "number")]
    pub prompt_tokens: u64,
    #[ts(type = "number")]
    pub completion_tokens: u64,
    #[ts(type = "number")]
    pub charged_micro: i64,
    /// Some charge in the group was estimated.
    pub estimated: bool,
}

/// The local caps on Imperium Cloud spending, in micro-units of the account's currency; absent
/// is no local cap (the cloud caps still hold).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudLimits {
    #[serde(default)]
    #[ts(type = "number | null")]
    pub per_session_micro: Option<i64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub daily_micro: Option<i64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub monthly_micro: Option<i64>,
    /// Whether the OpenAI-compatible local API may use `imperium:` models.
    #[serde(default)]
    pub allow_local_api: bool,
}

/// `cloud.set_limits`: replaces the local caps. A call that raises any of them (a larger amount,
/// a cap removed, or the local API allowed) is a raise as a whole, and goes through the gate of
/// the module documentation; one that only lowers them is open to any local caller but a phone.
#[derive(Debug)]
pub struct CloudSetLimits;

impl Method for CloudSetLimits {
    const NAME: &'static str = "cloud.set_limits";
    type Params = CloudLimits;
    type Result = CloudSetLimitsResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudSetLimitsResult {
    pub limits: CloudLimits,
    /// The call raised a cap.
    pub raised: bool,
}

/// Which page of the web portal to open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CloudPortalPage {
    /// The checkout page that adds credit.
    #[default]
    TopUp,
    /// The relay subscription.
    Subscribe,
}

/// `cloud.open_top_up`: opens the portal's top-up (or subscription) page in the system browser.
/// Payment happens only there, on the processor's hosted page, after the user signs in to the
/// portal: no RPC buys anything.
#[derive(Debug)]
pub struct CloudOpenTopUp;

impl Method for CloudOpenTopUp {
    const NAME: &'static str = "cloud.open_top_up";
    type Params = CloudOpenTopUpParams;
    type Result = CloudOpenTopUpResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudOpenTopUpParams {
    #[serde(default)]
    pub page: CloudPortalPage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloudOpenTopUpResult {
    pub url: String,
    /// Whether the system browser was opened at `url`.
    pub opened: bool,
}
