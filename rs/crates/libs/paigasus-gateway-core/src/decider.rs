// SPDX-License-Identifier: Apache-2.0
//! The decider port (spec D18). SMA-752 adds the Cedar decider behind the same trait.
//!
//! The arguments are owned (`Arc`s and a `Vec`), and the future is `'static`, so the gateway can
//! keep a pending decision inside its relay state without borrowing the interceptor.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use uuid::Uuid;

use crate::attribution::CallAttribution;
use crate::decision_log::DecisionDetail;
use crate::interceptor::DeciderError;
use crate::policy::PolicySnapshot;
use crate::session::SessionContext;
use crate::turn::ToolTurn;
use crate::types::{Decision, ToolCall};

/// The port that a decider uses to charge tokens to the budget of the request (SMA-857).
/// The gateway sets it after the limits admission. A decider that uses a model charges the
/// tokens of that use here.
pub trait TokenCharger: Send + Sync + std::fmt::Debug {
    /// Charge `tokens`, the total tokens of one judge call, to the budget of the tenant.
    fn charge(&self, tokens: u64);
}

/// Who is asking, captured in the handler. Inside the stream `current_ids()` is `None`
/// (SMA-504 § 4.3), so the request id comes in here.
///
/// No `PartialEq`: the policy snapshot holds a Cedar policy set, and nothing compares a context
/// (preflight F7).
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct DecisionContext {
    pub principal: String,
    pub scope: String,
    pub request_id: Option<String>,
    /// The request's policy snapshot (D30). `None` when the tool policy is off.
    pub policy: Option<Arc<PolicySnapshot>>,
    /// The id of the API key of the request, when it has one (SMA-755). Empty by default.
    pub api_key_id: Option<String>,
    /// The ingress label of the request (SMA-755). Empty by default.
    pub ingress: String,
    /// The model of the request (SMA-755). Empty by default.
    pub model: String,
    /// The session of the request (SMA-753). `None` when the gateway keeps no session.
    pub session: Option<Arc<SessionContext>>,
    /// The token charger of the request (SMA-857). `None` until the gateway sets it.
    pub charger: Option<Arc<dyn TokenCharger>>,
    /// The vendor model id that the model route of the request names (SMA-986). `model` keeps the
    /// name that the client sent. `None` until the gateway sets it.
    pub vendor_model: Option<String>,
    /// The id of the model credential that the call uses (SMA-986). An id, not a secret.
    pub model_credential_id: Option<Uuid>,
    /// The generation of that credential (SMA-986).
    pub credential_generation: Option<i64>,
    /// The ids and labels of this call for the record of a system call that it causes (SMA-1173).
    /// `None` until the gateway sets it, and with usage off.
    pub attribution: Option<Arc<CallAttribution>>,
}

impl DecisionContext {
    #[must_use]
    pub fn new(principal: impl Into<String>, scope: impl Into<String>, request_id: Option<String>) -> Self {
        DecisionContext {
            principal: principal.into(),
            scope: scope.into(),
            request_id,
            policy: None,
            api_key_id: None,
            ingress: String::new(),
            model: String::new(),
            session: None,
            charger: None,
            vendor_model: None,
            model_credential_id: None,
            credential_generation: None,
            attribution: None,
        }
    }

    /// Attach the request facts that the decision log records (SMA-755).
    #[must_use]
    pub fn with_request(mut self, api_key_id: Option<String>, ingress: impl Into<String>, model: impl Into<String>) -> Self {
        self.api_key_id = api_key_id;
        self.ingress = ingress.into();
        self.model = model.into();
        self
    }

    /// Attach the request's policy snapshot (D30).
    #[must_use]
    pub fn with_policy(mut self, snapshot: Arc<PolicySnapshot>) -> Self {
        self.policy = Some(snapshot);
        self
    }

    /// Attach the session of the request (SMA-753).
    #[must_use]
    pub fn with_session(mut self, s: Arc<SessionContext>) -> Self {
        self.session = Some(s);
        self
    }

    /// Attach the token charger of the request (SMA-857).
    #[must_use]
    pub fn with_charger(mut self, charger: Arc<dyn TokenCharger>) -> Self {
        self.charger = Some(charger);
        self
    }

    /// Attach the model route of the request (SMA-986): the vendor model id, and the id and the
    /// generation of the credential. `model` does not change.
    #[must_use]
    pub fn with_model_route(mut self, vendor_model: String, credential_id: Uuid, generation: i64) -> Self {
        self.vendor_model = Some(vendor_model);
        self.model_credential_id = Some(credential_id);
        self.credential_generation = Some(generation);
        self
    }

    /// Attach the attribution of the call (SMA-1173).
    #[must_use]
    pub fn with_attribution(mut self, attribution: Arc<CallAttribution>) -> Self {
        self.attribution = Some(attribution);
        self
    }
}

/// The decision of one call, with what the decider knows about it for the decision log (SMA-755).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct DecidedCall {
    pub decision: Decision,
    /// The detail for the record. `None` when the decider has nothing to add.
    pub detail: Option<Arc<DecisionDetail>>,
    /// The id of the decision record of this call. A block notice carries it. `None` when the
    /// decider has no record id.
    pub decision_id: Option<Uuid>,
}

impl DecidedCall {
    #[must_use]
    pub fn new(decision: Decision, detail: Option<Arc<DecisionDetail>>) -> Self {
        Self { decision, detail, decision_id: None }
    }

    /// Set the decision id of the call.
    #[must_use]
    pub fn with_decision_id(mut self, id: Uuid) -> Self {
        self.decision_id = Some(id);
        self
    }
}

impl From<Decision> for DecidedCall {
    fn from(decision: Decision) -> Self {
        Self::new(decision, None)
    }
}

pub type DecideFuture = Pin<Box<dyn Future<Output = Result<Vec<DecidedCall>, DeciderError>> + Send + 'static>>;

/// Decides one completed hold. MUST return exactly one decision per call, in order: the
/// interceptor treats any other length as a decider error (D18).
pub trait ToolCallDecider: Send + Sync + 'static {
    fn decide(&self, ctx: Arc<DecisionContext>, turn: Arc<ToolTurn>, calls: Vec<ToolCall>) -> DecideFuture;

    /// Decide a hold that completed at `hold_start` (SMA-855 § 6.9, D35). The hold's
    /// `decide_timeout` counts from `hold_start`, not from this call: in a stream a hold can wait
    /// in the queue behind an earlier one. A decider with a deadline of its own (the detector
    /// pipeline) computes it from `hold_start`. The default ignores it and calls `decide`.
    fn decide_by(&self, ctx: Arc<DecisionContext>, turn: Arc<ToolTurn>, calls: Vec<ToolCall>, hold_start: Instant) -> DecideFuture {
        let _ = hold_start;
        self.decide(ctx, turn, calls)
    }

    /// Decide all the holds of a turn that completed at `hold_start` (SMA-857). The result is
    /// the decisions of all holds, joined in hold order. The default makes one `decide_by`
    /// future for each hold, then awaits them one after the other. The first `Err` is the result.
    fn decide_holds(&self, ctx: Arc<DecisionContext>, turn: Arc<ToolTurn>, holds: Vec<Vec<ToolCall>>, hold_start: Instant) -> DecideFuture {
        let futures: Vec<DecideFuture> = holds.into_iter().map(|hold| self.decide_by(Arc::clone(&ctx), Arc::clone(&turn), hold, hold_start)).collect();
        Box::pin(async move {
            let mut all = Vec::new();
            for fut in futures {
                all.extend(fut.await?);
            }
            Ok(all)
        })
    }
}

/// The only decider in SMA-749.
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowAll;

impl ToolCallDecider for AllowAll {
    fn decide(&self, _ctx: Arc<DecisionContext>, _turn: Arc<ToolTurn>, calls: Vec<ToolCall>) -> DecideFuture {
        let n = calls.len();
        Box::pin(std::future::ready(Ok(vec![DecidedCall::from(Decision::Allow); n])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ToolCall, ToolCallKind};

    fn call() -> ToolCall {
        ToolCall {
            choice: 0,
            position: 0,
            id: None,
            name: "x".into(),
            namespace: None,
            kind: ToolCallKind::Function,
            arguments: String::new(),
        }
    }

    fn ready(fut: DecideFuture) -> Result<Vec<Decision>, DeciderError> {
        ready_calls(fut).map(|v| v.into_iter().map(|d| d.decision).collect())
    }

    fn ready_calls(mut fut: DecideFuture) -> Result<Vec<DecidedCall>, DeciderError> {
        // The future is ready at once; poll it without a runtime.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(r) => r,
            std::task::Poll::Pending => panic!("pending"),
        }
    }

    #[test]
    fn the_model_route_keeps_the_client_model_name() {
        let ctx = DecisionContext::new("p", "s", None).with_request(None, "openai", "fast");
        assert_eq!((ctx.vendor_model.as_deref(), ctx.model_credential_id, ctx.credential_generation), (None, None, None));
        let cred = Uuid::from_u128(7);
        let ctx = ctx.with_model_route("gpt-4o".to_owned(), cred, 3);
        assert_eq!(ctx.model, "fast");
        assert_eq!(ctx.vendor_model.as_deref(), Some("gpt-4o"));
        assert_eq!(ctx.model_credential_id, Some(cred));
        assert_eq!(ctx.credential_generation, Some(3));
    }

    #[test]
    fn a_decision_converts_to_a_call_without_detail() {
        let d = DecidedCall::from(Decision::Allow);
        assert_eq!((d.decision, d.detail, d.decision_id), (Decision::Allow, None, None));
        assert_eq!(DecidedCall::new(Decision::Allow, None), DecidedCall::from(Decision::Allow));
    }

    #[test]
    fn allow_all_allows_every_call() {
        let fut = AllowAll.decide(Arc::new(DecisionContext::new("p", "s", None)), Arc::new(ToolTurn::Unavailable("test")), vec![call(), call()]);
        assert_eq!(ready(fut), Ok(vec![Decision::Allow, Decision::Allow]));
    }

    #[test]
    fn decide_by_defaults_to_decide() {
        let ctx = Arc::new(DecisionContext::new("p", "s", None));
        let turn = Arc::new(ToolTurn::Unavailable("test"));
        let by = ready_calls(AllowAll.decide_by(Arc::clone(&ctx), Arc::clone(&turn), vec![call(), call(), call()], Instant::now()));
        let plain = ready_calls(AllowAll.decide(ctx, turn, vec![call(), call(), call()]));
        assert_eq!(by, plain);
        assert_eq!(by.map(|v| v.len()), Ok(3));
        // Through a trait object too: the default method is part of the vtable.
        let d: Arc<dyn ToolCallDecider> = Arc::new(AllowAll);
        let fut = d.decide_by(Arc::new(DecisionContext::new("p", "s", None)), Arc::new(ToolTurn::Unavailable("test")), vec![call()], Instant::now());
        assert_eq!(ready(fut), Ok(vec![Decision::Allow]));
    }

    #[test]
    fn a_new_context_has_no_policy_and_with_policy_sets_it() {
        use crate::policy::{OnUnavailable, PolicySet, PolicySnapshot, TenantMode};
        let ctx = DecisionContext::new("p", "s", None);
        assert!(ctx.policy.is_none());
        let snap = Arc::new(PolicySnapshot::new(PolicySet::Unavailable, TenantMode::Enforce, OnUnavailable::Closed));
        let ctx = ctx.with_policy(Arc::clone(&snap));
        assert!(ctx.policy.as_ref().is_some_and(|p| Arc::ptr_eq(p, &snap)));
    }

    // Compile-time proof that the trait is object safe (the gateway holds it as `Arc<dyn …>`).
    const _: fn(&dyn ToolCallDecider) = |_| {};

    #[test]
    fn the_decider_works_through_a_trait_object() {
        let d: Arc<dyn ToolCallDecider> = Arc::new(AllowAll);
        let fut = d.decide(Arc::new(DecisionContext::new("p", "s", Some("r".into()))), Arc::new(ToolTurn::Unavailable("test")), vec![call()]);
        assert_eq!(ready(fut), Ok(vec![Decision::Allow]));
    }

    #[derive(Debug)]
    struct Probe;
    impl TokenCharger for Probe {
        fn charge(&self, _tokens: u64) {}
    }

    #[test]
    fn the_charger_is_absent_by_default_and_debug_names_no_value() {
        let ctx = DecisionContext::new("p", "s", None);
        assert!(ctx.charger.is_none());
        let ctx = ctx.with_charger(Arc::new(Probe));
        assert!(ctx.charger.is_some());
        ctx.charger.as_ref().expect("set").charge(3);
        assert!(!format!("{ctx:?}").is_empty());
    }

    #[derive(Default)]
    struct Shared {
        records: std::sync::Mutex<Vec<(usize, Instant)>>,
        in_flight: std::sync::atomic::AtomicUsize,
        max_in_flight: std::sync::atomic::AtomicUsize,
        polled: std::sync::atomic::AtomicUsize,
    }

    /// Pends once, then completes. Counts itself in flight from its first poll to its drop.
    struct Slow {
        shared: Arc<Shared>,
        result: Result<Vec<DecidedCall>, DeciderError>,
        started: bool,
    }
    impl Future for Slow {
        type Output = Result<Vec<DecidedCall>, DeciderError>;
        fn poll(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
            use std::sync::atomic::Ordering::SeqCst;
            if !self.started {
                self.started = true;
                self.shared.polled.fetch_add(1, SeqCst);
                let now = self.shared.in_flight.fetch_add(1, SeqCst) + 1;
                self.shared.max_in_flight.fetch_max(now, SeqCst);
                cx.waker().wake_by_ref();
                return std::task::Poll::Pending;
            }
            std::task::Poll::Ready(self.result.clone())
        }
    }
    impl Drop for Slow {
        fn drop(&mut self) {
            if self.started {
                self.shared.in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    struct Recorder {
        shared: Arc<Shared>,
        /// The 0-based index of the `decide_by` call that errs.
        fail_at: Option<usize>,
    }
    impl ToolCallDecider for Recorder {
        fn decide(&self, _c: Arc<DecisionContext>, _t: Arc<ToolTurn>, _calls: Vec<ToolCall>) -> DecideFuture {
            unreachable!("decide_holds goes through decide_by")
        }
        fn decide_by(&self, _c: Arc<DecisionContext>, _t: Arc<ToolTurn>, calls: Vec<ToolCall>, hold_start: Instant) -> DecideFuture {
            let index = {
                let mut r = self.shared.records.lock().expect("lock");
                r.push((calls.len(), hold_start));
                r.len() - 1
            };
            let result = if self.fail_at == Some(index) {
                Err(DeciderError { reason: "boom" })
            } else {
                Ok(vec![DecidedCall::from(Decision::Allow); calls.len()])
            };
            Box::pin(Slow {
                shared: Arc::clone(&self.shared),
                result,
                started: false,
            })
        }
    }

    fn drive(mut fut: DecideFuture) -> Result<Vec<DecidedCall>, DeciderError> {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..100 {
            if let std::task::Poll::Ready(r) = fut.as_mut().poll(&mut cx) {
                return r;
            }
        }
        panic!("never ready");
    }

    fn run_holds(fail_at: Option<usize>) -> (Result<Vec<DecidedCall>, DeciderError>, Arc<Shared>, Instant) {
        let shared = Arc::new(Shared::default());
        let d = Recorder { shared: Arc::clone(&shared), fail_at };
        let t0 = Instant::now();
        let fut = d.decide_holds(
            Arc::new(DecisionContext::new("p", "s", None)),
            Arc::new(ToolTurn::Unavailable("test")),
            vec![vec![call()], vec![call(), call()], vec![call()]],
            t0,
        );
        (drive(fut), shared, t0)
    }

    #[test]
    fn decide_holds_defaults_to_decide_by_in_order() {
        use std::sync::atomic::Ordering::SeqCst;
        let (r, shared, t0) = run_holds(None);
        assert_eq!(r.map(|v| v.len()), Ok(4));
        assert_eq!(*shared.records.lock().expect("lock"), vec![(1, t0), (2, t0), (1, t0)]);
        assert_eq!(shared.max_in_flight.load(SeqCst), 1);
        assert_eq!(shared.polled.load(SeqCst), 3);
    }

    #[test]
    fn decide_holds_stops_at_the_first_error() {
        use std::sync::atomic::Ordering::SeqCst;
        let (r, shared, _) = run_holds(Some(1));
        assert_eq!(r, Err(DeciderError { reason: "boom" }));
        assert_eq!(shared.polled.load(SeqCst), 2, "the third hold is never polled");
    }
}
