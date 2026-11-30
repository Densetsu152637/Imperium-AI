//! The account's billing currency and the one rule for showing an amount.
//!
//! Amounts on the wire are integers in **micro-units** of the account's currency (1 000 000
//! micro-units are one dollar). Every amount shown to a person carries an unambiguous symbol,
//! `A$` for AUD and `US$` for USD, never a bare `$` (cloud plan O16).

use std::fmt;

use serde::{Deserialize, Serialize};

/// The billing currency of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Currency {
    /// Australian dollars, shown as `A$`.
    #[serde(rename = "AUD")]
    Aud,
    /// US dollars, shown as `US$`. The default until a first top-up sets the currency.
    #[serde(rename = "USD")]
    Usd,
}

impl Currency {
    /// The ISO 4217 code, as it appears on the wire.
    pub fn code(self) -> &'static str {
        match self {
            Self::Aud => "AUD",
            Self::Usd => "USD",
        }
    }

    /// The display symbol: `A$` or `US$`.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Aud => "A$",
            Self::Usd => "US$",
        }
    }

    /// Formats `micro` micro-units: the symbol, then whole units and at least two decimals, with
    /// trailing zeros beyond the second trimmed (`A$25.00`, `US$0.0015`). A negative amount puts
    /// the sign first (`-A$1.50`).
    pub fn format_micro(self, micro: i64) -> String {
        let magnitude = micro.unsigned_abs();
        let whole = magnitude / 1_000_000;
        let fraction = format!("{:06}", magnitude % 1_000_000);
        let trimmed = fraction.trim_end_matches('0');
        let decimals = if trimmed.len() < 2 {
            &fraction[..2]
        } else {
            trimmed
        };
        let sign = if micro < 0 { "-" } else { "" };
        format!("{sign}{}{whole}.{decimals}", self.symbol())
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// An amount in an account's currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Money {
    /// Micro-units of `currency`.
    pub amount_micro: i64,
    /// The currency.
    pub currency: Currency,
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.currency.format_micro(self.amount_micro))
    }
}

/// Whether `text` holds a `$` that is not part of `A$` or `US$`.
pub fn has_bare_dollar(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.iter().enumerate().any(|(index, &byte)| {
        if byte != b'$' {
            return false;
        }
        let before = &bytes[..index];
        let letter_before = |end: usize| end > 0 && before[end - 1].is_ascii_alphabetic();
        let prefixed_us = before.ends_with(b"US") && !letter_before(before.len() - 2);
        let prefixed_a = before.ends_with(b"A") && !letter_before(before.len() - 1);
        !(prefixed_us || prefixed_a)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_name_the_currency() {
        assert_eq!(Currency::Aud.symbol(), "A$");
        assert_eq!(Currency::Usd.symbol(), "US$");
    }

    #[test]
    fn formatting_never_emits_a_bare_dollar() {
        let amounts = [
            0,
            1,
            1_500,
            10_000,
            999_999,
            1_000_000,
            1_500_000,
            25_000_000,
            -1_500_000,
            i64::MAX,
            i64::MIN,
        ];
        for currency in [Currency::Aud, Currency::Usd] {
            for micro in amounts {
                let shown = currency.format_micro(micro);
                assert!(shown.contains('$'), "{shown} has no symbol");
                assert!(!has_bare_dollar(&shown), "bare $ in {shown}");
                let money = Money {
                    amount_micro: micro,
                    currency,
                };
                assert_eq!(money.to_string(), shown);
            }
        }
    }

    #[test]
    fn formatting_values() {
        assert_eq!(Currency::Aud.format_micro(25_000_000), "A$25.00");
        assert_eq!(Currency::Usd.format_micro(1_500), "US$0.0015");
        assert_eq!(Currency::Usd.format_micro(1_500_000), "US$1.50");
        assert_eq!(Currency::Aud.format_micro(0), "A$0.00");
        assert_eq!(Currency::Aud.format_micro(-1_500_000), "-A$1.50");
        assert_eq!(Currency::Usd.format_micro(1), "US$0.000001");
    }

    #[test]
    fn bare_dollar_detector_catches_a_bare_symbol() {
        assert!(has_bare_dollar("$5.00"));
        assert!(has_bare_dollar("costs $5"));
        assert!(has_bare_dollar("CA$5"));
        assert!(!has_bare_dollar("A$5 and US$6"));
        assert!(!has_bare_dollar("no money here"));
    }

    #[test]
    fn serde_uses_iso_codes() {
        assert_eq!(serde_json::to_string(&Currency::Aud).unwrap(), "\"AUD\"");
        assert_eq!(
            serde_json::from_str::<Currency>("\"USD\"").unwrap(),
            Currency::Usd
        );
        assert!(serde_json::from_str::<Currency>("\"EUR\"").is_err());
    }
}
