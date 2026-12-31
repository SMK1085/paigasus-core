// SPDX-License-Identifier: Apache-2.0

//! The cost of one model request (SMA-1122). The arithmetic is exact: a price has at most six
//! decimals, so it is a whole number of micro-USD for one million tokens. Tokens times that number
//! is the cost in units of 10^-12 USD. No floating point.

use std::fmt;

use paigasus_iam_core::model_registry::{Decimal, Prices};

use super::usage::TokenCounts;

/// The units of one USD in [`CostUsd`].
const UNITS_PER_USD: u128 = 1_000_000_000_000;
/// The decimals of [`UNITS_PER_USD`].
const COST_DECIMALS: usize = 12;
/// The decimals of a price.
const PRICE_DECIMALS: usize = 6;

/// USD in units of 10^-12. `Display` gives decimal text with no trailing zero: "0.0123", "0".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CostUsd(u128);

impl fmt::Display for CostUsd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let whole = self.0 / UNITS_PER_USD;
        let fraction = self.0 % UNITS_PER_USD;
        if fraction == 0 {
            return write!(f, "{whole}");
        }
        let digits = format!("{fraction:0COST_DECIMALS$}");
        write!(f, "{whole}.{}", digits.trim_end_matches('0'))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostStatus {
    /// Each number above zero has a price.
    Priced,
    /// At least one number above zero has no price. There is no partial cost.
    NoPrice,
    /// Nothing was used.
    NoTokens,
}

impl CostStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CostStatus::Priced => "priced",
            CostStatus::NoPrice => "no_price",
            CostStatus::NoTokens => "no_tokens",
        }
    }
}

/// The micro-USD of a canonical price for one million tokens. `None` for a text that is no price,
/// which `parse_price` makes unreachable.
fn micro_usd(price: &Decimal) -> Option<u128> {
    let (int, fraction) = price.as_str().split_once('.').unwrap_or((price.as_str(), ""));
    if fraction.len() > PRICE_DECIMALS {
        return None;
    }
    format!("{int}{fraction:0<PRICE_DECIMALS$}").parse().ok()
}

/// The cost of `tokens` at `prices`.
pub fn cost_of(tokens: &TokenCounts, prices: &Prices) -> (Option<CostUsd>, CostStatus) {
    let kinds = [
        (tokens.input, &prices.input),
        (tokens.output, &prices.output),
        (tokens.cache_read, &prices.cache_read),
        (tokens.cache_write, &prices.cache_write),
    ];
    let mut total = 0u128;
    let mut used = false;
    for (count, price) in kinds {
        let Some(count) = count.filter(|n| *n > 0) else { continue };
        used = true;
        let Some(micro) = price.as_ref().and_then(micro_usd) else {
            return (None, CostStatus::NoPrice);
        };
        total = total.saturating_add(u128::from(count).saturating_mul(micro));
    }
    if used { (Some(CostUsd(total)), CostStatus::Priced) } else { (None, CostStatus::NoTokens) }
}

#[cfg(test)]
mod tests {
    use paigasus_iam_core::model_registry::parse_price;

    use super::*;

    fn prices(input: Option<&str>, output: Option<&str>, cache_read: Option<&str>, cache_write: Option<&str>) -> Prices {
        let price = |p: Option<&str>| p.map(|p| parse_price(p).expect("a price"));
        Prices {
            input: price(input),
            output: price(output),
            cache_read: price(cache_read),
            cache_write: price(cache_write),
        }
    }

    fn tokens(input: u64, output: u64, cache_read: u64, cache_write: u64) -> TokenCounts {
        TokenCounts {
            input: Some(input),
            output: Some(output),
            cache_read: Some(cache_read),
            cache_write: Some(cache_write),
        }
    }

    #[test]
    fn the_cost_is_exact() {
        let p = prices(Some("2.5"), Some("10"), Some("0.25"), Some("3.75"));
        let (cost, status) = cost_of(&tokens(1_000, 200, 4_000, 100), &p);
        assert_eq!((cost.unwrap().to_string().as_str(), status), ("0.005875", CostStatus::Priced));
        let (cost, _) = cost_of(&tokens(1, 0, 0, 0), &prices(Some("0.000001"), None, None, None));
        assert_eq!(cost.unwrap().to_string(), "0.000000000001");
        let (cost, _) = cost_of(&tokens(2_000_000, 0, 0, 0), &p);
        assert_eq!(cost.unwrap().to_string(), "5");
    }

    #[test]
    fn a_price_of_zero_is_a_price() {
        let (cost, status) = cost_of(&tokens(10, 0, 0, 0), &prices(Some("0"), None, None, None));
        assert_eq!((cost.unwrap().to_string().as_str(), status), ("0", CostStatus::Priced));
    }

    #[test]
    fn a_missing_price_counts_only_for_tokens_that_were_used() {
        let p = prices(Some("1"), Some("1"), None, None);
        assert_eq!(cost_of(&tokens(5, 5, 0, 0), &p).1, CostStatus::Priced);
        assert_eq!(cost_of(&tokens(5, 5, 1, 0), &p), (None, CostStatus::NoPrice));
        assert_eq!(cost_of(&TokenCounts::default(), &p), (None, CostStatus::NoTokens));
        assert_eq!(cost_of(&tokens(0, 0, 0, 0), &p), (None, CostStatus::NoTokens));
    }

    #[test]
    fn very_large_numbers_do_not_panic() {
        let max = "999999999.999999";
        let all = prices(Some(max), Some(max), Some(max), Some(max));
        assert!(cost_of(&tokens(u64::MAX, u64::MAX, u64::MAX, u64::MAX), &all).0.is_some());
    }
}
