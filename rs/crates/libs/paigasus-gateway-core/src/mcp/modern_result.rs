// SPDX-License-Identifier: Apache-2.0
//! The rules for the results of an MCP 2026-07-28 upstream server (SMA-934 spec § 5.6.1 to § 5.8).

use serde_json::{Map, Value, json};

use super::initialize::MODERN_VERSION;

/// The only `cacheScope` the gateway sends: each caller can see a different list.
const CACHE_SCOPE: &str = "private";
/// The `resultType` of a finished result. An absent value means the same (D10).
const COMPLETE: &str = "complete";
/// The members that an `input_required` result can have (D12).
const INPUT_REQUIRED_MEMBERS: &[&str] = &["resultType", "requestState", "inputRequests", "_meta"];

/// The result of the `server/discover` rewrite.
#[derive(Debug, Clone, PartialEq)]
pub enum DiscoverOutcome {
    /// The rewritten result of a modern server.
    Modern(Value),
    /// The server does not list `2026-07-28` (§ 5.10). Holds the versions that it lists.
    Legacy(Vec<String>),
    /// The result is not an object, or its `resultType` is not `complete`.
    Malformed,
}

/// The class of a `tools/call` result (§ 5.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallResultKind {
    /// Screen it as usual.
    Complete,
    /// The server asks the client to retry. It has no content to screen.
    InputRequired,
    /// Refuse it as a malformed upstream result.
    Malformed,
}

/// The `ttlMs` that goes to the client: `0` for an absent or invalid value, else at most `max_ms`.
#[must_use]
pub fn clamp_ttl(ttl: Option<&Value>, max_ms: u64) -> u64 {
    ttl.and_then(Value::as_u64).map_or(0, |v| v.min(max_ms))
}

fn is_complete(members: &Map<String, Value>) -> bool {
    members.get("resultType").is_none_or(|t| t.as_str() == Some(COMPLETE))
}

/// The members that `server/discover` and `tools/list` share.
fn set_cache_members(members: &mut Map<String, Value>, ttl_max_ms: u64) {
    let ttl = clamp_ttl(members.get("ttlMs"), ttl_max_ms);
    members.insert("cacheScope".to_owned(), json!(CACHE_SCOPE)); // MODERN-CACHE-SCOPE
    members.insert("ttlMs".to_owned(), json!(ttl));
    members.insert("resultType".to_owned(), json!(COMPLETE));
}

/// Rewrite a `server/discover` result (§ 5.6.1).
#[must_use]
pub fn rewrite_discover_result(result: &Value, ttl_max_ms: u64) -> DiscoverOutcome {
    let Some(members) = result.as_object().filter(|m| is_complete(m)) else {
        return DiscoverOutcome::Malformed;
    };
    let versions: Vec<&str> = members.get("supportedVersions").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    if !versions.contains(&MODERN_VERSION) {
        return DiscoverOutcome::Legacy(versions.into_iter().map(str::to_owned).collect());
    }
    let mut out = members.clone();
    out.insert("supportedVersions".to_owned(), json!([MODERN_VERSION]));
    // A deliberate allow list (plan decision F25): every member of `tools` is dropped, not only `listChanged`.
    let capabilities = match members.get("capabilities").and_then(|c| c.get("tools")) {
        Some(_) => json!({"tools": {}}),
        None => json!({}),
    };
    out.insert("capabilities".to_owned(), capabilities);
    out.remove("extensions");
    out.remove("instructions");
    set_cache_members(&mut out, ttl_max_ms);
    DiscoverOutcome::Modern(Value::Object(out))
}

/// Rewrite a `tools/list` result (§ 5.7). `None` when it is not an object or its `resultType` is not
/// `complete`.
#[must_use]
pub fn rewrite_list_result(result: &Value, ttl_max_ms: u64) -> Option<Value> {
    let mut out = result.as_object().filter(|m| is_complete(m))?.clone();
    set_cache_members(&mut out, ttl_max_ms);
    Some(Value::Object(out))
}

/// The class of a `tools/call` result (§ 5.8, D10, D12). A result that is not an object has no
/// `resultType`, so it is `Complete`, and the scan flags it as unscanned.
#[must_use]
pub fn call_result_kind(result: &Value) -> CallResultKind {
    let Some(members) = result.as_object() else {
        return CallResultKind::Complete;
    };
    if is_complete(members) {
        return CallResultKind::Complete;
    }
    let input_required = members.get("resultType").and_then(Value::as_str) == Some("input_required")
        && members.get("requestState").is_some_and(Value::is_string)
        // The gateway forwards no client capability (§ 5.5), so the server must not ask for input.
        && members.get("inputRequests").is_none_or(|r| r.as_object().is_some_and(Map::is_empty))
        && members.keys().all(|k| INPUT_REQUIRED_MEMBERS.contains(&k.as_str()));
    if input_required { CallResultKind::InputRequired } else { CallResultKind::Malformed }
}

/// Set `result.resultType = "complete"` on a response that the gateway makes. A response with no
/// `result` object is unchanged.
#[must_use]
pub fn mark_complete(mut response: Value) -> Value {
    if let Some(result) = response.get_mut("result").and_then(Value::as_object_mut) {
        result.insert("resultType".to_owned(), json!(COMPLETE));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{notice_result, scan_modern_result, scan_result};
    use serde_json::json;

    #[test]
    fn ttl_edges() {
        for (v, want) in [
            (json!(-1), 0),
            (json!(1.5), 0),
            (json!("60000"), 0),
            (json!(1e30), 0),
            (json!(null), 0),
            (json!(u64::MAX), 60_000),
            (json!(0), 0),
            (json!(5), 5),
            (json!(60_001), 60_000),
        ] {
            assert_eq!(clamp_ttl(Some(&v), 60_000), want, "{v}");
        }
        assert_eq!(clamp_ttl(None, 60_000), 0);
        assert_eq!(clamp_ttl(Some(&json!(10)), 0), 0);
    }

    #[test]
    fn a_public_list_becomes_private() {
        let r = json!({"tools":[{"name":"a"}],"nextCursor":"c","cacheScope":"public","ttlMs":3_600_000,"_meta":{"k":1}});
        assert_eq!(
            rewrite_list_result(&r, 60_000),
            Some(json!({"tools":[{"name":"a"}],"nextCursor":"c","cacheScope":"private","ttlMs":60_000,"resultType":"complete","_meta":{"k":1}}))
        );
    }

    #[test]
    fn list_result_type_rules() {
        let complete = json!({"tools":[],"cacheScope":"private","ttlMs":0,"resultType":"complete"});
        assert_eq!(rewrite_list_result(&json!({"tools":[]}), 60_000), Some(complete.clone()));
        assert_eq!(rewrite_list_result(&json!({"tools":[],"resultType":"complete"}), 60_000), Some(complete));
        for t in [json!("input_required"), json!("task"), json!(5), json!(null)] {
            assert_eq!(rewrite_list_result(&json!({"tools":[],"resultType":t}), 60_000), None, "{t}");
        }
        for r in [json!("text"), json!([]), json!(null)] {
            assert_eq!(rewrite_list_result(&r, 60_000), None, "{r}");
        }
    }

    #[test]
    fn discover_keeps_only_tools() {
        let r = json!({
            "supportedVersions":["2025-11-25","2026-07-28"],
            "capabilities":{"tools":{"listChanged":true,"x":1},"resources":{},"extensions":{}},
            "instructions":"i","cacheScope":"public","ttlMs":5,
            "_meta":{"io.modelcontextprotocol/serverInfo":{"name":"s"}}
        });
        assert_eq!(
            rewrite_discover_result(&r, 60_000),
            DiscoverOutcome::Modern(json!({
                "supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"cacheScope":"private","ttlMs":5,
                "resultType":"complete","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"s"}}
            }))
        );
    }

    #[test]
    fn discover_does_not_add_a_tools_capability_and_drops_extensions() {
        let r = json!({"supportedVersions":["2026-07-28"],"capabilities":{"resources":{}},"extensions":{"a":{}},"resultType":"complete"});
        assert_eq!(
            rewrite_discover_result(&r, 60_000),
            DiscoverOutcome::Modern(json!({"supportedVersions":["2026-07-28"],"capabilities":{},"cacheScope":"private","ttlMs":0,"resultType":"complete"}))
        );
    }

    #[test]
    fn discover_without_the_modern_version_is_legacy() {
        let legacy = |r: Value| rewrite_discover_result(&r, 60_000);
        assert_eq!(legacy(json!({"supportedVersions":["2025-11-25"]})), DiscoverOutcome::Legacy(vec!["2025-11-25".to_owned()]));
        assert_eq!(legacy(json!({"supportedVersions":["2025-06-18", 5]})), DiscoverOutcome::Legacy(vec!["2025-06-18".to_owned()]));
        assert_eq!(legacy(json!({})), DiscoverOutcome::Legacy(Vec::new()));
        assert_eq!(legacy(json!({"supportedVersions":"2026-07-28"})), DiscoverOutcome::Legacy(Vec::new()));
    }

    #[test]
    fn discover_with_another_result_type_is_malformed() {
        for r in [
            json!({"supportedVersions":["2026-07-28"],"resultType":"input_required"}),
            json!({"supportedVersions":["2026-07-28"],"resultType":null}),
            json!("text"),
            json!(null),
        ] {
            assert_eq!(rewrite_discover_result(&r, 60_000), DiscoverOutcome::Malformed, "{r}");
        }
    }

    #[test]
    fn call_result_kinds() {
        use CallResultKind::{Complete, InputRequired, Malformed};
        for (r, want) in [
            (json!({"content":[]}), Complete),
            (json!({"resultType":"complete","content":[]}), Complete),
            (json!({"resultType":"input_required","requestState":"s"}), InputRequired),
            (json!({"resultType":"input_required","requestState":"s","inputRequests":{}}), InputRequired),
            (json!({"resultType":"input_required","requestState":"s","_meta":{}}), InputRequired),
            (json!({"resultType":"input_required","requestState":"s","inputRequests":{"a":{}}}), Malformed),
            (json!({"resultType":"input_required","requestState":"s","inputRequests":[]}), Malformed),
            (json!({"resultType":"input_required","requestState":"s","content":[]}), Malformed),
            (json!({"resultType":"input_required"}), Malformed),
            (json!({"resultType":"input_required","requestState":5}), Malformed),
            (json!({"resultType":"task"}), Malformed),
            (json!({"resultType":null,"content":[]}), Malformed),
        ] {
            assert_eq!(call_result_kind(&r), want, "{r}");
        }
    }

    #[test]
    fn notices_get_result_type_complete() {
        assert_eq!(mark_complete(notice_result(&json!(1), "x"))["result"]["resultType"], "complete");
        for unchanged in [json!({"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"m"}}), json!({"result":"text"}), json!("text")] {
            assert_eq!(mark_complete(unchanged.clone()), unchanged);
        }
    }

    #[test]
    fn the_modern_scan_knows_result_type() {
        let r = json!({"resultType":"complete","content":[{"type":"text","text":"a"}]});
        let modern = scan_modern_result(&r);
        assert!(!modern.unscanned);
        assert_eq!(modern.texts, ["a"]);
        assert!(scan_result(&r).unscanned);
        assert!(scan_modern_result(&json!({"content":[],"other":1})).unscanned);
    }
}
