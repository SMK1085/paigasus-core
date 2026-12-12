// SPDX-License-Identifier: Apache-2.0
//! The strict MCP message parser (spec § 5.4.1).
//!
//! The gateway decides on what it parses, and the upstream server must see the same thing. The
//! strict reader refuses a duplicate key, a prototype key, a non-finite number and a key that
//! folds to an MCP key. The reader decodes JSON escapes first, so an escaped key is checked as
//! the key it decodes to.

use serde_json::Value;

use crate::json::parse_strict_mcp;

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
    let value = parse_strict_mcp(bytes).map_err(|e| MalformedMcp::Json(e.0))?;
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

    #[test]
    fn a_case_variant_of_a_data_key_inside_arguments_is_allowed() {
        let raw = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"t","arguments":{"Path":1,"path":2,"Name":3}}}"#;
        assert!(parse_message(raw.as_bytes()).is_ok());
        let raw = r#"{"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"Id":1,"id":2},"_meta":{"Method":1}}}"#;
        assert!(parse_message(raw.as_bytes()).is_ok());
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
}
