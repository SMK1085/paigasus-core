// SPDX-License-Identifier: Apache-2.0

//! The `Authorization` header value `Bearer <secret>`.

use axum::http::HeaderValue;
use axum::http::header::InvalidHeaderValue;
use zeroize::Zeroizing;

/// `Bearer <secret>`, marked as sensitive. The text is put together in a buffer that is zeroed on
/// drop. The header value is a copy that nobody zeroizes.
///
/// A secret with a non-ASCII character gives a value. A caller that must refuse it checks it first.
///
/// # Errors
///
/// The secret has a control character. The error does not hold the secret.
pub(crate) fn bearer_header(secret: &str) -> Result<HeaderValue, InvalidHeaderValue> {
    const SCHEME: &str = "Bearer ";
    // The full capacity at the start: a buffer that grows leaves a copy that is not zeroized.
    let mut text = Zeroizing::new(String::with_capacity(SCHEME.len() + secret.len()));
    text.push_str(SCHEME);
    text.push_str(secret);
    let mut value = HeaderValue::from_bytes(text.as_bytes())?;
    value.set_sensitive(true);
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_value_is_sensitive_and_a_control_character_is_refused() {
        for secret in ["sk-x", "sk-ä"] {
            let value = bearer_header(secret).expect("a header value");
            assert_eq!(value.as_bytes(), format!("Bearer {secret}").as_bytes());
            assert!(value.is_sensitive());
        }
        for secret in ["sk-\r\nx-SECRET", "SECRET\u{7f}"] {
            let err = bearer_header(secret).expect_err("no header value");
            assert!(!format!("{err} {err:?}").contains("SECRET"));
        }
    }
}
