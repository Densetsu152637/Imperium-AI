//! The one place an amount of money is turned into text (cloud plan 1.4).
//!
//! Every amount the app shows (the model picker's prices now; Settings, the Usage panel, alerts
//! and notices in later stages) is in the account's billing currency and carries an unambiguous
//! symbol: `A$` for AUD, `US$` for USD, never a bare `$`. The desktop shows the strings the
//! daemon formats here and formats nothing itself.

use imperium_cloud_api::currency::Currency;

/// `micro` micro-units of `currency`, as shown to a person (`A$25.00`, `US$0.0015`).
pub(crate) fn format_amount(currency: Currency, micro: i64) -> String {
    currency.format_micro(micro)
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_cloud_api::currency::has_bare_dollar;

    #[test]
    fn amounts_carry_their_currency_symbol_and_never_a_bare_dollar() {
        assert_eq!(format_amount(Currency::Aud, 25_000_000), "A$25.00");
        assert_eq!(format_amount(Currency::Usd, 1_500), "US$0.0015");
        assert_eq!(format_amount(Currency::Usd, -1_500_000), "-US$1.50");
        for currency in [Currency::Aud, Currency::Usd] {
            for micro in [0, 1, 999_999, 3_000_000, 123_456_789, -5] {
                assert!(!has_bare_dollar(&format_amount(currency, micro)));
            }
        }
    }
}
