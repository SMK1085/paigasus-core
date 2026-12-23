// SPDX-License-Identifier: Apache-2.0
//! The checks of an MCP 2026-07-28 request and the capability rewrite (SMA-934 spec § 5.2 to
//! § 5.5). The gateway decides from the body. A header can only cause a refusal.

use serde_json::{Map, Value};

use super::answer::{JsonRpcError, error_response};
use super::classify::{Class, Direction, classify_in};
use super::era::Era;
use super::header::{HeaderSlot, decode_header_value};
use super::initialize::MODERN_VERSIONS;
use super::message::{Kind, Message, parse_modern_message};
use super::tools::{CallRequest, call_request};

/// The `_meta` key that names the protocol version.
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// The `_meta` key that holds the client capabilities.
pub const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
/// The `_meta` key that asks the server for log notifications.
const META_LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";

/// A method of the modern allowlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModernMethod {
    Discover,
    ToolsList,
    ToolsCall,
}

impl ModernMethod {
    /// The JSON-RPC method name.
    #[must_use]
    pub fn wire(&self) -> &'static str {
        match self {
            Self::Discover => "server/discover",
            Self::ToolsList => "tools/list",
            Self::ToolsCall => "tools/call",
        }
    }
}

/// The request headers that the checks compare with the body.
#[derive(Debug, Clone, Copy)]
pub struct ModernHeaders<'a> {
    /// `MCP-Protocol-Version`.
    pub version: HeaderSlot<'a>,
    /// `Mcp-Method`.
    pub method: HeaderSlot<'a>,
    /// `Mcp-Name`. Only a `tools/call` reads it.
    pub name: HeaderSlot<'a>,
}

/// A modern request that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct ModernRequest {
    /// The message as the client sent it. Do not send it upstream: use `upstream`.
    pub message: Message,
    pub method: ModernMethod,
    /// Present for `tools/call` only.
    pub call: Option<CallRequest>,
    /// The value that goes upstream and that the decision uses.
    pub upstream: Value,
}

/// A modern request that the gateway refuses.
#[derive(Debug, Clone, PartialEq)]
pub struct ModernRefusal {
    /// The HTTP status.
    pub status: u16,
    /// The request id, or `null` when the body gave no request id.
    pub id: Value,
    pub error: JsonRpcError,
    /// The metric class.
    pub class: Class,
}

impl ModernRefusal {
    /// The JSON-RPC error body.
    #[must_use]
    pub fn body(&self) -> Value {
        error_response(&self.id, &self.error)
    }
}

/// Run the checks of spec § 5.2, steps 2 to 9, in that order. The first failure answers.
///
/// # Errors
///
/// 400 with `-32020`, `-32600` or `-32602`, and 404 with `-32601` for a method outside the modern
/// allowlist.
pub fn check_modern_request(headers: &ModernHeaders<'_>, body: &[u8]) -> Result<ModernRequest, ModernRefusal> {
    // The body is parsed first, so a header refusal can carry the request id and so that step 2
    // knows the method. A parse failure answers only at step 3.
    let parsed = parse_modern_message(body);
    let seen = parsed.as_ref().ok();
    let id = seen.filter(|m| m.kind == Kind::Request).and_then(|m| m.id.clone()).unwrap_or(Value::Null);
    let class = seen.map_or(Class::ModernRefused, |m| classify_in(Era::Modern, Direction::ToServer, m, false).0);
    let is_call = seen.is_some_and(|m| m.method.as_deref() == Some("tools/call"));
    let refuse = |status: u16, error: JsonRpcError| ModernRefusal { status, id: id.clone(), error, class };
    let mismatch = || refuse(400, JsonRpcError::HEADER_MISMATCH);

    // Step 2: exactly one of each header. `Mcp-Name` counts for `tools/call` only.
    let (HeaderSlot::One(version), HeaderSlot::One(method_header)) = (headers.version, headers.method) else {
        return Err(mismatch());
    };
    let name_header = match (is_call, headers.name) {
        (false, _) => None,
        (true, HeaderSlot::One(name)) => Some(name),
        (true, _) => return Err(mismatch()),
    };

    // Step 3: a well-formed body. Step 4: one request.
    let Ok(message) = parsed else {
        return Err(refuse(400, JsonRpcError::INVALID_REQUEST));
    };
    if message.kind != Kind::Request {
        return Err(refuse(400, JsonRpcError::INVALID_REQUEST));
    }

    // Step 5: the required `_meta` members.
    let meta = message.value.get("params").and_then(|p| p.get("_meta"));
    let claimed = meta.and_then(|m| m.get(META_PROTOCOL_VERSION)).and_then(Value::as_str);
    let capabilities = meta.and_then(|m| m.get(META_CLIENT_CAPABILITIES)).and_then(Value::as_object);
    let (Some(claimed), Some(_)) = (claimed, capabilities) else {
        return Err(refuse(400, JsonRpcError::INVALID_PARAMS));
    };

    // Step 6: the body version is the header version, and it is a modern version.
    if claimed.as_bytes() != version || !MODERN_VERSIONS.contains(&claimed) {
        return Err(mismatch());
    }

    // Step 7: the headers say what the body says. The values are compared byte for byte.
    if decode_header_value(method_header).ok() != message.method {
        return Err(mismatch());
    }
    if let Some(raw) = name_header {
        let name = message.value.pointer("/params/name").and_then(Value::as_str);
        if name.is_none() || decode_header_value(raw).ok().as_deref() != name {
            return Err(mismatch()); // MODERN-NAME
        }
    }

    // Step 8: the modern allowlist.
    let method = match class {
        Class::Discover => ModernMethod::Discover,
        Class::ToolsList => ModernMethod::ToolsList,
        Class::ToolsCall => ModernMethod::ToolsCall,
        _ => return Err(refuse(404, JsonRpcError::METHOD_NOT_FOUND)),
    };

    // Step 9: the method rules.
    let call = match method {
        ModernMethod::ToolsCall => {
            let call = call_request(&message).map_err(|e| refuse(400, e))?;
            let responses = message.value.pointer("/params/inputResponses");
            if responses.is_some_and(|r| !r.as_object().is_some_and(Map::is_empty)) {
                return Err(refuse(400, JsonRpcError::INVALID_PARAMS)); // MODERN-INPUT
            }
            Some(call)
        }
        ModernMethod::Discover | ModernMethod::ToolsList => None,
    };

    let upstream = rewrite_modern_request(&message);
    Ok(ModernRequest { message, method, call, upstream })
}

/// A copy of the request with empty client capabilities and no log level. Every other member and
/// the key order stay.
#[must_use]
pub fn rewrite_modern_request(m: &Message) -> Value {
    let mut out = m.value.clone();
    if let Some(meta) = out.pointer_mut("/params/_meta").and_then(Value::as_object_mut) {
        meta.insert(META_CLIENT_CAPABILITIES.to_owned(), Value::Object(Map::new())); // MODERN-CAPS
        // `remove` swaps the last member into the gap. `shift_remove` keeps the order.
        meta.shift_remove(META_LOG_LEVEL);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde_json::json;

    const V: &[u8] = b"2026-07-28";
    const CAPS_POINTER: &str = "/params/_meta/io.modelcontextprotocol~1clientCapabilities";

    fn h<'a>(version: Option<&'a [u8]>, method: Option<&'a [u8]>, name: Option<&'a [u8]>) -> ModernHeaders<'a> {
        let slot = |v: Option<&'a [u8]>| v.map_or(HeaderSlot::Absent, HeaderSlot::One);
        ModernHeaders {
            version: slot(version),
            method: slot(method),
            name: slot(name),
        }
    }

    fn meta() -> Value {
        json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}})
    }

    /// A request with a valid `_meta`. A `_meta` in `params` replaces it.
    fn body(method: &str, params: Value) -> Vec<u8> {
        let mut params = params;
        if params.get("_meta").is_none() {
            params["_meta"] = meta();
        }
        serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).unwrap()
    }

    fn call(params: Value) -> Result<ModernRequest, ModernRefusal> {
        let name = params["name"].as_str().unwrap_or("echo").to_owned();
        check_modern_request(&h(Some(V), Some(b"tools/call"), Some(name.as_bytes())), &body("tools/call", params))
    }

    fn call_with_name(header: &[u8], name: &str) -> Result<ModernRequest, ModernRefusal> {
        check_modern_request(&h(Some(V), Some(b"tools/call"), Some(header)), &body("tools/call", json!({"name": name})))
    }

    /// Check `raw` with headers that match a `tools/list` request.
    fn check(raw: &[u8]) -> Result<ModernRequest, ModernRefusal> {
        check_modern_request(&h(Some(V), Some(b"tools/list"), None), raw)
    }

    fn status_code(r: Result<ModernRequest, ModernRefusal>) -> (u16, i64) {
        let e = r.unwrap_err();
        (e.status, e.error.code)
    }

    #[test]
    fn the_check_order() {
        let list = body("tools/list", json!({}));
        // 2 before 3: a duplicate header with a malformed body is -32020, not -32600.
        let mut dup = h(Some(V), Some(b"tools/list"), None);
        dup.method = HeaderSlot::Duplicate;
        assert_eq!(status_code(check_modern_request(&dup, b"[")), (400, -32020));
        // 2: the id is the request id when the body parsed.
        let e = check_modern_request(&dup, &list).unwrap_err();
        assert_eq!((e.id, e.class), (json!(1), Class::ToolsList));
        // 2 before 5: a `tools/call` with a duplicate `Mcp-Name` and no `_meta`.
        let mut dup_name = h(Some(V), Some(b"tools/call"), None);
        dup_name.name = HeaderSlot::Duplicate;
        let raw = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"echo"}}"#;
        assert_eq!(status_code(check_modern_request(&dup_name, raw)), (400, -32020));
        // 3: a malformed body. 4: a batch, a notification, a response. 4 is before 5: no `_meta`.
        for raw in ["{", "[]", r#"{"jsonrpc":"2.0","method":"tools/list"}"#, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#] {
            let e = check(raw.as_bytes()).unwrap_err();
            assert_eq!((e.status, e.error.code, e.id, e.class), (400, -32600, Value::Null, Class::ModernRefused), "{raw}");
        }
        // 5 before 6: a missing `clientCapabilities` with a mismatched version is -32602.
        let old = json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2025-11-25"}});
        assert_eq!(status_code(check(&body("tools/list", old))), (400, -32602));
        // 6: the `_meta` version differs from the header.
        let old = json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2025-11-25", "io.modelcontextprotocol/clientCapabilities": {}}});
        assert_eq!(status_code(check(&body("tools/list", old.clone()))), (400, -32020));
        // 6 before 8.
        let r = check_modern_request(&h(Some(V), Some(b"resources/list"), None), &body("resources/list", old.clone()));
        assert_eq!(status_code(r), (400, -32020));
        // 6: a legacy version is refused also when the header agrees.
        let r = check_modern_request(&h(Some(b"2025-11-25"), Some(b"tools/list"), None), &body("tools/list", old));
        assert_eq!(status_code(r), (400, -32020));
        // 7: `Mcp-Method` differs from the body method.
        let r = check_modern_request(&h(Some(V), Some(b"tools/call"), None), &list);
        assert_eq!(status_code(r), (400, -32020));
        // 5 before 8, and 7 before 8.
        let no_caps = json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}});
        assert_eq!(status_code(check(&body("resources/list", no_caps))), (400, -32602));
        assert_eq!(status_code(check(&body("resources/list", json!({})))), (400, -32020));
        // 8: a method outside the modern allowlist, with matching headers.
        for method in ["resources/list", "subscriptions/listen", "initialize", "ping"] {
            let e = check_modern_request(&h(Some(V), Some(method.as_bytes()), None), &body(method, json!({}))).unwrap_err();
            assert_eq!((e.status, e.error.code, e.id, e.class), (404, -32601, json!(1), Class::ModernRefused), "{method}");
        }
        // 7 before 9.
        let r = check_modern_request(&h(Some(V), Some(b"tools/call"), Some(b"other")), &body("tools/call", json!({"name": "echo", "task": {}})));
        assert_eq!(status_code(r), (400, -32020));
        // 9: the method rules of `tools/call`.
        for params in [
            json!({"name": "echo", "task": {}}),
            json!({"name": "echo", "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
                "io.modelcontextprotocol/related-task": {"taskId": "t"},
            }}),
            json!({"name": "echo", "inputResponses": {"a": {}}}),
            json!({"name": "echo", "inputResponses": []}),
            json!({"name": "echo", "inputResponses": null}),
            json!({"name": "echo", "inputResponses": "x"}),
            json!({"name": "echo", "arguments": [1]}),
        ] {
            let e = call(params.clone()).unwrap_err();
            assert_eq!((e.status, e.error.code, e.id, e.class), (400, -32602, json!(1), Class::ToolsCall), "{params}");
        }
    }

    #[test]
    fn meta_fields_must_be_present_and_typed() {
        const PV: &str = "io.modelcontextprotocol/protocolVersion";
        const CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
        let mut metas = vec![json!({CAPS: {}}), json!({PV: "2026-07-28"}), json!(null), json!("x")];
        for v in [json!(5), json!(null)] {
            metas.push(json!({PV: v, CAPS: {}}));
        }
        for c in [json!([]), json!("x"), json!(null)] {
            metas.push(json!({PV: "2026-07-28", CAPS: c}));
        }
        for m in metas {
            assert_eq!(status_code(check(&body("tools/list", json!({"_meta": m})))), (400, -32602), "{m}");
        }
        for raw in [r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":[]}"#] {
            assert_eq!(status_code(check(raw.as_bytes())), (400, -32602), "{raw}");
        }
    }

    #[test]
    fn every_header_failure_is_32020() {
        let raw = body("tools/call", json!({"name": "echo"}));
        let good = h(Some(V), Some(b"tools/call"), Some(b"echo"));
        assert!(check_modern_request(&good, &raw).is_ok());
        let bad_values: [&[u8]; 4] = [b"", b"=?base64?!!!?=", b"=?base64?/w==?=", b"other"];
        let mut slots = vec![HeaderSlot::Absent, HeaderSlot::Duplicate];
        slots.extend(bad_values.map(HeaderSlot::One));
        for slot in slots {
            for headers in [ModernHeaders { version: slot, ..good }, ModernHeaders { method: slot, ..good }, ModernHeaders { name: slot, ..good }] {
                assert_eq!(status_code(check_modern_request(&headers, &raw)), (400, -32020), "{headers:?}");
            }
        }
        // A `params.name` that is absent or not a string cannot match a header.
        for params in [json!({}), json!({"name": 5})] {
            let r = check_modern_request(&good, &body("tools/call", params));
            assert_eq!(status_code(r), (400, -32020));
        }
    }

    #[test]
    fn mcp_method_can_use_the_base64_form() {
        let r = check_modern_request(&h(Some(V), Some(b"=?base64?dG9vbHMvbGlzdA==?="), None), &body("tools/list", json!({})));
        assert_eq!(r.unwrap().method, ModernMethod::ToolsList);
    }

    #[test]
    fn mcp_name_compares_exact_bytes() {
        // Review Focus 1: no case fold and no trim.
        for header in [&b"Echo"[..], b"echo ", b" echo", b"ECHO", b"=?base64?RWNobw==?=", b"=?base64?ZWNobyA=?="] {
            assert_eq!(status_code(call_with_name(header, "echo")), (400, -32020), "{header:?}");
        }
        assert_eq!(status_code(call_with_name(b"echo", "echo ")), (400, -32020));
        let ok = call_with_name(b"=?base64?ZWNobw==?=", "echo").unwrap();
        assert_eq!(ok.call.unwrap().name, "echo");
        // An invalid tool name is not refused here. The service gives the notice.
        assert_eq!(call_with_name(b"=?base64?ZWNobyA=?=", "echo ").unwrap().call.unwrap().name, "echo ");
    }

    #[test]
    fn a_header_names_an_allowed_tool_and_the_body_a_denied_one() {
        // Anti-goal 1.
        assert_eq!(status_code(call_with_name(b"search", "delete")), (400, -32020));
        assert_eq!(status_code(call_with_name(b"delete", "search")), (400, -32020));
    }

    #[test]
    fn mcp_name_is_ignored_on_list_and_discover() {
        for (method, expected) in [("tools/list", ModernMethod::ToolsList), ("server/discover", ModernMethod::Discover)] {
            for name in [HeaderSlot::Absent, HeaderSlot::One(b"stray"), HeaderSlot::One(b""), HeaderSlot::Duplicate] {
                let mut headers = h(Some(V), Some(method.as_bytes()), None);
                headers.name = name;
                let ok = check_modern_request(&headers, &body(method, json!({}))).unwrap();
                assert_eq!((ok.method, ok.method.wire(), ok.call), (expected, method, None));
            }
        }
    }

    #[test]
    fn a_call_gives_the_phase_1_call_request() {
        let ok = call(json!({"name": "echo", "arguments": {"q": "a"}, "requestState": "s"})).unwrap();
        assert_eq!((ok.method, ok.method.wire()), (ModernMethod::ToolsCall, "tools/call"));
        assert_eq!(
            ok.call,
            Some(CallRequest {
                id: json!(1),
                name: "echo".into(),
                arguments: r#"{"q":"a"}"#.into(),
            })
        );
        assert_eq!(ok.upstream.pointer("/params/requestState"), Some(&json!("s")));
        assert_eq!(ok.upstream, rewrite_modern_request(&ok.message));
    }

    #[test]
    fn empty_input_responses_are_accepted() {
        let ok = call(json!({"name": "echo", "inputResponses": {}})).unwrap();
        assert_eq!(ok.upstream.pointer("/params/inputResponses"), Some(&json!({})));
    }

    #[test]
    fn the_refusal_body_is_a_json_rpc_error() {
        let e = check(b"{").unwrap_err();
        assert_eq!(e.body(), json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": "invalid request"}}));
    }

    #[test]
    fn the_rewrite_empties_capabilities_and_drops_log_level() {
        // The two changed members are not last, so a swap removal would change the key order.
        let raw = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"cursor":"c","_meta":{"#,
            r#""io.modelcontextprotocol/protocolVersion":"2026-07-28","#,
            r#""io.modelcontextprotocol/clientCapabilities":{"sampling":{},"elicitation":{},"x":1},"#,
            r#""io.modelcontextprotocol/logLevel":"debug","#,
            r#""io.modelcontextprotocol/clientInfo":{"name":"c"},"#,
            r#""traceparent":"00-ab"}}}"#
        );
        let expected = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"cursor":"c","_meta":{"#,
            r#""io.modelcontextprotocol/protocolVersion":"2026-07-28","#,
            r#""io.modelcontextprotocol/clientCapabilities":{},"#,
            r#""io.modelcontextprotocol/clientInfo":{"name":"c"},"#,
            r#""traceparent":"00-ab"}}}"#
        );
        let ok = check(raw.as_bytes()).unwrap();
        assert_eq!(serde_json::to_string(&ok.upstream).unwrap(), expected);
    }

    fn capabilities() -> impl Strategy<Value = Value> {
        let key = prop_oneof![
            Just("sampling".to_owned()),
            Just("elicitation".to_owned()),
            Just("roots".to_owned()),
            Just("tasks".to_owned()),
            "[a-z]{1,8}"
        ];
        let value = prop_oneof![
            Just(json!({})),
            Just(json!({"listChanged": true})),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from)
        ];
        proptest::collection::btree_map(key, value, 0..6).prop_map(|m| Value::Object(m.into_iter().collect()))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn the_upstream_value_never_carries_a_client_capability(caps in capabilities()) {
            let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": caps});
            let ok = call(json!({"name": "echo", "_meta": meta})).unwrap();
            prop_assert_eq!(ok.upstream.pointer(CAPS_POINTER), Some(&json!({})));
        }
    }
}
