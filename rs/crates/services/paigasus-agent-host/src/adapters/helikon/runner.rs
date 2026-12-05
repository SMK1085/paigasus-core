// SPDX-License-Identifier: Apache-2.0

//! `HelikonAgentRunner`: the `AgentRunner` port over `TokioRunner` (spec §6.5).

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use paigasus_agent_host_core::compaction::FLUSH_REQUEST;
use paigasus_agent_host_core::run::{RunUsage, SessionRow, replace_nul};
use paigasus_helikon::core::{AgentInput, ContentPart, HookRegistry, Item, RunConfig, RunContext, Runner, Session, SessionError, SessionEvent, ToolDef, TracerHandle};
use paigasus_helikon::runtime_tokio::TokioRunner;
use sea_orm::DatabaseConnection;
use tokio_util::sync::CancellationToken;

use super::call_recorder::CallRecorder;
use super::classify::{classify, flush_end, last_call_usage};
use super::context_metrics::{OverheadWarnings, UsagePhase, check_overhead, estimate_overhead, record_usage};
use super::model_registry::{ModelRegistry, SharedModel};
use super::session::{PgRunSession, to_session_row};
use super::{build_agent, build_flush_agent};
use crate::application::worker::ports::{AgentRunner, FlushEnd, FlushSpec, RunEnd, RunOutput, RunSpec, UserTurn};

/// The error text when the registry does not hold the model of the agent.
pub const MODEL_NOT_REGISTERED: &str = "the model of the agent is not registered";

/// Runs one agent turn through Helikon, with a `PgRunSession` on the thread of the run.
pub struct HelikonAgentRunner {
    db: DatabaseConnection,
    models: Arc<ModelRegistry>,
    overhead: OverheadWarnings,
}

impl HelikonAgentRunner {
    #[must_use]
    pub fn new(db: DatabaseConnection, models: Arc<ModelRegistry>) -> Self {
        Self {
            db,
            models,
            overhead: OverheadWarnings::default(),
        }
    }
}

/// The user turn as one user message: the memory text (when present), then the events.
fn user_message(turn: UserTurn) -> Item {
    let mut content = Vec::with_capacity(2);
    if let Some(memory) = turn.memory {
        content.push(ContentPart::Text { text: memory });
    }
    content.push(ContentPart::Text { text: turn.events });
    Item::UserMessage { content }
}

#[async_trait]
impl AgentRunner for HelikonAgentRunner {
    async fn run(&self, spec: RunSpec) -> RunOutput {
        let Some(model) = self.models.model(&spec.agent.model_id) else {
            return RunOutput::of_end(RunEnd::Transient {
                error: MODEL_NOT_REGISTERED.to_owned(),
                retry_after: None,
            });
        };
        // The session reads the committed events here, before the run, so that the cache hint
        // knows where the stored history ends. The run reuses the same read. The read can wait on
        // a lock, so a cancel of the run (a shutdown or a lost lease) stops it (F6).
        let session = Arc::new(PgRunSession::new(self.db.clone(), spec.thread, spec.fresh_thread));
        let Some(read) = read_or_cancel(&session, &spec.cancel).await else {
            return RunOutput::of_end(RunEnd::Cancelled);
        };
        let history_len = match read {
            Ok(n) => n,
            Err(e) => {
                return RunOutput::of_end(RunEnd::Transient {
                    error: replace_nul(&format!("the session of the thread cannot be read: {e}")),
                    retry_after: None,
                });
            }
        };
        let limits = self.models.limits(&spec.agent.model_id);
        // One recorder for this run only: its record cannot reach another run (M8).
        let recorder = CallRecorder::new(model);
        let agent = build_agent(&spec.agent, SharedModel::new(recorder.clone()), limits.map(|l| l.max_output_tokens), history_len, spec.workspace);
        let tool_defs: Vec<ToolDef> = agent.tools.iter().map(|t| ToolDef::from_tool::<(), _>(t.as_ref())).collect();
        let overhead = estimate_overhead(&spec.agent.instructions, &tool_defs, spec.turn.memory.as_deref());
        check_overhead(&spec.agent, overhead, &self.overhead, Instant::now());
        let ctx = RunContext::new(Arc::new(()), session.clone() as Arc<dyn Session>, HookRegistry::new(), TracerHandle::default(), spec.cancel).with_deferred_tool_calls(false);
        let mut input = AgentInput::new();
        input.messages = vec![user_message(spec.turn)];
        let mut config = RunConfig::new().with_timeout(spec.limits.timeout);
        config.max_turns = spec.limits.max_turns;

        let result = TokioRunner.run(&agent, ctx, input, config).await;
        // A failed run reports no usage.
        if let Ok(r) = &result {
            record_usage(UsagePhase::Run, &r.usage);
        }
        let last_call = last_call_usage(&result);
        let end = classify(result, limits.map(|l| l.context_window_tokens), &recorder.last_call());
        finish(end, last_call, overhead.total(), &session.take_buffer(), to_session_row)
    }

    async fn flush(&self, spec: FlushSpec) -> FlushEnd {
        let Some(model) = self.models.model(&spec.agent.model_id) else {
            return FlushEnd::Failed {
                error: MODEL_NOT_REGISTERED.to_owned(),
            };
        };
        // The flush reads the whole stored history, also on the first run of a thread (the thread
        // can hold rows then). It stores no rows: the buffer of the session is dropped.
        let session = Arc::new(PgRunSession::new(self.db.clone(), spec.thread, false));
        let Some(read) = read_or_cancel(&session, &spec.cancel).await else {
            return FlushEnd::Cancelled;
        };
        let history_len = match read {
            Ok(n) => n,
            Err(e) => {
                return FlushEnd::Failed {
                    error: replace_nul(&format!("the session of the thread cannot be read: {e}")),
                };
            }
        };
        let limits = self.models.limits(&spec.agent.model_id);
        // One recorder for this flush only (M8).
        let recorder = CallRecorder::new(model);
        let agent = build_flush_agent(&spec.agent, SharedModel::new(recorder.clone()), limits.map(|l| l.max_output_tokens), history_len, spec.workspace);
        let ctx = RunContext::new(Arc::new(()), session as Arc<dyn Session>, HookRegistry::new(), TracerHandle::default(), spec.cancel).with_deferred_tool_calls(false);
        let mut input = AgentInput::new();
        input.messages = vec![user_message(UserTurn {
            memory: spec.turn.memory,
            events: FLUSH_REQUEST.to_owned(),
        })];
        let mut config = RunConfig::new().with_timeout(spec.limits.timeout);
        config.max_turns = spec.limits.max_turns;

        let result = TokioRunner.run(&agent, ctx, input, config).await;
        if let Ok(r) = &result {
            record_usage(UsagePhase::Flush, &r.usage);
        }
        flush_end(result, limits.map(|l| l.context_window_tokens), &recorder.last_call())
    }
}

/// The stored history length of `session`, or `None` when `cancel` ends first (F6). The worker
/// races the whole run with its shutdown token, but on a shutdown it cancels the run token and
/// waits for the run. So the read before the model loop must watch the token itself. A cancel that
/// is already set wins, and the read does not start. A dropped read changes no data: the session
/// is local to this call, the read is one query outside a transaction, and a dropped
/// `OnceCell::get_or_try_init` leaves the cell empty.
async fn read_or_cancel(session: &PgRunSession, cancel: &CancellationToken) -> Option<Result<usize, SessionError>> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        read = session.history_len() => Some(read),
    }
}

/// The output of a run. Only a full commit (Completed, Stopped) writes session rows (spec §6.7,
/// §6.8), so only those ends carry rows, and only for them a serialize error makes the end
/// transient. Every other end carries no rows, and its class does not change. `to_row` is a
/// parameter so that a test can make a serialize error: a real `SessionEvent` does not fail.
/// The usage of the last model call and the overhead estimate go into every output: they describe
/// what the run did, whatever its end.
fn finish(end: RunEnd, last_call_usage: Option<RunUsage>, overhead_tokens: u64, events: &[SessionEvent], to_row: impl Fn(&SessionEvent) -> Result<SessionRow, serde_json::Error>) -> RunOutput {
    let output = |end, session| RunOutput {
        end,
        session,
        last_call_usage,
        overhead_tokens,
    };
    if !matches!(end, RunEnd::Completed { .. } | RunEnd::Stopped { .. }) {
        return output(end, Vec::new());
    }
    match events.iter().map(to_row).collect::<Result<Vec<SessionRow>, _>>() {
        Ok(rows) => output(end, rows),
        Err(e) => output(
            RunEnd::Transient {
                error: replace_nul(&format!("the session of the run cannot be serialized: {e}")),
                retry_after: None,
            },
            Vec::new(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use paigasus_agent_host_core::run::{RunUsage, SessionRow};
    use paigasus_helikon::core::{ContentPart, SessionEvent};

    use super::finish;
    use crate::adapters::helikon::session::to_session_row;
    use crate::application::worker::ports::RunEnd;

    fn event() -> SessionEvent {
        SessionEvent::UserMessage {
            content: vec![ContentPart::Text { text: "e".into() }],
            ts: jiff::Timestamp::from_second(1_700_000_000).expect("ts"),
        }
    }

    /// A row conversion that always fails, as a serialize error would.
    fn failing(_: &SessionEvent) -> Result<SessionRow, serde_json::Error> {
        Err(serde_json::from_str::<u8>("x").expect_err("not a number"))
    }

    fn completed() -> RunEnd {
        RunEnd::Completed {
            output: "done".into(),
            usage: RunUsage::default(),
        }
    }

    #[test]
    fn a_deterministic_end_keeps_its_class_and_has_no_rows() {
        let end = RunEnd::Deterministic {
            error: "max turns (1) exceeded".into(),
            close_thread: false,
        };
        let out = finish(end.clone(), None, 0, &[event()], failing);
        assert_eq!(out.end, end);
        assert!(out.session.is_empty());
    }

    #[test]
    fn a_transient_or_cancelled_end_has_no_rows() {
        for end in [RunEnd::Transient { error: "x".into(), retry_after: None }, RunEnd::Cancelled] {
            let out = finish(end.clone(), None, 0, &[event()], to_session_row);
            assert_eq!(out.end, end);
            assert!(out.session.is_empty());
        }
    }

    #[test]
    fn a_completed_end_carries_its_rows() {
        let out = finish(completed(), None, 0, &[event()], to_session_row);
        assert_eq!(out.end, completed());
        assert_eq!(out.session.len(), 1);
        assert_eq!(out.session[0].kind, "user_message");
    }

    #[test]
    fn a_serialize_error_makes_a_completed_end_transient() {
        let out = finish(completed(), None, 0, &[event()], failing);
        match out.end {
            RunEnd::Transient { error, retry_after: None } => assert!(error.starts_with("the session of the run cannot be serialized"), "{error}"),
            other => panic!("expected a transient end, got {other:?}"),
        }
        assert!(out.session.is_empty());
    }

    #[test]
    fn the_last_call_usage_and_the_overhead_reach_every_output() {
        let usage = RunUsage {
            input_tokens: 130,
            ..RunUsage::default()
        };
        let ends = [
            completed(),
            RunEnd::Cancelled,
            RunEnd::Deterministic {
                error: "x".into(),
                close_thread: false,
            },
        ];
        for end in ends {
            let out = finish(end.clone(), Some(usage), 42, &[event()], to_session_row);
            assert_eq!((out.last_call_usage, out.overhead_tokens), (Some(usage), 42), "{end:?}");
        }
        let failed = finish(completed(), Some(usage), 42, &[event()], failing);
        assert_eq!((failed.last_call_usage, failed.overhead_tokens), (Some(usage), 42), "a serialize error keeps them too");
    }
}
