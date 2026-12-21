//! The two Imperium request headers and the data policy a request may ask for.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Header carrying the per-call ULID the gateway scopes per key for idempotency.
pub const REQUEST_ID_HEADER: &str = "Imperium-Request-Id";
/// Header carrying the data policy a request asks for; it may only narrow the account default.
pub const DATA_POLICY_HEADER: &str = "Imperium-Data-Policy";

/// What a provider may do with API data. Ordered by strictness: `Zdr` > `NoTraining` >
/// `Standard` (the derived `Ord` follows the variant order, so a larger value is stricter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataPolicy {
    /// Any route, training included. Never chosen silently.
    Standard,
    /// Only routes whose provider does not train on API data. The default.
    NoTraining,
    /// Only routes covered by a zero-data-retention arrangement.
    Zdr,
}

/// A request asked for a weaker policy than the account default (answered with `403`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("data policy `{requested}` is weaker than the account default `{account_default}`")]
pub struct PolicyWidening {
    /// The account default.
    pub account_default: DataPolicy,
    /// The weaker policy the request asked for.
    pub requested: DataPolicy,
}

impl DataPolicy {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::NoTraining => "no_training",
            Self::Zdr => "zdr",
        }
    }

    /// The policy a request runs under: the account default when the header is absent, the
    /// header's policy when it is at least as strict, and [`PolicyWidening`] when it is weaker.
    pub fn narrow(account_default: Self, requested: Option<Self>) -> Result<Self, PolicyWidening> {
        match requested {
            None => Ok(account_default),
            Some(policy) if policy >= account_default => Ok(policy),
            Some(policy) => Err(PolicyWidening {
                account_default,
                requested: policy,
            }),
        }
    }
}

impl fmt::Display for DataPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A data-policy header value that names no policy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown data policy `{0}`")]
pub struct UnknownPolicy(pub String);

impl FromStr for DataPolicy {
    type Err = UnknownPolicy;

    fn from_str(text: &str) -> Result<Self, UnknownPolicy> {
        match text.trim() {
            "standard" => Ok(Self::Standard),
            "no_training" => Ok(Self::NoTraining),
            "zdr" => Ok(Self::Zdr),
            other => Err(UnknownPolicy(other.to_string())),
        }
    }
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The value of `Imperium-Request-Id`: a ULID (26 Crockford base32 characters).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct RequestId(String);

/// A request id that is not a ULID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a ULID: `{0}`")]
pub struct InvalidRequestId(pub String);

impl RequestId {
    /// Validates a ULID: 26 characters of Crockford base32 whose first is at most `7`.
    pub fn parse(text: &str) -> Result<Self, InvalidRequestId> {
        let valid = text.len() == 26
            && text.bytes().all(|b| CROCKFORD.contains(&b))
            && text.as_bytes()[0] <= b'7';
        if valid {
            Ok(Self(text.to_string()))
        } else {
            Err(InvalidRequestId(text.to_string()))
        }
    }

    /// Builds a ULID from a millisecond timestamp (48 bits used) and 80 random bits (the low 80
    /// bits of `random` used).
    pub fn from_parts(timestamp_ms: u64, random: u128) -> Self {
        let value =
            (u128::from(timestamp_ms & 0xFFFF_FFFF_FFFF) << 80) | (random & ((1 << 80) - 1));
        let text: String = (0..26)
            .rev()
            .map(|index| CROCKFORD[((value >> (index * 5)) & 31) as usize] as char)
            .collect();
        Self(text)
    }

    /// The ULID text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RequestId {
    type Err = InvalidRequestId;

    fn from_str(text: &str) -> Result<Self, InvalidRequestId> {
        Self::parse(text)
    }
}

impl<'de> Deserialize<'de> for RequestId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strictness_order_is_zdr_then_no_training_then_standard() {
        assert!(DataPolicy::Zdr > DataPolicy::NoTraining);
        assert!(DataPolicy::NoTraining > DataPolicy::Standard);
    }

    #[test]
    fn a_request_may_narrow_but_never_widen() {
        use DataPolicy::{NoTraining, Standard, Zdr};
        // No header: the account default applies.
        assert_eq!(DataPolicy::narrow(NoTraining, None), Ok(NoTraining));
        // Same or stricter is accepted.
        assert_eq!(
            DataPolicy::narrow(NoTraining, Some(NoTraining)),
            Ok(NoTraining)
        );
        assert_eq!(DataPolicy::narrow(NoTraining, Some(Zdr)), Ok(Zdr));
        assert_eq!(DataPolicy::narrow(Standard, Some(Zdr)), Ok(Zdr));
        // Every weaker request is refused, from every default.
        for (default, weaker) in [(NoTraining, Standard), (Zdr, NoTraining), (Zdr, Standard)] {
            assert_eq!(
                DataPolicy::narrow(default, Some(weaker)),
                Err(PolicyWidening {
                    account_default: default,
                    requested: weaker
                })
            );
        }
        // Exhaustive: the result is never weaker than the default.
        let all = [Standard, NoTraining, Zdr];
        for default in all {
            for requested in all {
                match DataPolicy::narrow(default, Some(requested)) {
                    Ok(effective) => assert!(effective >= default),
                    Err(widening) => assert!(widening.requested < default),
                }
            }
        }
    }

    #[test]
    fn policy_names_round_trip() {
        for policy in [
            DataPolicy::Standard,
            DataPolicy::NoTraining,
            DataPolicy::Zdr,
        ] {
            assert_eq!(policy.as_str().parse::<DataPolicy>(), Ok(policy));
            assert_eq!(
                serde_json::to_string(&policy).unwrap(),
                format!("\"{}\"", policy.as_str())
            );
        }
        assert!("none".parse::<DataPolicy>().is_err());
    }

    #[test]
    fn request_ids_are_ulids() {
        let id = RequestId::from_parts(1_764_374_400_000, 0x1234_5678_9ABC_DEF0_1234);
        assert_eq!(id.as_str().len(), 26);
        assert_eq!(RequestId::parse(id.as_str()), Ok(id));
        assert!(RequestId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAV").is_ok());
        assert!(RequestId::parse("short").is_err());
        assert!(RequestId::parse("81ARZ3NDEKTSV4RRFFQ69G5FAV").is_err());
        assert!(RequestId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAU").is_err());
    }
}
