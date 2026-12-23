// SPDX-License-Identifier: Apache-2.0
//! The era of a request (SMA-934 spec § 5.1, D11, D13, D15). The request alone sets the era.

use super::answer::JsonRpcError;
use super::initialize::{MODERN_VERSIONS, NEWEST_LEGACY_VERSION, is_date};
use super::message::Message;

/// The `_meta` key that names the protocol version of a modern request.
const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";

/// An MCP protocol era.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Era {
    Legacy,
    Modern,
}

impl Era {
    pub const ALL: [Era; 2] = [Era::Legacy, Era::Modern];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Modern => "modern",
        }
    }
}

/// The era that one request selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestEra {
    Legacy,
    Modern,
    /// A version after `NEWEST_LEGACY_VERSION` that the gateway does not support (D15).
    LaterUnknown,
}

/// The era of a `POST` request, from its `MCP-Protocol-Version` header. `initialize` is always
/// legacy, and every request is legacy when `modern_enabled` is `false` (D13).
#[must_use]
pub fn request_era(is_initialize: bool, version: Option<&str>, modern_enabled: bool) -> RequestEra {
    match version {
        Some(v) if !is_initialize && modern_enabled => {
            if MODERN_VERSIONS.contains(&v) {
                RequestEra::Modern
            } else if is_date(v) && v > NEWEST_LEGACY_VERSION {
                RequestEra::LaterUnknown
            } else {
                RequestEra::Legacy
            }
        }
        _ => RequestEra::Legacy,
    }
}

/// Check `params._meta` of a legacy request (D11). The gateway forwards a legacy request without
/// change, so a contradicting version must not reach the upstream server. The caller must not call
/// this function for `initialize`, because an `initialize` can come without a header.
///
/// # Errors
///
/// `-32020` when `_meta` names a protocol version that is a modern version or is not equal to the
/// `MCP-Protocol-Version` header.
pub fn check_legacy_meta(m: &Message, version: Option<&str>) -> Result<(), JsonRpcError> {
    let Some(claimed) = m.value.get("params").and_then(|p| p.get("_meta")).and_then(|meta| meta.get(META_PROTOCOL_VERSION)) else {
        return Ok(());
    };
    match claimed.as_str() {
        Some(v) if Some(v) == version && !MODERN_VERSIONS.contains(&v) => Ok(()),
        _ => Err(JsonRpcError::HEADER_MISMATCH),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::initialize::ALL_VERSIONS;
    use crate::mcp::parse_message;

    #[test]
    fn initialize_is_always_legacy() {
        for v in [None, Some("2026-07-28"), Some("2027-01-01"), Some("x")] {
            assert_eq!(request_era(true, v, true), RequestEra::Legacy, "{v:?}");
        }
    }

    #[test]
    fn the_modern_header_selects_modern_only_when_enabled() {
        assert_eq!(request_era(false, Some("2026-07-28"), true), RequestEra::Modern);
        assert_eq!(request_era(false, Some("2026-07-28"), false), RequestEra::Legacy);
    }

    #[test]
    fn a_later_date_is_later_unknown() {
        // D15
        for v in ["2026-07-29", "2026-12-01", "2030-01-01"] {
            assert_eq!(request_era(false, Some(v), true), RequestEra::LaterUnknown, "{v}");
        }
        assert_eq!(request_era(false, Some("2026-12-01"), false), RequestEra::Legacy);
        // Between the newest legacy version and the modern one: also later than 2025-11-25.
        assert_eq!(request_era(false, Some("2026-01-01"), true), RequestEra::LaterUnknown);
    }

    #[test]
    fn older_missing_and_non_date_headers_stay_legacy() {
        for v in [None, Some("2025-11-25"), Some("2025-06-18"), Some("2024-11-05"), Some("2026-7-28"), Some("latest")] {
            assert_eq!(request_era(false, v, true), RequestEra::Legacy, "{v:?}");
        }
    }

    #[test]
    fn the_eras_have_stable_names() {
        assert_eq!(Era::ALL.map(|e| e.as_str()), ["legacy", "modern"]);
    }

    #[test]
    fn all_versions_is_the_legacy_versions_then_the_modern_one() {
        assert_eq!(ALL_VERSIONS, ["2025-06-18", "2025-11-25", "2026-07-28"]);
    }

    fn with_meta(meta: &str) -> Message {
        parse_message(format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{{"_meta":{meta}}}}}"#).as_bytes()).unwrap()
    }

    #[test]
    fn d11_a_contradicting_meta_version_is_refused() {
        let check = |meta: &str, header: Option<&str>| check_legacy_meta(&with_meta(meta), header);
        let legacy = Some("2025-11-25");
        assert_eq!(check(r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}"#, legacy), Err(JsonRpcError::HEADER_MISMATCH));
        assert_eq!(check(r#"{"io.modelcontextprotocol/protocolVersion":"2025-06-18"}"#, legacy), Err(JsonRpcError::HEADER_MISMATCH));
        assert_eq!(check(r#"{"io.modelcontextprotocol/protocolVersion":"2025-11-25"}"#, legacy), Ok(()));
        assert_eq!(check(r#"{"other":1}"#, legacy), Ok(()));
        // A non-string value differs from the header.
        assert_eq!(check(r#"{"io.modelcontextprotocol/protocolVersion":5}"#, legacy), Err(JsonRpcError::HEADER_MISMATCH));
        // A modern value is refused even when it is equal to the header (D13: modern is off).
        assert_eq!(
            check(r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}"#, Some("2026-07-28")),
            Err(JsonRpcError::HEADER_MISMATCH)
        );
        // A value without a header is not equal to the header.
        assert_eq!(check(r#"{"io.modelcontextprotocol/protocolVersion":"2025-11-25"}"#, None), Err(JsonRpcError::HEADER_MISMATCH));
    }
}
