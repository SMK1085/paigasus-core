// SPDX-License-Identifier: Apache-2.0

//! `CallRecorder`: a model wrapper that records the finish reason and the usage of the last model
//! call of one run (M8). It also keeps the run total: the sum of the last usage snapshot of every
//! call. The runner uses the total when the run ends with `Err` (SMA-905).
//!
//! `TokioRunner::run` drops the `RunResult` of a failed run, so the host cannot read the usage of
//! the last call when a tool-call turn is cut with `Length`. The run result also has no finish
//! reason. The runner builds one recorder for each run and each flush, so the record of one run
//! cannot reach another run. The recorder does not change the request, so the prompt cache sees the
//! same bytes. It passes every event and every error of the stream through, in the same order, and
//! it gives the cancel token to the inner model unchanged.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use paigasus_helikon::core::{CancellationToken, FinishReason, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest, TokenUsage};

use super::model_registry::SharedModel;

/// What the recorder saw of the last model call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LastCall {
    /// The reason of the `Finish` event. `None` when the stream had no `Finish` event, or when no
    /// model call started.
    pub finish: Option<FinishReason>,
    /// The last usage snapshot of the call (each snapshot is complete, so the last one wins).
    /// `input_tokens` holds the uncached, the cache-read and the cache-write tokens.
    pub usage: Option<TokenUsage>,
}

/// Wraps the model of one run. A clone shares the record.
#[derive(Clone)]
pub struct CallRecorder {
    inner: SharedModel,
    last: Arc<Mutex<LastCall>>,
    /// The sum of the last usage snapshot of every finished call. The current call is not in it.
    done: Arc<Mutex<Option<TokenUsage>>>,
}

impl CallRecorder {
    #[must_use]
    pub fn new(inner: SharedModel) -> Self {
        Self {
            inner,
            last: Arc::new(Mutex::new(LastCall::default())),
            done: Arc::new(Mutex::new(None)),
        }
    }

    /// The usage of the whole run: the last snapshot of each call, added together. `None` when no
    /// call sent a usage event. The stream does not need to be read to its end.
    #[must_use]
    pub fn total(&self) -> Option<TokenUsage> {
        // Lock `last` first, then `done`, in the same order as `invoke`. Both reads happen under
        // one hold of `last`, so a call cannot move between the two values.
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let done = *self.done.lock().unwrap_or_else(PoisonError::into_inner);
        let current = last.usage;
        match (done, current) {
            (Some(a), Some(b)) => Some(add(&a, &b)),
            (a, b) => a.or(b),
        }
    }

    /// The record of the last model call.
    #[must_use]
    pub fn last_call(&self) -> LastCall {
        // A write replaces one field and cannot leave the record half-changed, so a poisoned lock
        // is still usable.
        self.last.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// Add two usage values, field by field. The sum saturates.
fn add(a: &TokenUsage, b: &TokenUsage) -> TokenUsage {
    let mut sum = TokenUsage::default();
    sum.input_tokens = a.input_tokens.saturating_add(b.input_tokens);
    sum.output_tokens = a.output_tokens.saturating_add(b.output_tokens);
    sum.cached_input_tokens = a.cached_input_tokens.saturating_add(b.cached_input_tokens);
    sum.cache_creation_input_tokens = a.cache_creation_input_tokens.saturating_add(b.cache_creation_input_tokens);
    sum.reasoning_tokens = a.reasoning_tokens.saturating_add(b.reasoning_tokens);
    sum.total_tokens = a.total_tokens.saturating_add(b.total_tokens);
    sum
}

/// Record one event of the stream.
fn record(last: &Mutex<LastCall>, event: &ModelEvent) {
    match event {
        ModelEvent::Usage {
            input_tokens,
            output_tokens,
            cached_input_tokens,
            cache_creation_input_tokens,
            reasoning_tokens,
        } => {
            // The same conversion as the `ModelTurnAccumulator` of Helikon core 0.9.0.
            let mut usage = TokenUsage::default();
            usage.input_tokens = u64::from(*input_tokens);
            usage.output_tokens = u64::from(*output_tokens);
            usage.cached_input_tokens = cached_input_tokens.map_or(0, u64::from);
            usage.cache_creation_input_tokens = cache_creation_input_tokens.map_or(0, u64::from);
            usage.reasoning_tokens = reasoning_tokens.map_or(0, u64::from);
            usage.total_tokens = u64::from(*input_tokens) + u64::from(*output_tokens);
            last.lock().unwrap_or_else(PoisonError::into_inner).usage = Some(usage);
        }
        ModelEvent::Finish { reason } => last.lock().unwrap_or_else(PoisonError::into_inner).finish = Some(reason.clone()),
        _ => {}
    }
}

#[async_trait]
impl Model for CallRecorder {
    async fn invoke(&self, request: ModelRequest, cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
        // A new call starts: the usage of the call before it moves into the total, and the record
        // is cleared.
        {
            let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(previous) = last.usage.take() {
                let mut done = self.done.lock().unwrap_or_else(PoisonError::into_inner);
                *done = Some(match done.as_ref() {
                    Some(sum) => add(sum, &previous),
                    None => previous,
                });
            }
            *last = LastCall::default();
        }
        let stream = self.inner.invoke(request, cancel).await?;
        let last = self.last.clone();
        Ok(Box::pin(stream.inspect(move |item| {
            if let Ok(event) = item {
                record(&last, event);
            }
        })))
    }

    fn capabilities(&self) -> ModelCapabilities {
        self.inner.capabilities()
    }

    fn provider(&self) -> &str {
        self.inner.provider()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, PoisonError};

    use async_trait::async_trait;
    use futures::StreamExt;
    use futures::stream::BoxStream;
    use paigasus_helikon::core::{CancellationToken, FinishReason, Model, ModelCapabilities, ModelError, ModelEvent, ModelRequest, TokenUsage};

    use super::{CallRecorder, LastCall};
    use crate::adapters::helikon::model_registry::SharedModel;

    /// One scripted stream item. `ModelError` is not `Clone`, so an error is kept as its text.
    #[derive(Clone)]
    enum Step {
        Event(ModelEvent),
        Error(String),
    }

    /// A model that plays one script per `invoke` and keeps the requests and cancel tokens it gets.
    struct Scripted {
        scripts: Mutex<Vec<Vec<Step>>>,
        requests: Arc<Mutex<Vec<ModelRequest>>>,
        cancels: Arc<Mutex<Vec<CancellationToken>>>,
    }

    impl Scripted {
        fn new(mut scripts: Vec<Vec<Step>>) -> Self {
            scripts.reverse();
            Self {
                scripts: Mutex::new(scripts),
                requests: Arc::default(),
                cancels: Arc::default(),
            }
        }
    }

    #[async_trait]
    impl Model for Scripted {
        async fn invoke(&self, request: ModelRequest, cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
            self.requests.lock().unwrap_or_else(PoisonError::into_inner).push(request);
            self.cancels.lock().unwrap_or_else(PoisonError::into_inner).push(cancel);
            let Some(script) = self.scripts.lock().unwrap_or_else(PoisonError::into_inner).pop() else {
                return Err(ModelError::Unavailable);
            };
            let items: Vec<Result<ModelEvent, ModelError>> = script
                .into_iter()
                .map(|s| match s {
                    Step::Event(e) => Ok(e),
                    Step::Error(m) => Err(ModelError::Transport(m)),
                })
                .collect();
            Ok(Box::pin(futures::stream::iter(items)))
        }

        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }

        fn provider(&self) -> &str {
            "scripted-provider"
        }

        fn model(&self) -> &str {
            "scripted-model"
        }
    }

    fn usage_event(input: u32, output: u32) -> ModelEvent {
        ModelEvent::Usage {
            input_tokens: input,
            output_tokens: output,
            cached_input_tokens: Some(input / 2),
            cache_creation_input_tokens: Some(3),
            reasoning_tokens: None,
        }
    }

    fn usage(input: u64, output: u64) -> TokenUsage {
        let mut u = TokenUsage::default();
        u.input_tokens = input;
        u.output_tokens = output;
        u.cached_input_tokens = input / 2;
        u.cache_creation_input_tokens = 3;
        u.total_tokens = input + output;
        u
    }

    /// The items of a stream in their debug form. `ModelEvent` and `ModelError` have no `PartialEq`.
    async fn drain(stream: BoxStream<'static, Result<ModelEvent, ModelError>>) -> Vec<String> {
        stream.map(|i| format!("{i:?}")).collect().await
    }

    #[tokio::test]
    async fn the_stream_passes_through_unchanged() {
        let script = vec![
            Step::Event(ModelEvent::TokenDelta { text: "a".into() }),
            Step::Event(usage_event(10, 1)),
            Step::Event(ModelEvent::ToolCallDelta {
                call_id: "c".into(),
                name: Some("t".into()),
                args_delta: "{}".into(),
            }),
            Step::Event(usage_event(10, 2)),
            Step::Error("cut".into()),
            Step::Event(ModelEvent::Finish { reason: FinishReason::Length }),
        ];
        let inner = Scripted::new(vec![script.clone()]);
        let requests = inner.requests.clone();
        let cancels = inner.cancels.clone();
        let recorder = CallRecorder::new(SharedModel::new(inner));

        let mut request = ModelRequest::new();
        request.model_settings.max_output_tokens = Some(77);
        let cancel = CancellationToken::new();
        let got = drain(recorder.invoke(request.clone(), cancel.clone()).await.expect("a stream")).await;

        let want: Vec<String> = script
            .into_iter()
            .map(|s| match s {
                Step::Event(e) => format!("{:?}", Ok::<_, ModelError>(e)),
                Step::Error(m) => format!("{:?}", Err::<ModelEvent, _>(ModelError::Transport(m))),
            })
            .collect();
        assert_eq!(got, want, "the same events and errors, in the same order");
        let seen = requests.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(serde_json::to_vec(&seen[0]).expect("json"), serde_json::to_vec(&request).expect("json"), "the request is unchanged");
        cancel.cancel();
        assert!(cancels.lock().unwrap_or_else(PoisonError::into_inner)[0].is_cancelled(), "the inner model gets the same cancel token");
        assert_eq!((recorder.provider(), recorder.model()), ("scripted-provider", "scripted-model"));
    }

    #[tokio::test]
    async fn the_last_finish_and_the_last_usage_are_recorded() {
        let script = vec![
            Step::Event(usage_event(100, 1)),
            Step::Event(ModelEvent::TokenDelta { text: "a".into() }),
            Step::Event(usage_event(100, 40)),
            Step::Event(ModelEvent::Finish { reason: FinishReason::Length }),
        ];
        let recorder = CallRecorder::new(SharedModel::new(Scripted::new(vec![script])));
        assert_eq!(recorder.last_call(), LastCall::default(), "no call, no record");
        let _ = drain(recorder.invoke(ModelRequest::new(), CancellationToken::new()).await.expect("a stream")).await;
        assert_eq!(
            recorder.last_call(),
            LastCall {
                finish: Some(FinishReason::Length),
                usage: Some(usage(100, 40)),
            }
        );
    }

    #[tokio::test]
    async fn each_call_starts_a_new_record() {
        let first = vec![Step::Event(usage_event(100, 40)), Step::Event(ModelEvent::Finish { reason: FinishReason::ToolCalls })];
        let second = vec![Step::Event(ModelEvent::TokenDelta { text: "no finish".into() })];
        let recorder = CallRecorder::new(SharedModel::new(Scripted::new(vec![first, second])));
        let _ = drain(recorder.invoke(ModelRequest::new(), CancellationToken::new()).await.expect("a stream")).await;
        assert_eq!(recorder.last_call().finish, Some(FinishReason::ToolCalls));
        let _ = drain(recorder.invoke(ModelRequest::new(), CancellationToken::new()).await.expect("a stream")).await;
        assert_eq!(recorder.last_call(), LastCall::default(), "the second call has no usage and no finish");
        // The third call fails before its stream: the record stays clear.
        let err = recorder.invoke(ModelRequest::new(), CancellationToken::new()).await.err();
        assert!(matches!(err, Some(ModelError::Unavailable)), "{err:?}");
        assert_eq!(recorder.last_call(), LastCall::default());
    }

    #[tokio::test]
    async fn two_recorders_over_one_model_keep_their_own_record() {
        let inner = SharedModel::new(Scripted::new(vec![
            vec![Step::Event(usage_event(5, 5)), Step::Event(ModelEvent::Finish { reason: FinishReason::Stop })],
            vec![Step::Event(usage_event(9, 9)), Step::Event(ModelEvent::Finish { reason: FinishReason::Length })],
        ]));
        let a = CallRecorder::new(inner.clone());
        let b = CallRecorder::new(inner);
        let _ = drain(a.invoke(ModelRequest::new(), CancellationToken::new()).await.expect("a stream")).await;
        let _ = drain(b.invoke(ModelRequest::new(), CancellationToken::new()).await.expect("a stream")).await;
        assert_eq!(a.last_call().finish, Some(FinishReason::Stop));
        assert_eq!(b.last_call().finish, Some(FinishReason::Length));
        assert_eq!(a.last_call().usage, Some(usage(5, 5)));
    }

    fn snap(input: u32, output: u32, cached: u32, creation: u32, reasoning: u32) -> Step {
        Step::Event(ModelEvent::Usage {
            input_tokens: input,
            output_tokens: output,
            cached_input_tokens: Some(cached),
            cache_creation_input_tokens: Some(creation),
            reasoning_tokens: Some(reasoning),
        })
    }

    fn finish(reason: FinishReason) -> Step {
        Step::Event(ModelEvent::Finish { reason })
    }

    async fn run_call(recorder: &CallRecorder) {
        let _ = drain(recorder.invoke(ModelRequest::new(), CancellationToken::new()).await.expect("a stream")).await;
    }

    fn fields(u: &TokenUsage) -> [u64; 6] {
        [
            u.input_tokens,
            u.output_tokens,
            u.cached_input_tokens,
            u.cache_creation_input_tokens,
            u.reasoning_tokens,
            u.total_tokens,
        ]
    }

    #[tokio::test]
    async fn the_total_sums_the_last_snapshot_of_each_call() {
        let first = vec![snap(100, 10, 60, 30, 1), snap(100, 20, 60, 30, 2), finish(FinishReason::ToolCalls)];
        let second = vec![snap(200, 5, 0, 0, 0), finish(FinishReason::Stop)];
        let recorder = CallRecorder::new(SharedModel::new(Scripted::new(vec![first, second])));
        run_call(&recorder).await;
        run_call(&recorder).await;
        let total = recorder.total().expect("a total");
        assert_eq!(fields(&total), [300, 25, 60, 30, 2, 325]);
    }

    #[tokio::test]
    async fn a_call_without_usage_adds_nothing() {
        let first = vec![snap(100, 10, 60, 30, 1), finish(FinishReason::ToolCalls)];
        let second = vec![finish(FinishReason::Stop)];
        let recorder = CallRecorder::new(SharedModel::new(Scripted::new(vec![first, second])));
        run_call(&recorder).await;
        run_call(&recorder).await;
        let total = recorder.total().expect("a total");
        assert_eq!(fields(&total), [100, 10, 60, 30, 1, 110]);
    }

    #[tokio::test]
    async fn a_snapshot_before_a_stream_error_counts() {
        let script = vec![snap(50, 1, 0, 0, 0), Step::Error("cut".into())];
        let recorder = CallRecorder::new(SharedModel::new(Scripted::new(vec![script])));
        run_call(&recorder).await;
        let total = recorder.total().expect("a total");
        assert_eq!((total.input_tokens, total.output_tokens), (50, 1));
    }

    #[tokio::test]
    async fn the_total_is_none_before_any_usage() {
        let recorder = CallRecorder::new(SharedModel::new(Scripted::new(vec![vec![finish(FinishReason::Stop)]])));
        assert!(recorder.total().is_none());
        run_call(&recorder).await;
        assert!(recorder.total().is_none());
    }

    #[tokio::test]
    async fn the_total_does_not_need_a_drained_stream() {
        let script = vec![snap(7, 3, 0, 0, 0), finish(FinishReason::Stop)];
        let recorder = CallRecorder::new(SharedModel::new(Scripted::new(vec![script])));
        let mut stream = recorder.invoke(ModelRequest::new(), CancellationToken::new()).await.expect("a stream");
        let _ = stream.next().await;
        drop(stream);
        let total = recorder.total().expect("a total");
        assert_eq!((total.input_tokens, total.output_tokens), (7, 3));
    }
}
