//! The machine pool: the user's own computers, paired on the local network so that one can later
//! send work to another. Each call is the user's own, and none crosses between the computers.

use super::*;

/// What one computer may do with a paired one. A pairing sets one right on each side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PoolRight {
    /// This computer takes work from the other one.
    Serves,
    /// This computer sends work to the other one.
    Uses,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPeer {
    /// The fingerprint of the other computer's key.
    pub id: String,
    pub name: String,
    /// This computer takes work from it.
    pub serves: bool,
    /// This computer sends work to it.
    pub uses: bool,
    /// Whether a channel to it is open now.
    pub connected: bool,
    pub paired_at: String,
}

/// `pool.pair_begin`: on the computer that will take work, a one-time code to enter on the one
/// that will send it. It listens on the local network until the code is used or expires.
#[derive(Debug)]
pub struct PoolPairBegin;

impl Method for PoolPairBegin {
    const NAME: &'static str = "pool.pair_begin";
    type Params = PoolPairBeginParams;
    type Result = PoolPairBeginResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPairBeginParams {
    /// The address and port to listen on; absent for every network interface and a free port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub listen: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPairBeginResult {
    pub code: String,
    #[ts(type = "number")]
    pub expires_in_s: u64,
    /// Where this computer waits for the other one.
    pub addresses: Vec<String>,
}

/// `pool.pair_accept`: on the computer that will send work, the code the other one shows.
#[derive(Debug)]
pub struct PoolPairAccept;

impl Method for PoolPairAccept {
    const NAME: &'static str = "pool.pair_accept";
    type Params = PoolPairAcceptParams;
    type Result = PoolPairAcceptResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPairAcceptParams {
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPairAcceptResult {
    pub peer: PoolPeer,
}

/// `pool.peers`: the paired computers.
#[derive(Debug)]
pub struct PoolPeers;

impl Method for PoolPeers {
    const NAME: &'static str = "pool.peers";
    type Params = PoolPeersParams;
    type Result = PoolPeersResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPeersParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPeersResult {
    pub peers: Vec<PoolPeer>,
    /// Whether a pairing code of this computer still waits to be used.
    pub pairing_open: bool,
}

/// `pool.revoke`: take a right from a paired computer, or unpair it.
#[derive(Debug)]
pub struct PoolRevoke;

impl Method for PoolRevoke {
    const NAME: &'static str = "pool.revoke";
    type Params = PoolRevokeParams;
    type Result = PoolRevokeResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolRevokeParams {
    pub id: String,
    /// The one right to take away; absent for both, which unpairs the computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub right: Option<PoolRight>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolRevokeResult {
    pub found: bool,
    /// Whether the other computer confirmed that it dropped its side too. When it did not (it was
    /// not connected), its own list still shows the pairing, which this computer refuses.
    pub peer_told: bool,
}
