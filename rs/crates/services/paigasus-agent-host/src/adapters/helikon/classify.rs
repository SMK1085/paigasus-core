// SPDX-License-Identifier: Apache-2.0

//! The failure classes of spec §6.7: the end of a Helikon run as a `RunEnd`.
//!
//! The Helikon enums are `#[non_exhaustive]`, so each match has a wildcard arm. The wildcard is
//! transient: a transient end commits nothing, so an unknown error cannot write memory, and
//! `max_attempts` still ends the retries. Every variant that Helikon core 0.9.0 has is named.
//!
//! A gateway fault (a credential, a missing route, a rate limit, a budget or a failed link) is a
//! host fault: the fault is not in the event, so the attempt goes back (SMA-851 part F).

use std::time::Duration;

use paigasus_agent_host_core::run::{RunUsage, replace_nul};
use paigasus_helikon::core::{AgentError, FinishReason, ModelError, RunError, RunResult, StopReason, TokenUsage};

use super::call_recorder::LastCall;
use crate::application::worker::ports::{FaultScope, FlushEnd, RunEnd};

/// The error text of a run that stopped at the context window (O1).
pub const CONTEXT_WINDOW_STOP: &str = "the model stopped at the context window: the input and the output of the last model call fill the window";

/// The error text of a run whose last model call the content filter of the provider cut.
pub const CONTENT_FILTER_STOP: &str = "the content filter of the model provider cut the last model call";

/// The start of a `ModelError::Transport` text when no data of the model came for the whole read
/// timeout. The gateway adapter (`SilentModel`) writes it, and [`classify`] reads it. The error
/// stays a `Transport`, so that `RetryingModel` still retries it.
pub const MODEL_SILENT: &str = "no data of the model came before the read timeout ended";

/// Map the result of `TokioRunner::run` to its class. `context_window` is the
/// `context_window_tokens` of the model, `None` when the model has no limits. `last` is what the
/// `CallRecorder` of the run saw of the last model call.
///
/// A run that ends `Completed` or `Stopped` but whose last model call stopped at the context window
/// (see [`window_stop`]) is a context-window stop (O1). An unknown `Other` finish counts like no
/// finish. The provider maps the Anthropic stop `model_context_window_exceeded` to `Length`, so
/// the run looks like a normal end with a cut output. It is classed as `ModelError::ContextLengthExceeded` is: deterministic, and the thread
/// closes.
///
/// A tool-call turn that `Length` cuts fails the run with `ToolCallsNotRun`, and the run result
/// is lost. When the recorded usage of that call fills the window, it is a context-window stop too
/// (M8). Below the window it keeps its class: deterministic, and the thread stays open.
///
/// A run that ends `Completed` or `Stopped` but whose last model call finished with
/// `ContentFilter` is deterministic, and the thread stays open (SMA-996). The Chat Completions
/// provider reports `finish_reason: content_filter` as this finish and not as a refusal error, so
/// the run would otherwise commit the cut output.
pub fn classify(result: Result<RunResult, RunError>, context_window: Option<u32>, last: &LastCall) -> RunEnd {
    match result {
        Ok(r) if matches!(r.stop_reason, StopReason::Completed | StopReason::Stopped { .. }) && window_stop(last.finish.as_ref(), r.last_call_usage.as_ref(), context_window) => {
            deterministic(CONTEXT_WINDOW_STOP.to_owned(), true)
        }
        Ok(r) if matches!(r.stop_reason, StopReason::Completed | StopReason::Stopped { .. }) && matches!(last.finish, Some(FinishReason::ContentFilter)) => {
            deterministic(CONTENT_FILTER_STOP.to_owned(), false)
        }
        Ok(r) => outcome(r),
        Err(e) if tool_call_window_stop(&e, last, context_window) => {
            let text = replace_nul(&format!("{CONTEXT_WINDOW_STOP}; {e}"));
            deterministic(text, true)
        }
        Err(e) => run_error(e),
    }
}

/// True when the last model call of a finished run stopped at the context window. A recorded
/// `Stop` or `ToolCalls` finish is a normal end, also at or above the window: the configured
/// window can be lower than the real one. With `Length`, with an unknown (`Other`) finish, or with
/// no recorded finish (a stream with no `Finish` event, or a caller with no recorder), the usage
/// decides (see [`fills_window`]). The Anthropic provider maps an unknown stop value to `Other`.
/// `MalformedOutput` and `ContentFilter` are not window signals. The last arm is a normal end,
/// because `FinishReason` is `non_exhaustive`.
pub fn window_stop(finish: Option<&FinishReason>, usage: Option<&TokenUsage>, context_window: Option<u32>) -> bool {
    match finish {
        Some(FinishReason::Length | FinishReason::Other(_)) | None => fills_window(usage, context_window),
        Some(FinishReason::Stop | FinishReason::ToolCalls | FinishReason::MalformedOutput(_) | FinishReason::ContentFilter) => false,
        Some(_) => false,
    }
}

/// True for a tool-call turn that `Length` cut when the recorded usage of that call fills the
/// window (M8).
fn tool_call_window_stop(e: &RunError, last: &LastCall, context_window: Option<u32>) -> bool {
    matches!(
        e,
        RunError::Agent(AgentError::ToolCallsNotRun {
            finish_reason: Some(FinishReason::Length),
            ..
        })
    ) && fills_window(last.usage.as_ref(), context_window)
}

/// True when the input and the output of one model call fill the context window. Since Helikon
/// facade 0.12, `input_tokens` holds the uncached, the cache-read and the cache-write tokens, so
/// the sum is the real context size. A normal `Length` stop ends at `max_output_tokens` with an
/// input below the room, so it stays below the window. `None` (no usage or no limits) is false.
pub fn fills_window(usage: Option<&TokenUsage>, context_window: Option<u32>) -> bool {
    match (usage, context_window) {
        (Some(u), Some(window)) => u.input_tokens.saturating_add(u.output_tokens) >= u64::from(window),
        _ => false,
    }
}

/// The usage of the last model call of a run. `None` for a failed run and for a run with no
/// finished model call.
pub fn last_call_usage(result: &Result<RunResult, RunError>) -> Option<RunUsage> {
    result.as_ref().ok().and_then(|r| r.last_call_usage.as_ref()).map(to_run_usage)
}

/// The usage of all model calls of a run (spec D4). A run that ends with a result carries its
/// own total. A run that fails carries the total of the call recorder, so the tokens of its
/// calls count too. `None` when no call reported usage. The value is not gated: a zero usage
/// stays `Some`.
pub fn run_usage(result: &Result<RunResult, RunError>, recorder_total: Option<TokenUsage>) -> Option<TokenUsage> {
    match result {
        Ok(r) => Some(r.usage),
        Err(_) => recorder_total,
    }
}

/// The end of a flush turn. A run that finishes is `Done`, unless its last model call stopped at
/// the context window (O1, [`window_stop`]): that is `ContextExceeded`, as
/// `ModelError::ContextLengthExceeded` is. A tool-call turn that `Length` cut at the window is
/// `ContextExceeded` too (M8). A run whose last model call finished with `ContentFilter` is
/// `Failed` (SMA-996), as a refusal is. The turn limit, a timeout, a refusal and every other error
/// are `Failed`: a failed flush never blocks the compaction, the worker decides.
pub fn flush_end(result: Result<RunResult, RunError>, context_window: Option<u32>, last: &LastCall) -> FlushEnd {
    match result {
        Ok(r) if window_stop(last.finish.as_ref(), r.last_call_usage.as_ref(), context_window) => FlushEnd::ContextExceeded,
        Ok(_) if matches!(last.finish, Some(FinishReason::ContentFilter)) => FlushEnd::Failed {
            error: CONTENT_FILTER_STOP.to_owned(),
        },
        Ok(_) => FlushEnd::Done,
        Err(RunError::Cancelled) => FlushEnd::Cancelled,
        Err(RunError::Agent(AgentError::Model(ModelError::ContextLengthExceeded))) => FlushEnd::ContextExceeded,
        Err(e) if tool_call_window_stop(&e, last, context_window) => FlushEnd::ContextExceeded,
        Err(e) => FlushEnd::Failed { error: replace_nul(&e.to_string()) },
    }
}

/// The core usage of a run. `total_tokens` has no column.
pub fn to_run_usage(u: &TokenUsage) -> RunUsage {
    RunUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_input_tokens: u.cached_input_tokens,
        cache_creation_input_tokens: u.cache_creation_input_tokens,
        reasoning_tokens: u.reasoning_tokens,
    }
}

fn deterministic(error: String, close_thread: bool) -> RunEnd {
    RunEnd::Deterministic { error, close_thread }
}

fn transient(error: String, retry_after: Option<Duration>) -> RunEnd {
    RunEnd::Transient { error, retry_after }
}

fn outcome(r: RunResult) -> RunEnd {
    let usage = to_run_usage(&r.usage);
    match r.stop_reason {
        StopReason::Completed => RunEnd::Completed { output: r.final_output, usage },
        StopReason::Stopped { reason } => RunEnd::Stopped {
            output: r.final_output,
            reason: replace_nul(&reason),
            usage,
        },
        // A deferred stop with no call is a host defect.
        StopReason::Deferred { calls } if calls.is_empty() => deterministic("the run stopped on a deferred tool call with no call".to_owned(), false),
        StopReason::Deferred { calls } => RunEnd::Deferred { output: r.final_output, calls, usage },
        other => transient(replace_nul(&format!("the run stopped for an unknown reason: {other:?}")), None),
    }
}

fn run_error(e: RunError) -> RunEnd {
    let text = replace_nul(&e.to_string());
    match e {
        RunError::Agent(a) => agent_error(a, text),
        RunError::MaxIterations | RunError::Timeout => deterministic(text, false),
        // C17: a resume that Helikon rejects cannot succeed on a retry. The failure commit closes
        // the thread with the thread-close cleanup, and the next event starts a successor thread.
        RunError::InvalidResume(_) => deterministic(text, true),
        // The worker decides between Transient, Discarded and Shutdown.
        RunError::Cancelled => RunEnd::Cancelled,
        // A failed session read reaches here as `Other` (runtime-tokio `load_and_record`).
        RunError::SessionWrite(_) | RunError::Other(_) => transient(text, None),
        _ => transient(text, None),
    }
}

fn agent_error(e: AgentError, text: String) -> RunEnd {
    match e {
        AgentError::Model(m) => model_error(m, text),
        AgentError::MaxTurnsExceeded(_)
        | AgentError::MaxIterationsExceeded { .. }
        | AgentError::Guardrail { .. }
        | AgentError::HookDenied { .. }
        | AgentError::InvalidStructuredOutput { .. }
        | AgentError::MaxAgentDepthExceeded { .. }
        | AgentError::MaxHandoffsExceeded { .. }
        | AgentError::Tool(_)
        | AgentError::InvalidInjection { .. }
        | AgentError::NotImplemented { .. }
        | AgentError::Incomplete { .. }
        // The model ended its turn with `Length`, `ContentFilter` or `MalformedOutput`. The loop did
        // not run the tool calls of that turn, or it failed the run.
        | AgentError::ToolCallsNotRun { finish_reason: Some(_), .. }
        | AgentError::MalformedModelTurn { .. }
        // The model called only unknown tools on repeated turns. A retry would call them again.
        | AgentError::UnknownToolCallsRepeated { .. }
        // The agent has no tools, but the model called one. A retry sends the same empty tool list.
        | AgentError::ToolCallsWithoutTools { .. } => deterministic(text, false),
        // The stream ended with tool calls and no `Finish` event: the model did not end the turn, so
        // the link cut it. A transient end commits no memory. A deterministic end would commit the
        // memory changes of the earlier turns and drop the session that explains them.
        AgentError::ToolCallsNotRun { finish_reason: None, .. } => transient(text, None),
        AgentError::Session(_) | AgentError::Other(_) => transient(text, None),
        _ => transient(text, None),
    }
}

/// A rate limit or budget refusal whose `retry-after` is longer than an in-run retry may wait.
/// The gateway adapter puts it into `ModelError::Other`, so that `RetryingModel` does not sleep
/// for it inside the run (Review Focus 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the gateway refused the call for {retry_after_ms} ms (a rate limit or a budget)")]
pub struct GatewayBackOff {
    pub retry_after_ms: u64,
}

fn host_fault(error: String, retry_after: Option<Duration>, scope: FaultScope) -> RunEnd {
    RunEnd::HostFault { error, retry_after, scope }
}

/// The text of a host fault: the fixed head, then `: {message}` when the error has a message.
fn host_fault_text(head: &str, message: Option<&str>) -> String {
    match message {
        Some(m) => replace_nul(&format!("{head}: {m}")),
        None => replace_nul(head),
    }
}

fn model_error(e: ModelError, text: String) -> RunEnd {
    match e {
        // A long thread closes, so the next claim starts a fresh one (spec §6.7).
        ModelError::ContextLengthExceeded => deterministic(text, true),
        ModelError::Refused { .. } => deterministic(text, false),
        ModelError::Rejected { status, error_type, message } => match status {
            // The gateway refuses the credential of the agent host. A retry cannot help until an
            // operator acts, so the attempt goes back to the event. Spec D16: a 401 is about the
            // key of the host, so it is host-wide. A 403 can be about the vendor key of one model,
            // and `Rejected` holds no gateway code, so the status alone makes it model-scoped.
            401 | 403 => {
                let head = if error_type.is_empty() {
                    format!("the gateway rejected the agent host credential (status {status})")
                } else {
                    format!("the gateway rejected the agent host credential (status {status}, {error_type})")
                };
                let scope = if status == 401 { FaultScope::Host } else { FaultScope::Model };
                host_fault(host_fault_text(&head, Some(message.as_str()).filter(|m| !m.is_empty())), None, scope)
            }
            // Spec D16: a 404 names one model (or a route that is off for the model), so it is
            // model-scoped.
            404 => {
                let head = if error_type.is_empty() {
                    "the gateway route is off, or the gateway does not know the model (status 404)".to_owned()
                } else {
                    format!("the gateway route is off, or the gateway does not know the model (status 404, {error_type})")
                };
                host_fault(host_fault_text(&head, Some(message.as_str()).filter(|m| !m.is_empty())), None, FaultScope::Model)
            }
            // The request is wrong. The same request fails again.
            400 | 413 => deterministic(text, false),
            _ => transient(text, None),
        },
        // Spec D16: the rate limit applies to the caller, and a failed link or a 5xx has no status
        // or code. These are host-wide. A silent model is the exception, see below.
        ModelError::RateLimited { retry_after_ms } => host_fault(
            host_fault_text("the gateway rate limit or budget refused the call", None),
            retry_after_ms.map(Duration::from_millis),
            FaultScope::Host,
        ),
        // A 429 `insufficient_quota` or `billing_error` gives `QuotaExceeded`. It has two sources:
        // the budget of the gateway, and the account limit of one vendor, because the gateway
        // passes a vendor's non-2xx answer through unchanged. The host cannot tell them apart.
        // Spec D16: it is model-scoped, so one vendor account with no credit does not stop the
        // models of other vendors. After a gateway budget refusal, each model pauses after its own
        // refusals. The variant has no `retry_after`, so the retry delay and the breaker back-off
        // apply.
        ModelError::QuotaExceeded { message } => host_fault(
            host_fault_text("the gateway budget or the vendor account limit refused the call", Some(message.as_str()).filter(|m| !m.is_empty())),
            None,
            FaultScope::Model,
        ),
        ModelError::Unavailable => host_fault(host_fault_text("the gateway link failed", None), None, FaultScope::Host),
        // One slow model must not stop the agents on the other models, so a silent call is
        // model-scoped. The host cannot tell a silent model from a gateway that hangs. A gateway
        // that hangs thus pauses the models one at a time.
        ModelError::Transport(m) if m.starts_with(MODEL_SILENT) => host_fault(replace_nul(&m), None, FaultScope::Model),
        ModelError::Transport(m) => host_fault(host_fault_text("the gateway link failed", Some(m.as_str()).filter(|m| !m.is_empty())), None, FaultScope::Host),
        ModelError::Other(e) => match e.downcast_ref::<GatewayBackOff>() {
            Some(back_off) => host_fault(
                host_fault_text("the gateway rate limit or budget refused the call", None),
                Some(Duration::from_millis(back_off.retry_after_ms)),
                FaultScope::Host,
            ),
            None => transient(text, None),
        },
        _ => transient(text, None),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use futures::stream::BoxStream;
    use paigasus_agent_host_core::run::RunUsage;
    use paigasus_helikon::core::{
        AgentError, AgentInput, CancellationToken, ContentPart, FinishReason, GuardrailKind, HookRegistry, InvalidResume, Item, LlmAgent, MemorySession, Model, ModelCapabilities, ModelError,
        ModelEvent, ModelRequest, RunConfig, RunContext, RunError, RunResult, Runner, Session, SessionError, StopReason, TokenUsage, Tool, ToolContext, ToolEffect, ToolError, ToolOutput,
        TracerHandle,
    };
    use paigasus_helikon::runtime_tokio::TokioRunner;

    use super::{CONTENT_FILTER_STOP, CONTEXT_WINDOW_STOP, GatewayBackOff, MODEL_SILENT, fills_window, last_call_usage, run_usage, window_stop};
    use crate::adapters::helikon::call_recorder::{CallRecorder, LastCall};
    use crate::adapters::helikon::model_registry::SharedModel;
    use crate::application::worker::ports::{FaultScope, FlushEnd, RunEnd};

    /// `classify` with no record of the last call: the usage alone decides the window rule.
    fn classify(result: Result<RunResult, RunError>, context_window: Option<u32>) -> RunEnd {
        super::classify(result, context_window, &LastCall::default())
    }

    /// `flush_end` with no record of the last call.
    fn flush_end(result: Result<RunResult, RunError>, context_window: Option<u32>) -> FlushEnd {
        super::flush_end(result, context_window, &LastCall::default())
    }

    fn ok(stop_reason: StopReason) -> Result<RunResult, RunError> {
        let mut r = RunResult::default();
        r.stop_reason = stop_reason;
        r.final_output = "out".to_owned();
        Ok(r)
    }

    fn agent(e: AgentError) -> RunError {
        RunError::Agent(e)
    }

    fn agent_model(e: ModelError) -> RunError {
        RunError::Agent(AgentError::Model(e))
    }

    /// The class, `close_thread` and `retry_after` of an end.
    fn label(end: &RunEnd) -> String {
        match end {
            RunEnd::Completed { .. } => "completed".to_owned(),
            RunEnd::Stopped { .. } => "stopped".to_owned(),
            RunEnd::Deferred { calls, .. } => format!("deferred+{}", calls.len()),
            RunEnd::Deterministic { close_thread: false, .. } => "deterministic".to_owned(),
            RunEnd::Deterministic { close_thread: true, .. } => "deterministic+close".to_owned(),
            RunEnd::Transient { retry_after: None, .. } => "transient".to_owned(),
            RunEnd::Transient { retry_after: Some(d), .. } => format!("transient+{}", d.as_millis()),
            RunEnd::HostFault { retry_after: None, .. } => "host_fault".to_owned(),
            RunEnd::HostFault { retry_after: Some(d), .. } => format!("host_fault+{}", d.as_millis()),
            RunEnd::Cancelled => "cancelled".to_owned(),
        }
    }

    fn rejected(status: u16) -> ModelError {
        ModelError::Rejected {
            status,
            error_type: "e".into(),
            message: "m".into(),
        }
    }

    /// `ToolCallsNotRun` and `MalformedModelTurn` are `#[non_exhaustive]`, so no code outside Helikon
    /// can make them. `run_session_pg` and `worker_pg` reach them through the real runner.
    /// C17: a resume that Helikon rejects cannot succeed on a retry. Every kind closes the thread,
    /// and the failure commit then runs the thread-close cleanup.
    #[test]
    fn an_invalid_resume_closes_the_thread() {
        for invalid in [
            InvalidResume::NoOpenDeferrals,
            InvalidResume::SessionModified,
            InvalidResume::CallNotInHistory { call_id: "c1".into() },
            InvalidResume::UnresolvedDeferrals { missing: vec!["d1".into()] },
        ] {
            let end = classify(Err(RunError::InvalidResume(invalid.clone())), None);
            assert_eq!(label(&end), "deterministic+close", "{invalid:?}");
        }
    }

    #[test]
    fn every_named_variant_has_its_class() {
        let cases: Vec<(Result<RunResult, RunError>, &str)> = vec![
            (ok(StopReason::Completed), "completed"),
            (ok(StopReason::Stopped { reason: "r".into() }), "stopped"),
            (ok(StopReason::Deferred { calls: vec![] }), "deterministic"),
            (Err(RunError::MaxIterations), "deterministic"),
            (Err(RunError::Timeout), "deterministic"),
            (Err(RunError::InvalidResume(InvalidResume::NoOpenDeferrals)), "deterministic+close"),
            (Err(agent(AgentError::MaxTurnsExceeded(16))), "deterministic"),
            (Err(agent(AgentError::MaxIterationsExceeded { max: 3 })), "deterministic"),
            (Err(agent(AgentError::Guardrail { kind: GuardrailKind::InputPolicy })), "deterministic"),
            (
                Err(agent(AgentError::HookDenied {
                    event: "OnRunStart".into(),
                    reason: "no".into(),
                })),
                "deterministic",
            ),
            (
                Err(agent(AgentError::InvalidStructuredOutput {
                    schema_errors: vec!["e".into()],
                    final_text: "t".into(),
                })),
                "deterministic",
            ),
            (Err(agent(AgentError::MaxAgentDepthExceeded { depth: 9, max: 8 })), "deterministic"),
            (Err(agent(AgentError::MaxHandoffsExceeded { limit: 4 })), "deterministic"),
            (Err(agent(AgentError::Tool(ToolError::Denied { reason: "no".into() }))), "deterministic"),
            (Err(agent(AgentError::InvalidInjection { reason: "r".into() })), "deterministic"),
            (Err(agent(AgentError::NotImplemented { feature: "f" })), "deterministic"),
            (Err(agent(AgentError::Incomplete { stop_reason: StopReason::Completed })), "deterministic"),
            (Err(agent_model(ModelError::Refused { reason: "policy".into() })), "deterministic"),
            (Err(agent_model(ModelError::ContextLengthExceeded)), "deterministic+close"),
            (Err(agent_model(ModelError::RateLimited { retry_after_ms: Some(5000) })), "host_fault+5000"),
            (Err(agent_model(ModelError::RateLimited { retry_after_ms: None })), "host_fault"),
            (Err(agent_model(ModelError::QuotaExceeded { message: "m".into() })), "host_fault"),
            (Err(agent_model(ModelError::QuotaExceeded { message: String::new() })), "host_fault"),
            (Err(agent_model(ModelError::Unavailable)), "host_fault"),
            (Err(agent_model(ModelError::Transport("x".into()))), "host_fault"),
            (Err(agent_model(rejected(401))), "host_fault"),
            (Err(agent_model(rejected(403))), "host_fault"),
            (Err(agent_model(rejected(404))), "host_fault"),
            (Err(agent_model(rejected(400))), "deterministic"),
            (Err(agent_model(rejected(413))), "deterministic"),
            (Err(agent_model(rejected(418))), "transient"),
            (Err(agent_model(ModelError::Other(anyhow::Error::new(GatewayBackOff { retry_after_ms: 120_000 })))), "host_fault+120000"),
            (Err(agent_model(ModelError::Other(anyhow::anyhow!("x")))), "transient"),
            (Err(agent(AgentError::Session(SessionError::Unavailable))), "transient"),
            (Err(agent(AgentError::Other(anyhow::anyhow!("x")))), "transient"),
            (Err(RunError::SessionWrite(SessionError::Unavailable)), "transient"),
            (Err(RunError::Other(anyhow::anyhow!("x"))), "transient"),
            (Err(RunError::Cancelled), "cancelled"),
        ];
        for (input, want) in cases {
            let shown = format!("{input:?}");
            assert_eq!(label(&classify(input, None)), want, "input: {shown}");
        }
    }

    #[test]
    fn a_credential_rejection_says_so() {
        match classify(Err(agent_model(rejected(401))), None) {
            RunEnd::HostFault {
                error,
                retry_after: None,
                scope: FaultScope::Host,
            } => {
                assert!(error.starts_with("the gateway rejected the agent host credential (status 401, e)"), "{error}");
                assert!(error.ends_with(": m"), "{error}");
            }
            other => panic!("expected a host fault, got {other:?}"),
        }
    }

    /// The breaker scope of a host fault (spec D16), or `None` for any other end.
    fn scope(end: &RunEnd) -> Option<FaultScope> {
        match end {
            RunEnd::HostFault { scope, .. } => Some(*scope),
            _ => None,
        }
    }

    #[test]
    fn a_401_host_fault_is_host_wide() {
        let end = classify(Err(agent_model(rejected(401))), None);
        assert_eq!(scope(&end), Some(FaultScope::Host), "{end:?}");
    }

    #[test]
    fn a_403_and_a_404_host_fault_are_model_scoped() {
        for status in [403, 404] {
            for error_type in ["permission_error", "not_found_error", "invalid_request_error"] {
                let rejected = ModelError::Rejected {
                    status,
                    error_type: error_type.into(),
                    message: "m".into(),
                };
                let end = classify(Err(agent_model(rejected)), None);
                assert_eq!(scope(&end), Some(FaultScope::Model), "{status} {error_type}: {end:?}");
            }
        }
    }

    /// A quota refusal can be the account limit of one vendor, so it pauses only the model.
    #[test]
    fn a_quota_host_fault_is_model_scoped() {
        for message in ["m", ""] {
            let end = classify(Err(agent_model(ModelError::QuotaExceeded { message: message.into() })), None);
            assert_eq!(scope(&end), Some(FaultScope::Model), "{message:?}: {end:?}");
        }
    }

    /// A slow model pauses only its own runs. The text has no "gateway link failed", because the
    /// link is not the likely cause.
    #[test]
    fn a_silent_model_host_fault_is_model_scoped() {
        let end = classify(Err(agent_model(ModelError::Transport(format!("{MODEL_SILENT}: x")))), None);
        match end {
            RunEnd::HostFault { error, retry_after: None, scope } => {
                assert_eq!(error, "no data of the model came before the read timeout ended: x");
                assert_eq!(scope, FaultScope::Model);
            }
            other => panic!("expected a host fault with no retry_after, got {other:?}"),
        }
        // Only the start of the text counts: a provider text that quotes it is a failed link.
        let end = classify(Err(agent_model(ModelError::Transport(format!("x: {MODEL_SILENT}")))), None);
        assert_eq!(scope(&end), Some(FaultScope::Host), "{end:?}");
    }

    #[test]
    fn the_link_and_limit_host_faults_are_host_wide() {
        let cases = [
            ModelError::RateLimited { retry_after_ms: Some(60_000) },
            ModelError::Other(anyhow::Error::new(GatewayBackOff { retry_after_ms: 60_000 })),
            ModelError::Unavailable,
            ModelError::Transport("x".into()),
        ];
        for e in cases {
            let shown = format!("{e:?}");
            let end = classify(Err(agent_model(e)), None);
            assert_eq!(scope(&end), Some(FaultScope::Host), "{shown}: {end:?}");
        }
    }

    #[test]
    fn an_empty_message_leaves_no_trailing_separator() {
        let empty = ModelError::Rejected {
            status: 401,
            error_type: String::new(),
            message: String::new(),
        };
        match classify(Err(agent_model(empty)), None) {
            RunEnd::HostFault { error, .. } => assert_eq!(error, "the gateway rejected the agent host credential (status 401)"),
            other => panic!("expected a host fault, got {other:?}"),
        }
    }

    #[test]
    fn a_budget_refusal_says_so() {
        for (message, want) in [
            ("m", "the gateway budget or the vendor account limit refused the call: m"),
            ("", "the gateway budget or the vendor account limit refused the call"),
        ] {
            match classify(Err(agent_model(ModelError::QuotaExceeded { message: message.into() })), None) {
                RunEnd::HostFault { error, retry_after: None, .. } => assert_eq!(error, want),
                other => panic!("expected a host fault with no retry_after, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_missing_route_and_a_failed_link_say_so() {
        match classify(Err(agent_model(rejected(404))), None) {
            RunEnd::HostFault { error, .. } => assert!(error.starts_with("the gateway route is off, or the gateway does not know the model (status 404, e)"), "{error}"),
            other => panic!("expected a host fault, got {other:?}"),
        }
        match classify(Err(agent_model(ModelError::Transport("refused".into()))), None) {
            RunEnd::HostFault { error, .. } => assert_eq!(error, "the gateway link failed: refused"),
            other => panic!("expected a host fault, got {other:?}"),
        }
    }

    #[test]
    fn the_usage_is_copied() {
        let mut r = RunResult::default();
        let mut usage = TokenUsage::default();
        usage.input_tokens = 7;
        usage.output_tokens = 3;
        usage.cached_input_tokens = 1;
        usage.cache_creation_input_tokens = 5;
        usage.reasoning_tokens = 2;
        usage.total_tokens = 10;
        r.usage = usage;
        r.final_output = "done".to_owned();
        let want = RunUsage {
            input_tokens: 7,
            output_tokens: 3,
            cached_input_tokens: 1,
            cache_creation_input_tokens: 5,
            reasoning_tokens: 2,
        };
        assert_eq!(
            classify(Ok(r), None),
            RunEnd::Completed {
                output: "done".to_owned(),
                usage: want
            }
        );
    }

    #[test]
    fn the_usage_maps_the_cache_write_tokens() {
        let mut u = TokenUsage::default();
        u.input_tokens = 100;
        u.cached_input_tokens = 60;
        u.cache_creation_input_tokens = 30;
        let got = super::to_run_usage(&u);
        assert_eq!(got.input_tokens, 100);
        assert_eq!(got.cached_input_tokens, 60);
        assert_eq!(got.cache_creation_input_tokens, 30);
    }

    #[test]
    fn nul_in_an_error_text_is_replaced() {
        let end = classify(Err(agent_model(ModelError::Refused { reason: "a\u{0}".into() })), None);
        match end {
            RunEnd::Deterministic { error, close_thread: false } => {
                assert!(error.contains('\u{FFFD}'), "{error:?}");
                assert!(!error.contains('\u{0}'), "{error:?}");
            }
            other => panic!("expected a deterministic end, got {other:?}"),
        }
    }

    #[test]
    fn the_last_call_usage_is_copied() {
        let mut r = RunResult::default();
        let mut total = TokenUsage::default();
        total.input_tokens = 900;
        let mut last = TokenUsage::default();
        last.input_tokens = 130;
        last.output_tokens = 4;
        last.cached_input_tokens = 100;
        last.cache_creation_input_tokens = 20;
        last.reasoning_tokens = 1;
        r.usage = total;
        r.last_call_usage = Some(last);
        let got = last_call_usage(&Ok(r)).expect("the usage of the last call");
        assert_eq!(
            got,
            RunUsage {
                input_tokens: 130,
                output_tokens: 4,
                cached_input_tokens: 100,
                cache_creation_input_tokens: 20,
                reasoning_tokens: 1,
            }
        );
    }

    fn input_usage(input_tokens: u64) -> TokenUsage {
        let mut u = TokenUsage::default();
        u.input_tokens = input_tokens;
        u
    }

    #[test]
    fn run_usage_takes_the_run_result_on_ok() {
        let mut r = RunResult::default();
        r.usage = input_usage(10);
        assert_eq!(run_usage(&Ok(r), Some(input_usage(99))), Some(input_usage(10)));
        assert_eq!(run_usage(&Ok(RunResult::default()), Some(input_usage(99))), Some(TokenUsage::default()), "no gate on the value");
    }

    #[test]
    fn run_usage_takes_the_recorder_total_on_err() {
        assert_eq!(run_usage(&Err(RunError::Timeout), Some(input_usage(99))), Some(input_usage(99)));
        assert_eq!(run_usage(&Err(RunError::Timeout), None), None);
    }

    #[test]
    fn no_model_call_gives_no_last_call_usage() {
        assert_eq!(last_call_usage(&Ok(RunResult::default())), None);
        assert_eq!(last_call_usage(&Err(RunError::Timeout)), None);
    }

    #[test]
    fn every_flush_result_has_its_end() {
        let cases: Vec<(Result<RunResult, RunError>, FlushEnd)> = vec![
            (ok(StopReason::Completed), FlushEnd::Done),
            (ok(StopReason::Stopped { reason: "r".into() }), FlushEnd::Done),
            (Err(agent_model(ModelError::ContextLengthExceeded)), FlushEnd::ContextExceeded),
            (Err(RunError::Cancelled), FlushEnd::Cancelled),
            (
                Err(agent(AgentError::MaxTurnsExceeded(5))),
                FlushEnd::Failed {
                    error: RunError::Agent(AgentError::MaxTurnsExceeded(5)).to_string(),
                },
            ),
            (Err(RunError::Timeout), FlushEnd::Failed { error: RunError::Timeout.to_string() }),
            (
                Err(agent_model(ModelError::Refused { reason: "policy".into() })),
                FlushEnd::Failed {
                    error: RunError::Agent(AgentError::Model(ModelError::Refused { reason: "policy".into() })).to_string(),
                },
            ),
            (
                Err(agent_model(ModelError::Unavailable)),
                FlushEnd::Failed {
                    error: RunError::Agent(AgentError::Model(ModelError::Unavailable)).to_string(),
                },
            ),
        ];
        for (input, want) in cases {
            let shown = format!("{input:?}");
            assert_eq!(flush_end(input, None), want, "input: {shown}");
        }
    }

    #[test]
    fn nul_in_a_flush_error_is_replaced() {
        match flush_end(Err(agent_model(ModelError::Refused { reason: "a\u{0}".into() })), None) {
            FlushEnd::Failed { error } => assert!(!error.contains('\u{0}') && error.contains('\u{FFFD}'), "{error:?}"),
            other => panic!("expected a failed flush, got {other:?}"),
        }
    }

    /// The model window of the window tests.
    const WINDOW: u32 = 200_000;

    /// A run that ends with `stop_reason` and whose last model call has this usage. `input` holds
    /// the uncached, the cache-read and the cache-write tokens, as Helikon reports it.
    fn ended_with(stop_reason: StopReason, input: u64, output: u64) -> Result<RunResult, RunError> {
        let mut last = TokenUsage::default();
        last.input_tokens = input;
        last.output_tokens = output;
        last.cached_input_tokens = input / 2;
        let mut r = RunResult::default();
        r.stop_reason = stop_reason;
        r.final_output = "cut".to_owned();
        r.last_call_usage = Some(last);
        Ok(r)
    }

    #[test]
    fn a_run_whose_last_call_fills_the_window_is_deterministic_and_closes_the_thread() {
        for stop in [StopReason::Completed, StopReason::Stopped { reason: "r".into() }] {
            for (input, output) in [(190_000, 10_000), (199_999, 1), (150_000, 60_000)] {
                let end = classify(ended_with(stop.clone(), input, output), Some(WINDOW));
                assert_eq!(
                    end,
                    RunEnd::Deterministic {
                        error: CONTEXT_WINDOW_STOP.to_owned(),
                        close_thread: true
                    },
                    "{stop:?} {input}+{output}"
                );
            }
        }
    }

    #[test]
    fn a_run_one_token_below_the_window_keeps_its_end() {
        let end = classify(ended_with(StopReason::Completed, 190_000, 9_999), Some(WINDOW));
        assert_eq!(label(&end), "completed", "{end:?}");
        let end = classify(ended_with(StopReason::Stopped { reason: "r".into() }, 190_000, 9_999), Some(WINDOW));
        assert_eq!(label(&end), "stopped", "{end:?}");
    }

    #[test]
    fn a_full_window_without_limits_or_usage_keeps_its_end() {
        assert_eq!(label(&classify(ended_with(StopReason::Completed, 190_000, 10_000), None)), "completed");
        assert_eq!(label(&classify(ok(StopReason::Completed), Some(WINDOW))), "completed", "no model call, no usage");
    }

    /// A deferred stop with no call is a host defect. It stays the deterministic failure.
    #[test]
    fn an_empty_deferred_stop_is_a_deterministic_failure() {
        let end = classify(ok(StopReason::Deferred { calls: vec![] }), None);
        assert_eq!(
            end,
            RunEnd::Deterministic {
                error: "the run stopped on a deferred tool call with no call".to_owned(),
                close_thread: false,
            }
        );
    }

    #[test]
    fn a_deferred_stop_with_calls_is_a_deferred_end() {
        use paigasus_helikon::core::PendingToolCall;
        let calls = vec![
            PendingToolCall::new("def-1", "call_1", "send_mail", serde_json::json!({"to": "a"}), "p", vec![]),
            PendingToolCall::new("def-2", "call_2", "send_mail", serde_json::json!({"to": "b"}), "p", vec!["sub".to_owned()]),
        ];
        // The window rule does not apply: the last call fills the window, and the end stays deferred.
        let mut result = ended_with(StopReason::Deferred { calls: calls.clone() }, 190_000, 10_000).expect("ok");
        result.usage.input_tokens = 7;
        result.usage.output_tokens = 9;
        let end = classify(Ok(result), Some(WINDOW));
        match end {
            RunEnd::Deferred { output, calls: got, usage } => {
                assert_eq!(output, "cut");
                assert_eq!(got, calls);
                assert_eq!((usage.input_tokens, usage.output_tokens), (7, 9));
            }
            other => panic!("expected a deferred end, got {other:?}"),
        }
    }

    /// The window rule applies only to `Completed` and `Stopped`. Another stop keeps its class.
    #[test]
    fn a_deferred_stop_that_fills_the_window_keeps_its_class() {
        let end = classify(ended_with(StopReason::Deferred { calls: vec![] }, 190_000, 10_000), Some(WINDOW));
        assert_eq!(label(&end), "deterministic", "{end:?}");
    }

    #[test]
    fn an_error_keeps_its_class_with_a_window() {
        assert_eq!(label(&classify(Err(agent_model(ModelError::ContextLengthExceeded)), Some(WINDOW))), "deterministic+close");
        assert_eq!(label(&classify(Err(RunError::Timeout), Some(WINDOW))), "deterministic");
    }

    #[test]
    fn fills_window_sums_the_input_and_the_output() {
        let usage = |input: u64, output: u64| {
            let mut u = TokenUsage::default();
            u.input_tokens = input;
            u.output_tokens = output;
            u
        };
        assert!(fills_window(Some(&usage(100, 28)), Some(128)));
        assert!(fills_window(Some(&usage(100, 29)), Some(128)));
        assert!(!fills_window(Some(&usage(100, 27)), Some(128)));
        assert!(!fills_window(None, Some(128)));
        assert!(!fills_window(Some(&usage(100, 28)), None));
        assert!(fills_window(Some(&usage(u64::MAX, 1)), Some(128)), "the sum saturates");
    }

    #[test]
    fn a_flush_whose_last_call_fills_the_window_is_context_exceeded() {
        assert_eq!(flush_end(ended_with(StopReason::Completed, 190_000, 10_000), Some(WINDOW)), FlushEnd::ContextExceeded);
        assert_eq!(
            flush_end(ended_with(StopReason::Stopped { reason: "r".into() }, 190_000, 10_000), Some(WINDOW)),
            FlushEnd::ContextExceeded
        );
        assert_eq!(flush_end(ended_with(StopReason::Completed, 190_000, 9_999), Some(WINDOW)), FlushEnd::Done);
        assert_eq!(flush_end(ended_with(StopReason::Completed, 190_000, 10_000), None), FlushEnd::Done);
    }

    /// The record of a last call that ended with `finish` and used `input` plus `output` tokens.
    fn recorded(finish: Option<FinishReason>, input: u64, output: u64) -> LastCall {
        let mut usage = TokenUsage::default();
        usage.input_tokens = input;
        usage.output_tokens = output;
        LastCall { finish, usage: Some(usage) }
    }

    #[test]
    fn window_stop_treats_an_unknown_finish_like_no_finish() {
        let mut full = TokenUsage::default();
        full.input_tokens = 190_000;
        full.output_tokens = 10_000;
        let other = FinishReason::Other("x".into());
        assert!(window_stop(Some(&other), Some(&full), Some(WINDOW)), "unknown finish at the window");
        full.output_tokens = 9_999;
        assert!(!window_stop(Some(&other), Some(&full), Some(WINDOW)), "one token below");
    }

    /// An unknown finish at the window closes the thread, in a run and in a flush.
    #[test]
    fn an_unknown_finish_at_the_window_closes_the_thread() {
        let last = recorded(Some(FinishReason::Other("x".into())), 190_000, 10_000);
        let end = super::classify(ended_with(StopReason::Completed, 190_000, 10_000), Some(WINDOW), &last);
        assert_eq!(
            end,
            RunEnd::Deterministic {
                error: CONTEXT_WINDOW_STOP.to_owned(),
                close_thread: true
            }
        );
        assert_eq!(super::flush_end(ended_with(StopReason::Completed, 190_000, 10_000), Some(WINDOW), &last), FlushEnd::ContextExceeded);
        let below = recorded(Some(FinishReason::Other("x".into())), 190_000, 9_999);
        assert_eq!(label(&super::classify(ended_with(StopReason::Completed, 190_000, 9_999), Some(WINDOW), &below)), "completed");
    }

    #[test]
    fn window_stop_needs_a_length_finish_when_one_is_recorded() {
        let mut full = TokenUsage::default();
        full.input_tokens = 190_000;
        full.output_tokens = 10_000;
        assert!(window_stop(Some(&FinishReason::Length), Some(&full), Some(WINDOW)));
        assert!(window_stop(None, Some(&full), Some(WINDOW)), "no recorded finish: the usage decides");
        for finish in [FinishReason::Stop, FinishReason::ToolCalls, FinishReason::ContentFilter] {
            assert!(!window_stop(Some(&finish), Some(&full), Some(WINDOW)), "{finish:?}");
        }
        full.output_tokens = 9_999;
        assert!(!window_stop(Some(&FinishReason::Length), Some(&full), Some(WINDOW)), "one token below");
    }

    /// A normal end at or above the configured window does not close the thread: the configured
    /// window can be lower than the real one (M8).
    #[test]
    fn a_stop_at_the_window_does_not_close_the_thread() {
        for stop in [StopReason::Completed, StopReason::Stopped { reason: "r".into() }] {
            let want = if matches!(stop, StopReason::Completed) { "completed" } else { "stopped" };
            for (input, output) in [(190_000, 10_000), (250_000, 1)] {
                let end = super::classify(ended_with(stop.clone(), input, output), Some(WINDOW), &recorded(Some(FinishReason::Stop), input, output));
                assert_eq!(label(&end), want, "{stop:?} {input}+{output}: {end:?}");
            }
        }
        let flush = super::flush_end(ended_with(StopReason::Completed, 190_000, 10_000), Some(WINDOW), &recorded(Some(FinishReason::Stop), 190_000, 10_000));
        assert_eq!(flush, FlushEnd::Done);
    }

    /// SMA-996: a content-filter finish fails the run and keeps the thread, also at the window.
    #[test]
    fn a_content_filter_finish_is_deterministic_and_keeps_the_thread() {
        for stop in [StopReason::Completed, StopReason::Stopped { reason: "r".into() }] {
            for (input, output) in [(10, 1), (190_000, 10_000)] {
                let last = recorded(Some(FinishReason::ContentFilter), input, output);
                let end = super::classify(ended_with(stop.clone(), input, output), Some(WINDOW), &last);
                assert_eq!(
                    end,
                    RunEnd::Deterministic {
                        error: CONTENT_FILTER_STOP.to_owned(),
                        close_thread: false
                    },
                    "{stop:?} {input}+{output}"
                );
            }
        }
    }

    /// SMA-996: a flush that the content filter cut fails, as a refused Anthropic flush does.
    #[test]
    fn a_content_filter_flush_is_failed() {
        for stop in [StopReason::Completed, StopReason::Stopped { reason: "r".into() }] {
            for (input, output) in [(10, 1), (190_000, 10_000)] {
                let last = recorded(Some(FinishReason::ContentFilter), input, output);
                assert_eq!(
                    super::flush_end(ended_with(stop.clone(), input, output), Some(WINDOW), &last),
                    FlushEnd::Failed {
                        error: CONTENT_FILTER_STOP.to_owned()
                    },
                    "{stop:?} {input}+{output}"
                );
            }
        }
    }

    #[test]
    fn a_length_stop_at_the_window_closes_the_thread() {
        let last = recorded(Some(FinishReason::Length), 190_000, 10_000);
        let end = super::classify(ended_with(StopReason::Completed, 190_000, 10_000), Some(WINDOW), &last);
        assert_eq!(
            end,
            RunEnd::Deterministic {
                error: CONTEXT_WINDOW_STOP.to_owned(),
                close_thread: true
            }
        );
        let below = recorded(Some(FinishReason::Length), 190_000, 9_999);
        assert_eq!(label(&super::classify(ended_with(StopReason::Completed, 190_000, 9_999), Some(WINDOW), &below)), "completed");
        assert_eq!(super::flush_end(ended_with(StopReason::Completed, 190_000, 10_000), Some(WINDOW), &last), FlushEnd::ContextExceeded);
    }

    /// A model that plays one fixed turn on each call.
    struct OneTurn(Vec<ModelEvent>);

    #[async_trait::async_trait]
    impl Model for OneTurn {
        async fn invoke(&self, _request: ModelRequest, _cancel: CancellationToken) -> Result<BoxStream<'static, Result<ModelEvent, ModelError>>, ModelError> {
            Ok(Box::pin(futures::stream::iter(self.0.clone().into_iter().map(Ok))))
        }

        fn capabilities(&self) -> ModelCapabilities {
            ModelCapabilities::default()
        }
    }

    /// A tool-call turn cut with `finish` whose call used `input` plus `output` tokens, through the
    /// real run loop. `ToolCallsNotRun` is `#[non_exhaustive]`, so only the loop can make it.
    async fn cut_tool_call(finish: FinishReason, input: u32, output: u32) -> (Result<RunResult, RunError>, LastCall) {
        let events = vec![
            ModelEvent::ToolCallDelta {
                call_id: "call-1".into(),
                name: Some("probe".into()),
                args_delta: "{\"a\": \"cu".into(),
            },
            ModelEvent::Usage {
                input_tokens: input,
                output_tokens: output,
                cached_input_tokens: Some(input / 2),
                cache_creation_input_tokens: None,
                reasoning_tokens: None,
            },
            ModelEvent::Finish { reason: finish },
        ];
        let recorder = CallRecorder::new(SharedModel::new(OneTurn(events)));
        let agent = LlmAgent::builder::<()>().name("cut").model(SharedModel::new(recorder.clone())).instructions("i").build();
        let ctx = RunContext::new(
            Arc::new(()),
            Arc::new(MemorySession::new()) as Arc<dyn Session>,
            HookRegistry::new(),
            TracerHandle::default(),
            CancellationToken::new(),
        )
        .with_deferred_tool_calls(false);
        let mut input_items = AgentInput::new();
        input_items.messages = vec![Item::UserMessage {
            content: vec![ContentPart::Text { text: "go".to_owned() }],
        }];
        let result = TokioRunner.run(&agent, ctx, input_items, RunConfig::new()).await;
        (result, recorder.last_call())
    }

    /// A tool that the model never calls.
    struct KnownTool(serde_json::Value);

    #[async_trait::async_trait]
    impl Tool<()> for KnownTool {
        fn name(&self) -> &str {
            "known"
        }
        fn description(&self) -> &str {
            "A tool that the model never calls."
        }
        fn schema(&self) -> &serde_json::Value {
            &self.0
        }
        fn effect(&self) -> ToolEffect {
            ToolEffect::ReadOnly
        }
        async fn invoke(&self, _ctx: &ToolContext<()>, _args: serde_json::Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::new(serde_json::Value::Null))
        }
    }

    /// Run `agent` through the real loop on a new session.
    async fn run_loop(agent: LlmAgent<(), SharedModel>) -> Result<RunResult, RunError> {
        let ctx = RunContext::new(
            Arc::new(()),
            Arc::new(MemorySession::new()) as Arc<dyn Session>,
            HookRegistry::new(),
            TracerHandle::default(),
            CancellationToken::new(),
        )
        .with_deferred_tool_calls(false);
        let mut input_items = AgentInput::new();
        input_items.messages = vec![Item::UserMessage {
            content: vec![ContentPart::Text { text: "go".to_owned() }],
        }];
        TokioRunner.run(&agent, ctx, input_items, RunConfig::new()).await
    }

    /// `ToolCallsWithoutTools` is `#[non_exhaustive]`, so only the loop can make it. The agent has
    /// no tools, and the model calls one.
    #[tokio::test]
    async fn a_tool_call_without_tools_ends_deterministic() {
        let events = vec![
            ModelEvent::ToolCallDelta {
                call_id: "call-1".into(),
                name: Some("nope".into()),
                args_delta: "{}".into(),
            },
            ModelEvent::Finish { reason: FinishReason::ToolCalls },
        ];
        let result = run_loop(LlmAgent::builder::<()>().name("bare").model(SharedModel::new(OneTurn(events))).instructions("i").build()).await;
        assert!(matches!(&result, Err(RunError::Agent(AgentError::ToolCallsWithoutTools { .. }))), "{result:?}");
        match super::classify(result, None, &LastCall::default()) {
            RunEnd::Deterministic { error, close_thread: false } => {
                assert!(error.contains("nope"), "the text names the tool: {error}");
            }
            other => panic!("expected a deterministic end that keeps the thread open, got {other:?}"),
        }
    }

    /// `UnknownToolCallsRepeated` is `#[non_exhaustive]`, so only the loop can make it. The model
    /// calls a tool that the agent does not have on every turn, until the loop stops the run.
    #[tokio::test]
    async fn repeated_unknown_tool_calls_end_deterministic() {
        let events = vec![
            ModelEvent::ToolCallDelta {
                call_id: "call-1".into(),
                name: Some("nope".into()),
                args_delta: "{}".into(),
            },
            ModelEvent::Finish { reason: FinishReason::ToolCalls },
        ];
        // The agent needs one tool: with no tool at all, the loop ends the run with another error.
        let agent = LlmAgent::builder::<()>()
            .name("unknown")
            .model(SharedModel::new(OneTurn(events)))
            .instructions("i")
            .tool(KnownTool(serde_json::json!({"type": "object"})))
            .build();
        let result = run_loop(agent).await;
        assert!(matches!(&result, Err(RunError::Agent(AgentError::UnknownToolCallsRepeated { .. }))), "{result:?}");
        match super::classify(result, None, &LastCall::default()) {
            RunEnd::Deterministic { error, close_thread: false } => {
                assert!(error.contains("nope"), "the text names the unknown tool: {error}");
            }
            other => panic!("expected a deterministic end that keeps the thread open, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_tool_call_turn_cut_at_the_window_closes_the_thread() {
        let (result, last) = cut_tool_call(FinishReason::Length, 190_000, 10_000).await;
        assert!(
            matches!(
                &result,
                Err(RunError::Agent(AgentError::ToolCallsNotRun {
                    finish_reason: Some(FinishReason::Length),
                    ..
                }))
            ),
            "{result:?}"
        );
        match super::classify(result, Some(WINDOW), &last) {
            RunEnd::Deterministic { error, close_thread: true } => {
                assert!(error.starts_with(CONTEXT_WINDOW_STOP), "{error}");
                assert!(error.contains("probe"), "the text names the tool call that did not run: {error}");
            }
            other => panic!("expected a deterministic end that closes the thread, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_tool_call_turn_cut_one_token_below_the_window_keeps_its_class() {
        let (result, last) = cut_tool_call(FinishReason::Length, 190_000, 9_999).await;
        assert_eq!(label(&super::classify(result, Some(WINDOW), &last)), "deterministic");
        let (result, last) = cut_tool_call(FinishReason::Length, 190_000, 10_000).await;
        assert_eq!(label(&super::classify(result, None, &last)), "deterministic", "no limits, no window");
        let (result, last) = cut_tool_call(FinishReason::ContentFilter, 190_000, 10_000).await;
        assert_eq!(label(&super::classify(result, Some(WINDOW), &last)), "deterministic", "only `Length` is a window stop");
    }

    #[tokio::test]
    async fn a_flush_tool_call_turn_cut_at_the_window_is_context_exceeded() {
        let (result, last) = cut_tool_call(FinishReason::Length, 190_000, 10_000).await;
        assert_eq!(super::flush_end(result, Some(WINDOW), &last), FlushEnd::ContextExceeded);
        let (result, last) = cut_tool_call(FinishReason::Length, 190_000, 9_999).await;
        assert!(matches!(super::flush_end(result, Some(WINDOW), &last), FlushEnd::Failed { .. }), "one token below fails the flush");
    }
}
