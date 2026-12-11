// SPDX-License-Identifier: Apache-2.0
//! A pipeline canary for `Debug` output (SMA-760, spec section 6, G5).
//!
//! The test drives the public API end to end with a canary in every content field that a request,
//! a stream or a body carries. It formats each value that the pipeline returns with `{:?}` and
//! `{:#?}`. No output may hold the canary. A future content field on a type that keeps a derived
//! `Debug` (`TurnFacts`, `RequestPlan`, `CallOutcome`, `ReportedCall` and others) fails this test.

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use paigasus_gateway_core::{
    Action, Basis, DecidedCall, Decision, FieldPlan, Format, Interceptor, Limits, OnUnavailable, PolicySet, PolicySnapshot, TenantMode, TenantPart, ToolCall, ToolTurn, decide_calls, ingress,
    parse_body, parse_request, plan_request,
};
use paigasus_kernel::tool_policy::history::{Catalog, CmpOp, Condition, Extracted, ExtractedFields, FieldPath, FieldTest, Literal, Part, Predicate, Scalar, Scope, Shape, ToolMatch};
use paigasus_kernel::tool_policy::{Facts, RequestInfo, SessionInfo, ToolPolicies};
use paigasus_kernel::{Prn, to_cedar_uid};
use serde_json::{Value, json};
use uuid::Uuid;

const CANARY: &str = "CANARY-ARGS-7f3a";
const TERMINAL: &[u8] = b"\n\ndata: {\"error\":{\"message\":\"terminal\"}}\n\n";

fn facts(format: Format) -> Facts {
    let prn = Prn::parse("prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000004").expect("prn");
    Facts::new(
        to_cedar_uid(&prn),
        Uuid::nil(),
        RequestInfo::new("prn:pgs:gateway:::scope/x", ingress(format), "m", ""),
        SessionInfo::placeholder(),
    )
}

/// An enforce-mode tenant that permits everything.
fn snapshot(format: Format) -> PolicySnapshot {
    let floor = Arc::new(ToolPolicies::compile_floor("").expect("floor"));
    let tenant = r#"@id("all") permit(principal, action, resource);"#;
    let set = PolicySet::Available {
        policies: Arc::new(ToolPolicies::compile(Arc::clone(&floor), tenant, &[]).expect("compile")),
        floor_only: Arc::new(ToolPolicies::compile(floor, "", &[]).expect("floor only")),
        tenant: TenantPart::Evaluated,
        facts: facts(format),
    };
    PolicySnapshot::new(set, TenantMode::Enforce, OnUnavailable::Closed)
}

fn path() -> FieldPath {
    FieldPath::new(vec!["path".to_owned()]).expect("path")
}

/// A field plan that stores `path` of `read_file`: the one content-bearing field of a report.
fn field_plan() -> Arc<FieldPlan> {
    let predicate = Predicate::AllOf(
        Box::new(Predicate::Tool(ToolMatch::NameKey("read_file".to_owned()))),
        Box::new(Predicate::Field(FieldTest::new(path(), CmpOp::Gt, Literal::Long(1)))),
    );
    Arc::new(FieldPlan::of(
        &[Condition::new("s", Part::Tenant, Scope::Session, 1000, Shape::Formerly { predicate })],
        &Catalog::unknown(),
    ))
}

/// Assert that the stored fields hold the canary at `path`, so the sweep below is not vacuous.
fn assert_fields_hold_canary(what: &str, format: Format, fields: Option<&ExtractedFields>) {
    let fields = fields.unwrap_or_else(|| panic!("{what} ({format:?}): no fields, so the field plan did not apply"));
    match fields.get(&path()) {
        Some(Extracted::Scalar(Scalar::Str(v))) => assert_eq!(v, CANARY, "{what} ({format:?})"),
        other => panic!("{what} ({format:?}): the stored path holds no canary string, only {other:?}"),
    }
}

/// The canary stream: one tool call, its arguments split over two deltas just before the canary.
fn stream(format: Format) -> Vec<u8> {
    let (first, second) = ("{\"path\":\"".to_owned(), format!("{CANARY}\"}}"));
    let mut s = String::new();
    let mut push = |event: Option<&str>, data: Value| {
        if let Some(e) = event {
            s += &format!("event: {e}\n");
        }
        s += &format!("data: {data}\n\n");
    };
    match format {
        Format::OpenAiChat => {
            let chunk =
                |delta: Value, finish: Value| json!({"id": "c1", "object": "chat.completion.chunk", "created": 1, "model": "m", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
            push(
                None,
                chunk(
                    json!({"role": "assistant", "content": null, "tool_calls": [{"index": 0, "id": "call_0", "type": "function", "function": {"name": "read_file", "arguments": first}}]}),
                    Value::Null,
                ),
            );
            push(None, chunk(json!({"tool_calls": [{"index": 0, "function": {"arguments": second}}]}), Value::Null));
            push(None, chunk(json!({}), json!("tool_calls")));
            s += "data: [DONE]\n\n";
        }
        Format::AnthropicMessages => {
            push(
                Some("message_start"),
                json!({"type": "message_start", "message": {"id": "m1", "type": "message", "role": "assistant", "content": [], "model": "c", "stop_reason": null, "usage": {"input_tokens": 1, "output_tokens": 1}}}),
            );
            push(
                Some("content_block_start"),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {}}}),
            );
            push(
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": first}}),
            );
            push(
                Some("content_block_delta"),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": second}}),
            );
            push(Some("content_block_stop"), json!({"type": "content_block_stop", "index": 0}));
            push(
                Some("message_delta"),
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use", "stop_sequence": null}, "usage": {"output_tokens": 7}}),
            );
            push(Some("message_stop"), json!({"type": "message_stop"}));
        }
        Format::OpenAiResponses => {
            let whole = format!("{first}{second}");
            let item = |status: &str, args: &str| json!({"type": "function_call", "id": "fc_0", "status": status, "call_id": "call_0", "name": "read_file", "arguments": args});
            push(
                Some("response.created"),
                json!({"type": "response.created", "response": {"id": "r1", "object": "response", "status": "in_progress", "output": []}, "sequence_number": 0}),
            );
            push(
                Some("response.output_item.added"),
                json!({"type": "response.output_item.added", "item": item("in_progress", ""), "output_index": 0, "sequence_number": 1}),
            );
            push(
                Some("response.function_call_arguments.delta"),
                json!({"type": "response.function_call_arguments.delta", "delta": first, "item_id": "fc_0", "output_index": 0, "obfuscation": "ob", "sequence_number": 2}),
            );
            push(
                Some("response.function_call_arguments.delta"),
                json!({"type": "response.function_call_arguments.delta", "delta": second, "item_id": "fc_0", "output_index": 0, "obfuscation": "ob", "sequence_number": 3}),
            );
            push(
                Some("response.function_call_arguments.done"),
                json!({"type": "response.function_call_arguments.done", "arguments": whole, "item_id": "fc_0", "output_index": 0, "sequence_number": 4}),
            );
            push(
                Some("response.output_item.done"),
                json!({"type": "response.output_item.done", "item": item("completed", &whole), "output_index": 0, "sequence_number": 5}),
            );
            push(
                Some("response.completed"),
                json!({"type": "response.completed", "response": {"id": "r1", "object": "response", "status": "completed", "output": [item("completed", &whole)], "usage": {"input_tokens": 3, "output_tokens": 5, "total_tokens": 8}}, "sequence_number": 6}),
            );
        }
        _ => unreachable!("a new format needs a canary stream"),
    }
    s.into_bytes()
}

/// The complete response body with the same call.
fn response_body(format: Format) -> Value {
    let args = json!({"path": CANARY}).to_string();
    match format {
        Format::OpenAiChat => {
            json!({"id": "c1", "object": "chat.completion", "choices": [{"index": 0, "finish_reason": "tool_calls", "message": {"role": "assistant", "content": null, "tool_calls": [{"id": "call_0", "type": "function", "function": {"name": "read_file", "arguments": args}}]}}]})
        }
        Format::AnthropicMessages => {
            json!({"id": "m1", "type": "message", "role": "assistant", "model": "c", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": CANARY}}], "usage": {"input_tokens": 1, "output_tokens": 1}})
        }
        Format::OpenAiResponses => {
            json!({"id": "r1", "object": "response", "status": "completed", "output": [{"type": "function_call", "id": "fc_0", "status": "completed", "call_id": "call_0", "name": "read_file", "arguments": args}]})
        }
        _ => unreachable!("a new format needs a canary body"),
    }
}

/// A request with a canary tool schema, a canary earlier call and a canary tool result.
fn request(format: Format) -> Value {
    let schema = json!({"type": "object", "description": CANARY, "properties": {CANARY: {"type": "string", "description": CANARY}}});
    let args = json!({"path": CANARY}).to_string();
    match format {
        Format::OpenAiChat => json!({
            "model": "m",
            "messages": [
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": null, "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": args}}]},
                {"role": "tool", "tool_call_id": "call_1", "content": CANARY}
            ],
            "tools": [{"type": "function", "function": {"name": "read_file", "description": CANARY, "parameters": schema}}]
        }),
        Format::AnthropicMessages => json!({
            "model": "c", "max_tokens": 16,
            "tools": [{"name": "read_file", "description": CANARY, "input_schema": schema}],
            "messages": [
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": CANARY}}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": [{"type": "text", "text": CANARY}], "is_error": false}]}
            ]
        }),
        Format::OpenAiResponses => json!({
            "model": "m",
            "tools": [{"type": "function", "name": "read_file", "description": CANARY, "parameters": schema}],
            "input": [
                {"type": "function_call", "call_id": "c1", "name": "read_file", "arguments": args},
                {"type": "function_call_output", "call_id": "c1", "output": CANARY},
                {"role": "user", "content": "go"}
            ]
        }),
        _ => unreachable!("a new format needs a canary request"),
    }
}

/// Drive an interceptor over `bytes` in two cuts, allow every call, and collect every action.
fn drive(format: Format, bytes: &[u8]) -> Vec<Action> {
    let now = Instant::now();
    let mut i = Interceptor::new(format, Limits::defaults(), Bytes::from_static(TERMINAL), now).with_field_plan(Some(field_plan()));
    let mut all = Vec::new();
    let mut pending = Vec::new();
    let mid = bytes.len() / 2;
    for chunk in [&bytes[..mid], &bytes[mid..]] {
        pending.extend(i.push(chunk, now));
        settle(&mut i, &mut pending, &mut all, now);
    }
    pending.extend(i.finish(now));
    settle(&mut i, &mut pending, &mut all, now);
    all
}

fn settle(i: &mut Interceptor, pending: &mut Vec<Action>, all: &mut Vec<Action>, now: Instant) {
    while !pending.is_empty() {
        for a in std::mem::take(pending) {
            if let Action::Decide { hold, calls } = &a {
                let ds: Vec<DecidedCall> = calls.iter().map(|_| DecidedCall::from(Decision::Allow)).collect();
                pending.extend(i.decided(*hold, Ok(ds), now));
            }
            all.push(a);
        }
    }
}

fn assert_clean(what: &str, format: Format, value: &dyn std::fmt::Debug) {
    for text in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(!text.contains(CANARY), "{what} ({format:?}) leaks the canary through Debug:\n{text}");
    }
}

#[test]
fn no_debug_output_holds_a_canary() {
    for format in [Format::OpenAiChat, Format::AnthropicMessages, Format::OpenAiResponses] {
        // The stream: the emitted bytes DO carry the canary, so the canary went through.
        let actions = drive(format, &stream(format));
        let emitted: Vec<u8> = actions.iter().filter_map(|a| if let Action::Emit(b) = a { Some(b.to_vec()) } else { None }).flatten().collect();
        assert!(
            String::from_utf8_lossy(&emitted).contains(CANARY),
            "{format:?}: the emitted bytes hold no canary, so the test is vacuous"
        );
        assert!(actions.iter().any(|a| matches!(a, Action::Decide { .. })), "{format:?}: no Decide action");
        let mut reported = 0;
        for a in &actions {
            assert_clean("an Action", format, a);
            if let Action::Reported(r) = a {
                reported += 1;
                assert_fields_hold_canary("a Reported action", format, r.fields.as_ref());
                assert_clean("a ReportedCall", format, r);
            }
            if let Action::Decide { calls, .. } = a {
                assert!(calls.iter().any(|c| c.arguments.contains(CANARY)), "{format:?}: a decided call holds no canary");
                for c in calls {
                    assert_clean("a ToolCall", format, c);
                }
            }
        }

        assert!(reported > 0, "{format:?}: no Reported action");

        // The body.
        let body = response_body(format).to_string();
        assert!(body.contains(CANARY));
        let parsed = parse_body(format, body.as_bytes(), 1 << 20).expect("the body parses");
        assert!(parsed.calls.iter().any(|c| c.arguments.contains(CANARY)), "{format:?}: the parsed call holds no canary");
        assert_clean("BodyCalls.calls", format, &parsed.calls);
        for c in &parsed.calls {
            assert_clean("a ToolCall", format, c);
        }

        let plan = field_plan();
        let allowed: Vec<DecidedCall> = parsed.calls.iter().map(|_| DecidedCall::from(Decision::Allow)).collect();
        let reports = parsed.reported(&allowed, Basis::Decider, Some(&plan));
        assert!(!reports.is_empty(), "{format:?}: no reported call");
        for r in &reports {
            assert_fields_hold_canary("a body ReportedCall", format, r.fields.as_ref());
            assert_clean("a body ReportedCall", format, r);
        }

        // The request.
        let text = request(format).to_string();
        assert!(text.contains(CANARY));
        let turn = parse_request(format, text.as_bytes());
        let ToolTurn::Parsed(facts) = &turn else {
            panic!("{format:?}: the request does not parse: {turn:?}")
        };
        assert!(facts.prior_calls.iter().any(|c| c.arguments.contains(CANARY)), "{format:?}: the parsed turn holds no canary");
        assert_clean("ToolTurn", format, &turn);
        assert_clean("TurnFacts", format, facts);
        let snap = snapshot(format);
        let plan = plan_request(&snap, format, facts, &[], &Instant::now);
        assert_clean("RequestPlan", format, &plan);
        let calls: &[ToolCall] = &parsed.calls;
        let outcomes = decide_calls(&snap, &turn, calls, &[], &Instant::now);
        assert_eq!(outcomes.len(), calls.len());
        assert_clean("CallOutcome", format, &outcomes);
    }
}
