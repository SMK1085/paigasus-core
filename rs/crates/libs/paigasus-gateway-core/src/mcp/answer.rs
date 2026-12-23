// SPDX-License-Identifier: Apache-2.0
//! JSON-RPC answers the gateway writes itself (spec § 5.4.3, plan decision P-7).

use serde_json::{Value, json};

/// A JSON-RPC error. `reason` is the wire reason in `error.data.reason`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: &'static str,
    pub reason: Option<&'static str>,
}

impl JsonRpcError {
    pub const INVALID_REQUEST: Self = Self {
        code: -32600,
        message: "invalid request",
        reason: None,
    };
    pub const METHOD_NOT_FOUND: Self = Self {
        code: -32601,
        message: "method not found",
        reason: None,
    };
    pub const INVALID_PARAMS: Self = Self {
        code: -32602,
        message: "invalid params",
        reason: None,
    };
    pub const UPSTREAM_UNAVAILABLE: Self = Self {
        code: -32603,
        message: "upstream unavailable",
        reason: Some("mcp-upstream-unavailable"),
    };
    /// The `MCP-Protocol-Version` header and the body name different versions.
    pub const HEADER_MISMATCH: Self = Self {
        code: -32020,
        message: "header mismatch",
        reason: None,
    };
    pub const PROTOCOL_UNSUPPORTED: Self = Self {
        code: -32603,
        message: "protocol version unsupported",
        reason: Some("mcp-protocol-unsupported"),
    };
}

/// The wire reason of an upstream `-32021` answer (§ 5.15).
pub const CAPABILITY_REMOVED: &str = "mcp-capability-removed";

/// The error response for request `id`.
#[must_use]
pub fn error_response(id: &Value, e: &JsonRpcError) -> Value {
    let mut error = json!({"code": e.code, "message": e.message});
    if let Some(reason) = e.reason {
        error["data"] = json!({"reason": reason});
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

/// The `-32022` answer to a later unknown modern version (D15).
#[must_use]
pub fn unsupported_version_response(id: &Value, supported: &[&str], requested: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {
        "code": -32022,
        "message": "unsupported protocol version",
        "data": {"supported": supported, "requested": requested, "reason": JsonRpcError::PROTOCOL_UNSUPPORTED.reason},
    }})
}

/// An upstream `-32021` answer with `data.reason` added: the gateway removed the capability that the
/// server needs. Every other `data` member is kept. Any other response is unchanged.
#[must_use]
pub fn with_capability_removed(response: &Value) -> Value {
    let mut out = response.clone();
    if let Some(error) = out.get_mut("error").and_then(Value::as_object_mut)
        && error.get("code").and_then(Value::as_i64) == Some(-32021)
    {
        match error.get_mut("data").and_then(Value::as_object_mut) {
            Some(data) => {
                data.insert("reason".to_owned(), json!(CAPABILITY_REMOVED));
            }
            None => {
                error.insert("data".to_owned(), json!({"reason": CAPABILITY_REMOVED}));
            }
        }
    }
    out
}

/// The answer to a `ping`.
#[must_use]
pub fn ping_result(id: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_shapes() {
        assert_eq!(
            error_response(&json!(3), &JsonRpcError::METHOD_NOT_FOUND),
            json!({"jsonrpc":"2.0","id":3,"error":{"code":-32601,"message":"method not found"}})
        );
        assert_eq!(
            error_response(&json!("a"), &JsonRpcError::UPSTREAM_UNAVAILABLE),
            json!({"jsonrpc":"2.0","id":"a","error":{"code":-32603,"message":"upstream unavailable","data":{"reason":"mcp-upstream-unavailable"}}})
        );
        assert_eq!(error_response(&json!(1), &JsonRpcError::PROTOCOL_UNSUPPORTED)["error"]["data"]["reason"], "mcp-protocol-unsupported");
    }

    #[test]
    fn the_32022_body() {
        use crate::mcp::initialize::ALL_VERSIONS;
        assert_eq!(
            unsupported_version_response(&json!(4), &ALL_VERSIONS, "2026-12-01"),
            json!({"jsonrpc":"2.0","id":4,"error":{"code":-32022,"message":"unsupported protocol version",
                "data":{"supported":["2025-06-18","2025-11-25","2026-07-28"],"requested":"2026-12-01","reason":"mcp-protocol-unsupported"}}})
        );
    }

    #[test]
    fn capability_removed_keeps_required_capabilities() {
        let r = json!({"jsonrpc":"2.0","id":1,"error":{"code":-32021,"message":"m","data":{"requiredCapabilities":{"sampling":{}}}}});
        let out = with_capability_removed(&r);
        assert_eq!(out["error"]["data"], json!({"requiredCapabilities":{"sampling":{}},"reason":"mcp-capability-removed"}));
        assert_eq!(out["error"]["message"], "m");

        // Absent or non-object `data` becomes an object with the reason only.
        for error in [
            json!({"code":-32021,"message":"m"}),
            json!({"code":-32021,"message":"m","data":"text"}),
            json!({"code":-32021,"message":"m","data":null}),
        ] {
            let out = with_capability_removed(&json!({"jsonrpc":"2.0","id":1,"error":error}));
            assert_eq!(out["error"]["data"], json!({"reason":"mcp-capability-removed"}));
        }

        for unchanged in [
            json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"m"}}),
            json!({"jsonrpc":"2.0","id":1,"result":{}}),
            json!({"jsonrpc":"2.0","id":1,"error":"m"}),
            json!("text"),
        ] {
            assert_eq!(with_capability_removed(&unchanged), unchanged);
        }
    }

    #[test]
    fn every_json_rpc_reason_is_declared_in_the_canonical_registry() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;
        let all = [
            JsonRpcError::INVALID_REQUEST,
            JsonRpcError::METHOD_NOT_FOUND,
            JsonRpcError::INVALID_PARAMS,
            JsonRpcError::UPSTREAM_UNAVAILABLE,
            JsonRpcError::PROTOCOL_UNSUPPORTED,
            JsonRpcError::HEADER_MISMATCH,
        ];
        let reasons: Vec<&str> = all.iter().filter_map(|e| e.reason).collect();
        assert_eq!(reasons.len(), 2, "the loop must cover the reasons: {reasons:?}");
        for r in reasons {
            assert!(ErrorReason::from_wire_reason(r).is_some(), "{r} is not declared in common/v1/error.proto");
        }
    }

    // Task 8 adds the reason to `error.proto`. Then move it into the test above and delete this one.
    // It is separate because `repo:error-code-single-site` counts an ignored guard test as absent.
    #[test]
    #[ignore = "SMA-934 Task 8"]
    fn the_capability_removed_reason_is_declared_in_the_canonical_registry() {
        use paigasus_proto::paigasus::common::v1::ErrorReason;
        assert!(
            ErrorReason::from_wire_reason(CAPABILITY_REMOVED).is_some(),
            "{CAPABILITY_REMOVED} is not declared in common/v1/error.proto"
        );
    }

    #[test]
    fn ping_shape() {
        assert_eq!(ping_result(&json!(9)), json!({"jsonrpc":"2.0","id":9,"result":{}}));
    }
}
