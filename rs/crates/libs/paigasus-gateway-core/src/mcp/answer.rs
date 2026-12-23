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

/// The error response for request `id`.
#[must_use]
pub fn error_response(id: &Value, e: &JsonRpcError) -> Value {
    let mut error = json!({"code": e.code, "message": e.message});
    if let Some(reason) = e.reason {
        error["data"] = json!({"reason": reason});
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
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

    #[test]
    fn ping_shape() {
        assert_eq!(ping_result(&json!(9)), json!({"jsonrpc":"2.0","id":9,"result":{}}));
    }
}
