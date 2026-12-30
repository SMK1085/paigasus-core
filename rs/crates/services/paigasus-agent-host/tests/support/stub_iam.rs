// SPDX-License-Identifier: Apache-2.0

//! An in-process stub of the `Iam` port for the HTTP route tests. It answers at the trait level,
//! so it starts no gRPC server. It records each call by name, and it records every self-query as
//! `(credential, principal PRN, action, org PRN)`. It can grant per org and per action. (A tonic
//! fake IAM server is a separate file, `fake_iam.rs`, for the tests that need a real gRPC link.)

use std::sync::Mutex;

use async_trait::async_trait;
use paigasus_agent_host::adapters::iam::{AvailableModel, AvailableProvider, CallerCredential, Iam, IamError};
use paigasus_agent_host::config::GatewayConfig;
use paigasus_iam_core::model_registry::effective_api_support;
use paigasus_proto::paigasus::common::v1::ErrorReason;
use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
use tonic::{Code, Status};
use tonic_types::{ErrorDetails, StatusExt};
use uuid::Uuid;

/// The token that the tests send.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const TOKEN: &str = "caller-secret";

/// One answer of a leg: a message, or a gRPC `Status` with an optional IAM reason.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Clone)]
pub enum Leg<T> {
    Ok(T),
    Rpc(Code, Option<ErrorReason>),
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl<T: Clone> Leg<T> {
    fn answer(&self) -> Result<T, IamError> {
        match self {
            Leg::Ok(v) => Ok(v.clone()),
            Leg::Rpc(code, None) => Err(IamError::Rpc(Status::new(*code, "stub"))),
            Leg::Rpc(code, Some(reason)) => Err(IamError::Rpc(Status::with_error_details(
                *code,
                "stub",
                ErrorDetails::with_error_info(
                    reason.as_wire_reason().expect("a declared reason"),
                    &*paigasus_proto::error::IAM_DOMAIN,
                    std::collections::HashMap::new(),
                ),
            ))),
        }
    }
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub struct StubIam {
    key: Leg<IntrospectApiKeyResponse>,
    token: Leg<IntrospectResponse>,
    allowed: Leg<bool>,
    /// The answer of `CheckPrincipalBind`. The default allows.
    bind: Leg<bool>,
    /// Each bind check, in order: `(credential, principal PRN, org PRN)`.
    bind_queries: Mutex<Vec<(CallerCredential, String, String)>>,
    /// When set, the self-query answers from this table and not from `allowed`. An error leg of
    /// `allowed` still wins, so an outage stays an outage.
    grants: Option<Grants>,
    /// The action that this IAM does not know, as an IAM of an older release.
    unknown_action: Option<&'static str>,
    calls: Mutex<Vec<&'static str>>,
    self_queries: Mutex<Vec<SelfQuery>>,
    /// The answer of `caller_email`. Empty by default.
    email: String,
    /// The org of [`CATALOG_KEY`] and the answer of `ListAvailableModels` (SMA-986). `None`: the
    /// catalog key is unknown and the list is empty.
    catalog: Option<(Uuid, Mutex<Vec<AvailableModel>>)>,
}

/// The gateway API key of the live model catalog (SMA-986). Its introspection answers an active
/// key scoped to the org of [`StubIam::with_catalog`].
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const CATALOG_KEY: &str = "sk-gw-catalog";

/// A `[gateway]` config whose key file in `dir` holds [`CATALOG_KEY`]. The base URL is
/// unreachable: the catalog builds models and never calls them here.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn catalog_gateway(dir: &std::path::Path) -> GatewayConfig {
    let key_file = dir.join("gateway.key");
    std::fs::write(&key_file, CATALOG_KEY).expect("write the gateway key");
    GatewayConfig {
        base_url: "http://127.0.0.1:1".to_owned(),
        api_key_file: key_file.to_str().expect("a UTF-8 path").to_owned(),
        ca_file: None,
        connect_timeout_ms: 1000,
        read_timeout_ms: 5000,
    }
}

/// A model of the IAM list, with the limits of the gateway tests. The default context policy of
/// an agent needs room for its summary, so the limits are not small.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn available(name: &str, provider: AvailableProvider) -> AvailableModel {
    AvailableModel {
        name: name.to_owned(),
        provider,
        max_output_tokens: 16_000,
        context_window_tokens: 200_000,
        api_support: effective_api_support(provider.registry_provider(), None),
    }
}

/// One self-query as IAM received it: `(credential, principal PRN, action, org PRN)`.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub type SelfQuery = (CallerCredential, String, String, String);

/// The PRN of the Root node.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub const ROOT_PRN: &str = "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000";

/// The actions that a self-query is granted on one node: an org or Root.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
#[derive(Clone)]
struct Grants {
    node_prn: String,
    actions: &'static [&'static str],
}

/// The PRN of an organization.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn org_prn(id: Uuid) -> String {
    format!("prn:pgs:iam:::organization/{id}")
}

/// The PRN of a principal.
#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
pub fn principal_prn(id: Uuid) -> String {
    format!("prn:pgs:iam:::principal/{id}")
}

#[allow(dead_code, reason = "each test binary compiles this file and uses a part of it")]
impl StubIam {
    fn new(key: Leg<IntrospectApiKeyResponse>, token: Leg<IntrospectResponse>) -> Self {
        StubIam {
            key,
            token,
            allowed: Leg::Ok(true),
            bind: Leg::Ok(true),
            bind_queries: Mutex::new(Vec::new()),
            grants: None,
            unknown_action: None,
            calls: Mutex::new(Vec::new()),
            self_queries: Mutex::new(Vec::new()),
            email: String::new(),
            catalog: None,
        }
    }

    /// [`CATALOG_KEY`] is an active key scoped to `org`, and IAM lists `models` for it (SMA-986).
    pub fn with_catalog(mut self, org: Uuid, models: Vec<AvailableModel>) -> Self {
        self.catalog = Some((org, Mutex::new(models)));
        self
    }

    /// Change the answer of `ListAvailableModels`.
    pub fn set_catalog_models(&self, models: Vec<AvailableModel>) {
        *self.catalog.as_ref().expect("with_catalog was called").1.lock().unwrap() = models;
    }

    /// The IAM email of the caller (`caller_email`).
    pub fn with_email(mut self, email: &str) -> Self {
        self.email = email.to_owned();
        self
    }

    /// An active API key of `principal`, issued under the Root scope. The self-query allows.
    pub fn api_key(principal: Uuid) -> Self {
        StubIam::new(
            Leg::Ok(IntrospectApiKeyResponse {
                status: "active".to_owned(),
                principal_prn: principal_prn(principal),
                scope_prn: "prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000".to_owned(),
                key_id: "key-1".to_owned(),
                ..Default::default()
            }),
            Leg::Rpc(Code::Unauthenticated, Some(ErrorReason::InvalidToken)),
        )
    }

    /// A token that IAM validates and does not provision.
    pub fn unprovisioned() -> Self {
        StubIam::new(
            Leg::Rpc(Code::Unauthenticated, Some(ErrorReason::InvalidToken)),
            Leg::Rpc(Code::PermissionDenied, Some(ErrorReason::IdentityNotProvisioned)),
        )
    }

    /// IAM cannot be reached on any call.
    pub fn outage() -> Self {
        StubIam::new(Leg::Rpc(Code::Unavailable, None), Leg::Rpc(Code::Unavailable, None))
    }

    /// The answer of the self-query.
    pub fn allowing(mut self, allowed: bool) -> Self {
        self.allowed = Leg::Ok(allowed);
        self
    }

    /// The answer of the bind check (`CheckPrincipalBind`). The default allows.
    pub fn binding(mut self, allowed: bool) -> Self {
        self.bind = Leg::Ok(allowed);
        self
    }

    /// Every bind check, in order: `(credential, principal PRN, org PRN)`.
    pub fn bind_queries(&self) -> Vec<(CallerCredential, String, String)> {
        self.bind_queries.lock().unwrap().clone()
    }

    /// Grant `actions` on `org` only. Every other action or org is denied. An outage set by
    /// [`StubIam::self_query_outage`] still wins.
    pub fn granting(mut self, org: Uuid, actions: &'static [&'static str]) -> Self {
        self.grants = Some(Grants { node_prn: org_prn(org), actions });
        self
    }

    /// Grant `actions` at the Root node only. Each question about an org is denied, as the answer of
    /// IAM for an archived organization.
    pub fn granting_at_root(mut self, actions: &'static [&'static str]) -> Self {
        self.grants = Some(Grants {
            node_prn: ROOT_PRN.to_owned(),
            actions,
        });
        self
    }

    /// A self-query for `action` gets the answer of an IAM that does not know it: `InvalidArgument`
    /// with the reason `invalid-action`.
    pub fn not_knowing(mut self, action: &'static str) -> Self {
        self.unknown_action = Some(action);
        self
    }

    /// Change the scope PRN of the API key.
    pub fn with_key_scope(mut self, scope_prn: &str) -> Self {
        if let Leg::Ok(resp) = &mut self.key {
            resp.scope_prn = scope_prn.to_owned();
        }
        self
    }

    /// Introspection works, and the self-query finds IAM unavailable.
    pub fn self_query_outage(mut self) -> Self {
        self.allowed = Leg::Rpc(Code::Unavailable, None);
        self
    }

    /// The names of the calls, in order.
    pub fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    /// Every self-query, in order: `(credential, principal PRN, action, org PRN)`.
    pub fn self_query_log(&self) -> Vec<SelfQuery> {
        self.self_queries.lock().unwrap().clone()
    }

    /// Every self-query, in order, as `(principal PRN, action, org PRN)`.
    pub fn self_query_args(&self) -> Vec<(String, String, String)> {
        self.self_query_log().into_iter().map(|(_, principal, action, org)| (principal, action, org)).collect()
    }

    /// How many self-queries ran.
    pub fn self_queries(&self) -> usize {
        self.calls().iter().filter(|c| **c == "is_authorized_self").count()
    }
}

#[async_trait]
impl Iam for StubIam {
    async fn introspect_api_key(&self, token: &str) -> Result<IntrospectApiKeyResponse, IamError> {
        if let (CATALOG_KEY, Some((org, _))) = (token, &self.catalog) {
            return Ok(IntrospectApiKeyResponse {
                status: "active".to_owned(),
                scope_prn: org_prn(*org),
                ..Default::default()
            });
        }
        assert_eq!(token, TOKEN);
        self.calls.lock().unwrap().push("introspect_api_key");
        self.key.answer()
    }

    async fn introspect_token(&self, token: &str) -> Result<IntrospectResponse, IamError> {
        assert_eq!(token, TOKEN);
        self.calls.lock().unwrap().push("introspect_token");
        self.token.answer()
    }

    async fn is_authorized_self(&self, caller: &CallerCredential, principal_prn: &str, action: &str, resource_prn: &str) -> Result<bool, IamError> {
        self.calls.lock().unwrap().push("is_authorized_self");
        self.self_queries
            .lock()
            .unwrap()
            .push((caller.clone(), principal_prn.to_owned(), action.to_owned(), resource_prn.to_owned()));
        if self.unknown_action == Some(action) {
            return Leg::Rpc(Code::InvalidArgument, Some(ErrorReason::InvalidAction)).answer();
        }
        let allowed = self.allowed.answer()?;
        match &self.grants {
            Some(g) => Ok(g.actions.contains(&action) && g.node_prn == resource_prn),
            None => Ok(allowed),
        }
    }

    async fn get_compiled_agent_policies(&self, _caller: &CallerCredential, _org_prn: &str) -> Result<paigasus_agent_host::adapters::iam::CompiledAgentSet, IamError> {
        panic!("this fake serves no agent policies");
    }

    async fn check_agent_principal(&self, _caller: &CallerCredential, _principal_prn: &str, _org_prn: &str) -> Result<paigasus_agent_host_core::permission::PrincipalStanding, IamError> {
        panic!("this fake serves no principal check");
    }

    async fn check_principal_bind(&self, caller: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<bool, IamError> {
        self.calls.lock().unwrap().push("check_principal_bind");
        self.bind_queries.lock().unwrap().push((caller.clone(), principal_prn.to_owned(), org_prn.to_owned()));
        self.bind.answer()
    }

    async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
        Ok(self.email.clone())
    }

    async fn list_available_models(&self, _caller: &CallerCredential) -> Result<Vec<AvailableModel>, IamError> {
        Ok(self.catalog.as_ref().map(|(_, models)| models.lock().unwrap().clone()).unwrap_or_default())
    }
}
