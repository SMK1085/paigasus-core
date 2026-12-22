// SPDX-License-Identifier: Apache-2.0

//! `HelikonSummarizer`: the `Summarizer` port over one model call (spec §6.4, D10).
//!
//! The request is the request of a run without the user turn of the run: the instructions as the
//! system item, the stored history up to the cut, and one user item with the host text
//! `SUMMARY_REQUEST`. The tools and the model settings (with the cache hint of the cut) are those
//! of the run, so the cache entry that the last run wrote at the cut is read again (spec D10). The
//! timer tools of the definition are built over a closed timer workspace that refuses every call.
//! Helikon core 0.9.0 has no public request builder, so the request is built here, and a wire test
//! pins its bytes against the run request. The call runs no tool: a tool call in the output is
//! ignored. The output is plain text, and the host does not render it here.

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use paigasus_agent_host_core::compaction::SUMMARY_REQUEST;
use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::memory::{MemoryCaps, MemoryScope, MemoryWorkspace};
use paigasus_agent_host_core::outbox::workspace::OutboxWorkspace;
use paigasus_agent_host_core::run::replace_nul;
use paigasus_agent_host_core::timer::TimerWorkspace;
use paigasus_helikon::core::{ContentPart, FinishReason, Item, Model, ModelError, ModelEvent, ModelRequest, Session, TokenUsage, ToolDef};
use sea_orm::DatabaseConnection;
use tokio::sync::Mutex;
use uuid::Uuid;

use super::build_agent;
use super::classify::fills_window;
use super::context_metrics::{UsagePhase, record_usage};
use super::model_registry::ModelRegistry;
use super::permissions::RunCtx;
use super::runner::MODEL_NOT_REGISTERED;
use super::session::PgRunSession;
use crate::adapters::persistence::memory::PgMemoryStore;
use crate::application::worker::ports::{Summarizer, SummaryEnd, SummarySpec};

/// The error text of a summary that holds no text.
pub const SUMMARY_EMPTY: &str = "the summary is empty";

/// Makes the summary of the history of a thread with one model call.
pub struct HelikonSummarizer {
    db: DatabaseConnection,
    models: Arc<ModelRegistry>,
}

impl HelikonSummarizer {
    #[must_use]
    pub fn new(db: DatabaseConnection, models: Arc<ModelRegistry>) -> Self {
        Self { db, models }
    }

    /// The model call, without the timeout and the cancel token.
    async fn call(&self, spec: &SummarySpec) -> SummaryEnd {
        let Some(model) = self.models.model(&spec.agent.model_id) else {
            return SummaryEnd::Failed {
                error: MODEL_NOT_REGISTERED.to_owned(),
            };
        };
        let session = PgRunSession::bounded(self.db.clone(), spec.thread, spec.covers_through);
        let (history_len, snapshot) = match (session.history_len().await, session.snapshot().await) {
            (Ok(history_len), Ok(snapshot)) => (history_len, snapshot),
            (Err(e), _) | (_, Err(e)) => {
                return SummaryEnd::Failed {
                    error: replace_nul(&format!("the session of the thread cannot be read: {e}")),
                };
            }
        };
        // The call runs no tool, so nothing touches this workspace: its scope matches no stored file.
        let scope = MemoryScope::new(spec.agent.id.clone(), PrincipalId::from_uuid(Uuid::new_v4()));
        let sealed = Arc::new(Mutex::new(MemoryWorkspace::new(Arc::new(PgMemoryStore::new(self.db.clone())), scope, MemoryCaps::default())));
        let context_window = self.models.limits(&spec.agent.model_id).map(|l| l.context_window_tokens);
        // The call runs no tool, so it needs no permission policy. The tier map is not used.
        let agent = match build_agent(
            &spec.agent,
            model.clone(),
            Some(spec.max_tokens),
            history_len,
            sealed,
            Arc::new(Mutex::new(OutboxWorkspace::closed())),
            Arc::new(Mutex::new(TimerWorkspace::closed())),
            None,
        ) {
            Ok((agent, _tiers)) => agent,
            Err(e) => return SummaryEnd::Failed { error: e.to_string() },
        };

        let mut request = ModelRequest::new();
        if !spec.agent.instructions.is_empty() {
            request.messages.push(Item::System {
                content: vec![ContentPart::Text {
                    text: spec.agent.instructions.clone(),
                }],
            });
        }
        request.messages.extend(snapshot.messages);
        request.messages.push(Item::UserMessage {
            content: vec![ContentPart::Text { text: SUMMARY_REQUEST.to_owned() }],
        });
        request.tools = agent.tools.iter().map(|t| ToolDef::from_tool::<RunCtx, _>(t.as_ref())).collect();
        request.model_settings = agent.model_settings.clone();

        let stream = match model.invoke(request, spec.cancel.clone()).await {
            Ok(stream) => stream,
            Err(e) => return model_error(&e),
        };
        let (collected, error) = collect(stream).await;
        if let Some(usage) = &collected.usage {
            record_usage(UsagePhase::Summary, usage);
        }
        match error {
            Some(e) => model_error(&e),
            None => end_of(collected, context_window),
        }
    }
}

#[async_trait]
impl Summarizer for HelikonSummarizer {
    async fn summarize(&self, spec: SummarySpec) -> SummaryEnd {
        tokio::select! {
            biased;
            () = spec.cancel.cancelled() => SummaryEnd::Cancelled,
            result = tokio::time::timeout(spec.timeout, self.call(&spec)) => result.unwrap_or_else(|_| SummaryEnd::Failed {
                error: "the summary call timed out".to_owned(),
            }),
        }
    }
}

/// What one model stream holds.
#[derive(Default)]
struct Collected {
    text: String,
    /// The last usage snapshot: each one is complete (last wins).
    usage: Option<TokenUsage>,
    finish: Option<FinishReason>,
}

/// Read the stream to its end, or to its first error. Tool call deltas and the other events are
/// ignored. A usage snapshot is kept, and the last one wins.
async fn collect(mut stream: BoxStream<'static, Result<ModelEvent, ModelError>>) -> (Collected, Option<ModelError>) {
    let mut out = Collected::default();
    while let Some(item) = stream.next().await {
        match item {
            Ok(ModelEvent::TokenDelta { text }) => out.text.push_str(&text),
            Ok(ModelEvent::Usage {
                input_tokens,
                output_tokens,
                cached_input_tokens,
                cache_creation_input_tokens,
                reasoning_tokens,
            }) => {
                let mut usage = TokenUsage::default();
                usage.input_tokens = u64::from(input_tokens);
                usage.output_tokens = u64::from(output_tokens);
                usage.cached_input_tokens = u64::from(cached_input_tokens.unwrap_or(0));
                usage.cache_creation_input_tokens = u64::from(cache_creation_input_tokens.unwrap_or(0));
                usage.reasoning_tokens = u64::from(reasoning_tokens.unwrap_or(0));
                out.usage = Some(usage);
            }
            Ok(ModelEvent::Finish { reason }) => out.finish = Some(reason),
            Ok(_) => {}
            Err(e) => return (out, Some(e)),
        }
    }
    (out, None)
}

/// The end of a stream with no error. The summary is `Done` only after a `Finish` event: a stream
/// without one was cut. A `Length` finish is `Done`, and the text is used as it is, unless the
/// call filled the context window (O1): the input and the output of the call are at least
/// `context_window`. That `Length` is `ContextExceeded`, as `ModelError::ContextLengthExceeded`
/// is, so a summary that the window cut never replaces the history. A finish that ends with a tool
/// call is `Done` too, because the call is ignored.
fn end_of(c: Collected, context_window: Option<u32>) -> SummaryEnd {
    match c.finish {
        Some(FinishReason::Length) if fills_window(c.usage.as_ref(), context_window) => return SummaryEnd::ContextExceeded,
        Some(FinishReason::Stop | FinishReason::Length | FinishReason::ToolCalls) => {}
        Some(other) => {
            return SummaryEnd::Failed {
                error: replace_nul(&format!("the model ended the summary with {other:?}")),
            };
        }
        None => {
            return SummaryEnd::Failed {
                error: "the model stream ended with no finish event".to_owned(),
            };
        }
    }
    if c.text.trim().is_empty() {
        return SummaryEnd::Failed { error: SUMMARY_EMPTY.to_owned() };
    }
    SummaryEnd::Done { text: replace_nul(&c.text) }
}

fn model_error(e: &ModelError) -> SummaryEnd {
    match e {
        ModelError::ContextLengthExceeded => SummaryEnd::ContextExceeded,
        other => SummaryEnd::Failed {
            error: replace_nul(&other.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use futures::stream;

    use super::*;

    fn token(text: &str) -> Result<ModelEvent, ModelError> {
        Ok(ModelEvent::TokenDelta { text: text.to_owned() })
    }

    fn finish(reason: FinishReason) -> Result<ModelEvent, ModelError> {
        Ok(ModelEvent::Finish { reason })
    }

    async fn end(events: Vec<Result<ModelEvent, ModelError>>) -> SummaryEnd {
        let (collected, error) = collect(Box::pin(stream::iter(events))).await;
        match error {
            Some(e) => model_error(&e),
            None => end_of(collected, None),
        }
    }

    #[tokio::test]
    async fn a_stream_with_text_and_a_finish_is_done() {
        assert_eq!(end(vec![token("a"), token("b"), finish(FinishReason::Stop)]).await, SummaryEnd::Done { text: "ab".to_owned() });
    }

    #[tokio::test]
    async fn a_stream_with_text_and_no_finish_is_failed() {
        let ended = end(vec![token("a"), token("b")]).await;
        assert!(matches!(ended, SummaryEnd::Failed { ref error } if error.contains("no finish")), "{ended:?}");
    }

    #[tokio::test]
    async fn a_length_finish_is_done_with_its_text() {
        assert_eq!(end(vec![token("cut"), finish(FinishReason::Length)]).await, SummaryEnd::Done { text: "cut".to_owned() });
    }

    #[tokio::test]
    async fn a_tool_call_delta_is_ignored() {
        let call = Ok(ModelEvent::ToolCallDelta {
            call_id: "c".to_owned(),
            name: Some("memory".to_owned()),
            args_delta: "{}".to_owned(),
        });
        assert_eq!(end(vec![token("S"), call, finish(FinishReason::ToolCalls)]).await, SummaryEnd::Done { text: "S".to_owned() });
    }

    #[tokio::test]
    async fn a_blank_text_is_failed_as_empty() {
        for events in [vec![finish(FinishReason::Stop)], vec![token(" \n"), finish(FinishReason::Stop)]] {
            assert_eq!(end(events).await, SummaryEnd::Failed { error: SUMMARY_EMPTY.to_owned() });
        }
    }

    #[tokio::test]
    async fn a_filtered_or_malformed_finish_is_failed() {
        for reason in [FinishReason::ContentFilter, FinishReason::MalformedOutput("x".to_owned()), FinishReason::Other("y".to_owned())] {
            let ended = end(vec![token("S"), finish(reason)]).await;
            assert!(matches!(ended, SummaryEnd::Failed { .. }), "{ended:?}");
        }
    }

    #[tokio::test]
    async fn an_error_in_the_stream_wins_over_the_text() {
        assert_eq!(end(vec![token("S"), Err(ModelError::ContextLengthExceeded)]).await, SummaryEnd::ContextExceeded);
        let ended = end(vec![token("S"), finish(FinishReason::Stop), Err(ModelError::Unavailable)]).await;
        assert!(matches!(ended, SummaryEnd::Failed { .. }), "{ended:?}");
    }

    #[tokio::test]
    async fn the_last_usage_snapshot_wins() {
        let usage = |input, output| {
            Ok(ModelEvent::Usage {
                input_tokens: input,
                output_tokens: output,
                cached_input_tokens: Some(3),
                cache_creation_input_tokens: None,
                reasoning_tokens: None,
            })
        };
        let (collected, _) = collect(Box::pin(stream::iter(vec![usage(10, 1), token("S"), usage(10, 5), finish(FinishReason::Stop)]))).await;
        let u = collected.usage.expect("a usage snapshot");
        assert_eq!((u.input_tokens, u.output_tokens, u.cached_input_tokens, u.cache_creation_input_tokens), (10, 5, 3, 0));
    }

    #[test]
    fn nul_in_the_text_is_replaced() {
        let c = Collected {
            text: "a\0b".to_owned(),
            usage: None,
            finish: Some(FinishReason::Stop),
        };
        match end_of(c, None) {
            SummaryEnd::Done { text } => assert!(!text.contains('\0'), "{text:?}"),
            other => panic!("{other:?}"),
        }
    }

    /// The model window of the window tests.
    const WINDOW: u32 = 200_000;

    fn cut(finish: FinishReason, input: u64, output: u64) -> Collected {
        let mut usage = TokenUsage::default();
        usage.input_tokens = input;
        usage.output_tokens = output;
        Collected {
            text: "a cut summ".to_owned(),
            usage: Some(usage),
            finish: Some(finish),
        }
    }

    #[test]
    fn a_length_finish_that_fills_the_window_is_context_exceeded() {
        assert_eq!(end_of(cut(FinishReason::Length, 190_000, 10_000), Some(WINDOW)), SummaryEnd::ContextExceeded);
        assert_eq!(end_of(cut(FinishReason::Length, 199_999, 2), Some(WINDOW)), SummaryEnd::ContextExceeded);
        let mut blank = cut(FinishReason::Length, 190_000, 10_000);
        blank.text = String::new();
        assert_eq!(end_of(blank, Some(WINDOW)), SummaryEnd::ContextExceeded, "the window wins over an empty text");
    }

    #[test]
    fn a_length_finish_one_token_below_the_window_is_done() {
        assert_eq!(end_of(cut(FinishReason::Length, 190_000, 9_999), Some(WINDOW)), SummaryEnd::Done { text: "a cut summ".to_owned() });
    }

    #[test]
    fn a_full_window_without_limits_or_usage_or_with_a_stop_is_done() {
        let done = SummaryEnd::Done { text: "a cut summ".to_owned() };
        assert_eq!(end_of(cut(FinishReason::Length, 190_000, 10_000), None), done);
        let mut no_usage = cut(FinishReason::Length, 0, 0);
        no_usage.usage = None;
        assert_eq!(end_of(no_usage, Some(WINDOW)), done);
        assert_eq!(end_of(cut(FinishReason::Stop, 190_000, 10_000), Some(WINDOW)), done, "only a Length finish is a window stop");
    }
}
