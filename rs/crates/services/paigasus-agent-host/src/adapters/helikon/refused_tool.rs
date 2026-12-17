// SPDX-License-Identifier: Apache-2.0

//! The tool that the flush turn offers in place of every tool but `memory` (spec §6.4).
//!
//! The flush request must carry the same tool array as the run request, byte for byte, so that the
//! prompt cache of the tools stays valid. So the flush turn keeps each tool definition and changes
//! what a call does: it only answers with the refusal text.

use async_trait::async_trait;
use paigasus_helikon::core::{ProviderToolType, Tool, ToolContext, ToolEffect, ToolError, ToolOutput};
use serde_json::Value;

/// A tool with the definition of another tool. Every call returns `Ok` with the message of the
/// tool: `FLUSH_REFUSAL` for the flush turn, `SANDBOX_UNAVAILABLE` for a `Bash` tool with no sandbox.
///
/// The answer is `Ok`, not an `Err`. `ToolError::Denied` is not recoverable, so a denial could end
/// the flush turn, and the model would get no chance to call `memory` after it.
pub struct RefusedTool {
    name: String,
    description: String,
    schema: Value,
    output_schema: Option<Value>,
    effect: ToolEffect,
    provider_types: Vec<ProviderToolType>,
    message: &'static str,
}

impl RefusedTool {
    /// Copy the name, the description, the schemas, the effect and the provider types of `inner`.
    /// Every call answers `message`. A wrapper must forward `provider_types`: the request
    /// serializes it.
    #[must_use]
    pub fn like<Ctx: Send + Sync + 'static>(inner: &dyn Tool<Ctx>, message: &'static str) -> Self {
        Self {
            name: inner.name().to_owned(),
            description: inner.description().to_owned(),
            schema: inner.schema().clone(),
            output_schema: inner.output_schema().cloned(),
            effect: inner.effect(),
            provider_types: inner.provider_types().to_vec(),
            message,
        }
    }
}

#[async_trait]
impl<Ctx: Send + Sync + 'static> Tool<Ctx> for RefusedTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn schema(&self) -> &Value {
        &self.schema
    }

    fn output_schema(&self) -> Option<&Value> {
        self.output_schema.as_ref()
    }

    fn effect(&self) -> ToolEffect {
        self.effect
    }

    fn provider_types(&self) -> &[ProviderToolType] {
        &self.provider_types
    }

    async fn invoke(&self, _ctx: &ToolContext<Ctx>, _args: Value) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::new(Value::String(self.message.to_owned())))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use paigasus_agent_host_core::compaction::FLUSH_REFUSAL;
    use paigasus_helikon::core::{
        AgentInput, CancellationToken, ContentPart, HookRegistry, Item, LlmAgent, MemorySession, ProviderToolType, RunConfig, RunContext, Runner, Session, SessionEvent, Tool, ToolContext, ToolEffect,
        ToolError, ToolOutput, TracerHandle,
    };
    use paigasus_helikon::runtime_tokio::TokioRunner;
    use serde_json::{Value, json};

    use super::RefusedTool;
    use crate::adapters::helikon::model_registry::SharedModel;
    use crate::adapters::helikon::scripted::ScriptedModel;

    /// A tool with every field set, and a counter of its calls.
    struct Probe {
        schema: Value,
        output_schema: Value,
        provider_types: Vec<ProviderToolType>,
        calls: Arc<AtomicUsize>,
    }

    impl Probe {
        fn new() -> Self {
            Self {
                schema: json!({"type": "object", "properties": {"b": {"type": "integer"}, "a": {"type": "string"}}, "required": ["a"]}),
                output_schema: json!({"type": "string"}),
                provider_types: vec![ProviderToolType::new("anthropic", "probe_20260101")],
                calls: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    #[async_trait]
    impl Tool<()> for Probe {
        fn name(&self) -> &str {
            "probe"
        }
        fn description(&self) -> &str {
            "A probe tool."
        }
        fn schema(&self) -> &Value {
            &self.schema
        }
        fn output_schema(&self) -> Option<&Value> {
            Some(&self.output_schema)
        }
        fn effect(&self) -> ToolEffect {
            ToolEffect::ReadOnly
        }
        fn provider_types(&self) -> &[ProviderToolType] {
            &self.provider_types
        }
        async fn invoke(&self, _ctx: &ToolContext<()>, _args: Value) -> Result<ToolOutput, ToolError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::new(Value::String("ran".to_owned())))
        }
    }

    fn context() -> ToolContext<()> {
        ToolContext::new(Arc::new(()), TracerHandle::default(), CancellationToken::new(), 0, 3)
    }

    #[test]
    fn a_refused_tool_keeps_the_name_and_schema() {
        let inner = Probe::new();
        let refused = RefusedTool::like::<()>(&inner, FLUSH_REFUSAL);
        let refused: &dyn Tool<()> = &refused;
        assert_eq!(refused.name(), "probe");
        assert_eq!(refused.description(), "A probe tool.");
        assert_eq!(serde_json::to_vec(refused.schema()).expect("json"), serde_json::to_vec(&inner.schema).expect("json"));
        assert_eq!(refused.output_schema(), Some(&inner.output_schema));
        assert_eq!(refused.effect(), ToolEffect::ReadOnly);
        assert_eq!(refused.provider_types(), inner.provider_types.as_slice());
    }

    #[tokio::test]
    async fn a_refused_tool_answers_its_own_message() {
        let inner = Probe::new();
        let refused = RefusedTool::like::<()>(&inner, "a message that is not the flush text");
        let out = Tool::<()>::invoke(&refused, &context(), json!({"a": "x"})).await.expect("the refusal is an Ok answer");
        assert_eq!(out.content, Value::String("a message that is not the flush text".to_owned()));
        assert_ne!(out.content, Value::String(FLUSH_REFUSAL.to_owned()));
        assert_eq!(inner.calls.load(Ordering::SeqCst), 0, "the inner tool did not run");
    }

    #[tokio::test]
    async fn a_refused_tool_answers_the_refusal_text() {
        let inner = Probe::new();
        let refused = RefusedTool::like::<()>(&inner, FLUSH_REFUSAL);
        let out = Tool::<()>::invoke(&refused, &context(), json!({"a": "x"})).await.expect("the refusal is an Ok answer");
        assert_eq!(out.content, Value::String(FLUSH_REFUSAL.to_owned()));
        assert_eq!(inner.calls.load(Ordering::SeqCst), 0, "the inner tool did not run");
    }

    /// The run loop, not only `invoke`: a scripted model calls the refused tool, and the tool
    /// result that the model would read is the refusal text. The inner tool does not run.
    #[tokio::test]
    async fn a_run_that_calls_a_refused_tool_reads_the_refusal_text() {
        let inner = Probe::new();
        let calls = inner.calls.clone();
        let model = SharedModel::new(ScriptedModel::new(vec![vec![("call-1".to_owned(), "probe".to_owned(), json!({"a": "x"}))]]));
        let agent = LlmAgent::builder::<()>()
            .name("flush")
            .model(model)
            .instructions("i")
            .tool(RefusedTool::like::<()>(&inner, FLUSH_REFUSAL))
            .build();
        let session = Arc::new(MemorySession::new());
        let ctx = RunContext::new(
            Arc::new(()),
            session.clone() as Arc<dyn Session>,
            HookRegistry::new(),
            TracerHandle::default(),
            CancellationToken::new(),
        )
        .with_deferred_tool_calls(false);
        let mut input = AgentInput::new();
        input.messages = vec![Item::UserMessage {
            content: vec![ContentPart::Text { text: "go".to_owned() }],
        }];
        let result = TokioRunner.run(&agent, ctx, input, RunConfig::new()).await.expect("the run finishes");
        assert_eq!(result.final_output, "done");
        let events = session.events(None).await.expect("events");
        let returned: Vec<&Vec<ContentPart>> = events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::ToolReturned { content, .. } => Some(content),
                _ => None,
            })
            .collect();
        assert_eq!(returned.len(), 1, "{events:?}");
        let text: String = returned[0]
            .iter()
            .map(|p| match p {
                ContentPart::Text { text } => text.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(text, FLUSH_REFUSAL);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the inner tool did not run");
    }
}
