// SPDX-License-Identifier: Apache-2.0

//! Validation of the names, token limits and prices of the model registry.

use thiserror::Error;

use super::Decimal;

/// The reserved model name of the test provider.
const RESERVED_MODEL_NAME: &str = "scripted";
const MAX_MODEL_NAME_BYTES: usize = 128;
const MAX_CREDENTIAL_NAME_BYTES: usize = 64;
const MAX_VENDOR_MODEL_BYTES: usize = 256;
/// The largest value of `max_output_tokens`.
pub const MAX_OUTPUT_TOKENS: u32 = 128_000;
/// The largest value of `context_window_tokens`.
pub const MAX_CONTEXT_WINDOW_TOKENS: u32 = 2_000_000;

/// A name that fails its rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NameError {
    #[error("the name is empty")]
    Empty,
    #[error("the name is too long")]
    TooLong,
    #[error("the name has a character that is not allowed")]
    BadCharacter,
    #[error("the name is reserved")]
    Reserved,
}

/// A token limit that fails its rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum LimitError {
    #[error("max_output_tokens must be in 1..=128000")]
    MaxOutputOutOfRange,
    #[error("context_window_tokens must be in max_output_tokens + 2 ..= 2000000")]
    ContextWindowOutOfRange,
}

/// A price that fails its rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PriceError {
    #[error("the price is not a plain decimal number with at most 6 decimal places")]
    Malformed,
}

/// `^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,127}$`, and not `scripted`.
pub fn validate_model_name(s: &str) -> Result<(), NameError> {
    if s.is_empty() {
        return Err(NameError::Empty);
    }
    if s.len() > MAX_MODEL_NAME_BYTES {
        return Err(NameError::TooLong);
    }
    let mut bytes = s.bytes();
    let first_ok = bytes.next().is_some_and(|b| b.is_ascii_alphanumeric());
    if !first_ok || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'@' | b'-')) {
        return Err(NameError::BadCharacter);
    }
    if s == RESERVED_MODEL_NAME {
        return Err(NameError::Reserved);
    }
    Ok(())
}

/// The MCP label rule, `^[A-Za-z0-9_-]{1,64}$`. It returns the lower-case key.
pub fn validate_credential_name(s: &str) -> Result<String, NameError> {
    if s.is_empty() {
        return Err(NameError::Empty);
    }
    if s.len() > MAX_CREDENTIAL_NAME_BYTES {
        return Err(NameError::TooLong);
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
        return Err(NameError::BadCharacter);
    }
    Ok(s.to_ascii_lowercase())
}

/// 1..=256 bytes, with no whitespace and no control character.
pub fn validate_vendor_model(s: &str) -> Result<(), NameError> {
    if s.is_empty() {
        return Err(NameError::Empty);
    }
    if s.len() > MAX_VENDOR_MODEL_BYTES {
        return Err(NameError::TooLong);
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(NameError::BadCharacter);
    }
    Ok(())
}

/// `max_output` is 1..=128000. `context_window` is `max_output + 2 ..= 2_000_000`.
pub fn validate_token_limits(max_output: u32, context_window: u32) -> Result<(), LimitError> {
    if !(1..=MAX_OUTPUT_TOKENS).contains(&max_output) {
        return Err(LimitError::MaxOutputOutOfRange);
    }
    if !(max_output + 2..=MAX_CONTEXT_WINDOW_TOKENS).contains(&context_window) {
        return Err(LimitError::ContextWindowOutOfRange);
    }
    Ok(())
}

/// Parse a price: `^(0|[1-9][0-9]{0,8})(\.[0-9]{1,6})?$`. The result is canonical text: the
/// trailing zeros of the fraction are removed, so `"15.000000"` becomes `"15"` (ruling F5).
pub fn parse_price(s: &str) -> Result<Decimal, PriceError> {
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (s, None),
    };
    let int_ok = !int.is_empty() && int.len() <= 9 && int.bytes().all(|b| b.is_ascii_digit()) && (int == "0" || !int.starts_with('0'));
    if !int_ok {
        return Err(PriceError::Malformed);
    }
    let Some(frac) = frac else {
        return Ok(Decimal::from_canonical(int.to_owned()));
    };
    if frac.is_empty() || frac.len() > 6 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PriceError::Malformed);
    }
    let trimmed = frac.trim_end_matches('0');
    if trimmed.is_empty() {
        Ok(Decimal::from_canonical(int.to_owned()))
    } else {
        Ok(Decimal::from_canonical(format!("{int}.{trimmed}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_model_names_pass() {
        for n in ["gpt-4.1", "llama3:8b", "openai/gpt-4o", "claude-sonnet-4-5@20250929", "a"] {
            assert_eq!(validate_model_name(n), Ok(()), "{n}");
        }
        assert_eq!(validate_model_name(&"a".repeat(128)), Ok(()));
    }

    #[test]
    fn invalid_model_names_fail() {
        assert_eq!(validate_model_name(""), Err(NameError::Empty));
        assert_eq!(validate_model_name("-x"), Err(NameError::BadCharacter));
        assert_eq!(validate_model_name("a b"), Err(NameError::BadCharacter));
        assert_eq!(validate_model_name("é"), Err(NameError::BadCharacter));
        assert_eq!(validate_model_name("scripted"), Err(NameError::Reserved));
        assert_eq!(validate_model_name(&"a".repeat(129)), Err(NameError::TooLong));
        // Only the exact reserved name is reserved.
        assert_eq!(validate_model_name("scripted2"), Ok(()));
    }

    #[test]
    fn credential_names_follow_the_label_rule_and_return_the_lower_key() {
        assert_eq!(validate_credential_name("Prod_Key-1"), Ok("prod_key-1".to_owned()));
        assert_eq!(validate_credential_name(""), Err(NameError::Empty));
        assert_eq!(validate_credential_name(&"a".repeat(65)), Err(NameError::TooLong));
        assert_eq!(validate_credential_name(&"a".repeat(64)), Ok("a".repeat(64)));
        assert_eq!(validate_credential_name("a.b"), Err(NameError::BadCharacter));
        assert_eq!(validate_credential_name("a b"), Err(NameError::BadCharacter));
    }

    #[test]
    fn vendor_models_are_1_to_256_bytes_without_whitespace_or_control() {
        assert_eq!(validate_vendor_model("gpt-4o-2024-08-06"), Ok(()));
        assert_eq!(validate_vendor_model(""), Err(NameError::Empty));
        assert_eq!(validate_vendor_model(&"a".repeat(257)), Err(NameError::TooLong));
        assert_eq!(validate_vendor_model(&"a".repeat(256)), Ok(()));
        assert_eq!(validate_vendor_model("a b"), Err(NameError::BadCharacter));
        assert_eq!(validate_vendor_model("a\u{7}"), Err(NameError::BadCharacter));
        assert_eq!(validate_vendor_model("a\n"), Err(NameError::BadCharacter));
    }

    #[test]
    fn token_limits_follow_the_ranges() {
        assert_eq!(validate_token_limits(1, 3), Ok(()));
        assert_eq!(validate_token_limits(128_000, 2_000_000), Ok(()));
        assert_eq!(validate_token_limits(0, 3), Err(LimitError::MaxOutputOutOfRange));
        assert_eq!(validate_token_limits(128_001, 200_000), Err(LimitError::MaxOutputOutOfRange));
        assert_eq!(validate_token_limits(100, 101), Err(LimitError::ContextWindowOutOfRange));
        assert_eq!(validate_token_limits(100, 102), Ok(()));
        assert_eq!(validate_token_limits(100, 2_000_001), Err(LimitError::ContextWindowOutOfRange));
        // No overflow at the top of the u32 range.
        assert_eq!(validate_token_limits(u32::MAX, u32::MAX), Err(LimitError::MaxOutputOutOfRange));
    }

    #[test]
    fn valid_prices_parse_to_canonical_text() {
        assert_eq!(parse_price("3").unwrap().as_str(), "3");
        assert_eq!(parse_price("0.075").unwrap().as_str(), "0.075");
        assert_eq!(parse_price("15.000000").unwrap().as_str(), "15");
        assert_eq!(parse_price("1.500").unwrap().as_str(), "1.5");
        assert_eq!(parse_price("0.0").unwrap().as_str(), "0");
        assert_eq!(parse_price("999999999").unwrap().as_str(), "999999999");
    }

    #[test]
    fn a_zero_price_is_a_price_and_not_absent() {
        let zero = parse_price("0").unwrap();
        assert_eq!(zero.as_str(), "0");
        assert_ne!(Some(zero), None);
    }

    #[test]
    fn invalid_prices_fail() {
        for s in ["-1", "1e3", "1.1234567", " 3", "3 ", "", ".5", "5.", "01", "1000000000", "1.2.3", "+1", "1,5"] {
            assert_eq!(parse_price(s), Err(PriceError::Malformed), "{s:?}");
        }
    }
}
