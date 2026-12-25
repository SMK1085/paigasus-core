// SPDX-License-Identifier: Apache-2.0
//! The strict MCP message parser (spec § 5.4.1).
//!
//! The gateway decides on what it parses, and the upstream server must see the same thing. The
//! strict reader refuses a duplicate key, a prototype key, a non-finite number, a key that folds
//! to an MCP key, and two sibling keys that are equal after case folding (at every depth, tool
//! arguments included). The reader decodes JSON escapes first, so an escaped key is checked as
//! the key it decodes to.

use serde_json::Value;

use crate::json::{parse_strict_mcp, parse_strict_mcp_modern};

/// The kind of a JSON-RPC message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Request,
    Notification,
    Response,
}

/// A parsed MCP message. The service keeps the original bytes beside it.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub kind: Kind,
    pub id: Option<Value>,
    pub method: Option<String>,
    /// The parsed object.
    pub value: Value,
}

/// A message the gateway does not accept.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MalformedMcp {
    #[error("batch")]
    Batch,
    #[error("not json-rpc 2.0")]
    NotJsonRpc,
    #[error("{0}")]
    Json(&'static str),
}

fn valid_id(v: &Value) -> bool {
    matches!(v, Value::String(_)) || matches!(v, Value::Number(n) if n.is_i64() || n.is_u64())
}

/// Parse one JSON-RPC 2.0 message strictly.
///
/// # Errors
///
/// `Batch` for an array, `NotJsonRpc` for a value that is not a JSON-RPC 2.0 request, notification
/// or response, and `Json` for a strict-parse refusal.
pub fn parse_message(bytes: &[u8]) -> Result<Message, MalformedMcp> {
    message(parse_strict_mcp(bytes).map_err(|e| MalformedMcp::Json(e.0))?)
}

/// [`parse_message`] for an MCP 2026-07-28 message: the same rules with the modern key sets.
///
/// # Errors
///
/// As [`parse_message`].
pub fn parse_modern_message(bytes: &[u8]) -> Result<Message, MalformedMcp> {
    message(parse_strict_mcp_modern(bytes).map_err(|e| MalformedMcp::Json(e.0))?)
}

/// The JSON-RPC 2.0 rules on a strictly parsed value.
fn message(value: Value) -> Result<Message, MalformedMcp> {
    let obj = match &value {
        Value::Array(_) => return Err(MalformedMcp::Batch),
        Value::Object(o) => o,
        _ => return Err(MalformedMcp::NotJsonRpc),
    };
    if obj.get("jsonrpc") != Some(&Value::String("2.0".to_owned())) {
        return Err(MalformedMcp::NotJsonRpc);
    }
    let id = obj.get("id");
    if let Some(id) = id
        && !valid_id(id)
    {
        return Err(MalformedMcp::NotJsonRpc);
    }
    let (kind, method) = match obj.get("method") {
        // M1: a request or a notification carries no `result` and no `error`.
        Some(_) if obj.contains_key("result") || obj.contains_key("error") => return Err(MalformedMcp::NotJsonRpc),
        Some(Value::String(m)) => (if id.is_some() { Kind::Request } else { Kind::Notification }, Some(m.clone())),
        Some(_) => return Err(MalformedMcp::NotJsonRpc),
        None => {
            if id.is_none() || obj.contains_key("result") == obj.contains_key("error") {
                return Err(MalformedMcp::NotJsonRpc);
            }
            (Kind::Response, None)
        }
    };
    let id = id.cloned();
    Ok(Message { kind, id, method, value })
}

/// Parse a JSON-RPC 2.0 error response whose `id` is `null` (JSON-RPC 2.0 § 5: the server could not
/// read the id of the request). [`parse_message`] refuses such a message; only the answer to an
/// HTTP 400, 404 or 405 reads it (§ 5.2.5).
///
/// # Errors
///
/// As [`parse_message`], and `NotJsonRpc` for any message that is not an error response with a
/// `null` id.
pub fn parse_null_id_error(bytes: &[u8]) -> Result<Message, MalformedMcp> {
    let value = parse_strict_mcp(bytes).map_err(|e| MalformedMcp::Json(e.0))?;
    let obj = match &value {
        Value::Array(_) => return Err(MalformedMcp::Batch),
        Value::Object(o) => o,
        _ => return Err(MalformedMcp::NotJsonRpc),
    };
    let is_null_id_error =
        obj.get("jsonrpc") == Some(&Value::String("2.0".to_owned())) && obj.get("id") == Some(&Value::Null) && obj.contains_key("error") && !obj.contains_key("result") && !obj.contains_key("method");
    if !is_null_id_error {
        return Err(MalformedMcp::NotJsonRpc);
    }
    Ok(Message {
        kind: Kind::Response,
        id: Some(Value::Null),
        method: None,
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_three_kinds() {
        let m = parse_message(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).unwrap();
        assert_eq!((m.kind, m.method.as_deref()), (Kind::Request, Some("ping")));
        assert_eq!(m.id, Some(serde_json::json!(1)));
        let m = parse_message(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap();
        assert_eq!((m.kind, m.id), (Kind::Notification, None));
        let m = parse_message(br#"{"jsonrpc":"2.0","id":"a","result":{}}"#).unwrap();
        assert_eq!((m.kind, m.method), (Kind::Response, None));
        let m = parse_message(br#"{"jsonrpc":"2.0","id":2,"error":{"code":-1,"message":"x"}}"#).unwrap();
        assert_eq!(m.kind, Kind::Response);
        for bad in [
            r#"{"jsonrpc":"2.0","id":2,"result":{},"error":{}}"#,
            r#"{"jsonrpc":"2.0","id":2}"#,
            r#"{"jsonrpc":"2.0","result":{}}"#,
            r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
            r#"{"id":1,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":5}"#,
            r#"42"#,
        ] {
            assert_eq!(parse_message(bad.as_bytes()), Err(MalformedMcp::NotJsonRpc), "{bad}");
        }
    }

    #[test]
    fn a_batch_is_refused() {
        assert_eq!(parse_message(b"[{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"id\":1}]"), Err(MalformedMcp::Batch));
    }

    #[test]
    fn escaped_and_case_variant_keys_are_refused() {
        for raw in [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","method":"tools/call"}"#,
            r#"{"jsonrpc":"2.0","id":1,"Method":"x","method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"a","NAME":"b"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"arguments":{"a":1,"a":2}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"__proto__":{}}}"#,
            // A Unicode escape decodes to the same key, or to a case variant of it.
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","\u006dethod":"tools/call"}"#,
            r#"{"jsonrpc":"2.0","id":1,"\u004dethod":"x","method":"tools/list"}"#,
        ] {
            assert!(parse_message(raw.as_bytes()).is_err(), "{raw}");
        }
    }

    /// I1: two sibling keys that are equal after case folding are refused at every depth, in both
    /// directions and inside the data members. A case-insensitive client that keeps the last key
    /// would read another value than the one the gateway decided on.
    #[test]
    fn sibling_keys_equal_after_case_folding_are_refused_at_every_depth() {
        for raw in [
            // A result item: the gateway scans `text`, a case-insensitive client reads `TEXT`.
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"benign","TEXT":"injected"}]}}"#,
            // Tool arguments: Cedar sees `path`, the server can read `Path`.
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"t","arguments":{"path":"/safe","Path":"/etc/passwd"}}}"#,
            // Nested below the data members.
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"t","arguments":{"a":{"b":[{"k":1,"K":2}]}}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[],"structuredContent":{"x":[{"Id":1,"id":2}]}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[],"_meta":{"m":{"Method":1,"method":2}}}}"#,
            // An error answer and a resource item.
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"m","data":{"detail":"a","DETAIL":"b"}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"resource","resource":{"uri":"u","URI":"v","text":"t"}}]}}"#,
            // A Unicode case variant: the Kelvin sign folds to `k`.
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"t\",\"arguments\":{\"k\":1,\"\u{212A}\":2}}}",
        ] {
            assert!(parse_message(raw.as_bytes()).is_err(), "{raw}");
        }
        // Keys that differ in more than case still pass, inside the data members too.
        let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"t","arguments":{"Path":1,"Name":3,"constructor":4}}}"#;
        assert!(parse_message(raw.as_bytes()).is_ok());
        let raw = r#"{"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"Id":1,"idx":2},"_meta":{"Method":1}}}"#;
        assert!(parse_message(raw.as_bytes()).is_ok());
    }

    #[test]
    fn a_null_id_error_parses_only_through_its_own_reader() {
        let raw = br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"bad session"}}"#;
        assert_eq!(parse_message(raw), Err(MalformedMcp::NotJsonRpc));
        let m = parse_null_id_error(raw).unwrap();
        assert_eq!((m.kind, m.id), (Kind::Response, Some(Value::Null)));
        for bad in [
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"m"}}"#,
            r#"{"jsonrpc":"2.0","id":null,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"ping","error":{}}"#,
            r#"{"jsonrpc":"2.0","error":{"code":-1,"message":"m"}}"#,
            r#"{"id":null,"error":{"code":-1,"message":"m"}}"#,
        ] {
            assert_eq!(parse_null_id_error(bad.as_bytes()), Err(MalformedMcp::NotJsonRpc), "{bad}");
        }
        assert!(parse_null_id_error(br#"{"jsonrpc":"2.0","id":null,"error":{"message":"a","MESSAGE":"b"}}"#).is_err());
    }

    /// Final re-review: the sibling rule folds as a case-insensitive Go client matches (lower, upper,
    /// lower per char), so the final and the medial sigma, and the micro sign and mu, are one key.
    #[test]
    fn sibling_keys_that_match_through_upper_case_are_refused() {
        for (a, b) in [("\u{3C3}", "\u{3C2}"), ("\u{B5}", "\u{3BC}"), ("a\u{3C3}", "A\u{3A3}")] {
            let raw = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"t","arguments":{{"{a}":1,"{b}":2}}}}}}"#);
            assert!(parse_message(raw.as_bytes()).is_err(), "{raw}");
            let raw = format!(r#"{{"jsonrpc":"2.0","id":1,"result":{{"content":[],"_meta":{{"{a}":1,"{b}":2}}}}}}"#);
            assert!(parse_message(raw.as_bytes()).is_err(), "{raw}");
        }
    }

    /// M1: a message is a request, a notification or a response, never two of them.
    #[test]
    fn a_method_with_a_result_or_an_error_is_refused() {
        for raw in [
            r#"{"jsonrpc":"2.0","id":1,"method":"ping","result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"ping","error":{"code":-1,"message":"m"}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized","result":{}}"#,
        ] {
            assert_eq!(parse_message(raw.as_bytes()), Err(MalformedMcp::NotJsonRpc), "{raw}");
        }
    }

    #[test]
    fn ids_must_be_string_or_integer() {
        for id in ["1.5", "true", "{}", "null", "[]"] {
            let raw = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#);
            assert_eq!(parse_message(raw.as_bytes()), Err(MalformedMcp::NotJsonRpc), "{raw}");
        }
        assert!(parse_message(br#"{"jsonrpc":"2.0","id":"x","method":"ping"}"#).is_ok());
        assert!(parse_message(br#"{"jsonrpc":"2.0","id":-7,"method":"ping"}"#).is_ok());
    }

    /// The modern keys get the case-fold rule. The legacy parse accepts the same inputs (G6).
    #[test]
    fn modern_keys_get_the_case_fold_rule() {
        for raw in [
            r#"{"jsonrpc":"2.0","id":1,"result":{"ResultType":"x"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"CacheScope":"public"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"RequestState":"s"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"SupportedVersions":[]}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[],"TTLms":5}}"#,
            // A case-insensitive upstream server reads these as tool input that Cedar does not see.
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"a","InputResponses":{"a":1}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"InputRequests":{"a":1}}}"#,
        ] {
            assert_eq!(parse_modern_message(raw.as_bytes()), Err(MalformedMcp::Json("json")), "{raw}");
            assert!(parse_message(raw.as_bytes()).is_ok(), "{raw}");
        }
        let raw = br#"{"jsonrpc":"2.0","id":1,"result":{"resultType":"complete","requestState":"s","supportedVersions":[],"ttlMs":5,"cacheScope":"private"}}"#;
        assert!(parse_modern_message(raw).is_ok());
    }

    /// The members of `inputRequests` and `inputResponses` are data: a case variant of an MCP key
    /// passes there. The sibling rule (I1) and the `__proto__` rule still hold.
    #[test]
    fn input_responses_are_data() {
        for key in ["inputRequests", "inputResponses"] {
            let raw = |data: &str| format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"a","{key}":{data}}}}}"#);
            let ok = raw(r#"{"Name":1,"constructor":2}"#);
            assert!(parse_modern_message(ok.as_bytes()).is_ok(), "{ok}");
            // The legacy parse reads the same member as envelope.
            assert!(parse_message(ok.as_bytes()).is_err(), "{ok}");
            for data in [r#"{"Path":1,"path":2}"#, r#"{"a":[{"Path":1,"path":2}]}"#, r#"{"a":{"__proto__":1}}"#] {
                assert!(parse_modern_message(raw(data).as_bytes()).is_err(), "{key} {data}");
            }
        }
    }

    /// The sibling rule also holds in the modern envelope.
    #[test]
    fn the_modern_envelope_keeps_the_sibling_rule() {
        let raw = br#"{"jsonrpc":"2.0","id":1,"result":{"x":1,"X":2}}"#;
        assert!(parse_modern_message(raw).is_err());
    }

    /// G6: the legacy key sets do not change.
    #[test]
    fn the_legacy_key_sets_are_unchanged() {
        assert!(parse_message(br#"{"jsonrpc":"2.0","id":1,"result":{"tools":[],"CacheScope":"x"}}"#).is_ok());
    }
}
