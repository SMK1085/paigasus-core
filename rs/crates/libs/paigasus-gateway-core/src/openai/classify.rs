// SPDX-License-Identifier: Apache-2.0
//! OpenAI stream-chunk classification by a positive allowlist (spec § 4.2, D6).
//!
//! A chunk is tool-free only when it matches the strict tool-free shape. A non-empty
//! `tool_calls` or a `function_call` object makes it tool-bearing. Anything else is malformed.
//! "Has a `tool_calls` key" would be wrong both ways: it misses `tool_calls` as an object, and it
//! holds every text delta of an upstream that sends `"tool_calls": []`.
//!
//! A chunk that carries tool data or a `finish_reason` must say `"object":"chat.completion.chunk"`
//! (a body: `"chat.completion"`). openai-python's `ChatCompletionStream` skips every chunk whose
//! `object` differs (it filters Azure's async content-filter chunks), so a fragment in such a chunk
//! would reach the decider but not that client. Text-only chunks are not checked: skipping them
//! changes no tool call.
//!
//! Two more keys make LangChain read a chunk differently (spec § 2.2 H1, H2). A top-level `chunk`
//! key is malformed: LangChain reads `chunk.choices` when `choices` is empty
//! (`_convert_chunk_to_generation_chunk`). A top-level `"type":"content.delta"` on a chunk that
//! carries tool data or a `finish_reason` is malformed: LangChain skips that record.
//!
//! A legacy `function_call` with a key other than `name` and `arguments` is malformed
//! (`function_call_key`, spec § 5.8), in a stream and in a body ([`legacy_call`]).

use serde_json::{Map, Value};

use crate::json::{MAX_OPENAI_INDEX, Malformed, ToolKey, carries_tool_signs, index_of, opt_obj, opt_str};

pub(crate) enum Chunk {
    /// `keyed` is whether the chunk has a `choices` key at all (`"choices":[]` is keyed).
    Choices {
        choices: Vec<ChoiceView>,
        keyed: bool,
    },
    UpstreamError,
}

pub(crate) struct ChoiceView {
    pub index: u32,
    pub fragments: Vec<Fragment>,
    pub legacy: Option<NameArgs>,
    pub finish_reason: Option<String>,
    pub has_text: bool,
    /// Whether the entry has a `delta` key.
    pub has_delta: bool,
    /// Whether the delta holds an array outside the `tool_calls` array itself (spec § 5.7).
    pub stray_array: bool,
}

pub(crate) struct Fragment {
    pub index: u32,
    pub id: Option<String>,
    pub ty: Option<String>,
    /// Whether the entry has a `type` key. `null` counts: a client reads the key, not its value.
    pub ty_key: bool,
    pub function: Option<NameArgs>,
    pub custom: Option<NameArgs>,
    /// The whole entry, for kind Other (§ 4.1).
    pub raw: Value,
}

pub(crate) struct NameArgs {
    pub name: Option<String>,
    pub args: Option<String>,
}

/// The `object` a chunk needs once it carries tool data or a `finish_reason`, and a body once it
/// carries tool calls (spec § 11): openai-python skips a chunk with any other `object`.
pub(crate) const CHUNK_OBJECT: &str = "chat.completion.chunk";
pub(crate) const BODY_OBJECT: &str = "chat.completion";

/// openai-python skips a chunk whose `object` is not `expected`. When `carries` (tool data or a
/// `finish_reason`), such a chunk is malformed; otherwise it is not checked.
pub(crate) fn check_object(top: &Map<String, Value>, expected: &str, carries: bool) -> Result<(), Malformed> {
    if carries && top.get("object").and_then(Value::as_str) != Some(expected) {
        return Err(Malformed("object"));
    }
    Ok(())
}

pub(crate) fn chunk(v: &Value) -> Result<Chunk, Malformed> {
    let Value::Object(top) = v else { return Err(Malformed("not_object")) };
    if top.contains_key("error") {
        return if top.contains_key("choices") {
            Err(Malformed("error_and_choices"))
        } else {
            Ok(Chunk::UpstreamError)
        };
    }
    // H1 (spec § 2.2): LangChain reads `chunk.choices` when `choices` is empty.
    if top.contains_key("chunk") {
        return Err(Malformed("chunk_key"));
    }
    let keyed = top.contains_key("choices");
    let choices = match top.get("choices") {
        None => Vec::new(),
        Some(Value::Array(a)) => {
            let v: Vec<ChoiceView> = a.iter().map(choice).collect::<Result<_, _>>()?;
            // LangChain takes choices[0] of every chunk, so a repeated index could be merged by it.
            if v.iter().enumerate().any(|(i, x)| v[..i].iter().any(|y| y.index == x.index)) {
                return Err(Malformed("duplicate_choice_index"));
            }
            v
        }
        Some(_) => return Err(Malformed("choices")),
    };
    let carries = choices.iter().any(|c| !c.fragments.is_empty() || c.legacy.is_some() || c.finish_reason.is_some());
    // H2 (spec § 2.2): LangChain skips a record whose top-level `type` is `content.delta`.
    if carries && top.get("type").and_then(Value::as_str) == Some("content.delta") {
        return Err(Malformed("content_delta_type"));
    }
    check_object(top, CHUNK_OBJECT, carries)?;
    Ok(Chunk::Choices { choices, keyed })
}

fn choice(v: &Value) -> Result<ChoiceView, Malformed> {
    let Value::Object(c) = v else { return Err(Malformed("choice")) };
    if c.contains_key("message") {
        return Err(Malformed("message_in_chunk"));
    }
    let index = index_of(c.get("index"), MAX_OPENAI_INDEX)?;
    let finish_reason = opt_str(c.get("finish_reason"), "finish_reason")?;
    let (fragments, legacy, has_text, stray_array) = match c.get("delta") {
        None => (Vec::new(), None, false, false),
        Some(Value::Object(d)) => {
            let (f, l, t) = delta(d)?;
            (f, l, t, has_stray_array(d))
        }
        Some(_) => return Err(Malformed("delta")),
    };
    Ok(ChoiceView {
        index,
        fragments,
        legacy,
        finish_reason,
        has_text,
        has_delta: c.contains_key("delta"),
        stray_array,
    })
}

/// Whether `v` is an array or holds one at any depth.
fn holds_array(v: &Value) -> bool {
    match v {
        Value::Array(_) => true,
        Value::Object(o) => o.values().any(holds_array),
        _ => false,
    }
}

/// An array in a delta outside the `tool_calls` array: under any other delta key, or under any key
/// of a tool-call entry (its `function` and `custom` objects included). openai-python's
/// `accumulate_delta` raises when a later list does not merge into an earlier one (spec § 5.7).
fn has_stray_array(d: &Map<String, Value>) -> bool {
    d.iter().any(|(k, v)| match (k.as_str(), v) {
        ("tool_calls", Value::Array(entries)) => entries.iter().any(|e| matches!(e, Value::Object(o) if o.values().any(holds_array))),
        ("tool_calls", _) => false,
        _ => holds_array(v),
    })
}

fn delta(d: &Map<String, Value>) -> Result<(Vec<Fragment>, Option<NameArgs>, bool), Malformed> {
    let fragments = match d.get("tool_calls") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(fragment).collect::<Result<_, _>>()?,
        Some(_) => return Err(Malformed("tool_calls")),
    };
    let legacy = legacy_call(d.get("function_call"))?;
    let has_text = match d.get("content") {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => return Err(Malformed("content")),
    };
    Ok((fragments, legacy, has_text))
}

fn fragment(v: &Value) -> Result<Fragment, Malformed> {
    let Value::Object(e) = v else { return Err(Malformed("tool_call")) };
    let index = index_of(e.get("index"), MAX_OPENAI_INDEX)?;
    fragment_at(v, index)
}

/// A tool-call entry at a known `index`. A non-stream body has no per-entry `index`, so its
/// array position stands in (spec § 4.2).
pub(crate) fn fragment_at(v: &Value, index: u32) -> Result<Fragment, Malformed> {
    let Value::Object(e) = v else { return Err(Malformed("tool_call")) };
    let id = opt_str(e.get("id"), "id")?;
    let ty = opt_str(e.get("type"), "type")?;
    let function = opt_obj(e.get("function"), "function")?.map(|f| name_args(f, "arguments")).transpose()?;
    let custom = opt_obj(e.get("custom"), "custom")?.map(|f| name_args(f, "input")).transpose()?;
    if function.is_some() && custom.is_some() {
        return Err(Malformed("function_and_custom"));
    }
    Ok(Fragment {
        index,
        id,
        ty,
        ty_key: e.contains_key("type"),
        function,
        custom,
        raw: v.clone(),
    })
}

/// A legacy `function_call`, in a stream delta or a body message. A key other than `name` and
/// `arguments` is malformed (spec § 5.8): LangChain merges it into `additional_kwargs` and raises
/// when a later fragment changes its JSON type, so it keeps a strict prefix of the call. Real
/// OpenAI sends no other key.
pub(crate) fn legacy_call(v: Option<&Value>) -> Result<Option<NameArgs>, Malformed> {
    let Some(f) = opt_obj(v, "function_call")? else { return Ok(None) };
    if f.keys().any(|k| k != "name" && k != "arguments") {
        return Err(Malformed("function_call_key"));
    }
    name_args(f, "arguments").map(Some)
}

pub(crate) fn name_args(f: &Map<String, Value>, args_key: &'static str) -> Result<NameArgs, Malformed> {
    Ok(NameArgs {
        name: opt_str(f.get("name"), "name")?,
        args: opt_str(f.get(args_key), args_key)?,
    })
}

/// The keys that carry OpenAI tool data in a chunk, with any value except `null`, `[]` and `{}`
/// (vLLM sends `"tool_calls":null` in every text delta).
pub(crate) const TOOL_KEYS: [ToolKey; 2] = [ToolKey { key: b"tool_calls", values: &[] }, ToolKey { key: b"function_call", values: &[] }];

/// Whether a record that failed classification carries OpenAI tool data (SMA-762 § 5.6): a
/// `tool_calls` or `function_call` key (see [`carries_tool_signs`]). A key whose value is `null`,
/// `[]` or `{}` is not tool data. A string value such as `"finish_reason":"tool_calls"` is not a
/// key, so it is not tool data.
pub(crate) fn carries_tool_data(data: &[u8]) -> bool {
    carries_tool_signs(data, &TOOL_KEYS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_guard::assert_no_debug;

    // Holds raw content: a Debug must redact it (SMA-760).
    assert_no_debug!(Fragment, NameArgs);
    use crate::json::{parse_strict, scan_tool_signs};

    /// Classify `s`, adding `"object":"chat.completion.chunk"` when it is an object without one.
    fn c(s: &str) -> Result<Chunk, Malformed> {
        let mut v = parse_strict(s.as_bytes()).unwrap();
        if let Value::Object(m) = &mut v {
            m.entry("object").or_insert_with(|| CHUNK_OBJECT.into());
        }
        chunk(&v)
    }
    fn raw(s: &str) -> Result<Chunk, Malformed> {
        chunk(&parse_strict(s.as_bytes()).unwrap())
    }
    fn choices(s: &str) -> Vec<ChoiceView> {
        match c(s).unwrap() {
            Chunk::Choices { choices, .. } => choices,
            Chunk::UpstreamError => panic!("not an error"),
        }
    }

    #[test]
    fn a_top_level_chunk_key_is_malformed() {
        for s in [
            r#"{"choices":[],"chunk":{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"x"}}]}}]}}"#,
            r#"{"choices":[],"chunk":{}}"#,
        ] {
            assert!(matches!(raw(s), Err(Malformed("chunk_key"))), "{s}");
        }
    }

    #[test]
    fn a_case_folded_chunk_key_is_rejected() {
        // `parse_with` reports every strict-parse failure as `json`, as the `json.rs` tests assume.
        assert!(parse_strict(br#"{"choices":[],"Chunk":{}}"#).is_err());
        assert!(parse_strict(br#"{"choices":[],"CHUNK":{}}"#).is_err());
        assert!(parse_strict(br#"{"choices":[],"chunk":{}}"#).is_ok());
    }

    #[test]
    fn content_delta_type_with_tool_data_is_malformed() {
        for d in [
            r#"{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"zz"}}]}}"#,
            r#"{"index":0,"delta":{},"finish_reason":"tool_calls"}"#,
        ] {
            let s = format!(r#"{{"type":"content.delta","choices":[{d}]}}"#);
            assert!(matches!(c(&s), Err(Malformed("content_delta_type"))), "{s}");
        }
    }

    /// Spec § 5.8 (probe G2): LangChain merges an extra legacy key and raises when it changes type.
    #[test]
    fn an_extra_key_in_a_legacy_function_call_is_malformed() {
        for fc in [r#"{"name":"f","arguments":"{","x":"s"}"#, r#"{"arguments":"cd","x":1}"#, r#"{"x":null}"#, r#"{"name":"f","id":"c"}"#] {
            let s = format!(r#"{{"choices":[{{"index":0,"delta":{{"function_call":{fc}}}}}]}}"#);
            assert_eq!(c(&s).err(), Some(Malformed("function_call_key")), "{s}");
        }
        for fc in [r#"{"name":"f","arguments":"{"}"#, r#"{"arguments":"}"}"#, r#"{}"#] {
            let s = format!(r#"{{"choices":[{{"index":0,"delta":{{"function_call":{fc}}}}}]}}"#);
            assert!(c(&s).is_ok(), "{s}");
        }
    }

    /// `content.delta` with a legacy `function_call` carries tool data too.
    #[test]
    fn content_delta_type_with_a_legacy_call_is_malformed() {
        let s = r#"{"type":"content.delta","choices":[{"index":0,"delta":{"function_call":{"name":"f","arguments":"{}"}}}]}"#;
        assert_eq!(c(s).err(), Some(Malformed("content_delta_type")));
    }

    #[test]
    fn content_delta_type_with_text_only_is_not_checked() {
        assert!(c(r#"{"type":"content.delta","choices":[{"index":0,"delta":{"content":"hi"}}]}"#).is_ok());
    }

    #[test]
    fn a_text_delta_is_tool_free() {
        let v = choices(r#"{"id":"x","choices":[{"index":0,"delta":{"role":"assistant","content":"hi"},"finish_reason":null}]}"#);
        assert_eq!(v.len(), 1);
        assert!(v[0].fragments.is_empty() && v[0].legacy.is_none() && v[0].has_text);
    }

    #[test]
    fn empty_or_null_tool_calls_are_tool_free() {
        for d in [r#"{"tool_calls":[]}"#, r#"{"tool_calls":null}"#, r#"{"function_call":null}"#, r#"{}"#] {
            let v = choices(&format!(r#"{{"choices":[{{"index":0,"delta":{d}}}]}}"#));
            assert!(v[0].fragments.is_empty() && v[0].legacy.is_none(), "{d}");
        }
    }

    #[test]
    fn a_usage_chunk_has_no_choices() {
        assert!(choices(r#"{"choices":[],"usage":{"total_tokens":3}}"#).is_empty());
        assert!(choices(r#"{"usage":{"total_tokens":3}}"#).is_empty());
    }

    #[test]
    fn a_tool_fragment_is_read() {
        let v = choices(r#"{"choices":[{"index":1,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"rm","arguments":""}}]}}]}"#);
        let f = &v[0].fragments[0];
        assert_eq!((v[0].index, f.index, f.id.as_deref(), f.ty.as_deref()), (1, 0, Some("call_1"), Some("function")));
        assert_eq!(f.function.as_ref().unwrap().name.as_deref(), Some("rm"));
    }

    #[test]
    fn a_legacy_function_call_is_read() {
        let v = choices(r#"{"choices":[{"index":0,"delta":{"function_call":{"name":"f","arguments":"{"}}}]}"#);
        assert_eq!(v[0].legacy.as_ref().unwrap().args.as_deref(), Some("{"));
    }

    #[test]
    fn an_error_record_is_an_upstream_error() {
        assert!(matches!(c(r#"{"error":{"message":"x"}}"#).unwrap(), Chunk::UpstreamError));
        assert!(c(r#"{"error":{},"choices":[]}"#).is_err());
    }

    #[test]
    fn every_non_canonical_shape_is_malformed() {
        for bad in [
            r#"[]"#,
            r#"{"choices":null}"#,
            r#"{"choices":{"0":{}}}"#,
            r#"{"choices":[1]}"#,
            r#"{"choices":[{"delta":{}}]}"#,
            r#"{"choices":[{"index":0.0,"delta":{}}]}"#,
            r#"{"choices":[{"index":0,"message":{"tool_calls":[]}}]}"#,
            r#"{"choices":[{"index":0,"delta":"x"}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":{"0":{}}}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":"x"}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[1]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":true}]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":{}}}]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{},"custom":{}}]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"function_call":"rm"}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"content":["x"]}}]}"#,
            r#"{"choices":[{"index":0,"finish_reason":1}]}"#,
        ] {
            assert!(c(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_repeated_choice_index_in_one_chunk_is_malformed() {
        assert!(c(r#"{"choices":[{"index":0,"delta":{}},{"index":0,"delta":{}}]}"#).is_err());
        assert_eq!(choices(r#"{"choices":[{"index":0,"delta":{}},{"index":1,"delta":{"content":"t"}}]}"#).len(), 2);
    }

    #[test]
    fn tool_data_or_a_finish_needs_the_chunk_object() {
        let frag = r#""delta":{"tool_calls":[{"index":0,"id":"c","type":"function","function":{"name":"x","arguments":""}}]}"#;
        for bad in [
            format!(r#"{{"choices":[{{"index":0,{frag}}}]}}"#),
            format!(r#"{{"object":"","choices":[{{"index":0,{frag}}}]}}"#),
            format!(r#"{{"object":"chat.completion","choices":[{{"index":0,{frag}}}]}}"#),
            r#"{"choices":[{"index":0,"delta":{"function_call":{"name":"f"}}}]}"#.to_owned(),
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#.to_owned(),
        ] {
            assert_eq!(raw(&bad).err(), Some(Malformed("object")), "{bad}");
        }
        assert!(raw(&format!(r#"{{"object":"chat.completion.chunk","choices":[{{"index":0,{frag}}}]}}"#)).is_ok());
        // Text-only and empty chunks are not checked: skipping them changes no tool call.
        for ok in [
            r#"{"choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":null}]}"#,
            r#"{"choices":[],"usage":{"total_tokens":1}}"#,
            r#"{"object":"","choices":[]}"#,
        ] {
            assert!(raw(ok).is_ok(), "{ok}");
        }
    }

    // Review Focus 1.
    #[test]
    fn tool_data_scan_sees_case_folded_and_nested_keys() {
        for s in [
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0}]}}],"a":1,"a":2}"#,
            r#"{"choices":[{"index":0,"delta":{"Tool_Calls":[{"index":0}]}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"__proto__":{"tool_calls":[{"index":0}]}}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"function_call" :{"name":"f"}}}],"x":NaN}"#,
            r#"{"x":NaN,"FUNCTION_CALL":{"name":"f"}}"#,
        ] {
            assert!(carries_tool_data(s.as_bytes()), "{s}");
        }
    }

    #[test]
    fn tool_data_walk_sees_an_escaped_key() {
        // The raw bytes hold no `tool_calls` key; only the parsed key does. A duplicate key makes
        // each record malformed for the classifier, and `serde_json` still parses it.
        // `u` is the JSON escape of `_`: a backslash, then `u005f` (or `u005F`).
        let (u, upper) = (concat!("\\", "u005f"), concat!("\\", "u005F"));
        for s in [
            format!(r#"{{"choices":[{{"index":0,"delta":{{"tool{u}calls":[{{"index":0}}]}}}}],"a":1,"a":2}}"#),
            format!(r#"{{"choices":[{{"index":0,"delta":{{"Tool{upper}Calls":[{{"index":0}}]}}}}],"a":1,"a":2}}"#),
            format!(r#"{{"choices":[{{"index":0,"delta":{{"function{u}call":{{"name":"f"}}}}}}],"a":1,"a":2}}"#),
        ] {
            assert!(s.contains(r"\u005"), "{s}");
            assert!(parse_strict(s.as_bytes()).is_err(), "{s}");
            assert!(!scan_tool_signs(s.as_bytes(), &TOOL_KEYS), "{s}");
            assert!(carries_tool_data(s.as_bytes()), "{s}");
        }
    }

    #[test]
    fn a_null_or_empty_tool_key_is_not_tool_data() {
        for s in [
            r#"{"choices":[{"index":0,"delta":{"tool_calls":null}}],"a":1,"a":2}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls": [ ]}}],"a":1,"a":2}"#,
            r#"{"choices":[{"index":0,"delta":{"function_call":{}}}],"a":1,"a":2}"#,
            r#"{"choices":[{"index":0,"delta":{"function_call" : { }}}],"x":NaN}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":null}}],"x":NaN}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[],"function_call":null}}]}"#,
            r#"{"id":"x","object":"chat.completion.chunk","tool_calls":null}"#,
        ] {
            assert!(!carries_tool_data(s.as_bytes()), "{s}");
        }
    }

    #[test]
    fn a_cut_or_filled_tool_key_is_still_tool_data() {
        for s in [
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0}]}}],"a":1,"a":2}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[null]}}],"a":1,"a":2}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[null]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":"#,
            r#"{"choices":[{"delta":{"tool_calls": "#,
            r#"{"choices":[{"delta":{"tool_calls":nul"#,
            r#"{"choices":[{"delta":{"tool_calls":[ "#,
            r#"{"choices":[{"delta":{"function_call":{"name":"x"}}}],"x":NaN}"#,
            r#"{"choices":[{"delta":{"function_call":"x"}}],"x":NaN}"#,
        ] {
            assert!(carries_tool_data(s.as_bytes()), "{s}");
        }
    }

    // Review Focus 2.
    #[test]
    fn a_tool_calls_value_or_text_is_not_tool_data() {
        for s in [
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"x":NaN}"#,
            r#"{"choices":[{"index":0,"delta":{"content":"say \"tool_calls\": now"}}],"a":1,"a":1}"#,
            r#"{"choices":NaN}"#,
        ] {
            assert!(!carries_tool_data(s.as_bytes()), "{s}");
        }
    }
}
