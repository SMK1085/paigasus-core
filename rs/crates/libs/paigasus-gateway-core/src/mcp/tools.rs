// SPDX-License-Identifier: Apache-2.0
//! MCP `tools/list` filtering and `tools/call` mapping to tool-policy inputs (spec §§ 5.1.3, 5.5).

use std::collections::{BTreeMap, BTreeSet};

use paigasus_kernel::tool_policy::{Declared, NameGrammar, ToolInput, ToolInvocation, is_valid_name_part, name_key};
use serde_json::{Value, json};

use super::answer::JsonRpcError;
use super::message::Message;
use crate::json::check_numbers;

const RELATED_TASK: &str = "io.modelcontextprotocol/related-task";

/// The qualified name of a server tool: `{label}.{name}`.
#[must_use]
pub fn qualified(label: &str, name: &str) -> String {
    format!("{label}.{name}")
}

/// One entry of a `tools/list` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListItem<'a> {
    pub index: usize,
    pub name: Option<&'a str>,
    /// The name is a valid MCP name part.
    pub valid: bool,
}

/// True when `name`, the name of a `tools/call`, is one valid MCP name part (§ 5.1.3). The list
/// hides a tool with any other name, so a call to it is refused before the decision.
#[must_use]
pub fn valid_call_name(name: &str) -> bool {
    is_valid_name_part(name, NameGrammar::Mcp)
}

/// The entries of `result.tools`. A result with no `tools` array has none.
#[must_use]
pub fn list_items<'a>(result: &'a Value, _label: &str) -> Vec<ListItem<'a>> {
    let Some(tools) = result.get("tools").and_then(Value::as_array) else {
        return Vec::new();
    };
    tools
        .iter()
        .enumerate()
        .map(|(index, t)| {
            let name = t.get("name").and_then(Value::as_str);
            ListItem {
                index,
                name,
                valid: name.is_some_and(|n| is_valid_name_part(n, NameGrammar::Mcp)),
            }
        })
        .collect()
}

/// The indexes of the valid entries whose `name_key` another entry shares (`NAME_COLLISION`).
#[must_use]
pub fn collisions(items: &[ListItem<'_>], label: &str) -> BTreeSet<usize> {
    let mut by_key: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for it in items {
        if let (Some(name), true) = (it.name, it.valid) {
            by_key.entry(name_key(&qualified(label, name))).or_default().push(it.index);
        }
    }
    by_key.into_values().filter(|v| v.len() > 1).flatten().collect()
}

/// A copy of `result` without the `hidden` entries. Every other member (`nextCursor`, `_meta`) stays.
#[must_use]
pub fn filter_list(result: &Value, hidden: &BTreeSet<usize>) -> Value {
    let mut out = result.clone();
    if let Some(tools) = out.get_mut("tools").and_then(Value::as_array_mut) {
        let mut i = 0;
        tools.retain(|_| {
            let keep = !hidden.contains(&i);
            i += 1;
            keep
        });
    }
    out
}

/// A `tools/call` request.
#[derive(Debug, Clone, PartialEq)]
pub struct CallRequest {
    pub id: Value,
    pub name: String,
    /// Compact JSON text of `params.arguments`.
    pub arguments: String,
}

/// Read a `tools/call` request.
///
/// # Errors
///
/// `-32600` with no id or a `null` id. `-32602` for a `params.name` that is not a string,
/// `arguments` that is not an object or holds an integer that a `Value` cannot keep exactly,
/// `params.task`, or a related-task `_meta` key.
pub fn call_request(m: &Message) -> Result<CallRequest, JsonRpcError> {
    let id = match &m.id {
        Some(Value::Null) | None => return Err(JsonRpcError::INVALID_REQUEST),
        Some(id) => id.clone(),
    };
    let params = m.value.get("params").and_then(Value::as_object).ok_or(JsonRpcError::INVALID_PARAMS)?;
    let name = params.get("name").and_then(Value::as_str).ok_or(JsonRpcError::INVALID_PARAMS)?.to_owned();
    if params.contains_key("task") || params.get("_meta").and_then(Value::as_object).is_some_and(|meta| meta.contains_key(RELATED_TASK)) {
        return Err(JsonRpcError::INVALID_PARAMS);
    }
    let arguments = match params.get("arguments") {
        None => "{}".to_owned(),
        Some(a @ Value::Object(_)) => {
            // The gateway forwards the client's bytes, so the decision must read the same numbers.
            // serde_json rounds an integer beyond i64/u64 to an f64: refuse it (O6 review ruling).
            check_numbers(a).map_err(|_| JsonRpcError::INVALID_PARAMS)?;
            a.to_string()
        }
        Some(_) => return Err(JsonRpcError::INVALID_PARAMS),
    };
    Ok(CallRequest { id, name, arguments })
}

/// The tool-policy invocation for a call to `label`'s server. The tool is in the catalog, so `Declared::Yes`.
#[must_use]
pub fn call_invocation(label: &str, c: &CallRequest) -> ToolInvocation {
    ToolInvocation::new(qualified(label, &c.name), ToolInput::Json(c.arguments.clone()), Declared::Yes)
}

/// The result the gateway answers for a call that a policy decision stops. It has no `structuredContent`.
#[must_use]
pub fn notice_result(id: &Value, line: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": line}], "isError": true}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::parse_message;

    fn call(params: &str) -> Result<CallRequest, JsonRpcError> {
        let m = parse_message(format!(r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{params}}}"#).as_bytes()).unwrap();
        call_request(&m)
    }

    #[test]
    fn the_list_filter_keeps_order_cursor_and_other_members() {
        let r = json!({"tools": [{"name": "a"}, {"name": "b"}, {"name": "c"}], "nextCursor": "c2", "_meta": {"k": 1}});
        let out = filter_list(&r, &BTreeSet::from([1]));
        assert_eq!(out, json!({"tools": [{"name": "a"}, {"name": "c"}], "nextCursor": "c2", "_meta": {"k": 1}}));
    }

    #[test]
    fn an_invalid_name_is_marked() {
        let long = "x".repeat(129);
        let r = json!({"tools": [{"name": "ok"}, {"name": "bad name"}, {"name": long}, {"title": "no name"}]});
        let v: Vec<bool> = list_items(&r, "gh").iter().map(|i| i.valid).collect();
        assert_eq!(v, [true, false, false, false]);
        assert_eq!(list_items(&r, "gh")[3].name, None);
    }

    #[test]
    fn search_and_upper_search_collide() {
        let r = json!({"tools": [{"name": "search"}, {"name": "Search"}, {"name": "other"}]});
        assert_eq!(collisions(&list_items(&r, "gh"), "gh"), BTreeSet::from([0, 1]));
    }

    #[test]
    fn call_request_rules() {
        // The parser refuses a null id, so build the message by hand.
        let m = Message {
            kind: crate::mcp::Kind::Request,
            id: Some(Value::Null),
            method: Some("tools/call".into()),
            value: json!({"jsonrpc":"2.0","id":null,"method":"tools/call","params":{"name":"x"}}),
        };
        assert_eq!(call_request(&m).unwrap_err().code, -32600);
        assert_eq!(call(r#"{"name":5}"#).unwrap_err().code, -32602);
        assert_eq!(call(r#"{"name":"x","task":{}}"#).unwrap_err().code, -32602);
        assert_eq!(call(r#"{"name":"x","_meta":{"io.modelcontextprotocol/related-task":{"taskId":"t"}}}"#).unwrap_err().code, -32602);
        assert_eq!(call(r#"{"name":"x","arguments":[1]}"#).unwrap_err().code, -32602);
        let ok = call(r#"{"name":"x"}"#).unwrap();
        assert_eq!((ok.arguments.as_str(), ok.name.as_str(), &ok.id), ("{}", "x", &json!(7)));
        let ok = call(r#"{"name":"x","arguments":{"a": 1, "b":[true]},"_meta":{"progressToken":"p"}}"#).unwrap();
        assert_eq!(ok.arguments, r#"{"a":1,"b":[true]}"#);
    }

    #[test]
    fn a_huge_integer_in_arguments_is_refused() {
        for lit in ["123456789012345678901234567890", "18446744073709551616", "[ -123456789012345678901234567890 ]"] {
            let params = format!(r#"{{"name":"x","arguments":{{"n":{lit}}}}}"#);
            assert_eq!(call(&params).unwrap_err().code, -32602, "{lit}");
        }
        assert!(call(r#"{"name":"x","arguments":{"n":18446744073709551615,"m":-9223372036854775808,"f":1.5}}"#).is_ok());
    }

    #[test]
    fn the_invocation_is_declared_json_and_qualified() {
        let c = call(r#"{"name":"Search","arguments":{"q":"a"}}"#).unwrap();
        let inv = call_invocation("gh", &c);
        assert_eq!(inv.name, "gh.Search");
        assert_eq!(inv.input, ToolInput::Json(r#"{"q":"a"}"#.into()));
        assert_eq!(inv.declared, Declared::Yes);
    }

    #[test]
    fn the_notice_result_has_no_structured_content() {
        assert_eq!(
            notice_result(&json!(3), "blocked"),
            json!({"jsonrpc": "2.0", "id": 3, "result": {"content": [{"type": "text", "text": "blocked"}], "isError": true}})
        );
    }
}
