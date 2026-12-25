// SPDX-License-Identifier: Apache-2.0
//! Protocol versions and the `initialize` rewrites (spec § 5.3, § 5.4.2).

use serde_json::{Map, Value};

use super::answer::JsonRpcError;
use super::message::Message;

/// The versions of the legacy era. The order is from the oldest to the newest.
pub const LEGACY_VERSIONS: [&str; 2] = ["2025-06-18", "2025-11-25"];
pub const NEWEST_LEGACY_VERSION: &str = LEGACY_VERSIONS[1];
pub const MODERN_VERSION: &str = "2026-07-28";
pub const MODERN_VERSIONS: [&str; 1] = [MODERN_VERSION];
/// Every version the gateway supports: the legacy versions, then the modern version.
pub const ALL_VERSIONS: [&str; 3] = [LEGACY_VERSIONS[0], LEGACY_VERSIONS[1], MODERN_VERSION];

/// A protocol version the gateway does not support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VersionError {
    #[error("missing MCP-Protocol-Version")]
    Missing,
    #[error("unsupported protocol version")]
    Unsupported,
}

/// Check the `MCP-Protocol-Version` header of a request other than `initialize`.
///
/// # Errors
///
/// `Missing` without the header, `Unsupported` for a version outside `LEGACY_VERSIONS`.
pub fn check_version_header(v: Option<&str>) -> Result<(), VersionError> {
    match v {
        None => Err(VersionError::Missing),
        Some(v) if LEGACY_VERSIONS.contains(&v) => Ok(()),
        Some(_) => Err(VersionError::Unsupported),
    }
}

pub(super) fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10 && b.iter().enumerate().all(|(i, c)| if i == 4 || i == 7 { *c == b'-' } else { c.is_ascii_digit() })
}

/// Rewrite the `initialize` request: remove the client capabilities that need a server-to-client
/// request, and lower a newer version to `NEWEST_LEGACY_VERSION`. An older version is not raised.
///
/// # Errors
///
/// `-32602` when `params`, `protocolVersion` or `capabilities` has the wrong shape, or when the
/// version is not in `YYYY-MM-DD` form.
pub fn rewrite_initialize_request(m: &Message) -> Result<Value, JsonRpcError> {
    let mut value = m.value.clone();
    let params = value.get_mut("params").and_then(Value::as_object_mut).ok_or(JsonRpcError::INVALID_PARAMS)?;
    let version = params.get("protocolVersion").and_then(Value::as_str).filter(|v| is_date(v)).ok_or(JsonRpcError::INVALID_PARAMS)?;
    if version > NEWEST_LEGACY_VERSION {
        params.insert("protocolVersion".to_owned(), Value::String(NEWEST_LEGACY_VERSION.to_owned()));
    }
    match params.get_mut("capabilities") {
        None => {}
        Some(Value::Object(caps)) => caps.retain(|k, _| !matches!(k.as_str(), "sampling" | "elicitation" | "roots" | "tasks")),
        Some(_) => return Err(JsonRpcError::INVALID_PARAMS),
    }
    Ok(value)
}

/// Rewrite the `initialize` result: keep only `capabilities.tools.listChanged`, drop `instructions`,
/// and refuse a version outside `LEGACY_VERSIONS`.
///
/// # Errors
///
/// `Unsupported` for an unsupported, missing or non-string version, or a result that is not an object.
pub fn rewrite_initialize_result(m: &Message) -> Result<Value, VersionError> {
    let mut value = m.value.clone();
    let result = value.get_mut("result").and_then(Value::as_object_mut).ok_or(VersionError::Unsupported)?;
    match result.get("protocolVersion").and_then(Value::as_str) {
        Some(v) if LEGACY_VERSIONS.contains(&v) => {}
        _ => return Err(VersionError::Unsupported),
    }
    result.remove("instructions");
    let mut caps = Map::new();
    if let Some(list_changed) = result.get("capabilities").and_then(|c| c.get("tools")).and_then(|t| t.get("listChanged")) {
        let mut tools = Map::new();
        tools.insert("listChanged".to_owned(), list_changed.clone());
        caps.insert("tools".to_owned(), Value::Object(tools));
    } else if result.get("capabilities").and_then(|c| c.get("tools")).is_some() {
        caps.insert("tools".to_owned(), Value::Object(Map::new()));
    }
    result.insert("capabilities".to_owned(), Value::Object(caps));
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::parse_message;
    use serde_json::json;

    fn msg(v: &Value) -> Message {
        parse_message(v.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn initialize_strips_server_side_capabilities_and_lowers_the_version() {
        let m = msg(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2026-07-28",
            "capabilities":{"sampling":{},"roots":{"listChanged":true},"elicitation":{},"tasks":{},"experimental":{}}}}));
        let out = rewrite_initialize_request(&m).unwrap();
        assert_eq!(out["params"]["protocolVersion"], "2025-11-25");
        assert_eq!(out["params"]["capabilities"], json!({"experimental":{}}));
    }

    #[test]
    fn an_older_version_is_not_raised() {
        let m = msg(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{}}}));
        assert_eq!(rewrite_initialize_request(&m).unwrap()["params"]["protocolVersion"], "2025-03-26");
    }

    #[test]
    fn a_malformed_request_version_is_invalid_params() {
        for p in [
            json!({"protocolVersion":"latest"}),
            json!({"protocolVersion":5}),
            json!({}),
            json!({"protocolVersion":"2025-11-25","capabilities":[]}),
        ] {
            let m = msg(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":p}));
            assert_eq!(rewrite_initialize_request(&m).unwrap_err().code, -32602, "{p}");
        }
        let m = msg(&json!({"jsonrpc":"2.0","id":1,"method":"initialize"}));
        assert_eq!(rewrite_initialize_request(&m).unwrap_err().code, -32602);
    }

    #[test]
    fn the_initialize_result_keeps_only_tools_list_changed() {
        let m = msg(&json!({"jsonrpc":"2.0","id":1,"result":{
            "capabilities":{"tools":{"listChanged":true,"x":1},"resources":{},"tasks":{}},
            "instructions":"do things","protocolVersion":"2025-11-25"}}));
        let out = rewrite_initialize_result(&m).unwrap();
        assert_eq!(out["result"], json!({"capabilities":{"tools":{"listChanged":true}},"protocolVersion":"2025-11-25"}));
    }

    #[test]
    fn an_unsupported_result_version_is_refused() {
        for v in [json!("2025-03-26"), json!(5), Value::Null] {
            let m = msg(&json!({"jsonrpc":"2.0","id":1,"result":{"capabilities":{},"protocolVersion":v}}));
            assert_eq!(rewrite_initialize_result(&m), Err(VersionError::Unsupported));
        }
    }

    #[test]
    fn the_version_header_rules() {
        assert_eq!(check_version_header(None), Err(VersionError::Missing));
        assert_eq!(check_version_header(Some("2025-03-26")), Err(VersionError::Unsupported));
        assert_eq!(check_version_header(Some("2025-06-18")), Ok(()));
        assert_eq!(check_version_header(Some("2025-11-25")), Ok(()));
    }
}
