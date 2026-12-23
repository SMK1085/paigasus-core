// SPDX-License-Identifier: Apache-2.0

//! The test of a stored vendor key (SMA-995). The gateway opens the sealed key one time, sends one
//! model list request to the vendor and reads only the status.
//!
//! The order of [`CredentialTest::run`] is: scope, `ManageModels` self-query, the list of the
//! credentials of the scope, the state of the key, a slot, a load of the route set, the key in that
//! set, the open, the probe. A step that fails ends the run. No route set is loaded and no key is
//! opened before both IAM steps pass. The route cache and the cache of opened keys are not used.
//!
//! - [`CredentialOpener`] opens the key. `SealedResolver` implements it.
//! - [`VendorProbe`] asks the vendor. `adapters::vendor_probe::ModelClientsProbe` implements it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use metrics::counter;
use paigasus_iam_core::model_registry::{CallerScope, ModelProvider, OwnerScope, RecordState, RouteCredential};
use paigasus_kernel::Prn;
use paigasus_observability::names;
use tonic::Code;
use tracing::info;
use uuid::Uuid;

use crate::adapters::http::auth::{authorize_self_for, authz_error, list_model_credentials_for};
use crate::adapters::http::error::GatewayError;
use crate::adapters::iam::{CallerCredential, Iam, IamError};
use crate::application::model_routes::{ResolveError, UpstreamKey};
use crate::domain::model_routes::{ModelRouteSource, SealedSecret, SourceError, caller_scope_of};

/// The IAM action of a person who may manage the models of a scope.
const ACTION: &str = "ManageModels";
const RETRY_AFTER_SECS: u32 = 10;

/// Opens a sealed key for one use. It does not read or write the cache of opened keys.
pub trait CredentialOpener: Send + Sync {
    /// The clear key of `credential` in `org`.
    ///
    /// # Errors
    /// [`ResolveError::Missing`] for a credential that is not active, and [`ResolveError::Open`]
    /// when the blob does not open.
    fn open_once(&self, org: Uuid, credential: &RouteCredential, sealed: &SealedSecret) -> Result<UpstreamKey, ResolveError>;
}

/// What one probe of a vendor gave. It holds no key, no URL and no text of the vendor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    /// The server answered. `vendor_address` is true when the request went to the address of the
    /// vendor itself, so a 2xx proves the key.
    Answered { status: u16, vendor_address: bool },
    /// No answer. `cause` is a short fixed word, for the log of the operator only. It must not go
    /// to the caller: `address_refused` would tell which internal names exist.
    Unreachable { cause: &'static str },
    /// The gateway refuses the scheme, or an IP address that the base URL contains.
    AddressRefused,
    /// The gateway has no client for the provider.
    ProviderOff,
    /// The key is not a valid header value.
    KeyInvalid,
}

/// Sends the model list request of a provider and reads only the status.
#[async_trait]
pub trait VendorProbe: Send + Sync {
    /// Probe the server of `base_url` (with none, the operator's default of `provider`) with `key`.
    async fn probe(&self, org: Uuid, provider: ModelProvider, base_url: Option<&str>, key: &UpstreamKey) -> ProbeResult;
}

/// Who asks: the signed-in person of the route and their own credential.
#[derive(Clone, Debug)]
pub struct Person {
    pub principal_prn: String,
    pub credential: CallerCredential,
}

/// Which key to test. It has no `Debug`: the scope is the text of the caller.
#[derive(Clone)]
pub struct TestRequest {
    /// The organization, team or project that owns the key, as the caller sent it.
    pub scope_prn: String,
    pub credential_id: Uuid,
}

/// The answer of a test that ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 2xx from the address of the vendor.
    Accepted,
    /// 2xx from another address. Such a server can send the list with no key check.
    Answered,
    /// 401.
    Rejected,
    /// 403.
    Restricted,
    /// 429.
    RateLimited,
    /// Each other status below 500, for example 404 from a server with no model list.
    Unverified,
    /// 5xx.
    VendorError,
    /// No answer.
    Unreachable,
    /// The gateway refuses the scheme or the IP address of the base URL.
    AddressRefused,
    /// The gateway has no client for the provider.
    ProviderOff,
    /// The sealed key does not open, or the key is not a valid header value.
    KeyUnreadable,
}

impl Outcome {
    /// Every outcome, for the metric.
    const ALL: [Outcome; 11] = [
        Outcome::Accepted,
        Outcome::Answered,
        Outcome::Rejected,
        Outcome::Restricted,
        Outcome::RateLimited,
        Outcome::Unverified,
        Outcome::VendorError,
        Outcome::Unreachable,
        Outcome::AddressRefused,
        Outcome::ProviderOff,
        Outcome::KeyUnreadable,
    ];

    /// The name on the wire, in the metric and in the log.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Accepted => "accepted",
            Outcome::Answered => "answered",
            Outcome::Rejected => "rejected",
            Outcome::Restricted => "restricted",
            Outcome::RateLimited => "rate_limited",
            Outcome::Unverified => "unverified",
            Outcome::VendorError => "vendor_error",
            Outcome::Unreachable => "unreachable",
            Outcome::AddressRefused => "address_refused",
            Outcome::ProviderOff => "provider_off",
            Outcome::KeyUnreadable => "key_unreadable",
        }
    }
}

/// The report of one test. It holds no key, no URL and no text of the vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestReport {
    pub outcome: Outcome,
    /// The status of the vendor. `None` when there was no answer.
    pub vendor_status: Option<u16>,
    /// The generation of the key that was tested.
    pub generation: i64,
}

/// The limits of the tests of one gateway process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestLimits {
    /// The most tests of one organization at the same time.
    pub per_org: usize,
    /// The most tests at the same time.
    pub total: usize,
    /// The longest wait for the route set.
    pub load_timeout: Duration,
}

impl Default for TestLimits {
    fn default() -> Self {
        Self {
            per_org: 2,
            total: 8,
            load_timeout: Duration::from_secs(5),
        }
    }
}

/// The tests that run now. An organization with none has no entry.
#[derive(Debug, Default)]
struct InFlight {
    total: usize,
    per_org: HashMap<Uuid, usize>,
}

fn lock(slots: &Mutex<InFlight>) -> std::sync::MutexGuard<'_, InFlight> {
    slots.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One running test. A drop frees the slot.
#[must_use = "dropping the slot frees it"]
struct Slot {
    org: Uuid,
    slots: Arc<Mutex<InFlight>>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut in_flight = lock(&self.slots);
        in_flight.total = in_flight.total.saturating_sub(1);
        if let Some(running) = in_flight.per_org.get_mut(&self.org) {
            *running = running.saturating_sub(1);
            if *running == 0 {
                in_flight.per_org.remove(&self.org);
            }
        }
    }
}

/// The scope of a request, in its canonical form.
struct Scope {
    prn: String,
    org: Uuid,
    owner: OwnerScope,
}

impl Scope {
    /// `None` for a text that is not the PRN of an organization, a team or a project. A PRN with
    /// a region is refused too: the region is free text of the caller, and the PRN goes to the log.
    fn parse(text: &str) -> Option<Self> {
        let parsed = Prn::parse(text).ok()?;
        if !parsed.region().is_empty() {
            return None;
        }
        let prn = parsed.canonical();
        let (org, caller) = caller_scope_of(&prn)?;
        let owner = match caller {
            CallerScope::Org => OwnerScope::Org,
            CallerScope::Team(team) => OwnerScope::Team(team),
            CallerScope::Project(project) => OwnerScope::Project(project),
        };
        Some(Self { prn, org, owner })
    }
}

/// What the run learned, for the metric and the log.
struct Facts {
    provider: Option<ModelProvider>,
    /// The listed generation, then the loaded one. 0 when no key was found: a generation starts
    /// at 1.
    generation: i64,
    /// A short fixed word for the operator. It never goes to the caller.
    cause: &'static str,
}

/// The one log line of a run. A run that ends writes it with [`RunLog::write`]. A run that does
/// not end writes it from `Drop`: with the outcome `cancelled` when the caller drops it, and with
/// `panicked` when a panic unwinds it.
struct RunLog {
    principal_prn: String,
    /// The canonical scope, never the text of the request: a caller can put anything into it.
    scope_prn: Option<String>,
    credential_id: Uuid,
    /// Read at the start: a drop can run outside the task of the request.
    correlation_id: Option<String>,
    facts: Facts,
    written: bool,
}

impl RunLog {
    fn write(&mut self, outcome: &str) {
        self.written = true;
        info!(
            principal_prn = %self.principal_prn,
            scope_prn = %self.scope_prn.as_deref().unwrap_or("-"),
            credential_id = %self.credential_id,
            generation = self.facts.generation,
            outcome,
            cause = self.facts.cause,
            correlation_id = self.correlation_id.as_deref().unwrap_or("-"),
            "model credential test finished"
        );
    }
}

impl Drop for RunLog {
    fn drop(&mut self) {
        if !self.written {
            self.write(if std::thread::panicking() { "panicked" } else { "cancelled" });
        }
    }
}

/// The test use case.
pub struct CredentialTest {
    iam: Arc<dyn Iam>,
    source: Arc<dyn ModelRouteSource>,
    opener: Arc<dyn CredentialOpener>,
    probe: Arc<dyn VendorProbe>,
    limits: TestLimits,
    slots: Arc<Mutex<InFlight>>,
}

impl CredentialTest {
    #[must_use]
    pub fn new(iam: Arc<dyn Iam>, source: Arc<dyn ModelRouteSource>, opener: Arc<dyn CredentialOpener>, probe: Arc<dyn VendorProbe>, limits: TestLimits) -> Self {
        Self {
            iam,
            source,
            opener,
            probe,
            limits,
            slots: Arc::default(),
        }
    }

    /// The number of organizations with a test in flight.
    #[doc(hidden)]
    #[must_use]
    pub fn orgs_in_flight(&self) -> usize {
        lock(&self.slots).per_org.len()
    }

    /// Test one key for `person`. Each call writes one log line, also a call that the caller
    /// drops. A call that tested the key also counts in the metric.
    ///
    /// # Errors
    /// The [`GatewayError`] of the step that stopped the run. A vendor that refuses the key is not
    /// an error: it is the [`Outcome`] of the report.
    pub async fn run(&self, person: &Person, req: TestRequest) -> Result<TestReport, GatewayError> {
        let scope = Scope::parse(&req.scope_prn);
        let mut log = RunLog {
            principal_prn: person.principal_prn.clone(),
            scope_prn: scope.as_ref().map(|s| s.prn.clone()),
            credential_id: req.credential_id,
            correlation_id: paigasus_observability::current_ids().map(|ids| ids.correlation_id.to_string()),
            facts: Facts {
                provider: None,
                generation: 0,
                cause: "-",
            },
            written: false,
        };
        let result = self.steps(person, scope.as_ref(), req.credential_id, &mut log.facts).await;
        let outcome = match &result {
            Ok(report) => {
                if let Some(provider) = log.facts.provider {
                    counter!(names::GATEWAY_MODEL_CREDENTIAL_TESTS_TOTAL, "provider" => provider.as_str(), "outcome" => report.outcome.as_str()).increment(1);
                }
                report.outcome.as_str()
            }
            // The error code. Each case of the gateway has one.
            Err(e) => e.parts().2.unwrap_or("-"),
        };
        log.write(outcome);
        result
    }

    async fn steps(&self, person: &Person, scope: Option<&Scope>, credential_id: Uuid, facts: &mut Facts) -> Result<TestReport, GatewayError> {
        let scope = scope.ok_or(GatewayError::InvalidRequestSchema)?;
        authorize_self_for(self.iam.as_ref(), &person.credential, &person.principal_prn, ACTION, &scope.prn, None).await?;

        // This also proves that the organization of the PRN is the one of the scope, which the
        // self-query does not check.
        let listed = list_model_credentials_for(self.iam.as_ref(), &person.credential, &scope.prn).await.map_err(|error| {
            let (refusal, cause) = list_error(error);
            facts.cause = cause;
            refusal
        })?;
        let listed = listed.into_iter().find(|c| c.id == credential_id).ok_or(GatewayError::CredentialTestNotFound)?;
        facts.generation = listed.generation;
        if listed.state != RecordState::Active {
            return Err(GatewayError::ModelCredentialDisabled);
        }

        let _slot = self.take_slot(scope.org).ok_or(GatewayError::RateLimited { retry_after_secs: RETRY_AFTER_SECS })?;

        let unavailable = |facts: &mut Facts, cause| {
            facts.cause = cause;
            GatewayError::ModelRegistryUnavailable
        };
        let routes = match tokio::time::timeout(self.limits.load_timeout, self.source.routes(scope.org)).await {
            Ok(Ok(routes)) => routes,
            Ok(Err(SourceError::Unavailable(_))) => return Err(unavailable(facts, "load_unavailable")),
            Ok(Err(SourceError::Decode(_))) => return Err(unavailable(facts, "load_decode")),
            Err(_) => return Err(unavailable(facts, "load_timeout")),
        };
        // A key that is not as listed changed in this moment: the person tries again.
        let Some(credential) = routes.set.credentials.iter().find(|c| c.id == credential_id && c.owner == scope.owner).cloned() else {
            return Err(unavailable(facts, "key_absent"));
        };
        facts.provider = Some(credential.provider);
        facts.generation = credential.generation;
        if credential.generation < listed.generation {
            return Err(unavailable(facts, "lower_generation"));
        }
        // Before the blob: IAM sends none for a disabled key.
        if credential.state != RecordState::Active {
            return Err(GatewayError::ModelCredentialDisabled);
        }
        let Some(sealed) = routes.sealed.get(&credential_id) else {
            return Err(unavailable(facts, "no_sealed_key"));
        };

        let opened = self.opener.open_once(scope.org, &credential, sealed);
        // The route set holds all models, grants and sealed keys of the organization, up to
        // 64 MiB. Free it before the vendor call, which can take 10 s.
        drop(routes);
        let (outcome, vendor_status) = match opened {
            Ok(key) => {
                let result = self.probe.probe(scope.org, credential.provider, credential.base_url.as_deref(), &key).await;
                match result {
                    ProbeResult::Unreachable { cause } => facts.cause = cause,
                    ProbeResult::KeyInvalid => facts.cause = "invalid_header_value",
                    _ => {}
                }
                outcome_of(&result)
            }
            Err(_) => {
                facts.cause = "open_failed";
                (Outcome::KeyUnreadable, None)
            }
        };
        Ok(TestReport {
            outcome,
            vendor_status,
            generation: credential.generation,
        })
    }

    /// A slot for `org`, or `None` when `org` or the process is at its limit.
    fn take_slot(&self, org: Uuid) -> Option<Slot> {
        let mut in_flight = lock(&self.slots);
        if in_flight.total >= self.limits.total || in_flight.per_org.get(&org).copied().unwrap_or(0) >= self.limits.per_org {
            return None;
        }
        in_flight.total += 1;
        *in_flight.per_org.entry(org).or_insert(0) += 1;
        Some(Slot { org, slots: Arc::clone(&self.slots) })
    }
}

/// The error of the list call, and its fixed cause for the log. IAM refuses a scope with these
/// three codes, and each one is a denial for the caller.
fn list_error(error: IamError) -> (GatewayError, &'static str) {
    let refusal = match &error {
        IamError::Rpc(status) => match status.code() {
            Code::PermissionDenied | Code::InvalidArgument | Code::NotFound => GatewayError::AuthzDenied,
            // An IAM with no model registry.
            Code::Unimplemented => return (GatewayError::ModelRegistryUnavailable, "iam_no_model_registry"),
            _ => authz_error(error),
        },
        IamError::Connect(_) => authz_error(error),
    };
    let cause = if refusal == GatewayError::AuthzDenied { "list_refused" } else { "-" };
    (refusal, cause)
}

/// The outcome and the vendor status of a probe.
fn outcome_of(result: &ProbeResult) -> (Outcome, Option<u16>) {
    match *result {
        ProbeResult::Answered { status, vendor_address } => {
            let outcome = match status {
                200..=299 if vendor_address => Outcome::Accepted,
                200..=299 => Outcome::Answered,
                401 => Outcome::Rejected,
                403 => Outcome::Restricted,
                429 => Outcome::RateLimited,
                500..=599 => Outcome::VendorError,
                _ => Outcome::Unverified,
            };
            (outcome, Some(status))
        }
        ProbeResult::Unreachable { .. } => (Outcome::Unreachable, None),
        ProbeResult::AddressRefused => (Outcome::AddressRefused, None),
        ProbeResult::ProviderOff => (Outcome::ProviderOff, None),
        ProbeResult::KeyInvalid => (Outcome::KeyUnreadable, None),
    }
}

/// Sets `gateway_model_credential_tests_total` to 0 for each pair of provider and outcome.
pub fn prime_credential_test_metrics() {
    for provider in [ModelProvider::Anthropic, ModelProvider::OpenAi, ModelProvider::OpenAiCompatible] {
        for outcome in Outcome::ALL {
            counter!(names::GATEWAY_MODEL_CREDENTIAL_TESTS_TOTAL, "provider" => provider.as_str(), "outcome" => outcome.as_str()).increment(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_guard::assert_no_debug;

    // The scope is the text of the caller: a `{:?}` must not print it.
    assert_no_debug!(TestRequest);
}
