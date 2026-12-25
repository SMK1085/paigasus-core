// SPDX-License-Identifier: Apache-2.0
//! The text a model can read in an MCP tool result (spec § 5.5.4).

use serde_json::Value;

/// The texts to scan, and whether some content could not be read as text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResultScan {
    pub texts: Vec<String>,
    /// Some content is not readable as text, or the answer has a shape that the scan does not read (I3). For a
    /// result: a result that is not an object, a missing or null `content`, a `content` that is not an array, a
    /// member outside `content`, `structuredContent`, `isError` and `_meta` (for example the 2024-11-05
    /// `toolResult`), an `image`, `audio` or unknown item, a `text` item with no string `text`, or a `resource` item
    /// with no string `resource.text` (for example a `blob`). For an error: an `error` that is not an object, or an
    /// `error.message` that is not a string.
    pub unscanned: bool,
}

/// The members of a `tools/call` result that the scan knows. A client can read any other member.
const RESULT_MEMBERS: &[&str] = &["content", "structuredContent", "isError", "_meta"];

fn push_str(out: &mut Vec<String>, v: &Value, key: &str) {
    if let Some(s) = v.get(key).and_then(Value::as_str) {
        out.push(s.to_owned());
    }
}

/// Every text of a `tools/call` result: `content` items, then `structuredContent` as compact JSON.
#[must_use]
pub fn scan_result(result: &Value) -> ResultScan {
    scan_with(result, &[])
}

/// `scan_result` for an MCP 2026-07-28 result, where `resultType` is also a known member.
#[must_use]
pub fn scan_modern_result(result: &Value) -> ResultScan {
    scan_with(result, &["resultType"])
}

fn scan_with(result: &Value, also_known: &[&str]) -> ResultScan {
    let mut scan = ResultScan::default();
    let Some(members) = result.as_object() else {
        scan.unscanned = true;
        return scan;
    };
    if members.keys().any(|k| !RESULT_MEMBERS.contains(&k.as_str()) && !also_known.contains(&k.as_str())) {
        scan.unscanned = true;
    }
    match members.get("content") {
        Some(Value::Array(items)) => {
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => match item.get("text").and_then(Value::as_str) {
                        Some(t) => scan.texts.push(t.to_owned()),
                        None => scan.unscanned = true,
                    },
                    Some("resource") => match item.get("resource").and_then(|r| r.get("text")).and_then(Value::as_str) {
                        Some(t) => scan.texts.push(t.to_owned()),
                        None => scan.unscanned = true,
                    },
                    Some("resource_link") => {
                        for k in ["uri", "name", "title", "description"] {
                            push_str(&mut scan.texts, item, k);
                        }
                    }
                    _ => scan.unscanned = true,
                }
            }
        }
        // `content` is required (I3): a result without it is not a shape that the scan reads.
        _ => scan.unscanned = true,
    }
    if let Some(s) = members.get("structuredContent")
        && !s.is_null()
    {
        scan.texts.push(s.to_string());
    }
    scan
}

/// The texts of a JSON-RPC `error` object: `message`, then `data`.
#[must_use]
pub fn scan_error(error: &Value) -> ResultScan {
    let mut scan = ResultScan::default();
    let Some(members) = error.as_object() else {
        scan.unscanned = true;
        return scan;
    };
    match members.get("message") {
        Some(Value::String(m)) => scan.texts.push(m.clone()),
        _ => scan.unscanned = true,
    }
    match members.get("data") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) => scan.texts.push(s.clone()),
        Some(d) => scan.texts.push(d.to_string()),
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scan_result_reads_every_text_a_model_can_see() {
        let r = json!({
            "content": [
                {"type": "text", "text": "a"},
                {"type": "resource", "resource": {"uri": "u", "text": "b"}},
                {"type": "resource_link", "uri": "u2", "name": "n", "title": "t", "description": "d"}
            ],
            "structuredContent": {"k": "v"}
        });
        let s = scan_result(&r);
        assert_eq!(s.texts, ["a", "b", "u2", "n", "t", "d", "{\"k\":\"v\"}"]);
        assert!(!s.unscanned);
    }

    #[test]
    fn image_and_audio_items_are_unscanned() {
        let r = json!({"content": [{"type": "image", "data": "AA==", "mimeType": "image/png"}, {"type": "text", "text": "x"}]});
        let s = scan_result(&r);
        assert_eq!(s.texts, ["x"]);
        assert!(s.unscanned);
        assert!(scan_result(&json!({"content": [{"type": "audio", "data": "AA==", "mimeType": "audio/wav"}]})).unscanned);
        assert!(scan_result(&json!({"content": [{"type": "future"}]})).unscanned);
    }

    #[test]
    fn content_with_no_readable_text_is_unscanned() {
        for item in [
            json!({"type": "resource", "resource": {"uri": "u", "blob": "AA=="}}),
            json!({"type": "resource", "resource": {"uri": "u", "text": 5}}),
            json!({"type": "resource"}),
            json!({"type": "text"}),
            json!({"type": "text", "text": 5}),
        ] {
            let s = scan_result(&json!({"content": [item.clone()]}));
            assert!(s.texts.is_empty() && s.unscanned, "{item}");
        }
    }

    #[test]
    fn scan_error_reads_message_and_data() {
        let s = scan_error(&json!({"code": -1, "message": "m", "data": {"x": "y"}}));
        assert_eq!(s.texts, ["m", "{\"x\":\"y\"}"]);
        assert!(!s.unscanned);
    }

    /// I3: a shape that the scan does not read is never passed as clean.
    #[test]
    fn result_shapes_that_the_scan_does_not_read_are_unscanned() {
        for result in [
            json!("text"),
            json!(["a"]),
            json!(5),
            json!(null),
            json!({}),
            json!({"content": null}),
            json!({"structuredContent": {"k": "v"}}),
            // The 2024-11-05 shape: a client of that version reads `toolResult`.
            json!({"content": [], "toolResult": "injected"}),
            json!({"content": [{"type": "text", "text": "a"}], "other": 1}),
        ] {
            assert!(scan_result(&result).unscanned, "{result}");
        }
        // Every member that the scan knows: no flag.
        let known = json!({"content": [{"type": "text", "text": "a"}], "structuredContent": {"k": 1}, "isError": false, "_meta": {"m": 1}});
        assert!(!scan_result(&known).unscanned);
    }

    #[test]
    fn error_shapes_that_the_scan_does_not_read_are_unscanned() {
        for error in [
            json!("failed"),
            json!(null),
            json!([1]),
            json!({"code": -1}),
            json!({"code": -1, "message": 5}),
            json!({"code": -1, "message": {"text": "injected"}}),
        ] {
            assert!(scan_error(&error).unscanned, "{error}");
        }
        assert!(!scan_error(&json!({"code": -1, "message": "m"})).unscanned);
    }
}
