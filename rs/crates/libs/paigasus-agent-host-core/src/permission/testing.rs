// SPDX-License-Identifier: Apache-2.0

//! Fakes of the permission ports, for tests.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use paigasus_kernel::agent_policy::{AgentPolicies, DEFAULT_AGENT_POLICY, compile};
use uuid::Uuid;

use super::decider::ToolCallRecord;
use super::ports::{AgentPolicySource, DecisionRecorder, DeferGate, GateVerdict, PolicyLoadError, RecordError, ScreenCallError, ScreenResult, ToolCall, ToolCallScreen};

/// Compile and load a Cedar agent policy text.
///
/// # Panics
/// If the text does not compile or load.
#[must_use]
pub fn policies(text: &str) -> Arc<AgentPolicies> {
    let compiled = compile(text).expect("the test policy text compiles");
    Arc::new(AgentPolicies::load(&compiled.cedar, compiled.schema_revision).expect("the test policy text loads"))
}

/// A policy source that gives one fixed result and records the org of each call.
pub struct FixedPolicySource {
    result: Result<Arc<AgentPolicies>, PolicyLoadError>,
    orgs: Mutex<Vec<Uuid>>,
}

impl FixedPolicySource {
    /// A source that gives this set.
    #[must_use]
    pub fn ok(policies: Arc<AgentPolicies>) -> Self {
        Self {
            result: Ok(policies),
            orgs: Mutex::new(Vec::new()),
        }
    }

    /// A source that gives the default set (spec §5.3).
    #[must_use]
    pub fn default_set() -> Self {
        Self::ok(policies(DEFAULT_AGENT_POLICY))
    }

    /// A source that gives this error.
    #[must_use]
    pub fn err(error: PolicyLoadError) -> Self {
        Self {
            result: Err(error),
            orgs: Mutex::new(Vec::new()),
        }
    }

    /// The number of `load` calls.
    #[must_use]
    pub fn calls(&self) -> usize {
        self.orgs().len()
    }

    /// The `org` argument of each `load` call, in order.
    ///
    /// # Panics
    /// If the lock is poisoned.
    #[must_use]
    pub fn orgs(&self) -> Vec<Uuid> {
        self.orgs.lock().expect("the source lock is not poisoned").clone()
    }
}

#[async_trait]
impl AgentPolicySource for FixedPolicySource {
    async fn load(&self, org: Uuid) -> Result<Arc<AgentPolicies>, PolicyLoadError> {
        self.orgs.lock().expect("the source lock is not poisoned").push(org);
        self.result.clone()
    }
}

/// A screen that gives one fixed result and counts the calls.
pub struct FixedScreen {
    result: Result<ScreenResult, ScreenCallError>,
    calls: AtomicUsize,
}

impl FixedScreen {
    /// A screen that gives this result.
    #[must_use]
    pub fn ok(result: ScreenResult) -> Self {
        Self {
            result: Ok(result),
            calls: AtomicUsize::new(0),
        }
    }

    /// A screen with detection on and no finding.
    #[must_use]
    pub fn clean() -> Self {
        Self::ok(ScreenResult {
            detection: super::ports::Detection::On,
            findings: Vec::new(),
        })
    }

    /// A screen that gives this error.
    #[must_use]
    pub fn err(error: ScreenCallError) -> Self {
        Self {
            result: Err(error),
            calls: AtomicUsize::new(0),
        }
    }

    /// The number of `screen` calls.
    #[must_use]
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ToolCallScreen for FixedScreen {
    async fn screen(&self, _call: &ToolCall) -> Result<ScreenResult, ScreenCallError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.result.clone()
    }
}

/// A recorder that keeps every record in memory, or fails every write.
#[derive(Default)]
pub struct MemoryRecorder {
    records: Mutex<Vec<ToolCallRecord>>,
    failure: Option<RecordError>,
}

impl MemoryRecorder {
    /// A recorder that keeps every record.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A recorder that fails every write with this error and keeps nothing.
    #[must_use]
    pub fn failing(error: RecordError) -> Self {
        Self {
            records: Mutex::new(Vec::new()),
            failure: Some(error),
        }
    }

    /// The records written so far.
    ///
    /// # Panics
    /// If the lock is poisoned.
    #[must_use]
    pub fn records(&self) -> Vec<ToolCallRecord> {
        self.records.lock().expect("the recorder lock is not poisoned").clone()
    }
}

#[async_trait]
impl DecisionRecorder for MemoryRecorder {
    async fn record(&self, _call: &ToolCall, record: &ToolCallRecord) -> Result<(), RecordError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        self.records.lock().expect("the recorder lock is not poisoned").push(record.clone());
        Ok(())
    }
}

/// A deferral gate that gives one fixed verdict and counts the calls.
pub struct FixedGate {
    verdict: GateVerdict,
    calls: AtomicUsize,
}

impl FixedGate {
    /// A gate that gives this verdict.
    #[must_use]
    pub fn new(verdict: GateVerdict) -> Self {
        Self { verdict, calls: AtomicUsize::new(0) }
    }

    /// The number of `gate` calls.
    #[must_use]
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DeferGate for FixedGate {
    fn gate(&self, _call: &ToolCall) -> GateVerdict {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.verdict.clone()
    }
}
