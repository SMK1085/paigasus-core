// SPDX-License-Identifier: Apache-2.0

//! The inbound chat-completion request DTO.
//!
//! G7 parses the caller's JSON body into [`ChatCompletionRequest`] for exactly two reasons: to
//! read `model` (request logging) and `stream` (choosing the streaming vs non-streaming egress
//! path). It is **not** the wire body sent upstream — the OpenAI client forwards the caller's
//! ORIGINAL raw bytes verbatim (see [`crate::adapters::openai`]), so passthrough is byte-lossless
//! regardless of anything this DTO does or does not model.
//!
//! `#[serde(flatten)] extra` therefore exists as a belt-and-braces guarantee: every field this
//! struct does not name is preserved rather than dropped, so a re-serialization would still be
//! lossless (a secondary safety net, not the primary passthrough mechanism).

use serde::{Deserialize, Serialize};

/// An OpenAI-compatible `POST /v1/chat/completions` request body, modelled just enough for the
/// gateway's needs. `model` and `messages` are the required core; `stream` selects the egress
/// path (defaults to `false` when absent); every other top-level field (`temperature`, `top_p`,
/// `tools`, `response_format`, …) is captured losslessly in [`extra`](Self::extra).
#[derive(Clone, Deserialize, Serialize)]
pub struct ChatCompletionRequest {
    /// The target model id (read for request logging; the upstream body carries it verbatim).
    pub model: String,
    /// Whether the caller requested a streamed (SSE) completion. Absent → `false`.
    #[serde(default)]
    pub stream: bool,
    /// The conversation turns, kept as opaque JSON. The gateway reads only the lengths of the
    /// message text, to estimate tokens. It never logs the content and never changes it.
    pub messages: Vec<serde_json::Value>,
    /// Every unmodelled top-level field, preserved verbatim so a round-trip is lossless.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// An OpenAI `POST /v1/responses` request body (SMA-769 § 7.2), modelled only for the fields the
/// gateway reads: `model` (the log), `stream` (the egress path), `input` (its type), and the
/// stateful fields that D3 and D4 refuse. Every field is optional: a JSON `null` reads as `None`,
/// so an explicit `null` is the same as an absent field (Review Focus 2). Like
/// [`ChatCompletionRequest`], it is never the wire body: the original bytes go upstream.
#[derive(Clone, Deserialize)]
pub struct ResponsesRequest {
    pub model: Option<String>,
    /// A string or an array of items; another type is a schema error.
    pub input: Option<serde_json::Value>,
    pub stream: Option<bool>,
    /// D4: `true` is refused.
    pub background: Option<bool>,
    /// D3: any non-null value is refused when interception is on.
    pub previous_response_id: Option<serde_json::Value>,
    /// D3: any non-null value is refused when interception is on.
    pub conversation: Option<serde_json::Value>,
    /// D3: any non-null value is refused when interception is on.
    pub prompt: Option<serde_json::Value>,
    /// Every other top-level field.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// An Anthropic `POST /v1/messages` request body (SMA-750 § 8), modelled only for the fields the
/// gateway reads: `model` (the log), `messages` (an array, required) and `stream` (the egress
/// path; absent or `null` is `false`). Like [`ChatCompletionRequest`], it is never the wire body:
/// the original bytes go upstream.
#[derive(Clone, Deserialize)]
pub struct MessagesRequest {
    pub model: String,
    /// The conversation turns, kept as opaque JSON.
    pub messages: Vec<serde_json::Value>,
    pub stream: Option<bool>,
    /// Every other top-level field.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// SMA-760: the Debug output shows `model` and the sizes, never the message, input or extra
/// content (spec 5.2).
impl std::fmt::Debug for ChatCompletionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { model, stream, messages, extra } = self;
        f.debug_struct("ChatCompletionRequest")
            .field("model", model)
            .field("stream", stream)
            .field("messages_len", &messages.len())
            .field("extra_len", &extra.len())
            .finish_non_exhaustive()
    }
}

/// SMA-760: shows `model`, the flags and the presence of each content field, never the content.
impl std::fmt::Debug for ResponsesRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            model,
            input,
            stream,
            background,
            previous_response_id,
            conversation,
            prompt,
            extra,
        } = self;
        f.debug_struct("ResponsesRequest")
            .field("model", model)
            .field("stream", stream)
            .field("background", background)
            .field("has_input", &input.is_some())
            .field("has_previous_response_id", &previous_response_id.is_some())
            .field("has_conversation", &conversation.is_some())
            .field("has_prompt", &prompt.is_some())
            .field("extra_len", &extra.len())
            .finish_non_exhaustive()
    }
}

/// SMA-760: shows `model` and the sizes, never the message or extra content.
impl std::fmt::Debug for MessagesRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { model, messages, stream, extra } = self;
        f.debug_struct("MessagesRequest")
            .field("model", model)
            .field("stream", stream)
            .field("messages_len", &messages.len())
            .field("extra_len", &extra.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CANARY: &str = "CANARY-7f3a";

    #[test]
    fn debug_hides_chat_completion_request_content() {
        let raw = json!({"model":"gpt-x","stream":true,"messages":[{"role":"user","content":CANARY},{"role":"user","content":CANARY}],"tools":[{"name":CANARY}]});
        let req: ChatCompletionRequest = serde_json::from_value(raw).expect("parses");
        assert_eq!(format!("{req:?}"), r#"ChatCompletionRequest { model: "gpt-x", stream: true, messages_len: 2, extra_len: 1, .. }"#);
        assert!(!format!("{req:#?}").contains(CANARY));
    }

    #[test]
    fn debug_hides_responses_request_content() {
        let raw = json!({"model":"gpt-x","input":CANARY,"previous_response_id":CANARY,"conversation":CANARY,"prompt":{"id":CANARY},"tools":[CANARY]});
        let req: ResponsesRequest = serde_json::from_value(raw).expect("parses");
        assert_eq!(
            format!("{req:?}"),
            r#"ResponsesRequest { model: Some("gpt-x"), stream: None, background: None, has_input: true, has_previous_response_id: true, has_conversation: true, has_prompt: true, extra_len: 1, .. }"#
        );
        assert!(!format!("{req:#?}").contains(CANARY));
        let bare: ResponsesRequest = serde_json::from_value(json!({"model":"gpt-x","input":CANARY})).expect("parses");
        assert_eq!(
            format!("{bare:?}"),
            r#"ResponsesRequest { model: Some("gpt-x"), stream: None, background: None, has_input: true, has_previous_response_id: false, has_conversation: false, has_prompt: false, extra_len: 0, .. }"#
        );
    }

    #[test]
    fn debug_hides_messages_request_content() {
        let raw = json!({"model":"claude-x","stream":true,"messages":[{"role":"user","content":CANARY}],"system":CANARY});
        let req: MessagesRequest = serde_json::from_value(raw).expect("parses");
        assert_eq!(format!("{req:?}"), r#"MessagesRequest { model: "claude-x", stream: Some(true), messages_len: 1, extra_len: 1, .. }"#);
        assert!(!format!("{req:#?}").contains(CANARY));
    }

    /// SMA-750 § 8: `model` and `messages` are required, `stream` is optional, and the other
    /// fields land in `extra`.
    #[test]
    fn a_messages_request_reads_its_three_fields() {
        let raw = json!({"model":"claude-x","max_tokens":5,"messages":[{"role":"user","content":"hi"}],"stream":null,"system":"s"});
        let req: MessagesRequest = serde_json::from_value(raw).expect("a valid request parses");
        assert_eq!((req.model.as_str(), req.messages.len(), req.stream), ("claude-x", 1, None));
        assert_eq!(req.extra.get("max_tokens"), Some(&json!(5)));
        assert!(!req.extra.contains_key("model") && !req.extra.contains_key("stream"));
        for missing in [json!({"messages":[]}), json!({"model":"m"})] {
            assert!(serde_json::from_value::<MessagesRequest>(missing.clone()).is_err(), "{missing}");
        }
    }

    #[test]
    fn parses_core_fields_and_captures_unknowns_in_extra() {
        // A realistic request carrying `model`/`stream`/`messages` plus several unmodelled
        // top-level fields — the exact shape a caller's OpenAI SDK emits.
        let raw = json!({
            "model": "gpt-4o-mini",
            "stream": true,
            "messages": [{ "role": "user", "content": "hi" }],
            "temperature": 0.7,
            "top_p": 0.9,
            "tools": [{ "type": "function", "function": { "name": "f" } }],
            "response_format": { "type": "json_object" }
        });

        let req: ChatCompletionRequest = serde_json::from_value(raw).expect("valid request parses");

        assert_eq!(req.model, "gpt-4o-mini");
        assert!(req.stream);
        assert_eq!(req.messages.len(), 1);

        // Every unknown top-level field landed in `extra` — and NOTHING that was named leaked
        // into it.
        assert_eq!(req.extra.get("temperature"), Some(&json!(0.7)));
        assert_eq!(req.extra.get("top_p"), Some(&json!(0.9)));
        assert_eq!(req.extra.get("tools"), Some(&json!([{ "type": "function", "function": { "name": "f" } }])));
        assert_eq!(req.extra.get("response_format"), Some(&json!({ "type": "json_object" })));
        assert!(!req.extra.contains_key("model"), "named fields must not bleed into `extra`");
        assert!(!req.extra.contains_key("stream"));
        assert!(!req.extra.contains_key("messages"));
    }

    #[test]
    fn round_trip_preserves_the_extra_fields_losslessly() {
        let raw = json!({
            "model": "gpt-4o",
            "messages": [{ "role": "system", "content": "be terse" }],
            "temperature": 0.2,
            "seed": 42,
            "metadata": { "team": "a", "nested": { "k": "v" } }
        });

        let req: ChatCompletionRequest = serde_json::from_value(raw.clone()).expect("valid request parses");
        let reserialized = serde_json::to_value(&req).expect("re-serializes");

        // The extra fields survive the round-trip byte-for-value (order-independent JSON equality).
        assert_eq!(reserialized.get("temperature"), Some(&json!(0.2)));
        assert_eq!(reserialized.get("seed"), Some(&json!(42)));
        assert_eq!(reserialized.get("metadata"), Some(&json!({ "team": "a", "nested": { "k": "v" } })));
        // Core fields survive too, at the top level (flatten does not nest them).
        assert_eq!(reserialized.get("model"), Some(&json!("gpt-4o")));
        assert_eq!(reserialized.get("messages"), raw.get("messages"));
    }

    #[test]
    fn stream_defaults_to_false_when_absent() {
        let raw = json!({
            "model": "gpt-4o",
            "messages": []
        });
        let req: ChatCompletionRequest = serde_json::from_value(raw).expect("valid request parses");
        assert!(!req.stream, "`stream` must default to false when the field is absent");
    }

    /// SMA-769: an explicit `null` reads as `None`, and the unnamed fields land in `extra`.
    #[test]
    fn a_responses_request_reads_null_as_absent() {
        let raw = json!({
            "model": "gpt-6",
            "input": "hi",
            "stream": true,
            "background": null,
            "previous_response_id": null,
            "conversation": null,
            "prompt": null,
            "store": true
        });
        let req: ResponsesRequest = serde_json::from_value(raw).expect("a valid request parses");
        assert_eq!(req.model.as_deref(), Some("gpt-6"));
        assert_eq!(req.input, Some(json!("hi")));
        assert_eq!(req.stream, Some(true));
        assert!(req.background.is_none() && req.previous_response_id.is_none() && req.conversation.is_none() && req.prompt.is_none());
        assert_eq!(req.extra.get("store"), Some(&json!(true)));
        assert!(!req.extra.contains_key("prompt"), "named fields must not bleed into `extra`");
        let empty: ResponsesRequest = serde_json::from_value(json!({})).expect("every field is optional");
        assert!(empty.model.is_none() && empty.input.is_none() && empty.stream.is_none());
    }
}
