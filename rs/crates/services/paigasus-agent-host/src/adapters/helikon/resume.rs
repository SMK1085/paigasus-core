// SPDX-License-Identifier: Apache-2.0

//! The resume of a deferred thread (spec §6.11): the resume input and the tool wrapper.
//!
//! A resuming run gives Helikon one resolution for each row of the deferred turn. Helikon runs
//! the approved calls and writes the results of all calls before any new input (ADR (g)).
//!
//! The tool wrapper (C54). Helikon calls `Tool::invoke(ctx, args)` with no call id. So the worker
//! wraps each tool of a resuming run, and the wrapper records the pair `(tool, hash of args)` of
//! each real invoke in a per-run multiset before it calls the tool. At the run commit, an
//! `executing` row of this run whose pair is in the multiset gets `executed`, and it removes one
//! entry. Any other `executing` row of this run gets `refused`: the re-check of Helikon denied it.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use paigasus_agent_host_core::deferral::ArgsHash;
use paigasus_agent_host_core::deferral::plan::ResumeResolution;
use paigasus_agent_host_core::ids::DeferralId;
use paigasus_helikon::core::{AgentInput, ProviderToolType, Tool, ToolContext, ToolEffect, ToolError, ToolOutput, ToolResolution};
use serde_json::Value;

use super::runner::user_message;
use crate::adapters::approvals::hash::args_hash;
use crate::application::worker::ports::UserTurn;

/// The real invokes of the tools of one resuming run, as `(tool, hash of args)` pairs (C54).
#[derive(Default)]
pub struct InvokeLog {
    seen: Mutex<Vec<(String, ArgsHash)>>,
}

impl InvokeLog {
    /// A log with no invoke.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one real invoke of `tool` with the args hash `hash`.
    fn record(&self, tool: &str, hash: ArgsHash) {
        self.lock().push((tool.to_owned(), hash));
    }

    /// True when the log holds the pair `(tool, hash)`. It then removes one entry, so one invoke
    /// covers one row only.
    pub fn take_one(&self, tool: &str, hash: &ArgsHash) -> bool {
        let mut seen = self.lock();
        match seen.iter().position(|(t, h)| t == tool && h == hash) {
            Some(at) => {
                seen.swap_remove(at);
                true
            }
            None => false,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(String, ArgsHash)>> {
        // A push or a remove cannot leave the list half changed, so a poisoned lock is usable.
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::fmt::Debug for InvokeLog {
    // The tool names and the hashes stay out of `Debug` output: only their count.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InvokeLog").field("invokes", &self.lock().len()).finish()
    }
}

/// A tool that records each real invoke in an [`InvokeLog`], then calls the tool it wraps. It
/// forwards every other method, so the tool array of the request does not change.
struct LoggedTool<Ctx> {
    inner: Arc<dyn Tool<Ctx>>,
    log: Arc<InvokeLog>,
}

#[async_trait]
impl<Ctx: Send + Sync + 'static> Tool<Ctx> for LoggedTool<Ctx> {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn schema(&self) -> &Value {
        self.inner.schema()
    }

    fn output_schema(&self) -> Option<&Value> {
        self.inner.output_schema()
    }

    fn effect(&self) -> ToolEffect {
        self.inner.effect()
    }

    fn provider_types(&self) -> &[ProviderToolType] {
        self.inner.provider_types()
    }

    async fn invoke(&self, ctx: &ToolContext<Ctx>, args: Value) -> Result<ToolOutput, ToolError> {
        self.log.record(self.inner.name(), args_hash(&args));
        self.inner.invoke(ctx, args).await
    }
}

/// Wrap each tool of a resuming run in a tool that records its real invokes in `log` (C54).
#[must_use]
pub fn wrap_tools<Ctx: Send + Sync + 'static>(tools: Vec<Arc<dyn Tool<Ctx>>>, log: Arc<InvokeLog>) -> Vec<Arc<dyn Tool<Ctx>>> {
    tools.into_iter().map(|inner| Arc::new(LoggedTool { inner, log: Arc::clone(&log) }) as Arc<dyn Tool<Ctx>>).collect()
}

/// The input of a resuming run: one resolution for each row of the deferred turn, and the user
/// turn when the run has rendered events (superseding or unparked events).
///
/// With no user turn, the input has no user message and no memory block (C55): a user message
/// with only the memory part would be stored as a `user_message` with empty content. The model
/// continues from the session, which holds the earlier turn already.
#[must_use]
pub fn resume_input(resolutions: &[(DeferralId, ResumeResolution)], turn: Option<UserTurn>) -> AgentInput {
    let mut input = resolutions.iter().fold(AgentInput::new(), |input, (id, resolution)| {
        let resolution = match resolution {
            ResumeResolution::Approved => ToolResolution::Approved,
            ResumeResolution::Denied(reason) => ToolResolution::Denied { reason: (*reason).to_owned() },
        };
        input.with_resolution(id.as_str(), resolution)
    });
    input.messages = turn.map(user_message).into_iter().collect();
    input
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use paigasus_agent_host_core::deferral::plan::{APPROVAL_EXPIRED, DENIED_BY_APPROVER};
    use paigasus_helikon::core::{CancellationToken, ContentPart, HookRegistry, Item, LlmAgent, MemorySession, RunConfig, RunContext, Runner, Session, TracerHandle};
    use paigasus_helikon::runtime_tokio::TokioRunner;
    use serde_json::json;

    use super::*;
    use crate::adapters::helikon::model_registry::SharedModel;
    use crate::adapters::helikon::scripted::ScriptedModel;

    fn hash(v: &Value) -> ArgsHash {
        args_hash(v)
    }

    fn d(s: &str) -> DeferralId {
        DeferralId::parse(s).unwrap()
    }

    #[test]
    fn take_one_finds_a_pair_once() {
        let log = InvokeLog::new();
        let args = json!({"to": "a@example.test"});
        log.record("send", hash(&args));
        assert!(!log.take_one("other", &hash(&args)), "another tool");
        assert!(!log.take_one("send", &hash(&json!({"to": "b@example.test"}))), "other args");
        assert!(log.take_one("send", &hash(&args)));
        assert!(!log.take_one("send", &hash(&args)), "one invoke covers one row");
    }

    #[test]
    fn two_invokes_of_one_pair_cover_two_rows() {
        let log = InvokeLog::new();
        let args = json!({"n": 1});
        log.record("send", hash(&args));
        log.record("send", hash(&args));
        assert!(log.take_one("send", &hash(&args)));
        assert!(log.take_one("send", &hash(&args)));
        assert!(!log.take_one("send", &hash(&args)));
    }

    /// The redaction rule: the `Debug` output holds no tool name and no hash.
    #[test]
    fn the_debug_output_holds_no_args() {
        let log = InvokeLog::new();
        let args = json!({"secret": "SECRET-MARK"});
        log.record("send_secret_tool", hash(&args));
        let shown = format!("{log:?}");
        assert_eq!(shown, "InvokeLog { invokes: 1 }");
        assert!(!shown.contains("SECRET-MARK") && !shown.contains("send_secret_tool"));
    }

    #[test]
    fn the_input_holds_one_resolution_per_row_in_order() {
        let input = resume_input(
            &[
                (d("d1"), ResumeResolution::Approved),
                (d("d2"), ResumeResolution::Denied(DENIED_BY_APPROVER)),
                (d("d3"), ResumeResolution::Denied(APPROVAL_EXPIRED)),
            ],
            None,
        );
        assert_eq!(
            input.resolutions(),
            [
                ("d1".to_owned(), ToolResolution::Approved),
                (
                    "d2".to_owned(),
                    ToolResolution::Denied {
                        reason: DENIED_BY_APPROVER.to_owned()
                    }
                ),
                ("d3".to_owned(), ToolResolution::Denied { reason: APPROVAL_EXPIRED.to_owned() }),
            ]
        );
    }

    /// C55: with no rendered event the input has no user message, so no memory block either.
    #[test]
    fn no_rendered_event_sends_no_user_message() {
        let input = resume_input(&[(d("d1"), ResumeResolution::Approved)], None);
        assert!(input.messages.is_empty());
    }

    #[test]
    fn rendered_events_go_with_the_memory_block() {
        let turn = UserTurn {
            memory: Some("MEMORY".to_owned()),
            events: "EVENTS".to_owned(),
        };
        let input = resume_input(&[(d("d1"), ResumeResolution::Approved)], Some(turn));
        assert_eq!(input.messages.len(), 1);
        let Item::UserMessage { content } = &input.messages[0] else { panic!("a user message") };
        let texts: Vec<&str> = content
            .iter()
            .map(|p| match p {
                ContentPart::Text { text } => text.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(texts, ["MEMORY", "EVENTS"]);
    }

    /// A probe tool that counts its calls.
    struct Probe(Arc<AtomicUsize>);

    #[async_trait]
    impl Tool<()> for Probe {
        fn name(&self) -> &str {
            "probe"
        }
        fn description(&self) -> &str {
            "A probe tool."
        }
        fn schema(&self) -> &Value {
            static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
            SCHEMA.get_or_init(|| json!({"type": "object"}))
        }
        fn effect(&self) -> ToolEffect {
            ToolEffect::ReadOnly
        }
        async fn invoke(&self, _ctx: &ToolContext<()>, _args: Value) -> Result<ToolOutput, ToolError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::new(json!("ok")))
        }
    }

    /// The wrapper keeps the definition of the tool, calls it, and records the invoke.
    #[tokio::test]
    async fn the_wrapper_records_a_real_invoke_and_calls_the_tool() {
        let calls = Arc::new(AtomicUsize::new(0));
        let log = Arc::new(InvokeLog::new());
        let tools = wrap_tools::<()>(vec![Arc::new(Probe(Arc::clone(&calls)))], Arc::clone(&log));
        assert_eq!((tools[0].name(), tools[0].description(), tools[0].effect()), ("probe", "A probe tool.", ToolEffect::ReadOnly));
        let args = json!({"x": 1});
        let model = ScriptedModel::new(vec![vec![("c1".to_owned(), "probe".to_owned(), args.clone())]]);
        let mut agent = LlmAgent::builder::<()>().name("a").model(SharedModel::new(model)).build();
        agent.tools = tools;
        let session: Arc<dyn Session> = Arc::new(MemorySession::new());
        let ctx = RunContext::new(Arc::new(()), session, HookRegistry::new(), TracerHandle::default(), CancellationToken::new()).with_deferred_tool_calls(false);
        let mut input = AgentInput::new();
        input.messages = vec![Item::UserMessage {
            content: vec![ContentPart::Text { text: "go".to_owned() }],
        }];
        TokioRunner.run(&agent, ctx, input, RunConfig::new()).await.expect("the run");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the tool ran");
        assert!(log.take_one("probe", &hash(&args)), "the invoke is in the log");
    }
}
