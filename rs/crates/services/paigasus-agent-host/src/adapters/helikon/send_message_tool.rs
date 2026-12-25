// SPDX-License-Identifier: Apache-2.0

//! The Helikon `send_message` tool. It queues a message in the outbox workspace of the run. The
//! run commit writes the queued messages. The tool delivers nothing.

use std::sync::Arc;

use async_trait::async_trait;
use jiff::Timestamp;
use paigasus_agent_host_core::outbox::workspace::{BODY_MAX_BYTES, OutboxWorkspace, SEND_MESSAGE_TOOL_NAME, SUBJECT_MAX_CHARS};
use paigasus_agent_host_core::permission::RiskTier;
use paigasus_helikon::core::{Tool, ToolContext, ToolEffect, ToolError, ToolOutput};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::permissions::TieredTool;

/// The text of a successful call. The model must not say that the message arrived.
pub const SEND_MESSAGE_QUEUED_TEXT: &str = "The message is queued for delivery. It is not delivered yet.";

/// The last sentence of the description. The model can then tell the user that the org policy
/// blocks the tool (spec §5.2).
pub const SEND_MESSAGE_POLICY_HINT: &str = "If this tool is refused, the policy of the org blocks it.";

/// The Helikon `send_message` tool over the outbox workspace of the run.
#[derive(Clone)]
pub struct SendMessageTool {
    outbox: Arc<Mutex<OutboxWorkspace>>,
    description: Arc<str>,
    schema: Arc<Value>,
}

impl SendMessageTool {
    /// Build the tool over the outbox workspace of the run.
    #[must_use]
    pub fn new(outbox: Arc<Mutex<OutboxWorkspace>>) -> Self {
        let description = format!(
            "Queue a message for the principal of this agent. The host delivers it later through the \
             delivery channel that the principal set. The result says that the message is queued. It does \
             not say that the message is delivered. The body is at most {BODY_MAX_BYTES} bytes. The subject \
             is optional, one line, at most {SUBJECT_MAX_CHARS} characters. You cannot choose the recipient. \
             {SEND_MESSAGE_POLICY_HINT}"
        );
        let schema = json!({
            "type": "object",
            "properties": {
                "body": {"type": "string", "description": "The text of the message."},
                "subject": {"type": ["string", "null"], "description": "A short subject on one line."}
            },
            "required": ["body"],
            "additionalProperties": false
        });
        SendMessageTool {
            outbox,
            description: description.into(),
            schema: Arc::new(schema),
        }
    }
}

/// `send_message` leaves the agent host, so it is an external write.
impl TieredTool for SendMessageTool {
    fn risk_tier(&self) -> RiskTier {
        RiskTier::ExternalWrite
    }
}

/// Read `body` and `subject`, or say why the arguments are wrong.
fn parse_args(args: Value) -> Result<(String, Option<String>), String> {
    let Value::Object(map) = args else {
        return Err("The arguments must be an object with a body and an optional subject. The message was not queued.".to_owned());
    };
    if let Some(key) = map.keys().find(|k| !matches!(k.as_str(), "body" | "subject")) {
        return Err(format!("The argument \"{key}\" is not known. Use only body and subject. The message was not queued."));
    }
    // A JSON null is an absent argument. A strict OpenAI model sends `null` for an argument that
    // it does not use.
    let arg = |key: &str| map.get(key).filter(|v| !v.is_null());
    let body = match arg("body") {
        Some(Value::String(body)) => body.clone(),
        Some(_) => return Err("The body must be a string. The message was not queued.".to_owned()),
        None => return Err("The body is missing. The message was not queued.".to_owned()),
    };
    let subject = match arg("subject") {
        None => None,
        Some(Value::String(subject)) => Some(subject.clone()),
        Some(_) => return Err("The subject must be a string. The message was not queued.".to_owned()),
    };
    Ok((body, subject))
}

#[async_trait]
impl<Ctx: Send + Sync + 'static> Tool<Ctx> for SendMessageTool {
    fn name(&self) -> &str {
        SEND_MESSAGE_TOOL_NAME
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn schema(&self) -> &Value {
        &self.schema
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Write
    }

    async fn invoke(&self, _ctx: &ToolContext<Ctx>, args: Value) -> Result<ToolOutput, ToolError> {
        let text = match parse_args(args) {
            Ok((body, subject)) => match self.outbox.lock().await.queue(subject, body, Timestamp::now()) {
                Ok(_) => SEND_MESSAGE_QUEUED_TEXT.to_owned(),
                Err(refusal) => refusal.model_text(),
            },
            Err(text) => text,
        };
        Ok(ToolOutput::new(Value::String(text)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use paigasus_agent_host_core::outbox::workspace::{NO_CHANNEL_TEXT, OutboxWorkspace};
    use paigasus_agent_host_core::permission::RiskTier;
    use paigasus_agent_host_core::timer::fake::SeqIds;
    use paigasus_helikon::core::{CancellationToken, Tool, ToolContext, ToolEffect, TracerHandle};
    use serde_json::{Value, json};
    use tokio::sync::Mutex;

    use super::{SEND_MESSAGE_POLICY_HINT, SEND_MESSAGE_QUEUED_TEXT, SendMessageTool};
    use crate::adapters::helikon::permissions::TieredTool;

    fn tool_with(limit: u32, has_channel: bool) -> (SendMessageTool, Arc<Mutex<OutboxWorkspace>>) {
        let outbox = Arc::new(Mutex::new(OutboxWorkspace::new(limit, has_channel, Arc::new(SeqIds::default()))));
        (SendMessageTool::new(outbox.clone()), outbox)
    }

    fn tool() -> SendMessageTool {
        tool_with(5, true).0
    }

    fn ctx() -> ToolContext<()> {
        ToolContext::new(Arc::new(()), TracerHandle::default(), CancellationToken::new(), 0, 3)
    }

    async fn call(t: &SendMessageTool, args: Value) -> String {
        let out = Tool::<()>::invoke(t, &ctx(), args).await.expect("every outcome is Ok");
        match out.content {
            Value::String(s) => s,
            other => panic!("the output is not a string: {other}"),
        }
    }

    #[test]
    fn the_tier_is_external_write_and_the_effect_is_write() {
        let t = tool();
        assert_eq!(t.risk_tier(), RiskTier::ExternalWrite);
        assert_eq!(Tool::<()>::effect(&t), ToolEffect::Write);
    }

    #[test]
    fn the_schema_is_flat_and_the_description_has_the_policy_hint() {
        let t = tool();
        let schema = Tool::<()>::schema(&t);
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["body"]));
        assert_eq!(schema["additionalProperties"], json!(false));
        assert!(schema["properties"].get("body").is_some() && schema["properties"].get("subject").is_some());
        assert_eq!(Tool::<()>::name(&t), "send_message");
        assert!(Tool::<()>::description(&t).ends_with(SEND_MESSAGE_POLICY_HINT));
    }

    #[tokio::test]
    async fn a_call_queues_and_says_queued_not_delivered() {
        let (t, ob) = tool_with(5, true);
        assert_eq!(call(&t, json!({"body": "hi", "subject": "s"})).await, SEND_MESSAGE_QUEUED_TEXT);
        assert_eq!(ob.lock().await.len(), 1);
    }

    /// A strict OpenAI model sends every argument, with `null` for an argument that it does not
    /// use.
    #[tokio::test]
    async fn a_null_subject_is_no_subject() {
        let (t, ob) = tool_with(5, true);
        assert_eq!(call(&t, json!({"body": "hi", "subject": null})).await, SEND_MESSAGE_QUEUED_TEXT);
        let queued = ob.lock().await.take();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].subject, None);
        let missing = call(&t, json!({"body": null, "subject": null})).await;
        assert!(missing.contains("The body is missing"), "{missing}");
    }

    #[tokio::test]
    async fn unknown_and_bad_arguments_are_refused() {
        let (t, ob) = tool_with(5, true);
        for args in [
            json!({"body": "b", "to": "x@y"}),
            json!({"subject": "s"}),
            json!({"body": 3}),
            json!({"body": "b", "urgent": true}),
            json!({"body": "b", "subject": 4}),
            json!("body"),
        ] {
            assert_ne!(call(&t, args.clone()).await, SEND_MESSAGE_QUEUED_TEXT, "{args}");
        }
        assert_eq!(ob.lock().await.len(), 0);
    }

    #[tokio::test]
    async fn a_multi_line_subject_is_refused() {
        let (t, ob) = tool_with(5, true);
        let out = call(&t, json!({"body": "b", "subject": "Report\r\nBcc: x@evil.test"})).await;
        assert_ne!(out, SEND_MESSAGE_QUEUED_TEXT);
        assert!(out.contains("one line"), "{out}");
        assert_eq!(ob.lock().await.len(), 0);
    }

    #[tokio::test]
    async fn a_unicode_line_separator_in_the_subject_is_refused() {
        let (t, ob) = tool_with(5, true);
        let out = call(&t, json!({"body": "b", "subject": "Report\u{2028}Bcc: x@evil.test"})).await;
        assert!(out.contains("one line"), "{out}");
        assert_eq!(ob.lock().await.len(), 0);
    }

    #[tokio::test]
    async fn no_channel_gives_the_refusal_text() {
        let (t, ob) = tool_with(5, false);
        assert_eq!(call(&t, json!({"body": "b"})).await, NO_CHANNEL_TEXT);
        assert_eq!(ob.lock().await.len(), 0);
    }

    #[tokio::test]
    async fn the_sixth_call_is_a_text_not_an_error() {
        let (t, ob) = tool_with(5, true);
        for i in 0..5 {
            assert_eq!(call(&t, json!({"body": format!("m{i}")})).await, SEND_MESSAGE_QUEUED_TEXT);
        }
        let sixth = call(&t, json!({"body": "m5"})).await;
        assert_ne!(sixth, SEND_MESSAGE_QUEUED_TEXT);
        assert!(sixth.contains('5'), "{sixth}");
        assert_eq!(ob.lock().await.len(), 5);
    }
}
