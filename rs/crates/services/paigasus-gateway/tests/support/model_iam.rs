// SPDX-License-Identifier: Apache-2.0
//! SMA-986: the shared fake IAM `ModelService` of the gateway tests (ruling F8). It serves
//! `GetScopeModelRoutes` on a loopback port. A test sets the routes of an org, counts the calls,
//! reads the `authorization` metadata of each call, and makes IAM fail or hang. The fake applies the
//! real `resolve` of IAM for the scope of the request. It serves `GetRouteCredential` for the vendor
//! key test (SMA-995), with its own record of calls. It always answers the old `GetModelRoutes` with
//! `UNIMPLEMENTED`, so a use of that call fails a test. SMA-995 adds `ListModelCredentials`, with
//! its own scripted answer and record of calls. SMA-994 adds the two reseal calls: each has a script
//! of answers and a record of its calls.
//!
//! A test binary uses only part of the interface, so the dead-code lint is off for the whole file.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::model_service_server::{ModelService, ModelServiceServer};
use tonic::transport::{Channel, Endpoint, Server};
use tonic::{Request, Response, Status};
use uuid::Uuid;

/// The PRN of an organization.
pub fn org_prn(org: Uuid) -> String {
    format!("prn:pgs:iam:::organization/{}", org.hyphenated())
}

/// The PRN of a team in `org`.
pub fn team_prn(org: Uuid, team: Uuid) -> String {
    format!("prn:pgs:iam::{}:team/{}", org.hyphenated(), team.hyphenated())
}

/// The PRN of a project in `org`.
pub fn project_prn(org: Uuid, project: Uuid) -> String {
    format!("prn:pgs:iam::{}:project/{}", org.hyphenated(), project.hyphenated())
}

/// One call that reached `GetScopeModelRoutes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutesCall {
    /// The `scope_prn` of the request.
    pub scope_prn: String,
    /// The `authorization` metadata of the request, if any.
    pub authorization: Option<String>,
}

/// One call that reached `GetRouteCredential`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialReadCall {
    /// The `scope_prn` of the request.
    pub scope_prn: String,
    /// The `credential_id` of the request.
    pub credential_id: String,
    /// The `authorization` metadata of the request, if any.
    pub authorization: Option<String>,
}

/// One call that reached `ListModelCredentials`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListCredentialsCall {
    /// The `scope_prn` of the request.
    pub scope_prn: String,
    /// The `authorization` metadata of the request, if any.
    pub authorization: Option<String>,
    /// The `paigasus-correlation-id` metadata of the request, if any.
    pub correlation_id: Option<String>,
}

/// One call that reached `ListResealCandidates`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResealListCall {
    /// The `cursor` of the request.
    pub cursor: String,
    /// The `authorization` metadata of the request, if any.
    pub authorization: Option<String>,
}

/// One call that reached `ResealModelCredential`. It has no `Debug`, because the request shows the
/// blob there.
#[derive(Clone)]
pub struct ResealCall {
    pub request: pb::ResealModelCredentialRequest,
    /// The `authorization` metadata of the request, if any.
    pub authorization: Option<String>,
}

/// One answer in the script of a reseal call.
#[derive(Clone)]
pub enum Scripted<T> {
    Answer(T),
    Fail(Status),
    /// The call waits for ever, after it is recorded.
    Hang,
}

/// The answers of one reseal call, in order. The last answer repeats.
pub(super) type Script<T> = Mutex<VecDeque<Scripted<T>>>;

/// The next answer of `script`. A call with no script fails, as each other call that a test does
/// not use.
pub(super) async fn play<T: Clone>(script: &Script<T>) -> Result<Response<T>, Status> {
    let step = {
        let mut script = script.lock().unwrap();
        if script.len() > 1 { script.pop_front() } else { script.front().cloned() }
    };
    match step {
        Some(Scripted::Answer(answer)) => Ok(Response::new(answer)),
        Some(Scripted::Fail(status)) => Err(status),
        Some(Scripted::Hang) => std::future::pending().await,
        None => unimplemented(),
    }
}

/// How the fake answers `GetScopeModelRoutes` and `GetRouteCredential`.
#[derive(Clone, Debug)]
enum Behavior {
    /// The routes of the scope, or an empty answer for an org with no routes.
    Serve,
    /// Every call fails with this status.
    Fail(Status),
    /// Every call waits for ever, after it is recorded.
    Hang,
}

struct State {
    routes: Mutex<HashMap<Uuid, RoutesBuilder>>,
    /// Answers that a test wrote by hand, by scope PRN. They go before `routes`.
    answers: Mutex<HashMap<String, pb::GetScopeModelRoutesResponse>>,
    /// Every sealed blob that `set_routes` stored, so that a log check can search for each one.
    blobs: Mutex<Vec<Vec<u8>>>,
    behavior: Mutex<Behavior>,
    calls: Mutex<Vec<RoutesCall>>,
    /// Answers of `GetRouteCredential` that a test wrote by hand, by scope PRN. They go before
    /// `routes`.
    credential_answers: Mutex<HashMap<String, pb::GetRouteCredentialResponse>>,
    credential_reads: Mutex<Vec<CredentialReadCall>>,
    /// The answer of `ListModelCredentials`: the rows, or the status that every call fails with.
    credentials: Mutex<Result<Vec<pb::ModelCredential>, Status>>,
    credential_calls: Mutex<Vec<ListCredentialsCall>>,
    reseal_lists: Script<pb::ListResealCandidatesResponse>,
    reseal_list_calls: Mutex<Vec<ResealListCall>>,
    /// The `reseals_usage_export` of each reseal list request, in order.
    reseals_usage_export: Mutex<Vec<bool>>,
    reseals: Script<pb::ResealModelCredentialResponse>,
    reseal_calls: Mutex<Vec<ResealCall>>,
}

#[derive(Clone)]
struct Fake(Arc<State>);

fn unimplemented<T>() -> Result<Response<T>, Status> {
    Err(Status::unimplemented("not part of this test"))
}

#[tonic::async_trait]
impl ModelService for Fake {
    async fn get_model_routes(&self, _: Request<pb::GetModelRoutesRequest>) -> Result<Response<pb::GetModelRoutesResponse>, Status> {
        unimplemented()
    }

    async fn list_reseal_candidates(&self, request: Request<pb::ListResealCandidatesRequest>) -> Result<Response<pb::ListResealCandidatesResponse>, Status> {
        let authorization = request.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let message = request.into_inner();
        self.0.reseal_list_calls.lock().unwrap().push(ResealListCall {
            cursor: message.cursor,
            authorization,
        });
        self.0.reseals_usage_export.lock().unwrap().push(message.reseals_usage_export);
        play(&self.0.reseal_lists).await
    }

    async fn reseal_model_credential(&self, request: Request<pb::ResealModelCredentialRequest>) -> Result<Response<pb::ResealModelCredentialResponse>, Status> {
        let authorization = request.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
        self.0.reseal_calls.lock().unwrap().push(ResealCall {
            request: request.into_inner(),
            authorization,
        });
        play(&self.0.reseals).await
    }

    async fn get_route_credential(&self, request: Request<pb::GetRouteCredentialRequest>) -> Result<Response<pb::GetRouteCredentialResponse>, Status> {
        let authorization = request.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let pb::GetRouteCredentialRequest { scope_prn, credential_id } = request.into_inner();
        self.0.credential_reads.lock().unwrap().push(CredentialReadCall {
            scope_prn: scope_prn.clone(),
            credential_id: credential_id.clone(),
            authorization,
        });
        let behavior = self.0.behavior.lock().unwrap().clone();
        match behavior {
            Behavior::Fail(status) => Err(status),
            Behavior::Hang => std::future::pending().await,
            Behavior::Serve => {
                if let Some(answer) = self.0.credential_answers.lock().unwrap().get(&scope_prn) {
                    return Ok(Response::new(answer.clone()));
                }
                let key = caller_scope_of(&scope_prn).ok_or_else(|| Status::invalid_argument("scope_prn"))?;
                let id = Uuid::parse_str(&credential_id).map_err(|_| Status::invalid_argument("credential_id"))?;
                let routes = self.0.routes.lock().unwrap();
                let found = routes.get(&key.org).and_then(|r| r.stored(key.caller, id));
                found.map(Response::new).ok_or_else(|| Status::not_found("model-credential-not-found"))
            }
        }
    }

    async fn get_scope_model_routes(&self, request: Request<pb::GetScopeModelRoutesRequest>) -> Result<Response<pb::GetScopeModelRoutesResponse>, Status> {
        let authorization = request.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
        let scope_prn = request.into_inner().scope_prn;
        self.0.calls.lock().unwrap().push(RoutesCall {
            scope_prn: scope_prn.clone(),
            authorization,
        });
        let behavior = self.0.behavior.lock().unwrap().clone();
        match behavior {
            Behavior::Fail(status) => Err(status),
            Behavior::Hang => std::future::pending().await,
            Behavior::Serve => {
                if let Some(answer) = self.0.answers.lock().unwrap().get(&scope_prn) {
                    return Ok(Response::new(answer.clone()));
                }
                let key = caller_scope_of(&scope_prn).ok_or_else(|| Status::invalid_argument("scope_prn"))?;
                let routes = self.0.routes.lock().unwrap();
                Ok(Response::new(routes.get(&key.org).map(|r| r.answer(key.caller)).unwrap_or_default()))
            }
        }
    }

    async fn put_model_credential(&self, _: Request<pb::PutModelCredentialRequest>) -> Result<Response<pb::PutModelCredentialResponse>, Status> {
        unimplemented()
    }
    async fn replace_model_credential_secret(&self, _: Request<pb::ReplaceModelCredentialSecretRequest>) -> Result<Response<pb::ReplaceModelCredentialSecretResponse>, Status> {
        unimplemented()
    }
    async fn delete_model_credential(&self, _: Request<pb::DeleteModelCredentialRequest>) -> Result<Response<pb::DeleteModelCredentialResponse>, Status> {
        unimplemented()
    }
    async fn list_model_credentials(&self, request: Request<pb::ListModelCredentialsRequest>) -> Result<Response<pb::ListModelCredentialsResponse>, Status> {
        let header = |name: &str| request.metadata().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let (authorization, correlation_id) = (header("authorization"), header("paigasus-correlation-id"));
        self.0.credential_calls.lock().unwrap().push(ListCredentialsCall {
            scope_prn: request.into_inner().scope_prn,
            authorization,
            correlation_id,
        });
        let credentials = self.0.credentials.lock().unwrap().clone()?;
        Ok(Response::new(pb::ListModelCredentialsResponse { credentials }))
    }
    async fn put_model(&self, _: Request<pb::PutModelRequest>) -> Result<Response<pb::PutModelResponse>, Status> {
        unimplemented()
    }
    async fn delete_model(&self, _: Request<pb::DeleteModelRequest>) -> Result<Response<pb::DeleteModelResponse>, Status> {
        unimplemented()
    }
    async fn list_models(&self, _: Request<pb::ListModelsRequest>) -> Result<Response<pb::ListModelsResponse>, Status> {
        unimplemented()
    }
    async fn put_model_grant(&self, _: Request<pb::PutModelGrantRequest>) -> Result<Response<pb::PutModelGrantResponse>, Status> {
        unimplemented()
    }
    async fn delete_model_grant(&self, _: Request<pb::DeleteModelGrantRequest>) -> Result<Response<pb::DeleteModelGrantResponse>, Status> {
        unimplemented()
    }
    async fn list_model_grants(&self, _: Request<pb::ListModelGrantsRequest>) -> Result<Response<pb::ListModelGrantsResponse>, Status> {
        unimplemented()
    }
    async fn list_available_models(&self, _: Request<pb::ListAvailableModelsRequest>) -> Result<Response<pb::ListAvailableModelsResponse>, Status> {
        unimplemented()
    }
}

/// A running fake IAM on `127.0.0.1`. The server task ends with the test runtime.
pub struct FakeModelIam {
    pub addr: std::net::SocketAddr,
    state: Arc<State>,
}

impl FakeModelIam {
    pub async fn start() -> Self {
        Self::start_with(tonic::service::Routes::default()).await
    }

    /// The fake with more gRPC services on the same address (SMA-1063).
    pub async fn start_with(routes: tonic::service::Routes) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let state = Arc::new(State {
            routes: Mutex::default(),
            answers: Mutex::default(),
            blobs: Mutex::default(),
            behavior: Mutex::new(Behavior::Serve),
            calls: Mutex::default(),
            credential_answers: Mutex::default(),
            credential_reads: Mutex::default(),
            credentials: Mutex::new(Ok(Vec::new())),
            credential_calls: Mutex::default(),
            reseal_lists: Mutex::default(),
            reseal_list_calls: Mutex::default(),
            reseals_usage_export: Mutex::default(),
            reseals: Mutex::default(),
            reseal_calls: Mutex::default(),
        });
        let svc = ModelServiceServer::new(Fake(Arc::clone(&state)));
        tokio::spawn(async move {
            Server::builder()
                .add_routes(routes.add_service(svc))
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
                .await
                .expect("serve");
        });
        Self { addr, state }
    }

    /// A lazy channel to the fake.
    pub fn channel(&self) -> Channel {
        Endpoint::from_shared(format!("http://{}", self.addr)).expect("uri").connect_lazy()
    }

    /// Set the records of `org`. An org with no records gets an empty answer.
    pub fn set_routes(&self, org: Uuid, routes: RoutesBuilder) {
        self.state.blobs.lock().unwrap().extend(routes.blobs.values().cloned());
        self.state.routes.lock().unwrap().insert(org, routes);
    }

    /// Answer the scope `scope_prn` with `answer` as it is, also when IAM could not send it.
    pub fn set_answer(&self, scope_prn: String, answer: pb::GetScopeModelRoutesResponse) {
        self.state.answers.lock().unwrap().insert(scope_prn, answer);
    }

    /// Every sealed blob that [`FakeModelIam::set_routes`] stored so far.
    pub fn blobs(&self) -> Vec<Vec<u8>> {
        self.state.blobs.lock().unwrap().clone()
    }

    /// Make every later `GetScopeModelRoutes` and `GetRouteCredential` call fail with `status`.
    pub fn fail_with(&self, status: Status) {
        *self.state.behavior.lock().unwrap() = Behavior::Fail(status);
    }

    /// Make every later `GetScopeModelRoutes` and `GetRouteCredential` call wait for ever.
    pub fn hang(&self) {
        *self.state.behavior.lock().unwrap() = Behavior::Hang;
    }

    /// Serve both calls again after `fail_with` or `hang`.
    pub fn serve(&self) {
        *self.state.behavior.lock().unwrap() = Behavior::Serve;
    }

    /// Set the answer of `ListModelCredentials`: the rows of every scope, or a failure.
    pub fn set_credentials(&self, answer: Result<Vec<pb::ModelCredential>, Status>) {
        *self.state.credentials.lock().unwrap() = answer;
    }

    /// The `ListModelCredentials` calls so far, oldest first.
    pub fn credential_calls(&self) -> Vec<ListCredentialsCall> {
        self.state.credential_calls.lock().unwrap().clone()
    }

    /// Set the answers of `ListResealCandidates`, in order. The last answer repeats.
    pub fn script_reseal_lists(&self, answers: Vec<Scripted<pb::ListResealCandidatesResponse>>) {
        *self.state.reseal_lists.lock().unwrap() = answers.into();
    }

    /// The `ListResealCandidates` calls so far, oldest first.
    pub fn reseals_usage_export(&self) -> Vec<bool> {
        self.state.reseals_usage_export.lock().unwrap().clone()
    }

    pub fn reseal_list_calls(&self) -> Vec<ResealListCall> {
        self.state.reseal_list_calls.lock().unwrap().clone()
    }

    /// Set the answers of `ResealModelCredential`, in order. The last answer repeats.
    pub fn script_reseals(&self, answers: Vec<Scripted<pb::ResealModelCredentialResponse>>) {
        *self.state.reseals.lock().unwrap() = answers.into();
    }

    /// The `ResealModelCredential` calls so far, oldest first.
    pub fn reseal_calls(&self) -> Vec<ResealCall> {
        self.state.reseal_calls.lock().unwrap().clone()
    }

    /// Answer `GetRouteCredential` of the scope `scope_prn` with `answer` as it is, also when IAM
    /// could not send it.
    pub fn set_credential_answer(&self, scope_prn: String, answer: pb::GetRouteCredentialResponse) {
        self.state.credential_answers.lock().unwrap().insert(scope_prn, answer);
    }

    /// The `GetRouteCredential` calls so far, oldest first.
    pub fn credential_reads(&self) -> Vec<CredentialReadCall> {
        self.state.credential_reads.lock().unwrap().clone()
    }

    /// The `GetScopeModelRoutes` calls so far, oldest first.
    pub fn calls(&self) -> Vec<RoutesCall> {
        self.state.calls.lock().unwrap().clone()
    }

    /// The number of `GetScopeModelRoutes` calls so far.
    pub fn call_count(&self) -> usize {
        self.state.calls.lock().unwrap().len()
    }
}

// ---- An in-process route source and key resolver for the proxy tests (SMA-986 Task 19) ----------

use async_trait::async_trait;
use paigasus_gateway::application::model_routes::{ModelRouteCache, ModelRouteSettings, NoopObserver, ResolveError, ResolvedRoute, SecretResolver, UpstreamKey};
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::domain::model_routes::{ModelRouteSource, ScopeKey, ScopeRoutes, SealedSecret, SourceError, caller_scope_of};
use paigasus_iam_core::model_registry::{
    ApiSupport, CallerScope, Decimal, Grantee, ModelProvider, OwnerScope, Prices, RecordState, RouteCredential, RouteGrant, RouteModel, RouteSet, api_support_to_wire, resolve,
};

/// The OpenAI-family model names that the proxy tests send. Each name is also its vendor id, so
/// the body that reaches the mock upstream is the body that the test sent.
pub const OPENAI_MODELS: &[&str] = &["gpt-4o-mini", "gpt-6", "gpt-4o", "m"];
/// The Anthropic model names that the proxy tests send, with the same rule.
pub const ANTHROPIC_MODELS: &[&str] = &["claude-x", "claude-y", "claude-sonnet-5-5", "claude-sonnet-4-6"];

/// A route source that answers for any org. Each scope in `scopes` (the org itself, and each team
/// and project) owns one `openai` and one `anthropic` credential with no base URL (the operator
/// clients of the test), and one model of each name in [`OPENAI_MODELS`] and
/// [`ANTHROPIC_MODELS`]. A test may add models with another vendor id.
#[derive(Clone, Default)]
pub struct StaticRoutes {
    /// The teams that own models, besides the org.
    pub teams: Vec<Uuid>,
    /// The projects that own models, besides the org.
    pub projects: Vec<Uuid>,
    /// Extra org models: `(name, vendor id, provider)`.
    pub extra: Vec<(String, String, ModelProvider)>,
    /// The setting `ask_stream_usage` of each model (SMA-1155).
    pub ask_stream_usage: bool,
}

fn route_id(org: Uuid, n: u128) -> Uuid {
    Uuid::from_u128(org.as_u128() ^ n)
}

impl StaticRoutes {
    /// The routes of `org`.
    pub fn set(&self, org: Uuid) -> RouteSet {
        let mut owners = vec![OwnerScope::Org];
        owners.extend(self.teams.iter().map(|t| OwnerScope::Team(*t)));
        owners.extend(self.projects.iter().map(|p| OwnerScope::Project(*p)));
        let mut credentials = Vec::new();
        let mut models = Vec::new();
        let mut n: u128 = 1;
        for (i, owner) in owners.into_iter().enumerate() {
            let openai = route_id(org, 0x1000 + i as u128);
            let anthropic = route_id(org, 0x2000 + i as u128);
            for (id, provider) in [(openai, ModelProvider::OpenAi), (anthropic, ModelProvider::Anthropic)] {
                credentials.push(RouteCredential {
                    id,
                    owner,
                    provider,
                    base_url: None,
                    state: RecordState::Active,
                    generation: 1,
                });
            }
            let mut add = |name: &str, vendor: &str, credential_id: Uuid| {
                n += 1;
                models.push(RouteModel {
                    id: route_id(org, 0x9000_0000 + n),
                    owner,
                    name: name.to_owned(),
                    vendor_model: vendor.to_owned(),
                    credential_id,
                    state: RecordState::Active,
                    max_output_tokens: 4096,
                    context_window_tokens: 200_000,
                    prices: Prices::default(),
                    api_support: None,
                    ask_stream_usage: self.ask_stream_usage,
                    created_at: chrono::DateTime::UNIX_EPOCH,
                });
            };
            for name in OPENAI_MODELS {
                add(name, name, openai);
            }
            for name in ANTHROPIC_MODELS {
                add(name, name, anthropic);
            }
            if owner == OwnerScope::Org {
                for (name, vendor, provider) in &self.extra {
                    add(name, vendor, if *provider == ModelProvider::Anthropic { anthropic } else { openai });
                }
            }
        }
        RouteSet {
            org,
            credentials,
            models,
            grants: Vec::new(),
            project_teams: HashMap::new(),
            scope_names: Default::default(),
        }
    }
}

/// What IAM answers for `caller`: the real `resolve` of `set`, and the blob of each active
/// credential that the answer uses.
pub fn scope_routes(set: &RouteSet, sealed: &HashMap<Uuid, SealedSecret>, caller: CallerScope) -> ScopeRoutes {
    let mut out = ScopeRoutes::default();
    for (name, r) in resolve(set, caller) {
        if r.credential.state == RecordState::Active
            && let Some(blob) = sealed.get(&r.credential.id)
        {
            out.sealed.insert(r.credential.id, blob.clone());
        }
        let route = ResolvedRoute {
            model: r.model.clone(),
            credential: Arc::new(r.credential.clone()),
        };
        out.models.insert(name.to_owned(), route);
    }
    out
}

#[async_trait]
impl ModelRouteSource for StaticRoutes {
    async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
        let set = self.set(key.org);
        // A placeholder blob for each credential: the fake resolver does not open it, and a real
        // resolver fails to open it (`format`). A log check can search for it.
        let sealed = set.credentials.iter().map(|c| (c.id, SealedSecret::new(TEST_BLOB.to_vec()))).collect();
        Ok(scope_routes(&set, &sealed, key.caller))
    }
}

/// The placeholder blob of every [`StaticRoutes`] credential.
pub const TEST_BLOB: &[u8] = b"sealed-blob-marker-7f3a";

/// A key resolver that gives one fixed key for every route, or fails when `key` is `None`.
pub struct FixedKey {
    pub key: Option<String>,
}

#[async_trait]
impl SecretResolver for FixedKey {
    async fn resolve(&self, _key: ScopeKey, _route: &ResolvedRoute, _sealed: Option<&SealedSecret>) -> Result<UpstreamKey, ResolveError> {
        match &self.key {
            Some(k) => Ok(UpstreamKey::new(zeroize::Zeroizing::new(k.clone()))),
            None => Err(ResolveError::Missing),
        }
    }
    fn retain(&self, _key: ScopeKey, _routes: &ScopeRoutes) {}
}

/// The route cache over `routes`.
pub fn route_cache(routes: StaticRoutes) -> Arc<ModelRouteCache> {
    ModelRouteCache::new(Arc::new(routes), ModelRouteSettings::default(), Arc::new(SystemClock), Arc::new(NoopObserver))
}

/// A key resolver that gives the key of the caller's org, and fails for an org with no key. A
/// test of two orgs uses it to show that each call gets the key of its own org (A2).
pub struct OrgKeys(pub HashMap<Uuid, String>);

#[async_trait]
impl SecretResolver for OrgKeys {
    async fn resolve(&self, key: ScopeKey, _route: &ResolvedRoute, _sealed: Option<&SealedSecret>) -> Result<UpstreamKey, ResolveError> {
        self.0.get(&key.org).map(|k| UpstreamKey::new(zeroize::Zeroizing::new(k.clone()))).ok_or(ResolveError::Missing)
    }
    fn retain(&self, _key: ScopeKey, _routes: &ScopeRoutes) {}
}

/// The routes of [`StaticRoutes`], with the base URL of each credential set for each org. An org
/// with no base URL here has no routes.
pub struct OrgBaseUrls {
    pub routes: StaticRoutes,
    pub base_urls: HashMap<Uuid, String>,
}

#[async_trait]
impl ModelRouteSource for OrgBaseUrls {
    async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
        let Some(base) = self.base_urls.get(&key.org) else {
            return Ok(ScopeRoutes::default());
        };
        let mut r = self.routes.routes(key).await?;
        set_base_urls(&mut r, base);
        Ok(r)
    }
}

/// Point every credential of `routes` at `base_url`.
pub fn set_base_urls(routes: &mut ScopeRoutes, base_url: &str) {
    for route in routes.models.values_mut() {
        Arc::make_mut(&mut route.credential).base_url = Some(base_url.to_owned());
    }
}

/// The team and the project that the proxy tests use in their key scopes (`TEAM_IN_A`,
/// `PROJECT_IN_A`). The fake routes give them models in every org.
pub const TEST_TEAM: Uuid = Uuid::from_u128(0x0190a1b2_0000_7000_8000_0000000000c3);
pub const TEST_PROJECT: Uuid = Uuid::from_u128(0x0190a1c3_0000_7000_8000_0000000000d4);

impl StaticRoutes {
    /// The routes of the proxy tests: the org, [`TEST_TEAM`] and [`TEST_PROJECT`] each own the
    /// models.
    pub fn for_tests() -> Self {
        Self {
            teams: vec![TEST_TEAM],
            projects: vec![TEST_PROJECT],
            extra: Vec::new(),
            ask_stream_usage: false,
        }
    }
}

/// The `model_routes` field of a test `AppState`: [`StaticRoutes::for_tests`], for any org.
pub fn test_routes() -> Option<Arc<ModelRouteCache>> {
    Some(route_cache(StaticRoutes::for_tests()))
}

/// [`StaticRoutes::for_tests`], with `0` stored as the supported OpenAI API of each model.
struct ApiSupportRoutes(ApiSupport);

#[async_trait]
impl ModelRouteSource for ApiSupportRoutes {
    async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError> {
        let mut r = StaticRoutes::for_tests().routes(key).await?;
        for route in r.models.values_mut() {
            route.model.api_support = Some(self.0);
        }
        Ok(r)
    }
}

/// As [`test_routes`], with `value` stored as the supported OpenAI API of each model.
pub fn test_routes_with_api_support(value: ApiSupport) -> Option<Arc<ModelRouteCache>> {
    Some(ModelRouteCache::new(
        Arc::new(ApiSupportRoutes(value)),
        ModelRouteSettings::default(),
        Arc::new(SystemClock),
        Arc::new(NoopObserver),
    ))
}

/// The `secrets` field of a test `AppState`: the vendor key `key` for every route.
pub fn test_key(key: &str) -> Option<Arc<dyn SecretResolver>> {
    Some(Arc::new(FixedKey { key: Some(key.to_owned()) }))
}

/// A vendor error body that repeats `key`, in three chunks: the key is split in its middle, so a
/// scrub that works chunk by chunk misses it (SMA-986 A1).
#[must_use]
pub fn key_echo_chunks(key: &str) -> Vec<String> {
    let mid = key.len() / 2;
    vec![
        r#"{"error":{"message":"Incorrect API key provided: "#.to_owned(),
        key[..mid].to_owned(),
        format!(r#"{}","type":"invalid_request_error"}}}}"#, &key[mid..]),
    ]
}

/// The text the scrubbed body of [`key_echo_chunks`] has in place of the key.
pub const KEY_ECHO_SCRUBBED: &str = r#"{"error":{"message":"Incorrect API key provided: [redacted]","type":"invalid_request_error"}}"#;

// ---- Sealed routes for the end-to-end tests (SMA-986 Task 21) ---------------------------------

use paigasus_model_seal::{CredentialAad, KeyRing, RecipientPublicKey, ScopeRef};

/// The X25519 private key of the test gateway (RFC 7748 section 6.1, Alice).
pub const TEST_PRIVATE_KEY: [u8; 32] = hex32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
/// The public key of [`TEST_PRIVATE_KEY`]. The fake IAM seals to it.
pub const TEST_PUBLIC_KEY: [u8; 32] = hex32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
/// A public key with no private key in the test ring (RFC 7748 section 6.1, Bob). A blob sealed to
/// it fails to open with `unknown_key_id`.
pub const OTHER_PUBLIC_KEY: [u8; 32] = hex32("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");

const fn hex32(s: &str) -> [u8; 32] {
    const fn nibble(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("not lower-case hex"),
        }
    }
    let b = s.as_bytes();
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = (nibble(b[2 * i]) << 4) | nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

/// The key ring of the test gateway: [`TEST_PRIVATE_KEY`] only.
pub fn test_key_ring() -> Arc<KeyRing> {
    Arc::new(KeyRing::new(vec![zeroize::Zeroizing::new(TEST_PRIVATE_KEY)]).expect("a ring"))
}

/// The scope PRN of `owner` in `org`.
pub fn scope_prn(org: Uuid, owner: OwnerScope) -> String {
    match owner {
        OwnerScope::Org => org_prn(org),
        OwnerScope::Team(t) => team_prn(org, t),
        OwnerScope::Project(p) => project_prn(org, p),
    }
}

/// The fields of a credential that its AAD covers (spec 5.3).
#[derive(Clone, Debug)]
pub struct SealFields<'a> {
    pub org: Uuid,
    pub owner: OwnerScope,
    pub credential_id: Uuid,
    pub generation: i64,
    pub provider: ModelProvider,
    pub base_url: Option<&'a str>,
}

impl SealFields<'_> {
    /// The AAD, built as IAM builds it (`application::models::credentials`).
    pub fn aad(&self) -> CredentialAad<'_> {
        CredentialAad {
            org: self.org,
            scope: match self.owner {
                OwnerScope::Org => ScopeRef::Org,
                OwnerScope::Team(t) => ScopeRef::Team(t),
                OwnerScope::Project(p) => ScopeRef::Project(p),
            },
            credential_id: self.credential_id,
            generation: self.generation,
            provider: self.provider.as_str(),
            base_url: self.base_url,
        }
    }
}

/// Seal `secret` for the credential `fields` to `public_key`, with the seal function that IAM calls.
pub fn seal_to(public_key: [u8; 32], fields: &SealFields<'_>, secret: &str) -> Vec<u8> {
    paigasus_model_seal::seal(&RecipientPublicKey::from_bytes(public_key), &fields.aad(), secret).expect("seal")
}

/// Seal `secret` for the credential `fields` to the test gateway's key.
pub fn seal_for(fields: &SealFields<'_>, secret: &str) -> Vec<u8> {
    seal_to(TEST_PUBLIC_KEY, fields, secret)
}

/// The records of one org as IAM holds them, with a sealed blob for each credential that has one.
#[derive(Clone, Debug)]
pub struct RoutesBuilder {
    pub org: Uuid,
    pub set: RouteSet,
    pub blobs: HashMap<Uuid, Vec<u8>>,
    next: u128,
}

fn pb_provider(p: ModelProvider) -> i32 {
    match p {
        ModelProvider::Anthropic => pb::ModelProvider::Anthropic as i32,
        ModelProvider::OpenAi => pb::ModelProvider::Openai as i32,
        ModelProvider::OpenAiCompatible => pb::ModelProvider::OpenaiCompatible as i32,
    }
}

impl RoutesBuilder {
    pub fn new(org: Uuid) -> Self {
        Self {
            org,
            set: RouteSet {
                org,
                credentials: Vec::new(),
                models: Vec::new(),
                grants: Vec::new(),
                project_teams: HashMap::new(),
                scope_names: Default::default(),
            },
            blobs: HashMap::new(),
            next: 1,
        }
    }

    fn id(&mut self) -> Uuid {
        self.next += 1;
        Uuid::from_u128(self.org.as_u128() ^ (0x5eed_0000 + self.next))
    }

    /// An active `openai` credential of `owner` at `base_url`, generation 1, sealed for the test key.
    pub fn credential(&mut self, owner: OwnerScope, base_url: Option<&str>, secret: &str) -> Uuid {
        let id = self.id();
        self.credential_raw(
            id,
            owner,
            ModelProvider::OpenAi,
            base_url,
            1,
            Some(seal_for(&self.fields(id, owner, ModelProvider::OpenAi, base_url, 1), secret)),
        );
        id
    }

    /// The seal fields of a credential of this org.
    pub fn fields<'a>(&self, id: Uuid, owner: OwnerScope, provider: ModelProvider, base_url: Option<&'a str>, generation: i64) -> SealFields<'a> {
        SealFields {
            org: self.org,
            owner,
            credential_id: id,
            generation,
            provider,
            base_url,
        }
    }

    /// Add or replace the credential `id` with any blob (or none).
    pub fn credential_raw(&mut self, id: Uuid, owner: OwnerScope, provider: ModelProvider, base_url: Option<&str>, generation: i64, blob: Option<Vec<u8>>) {
        self.set.credentials.retain(|c| c.id != id);
        self.set.credentials.push(RouteCredential {
            id,
            owner,
            provider,
            base_url: base_url.map(str::to_owned),
            state: RecordState::Active,
            generation,
        });
        match blob {
            Some(blob) => self.blobs.insert(id, blob),
            None => self.blobs.remove(&id),
        };
    }

    /// Replace the secret of the `openai` credential `id`, as IAM does: the generation goes up by
    /// one and the new blob binds it.
    pub fn replace_secret(&mut self, id: Uuid, secret: &str) {
        let old = self.set.credentials.iter().find(|c| c.id == id).cloned().expect("a known credential");
        let generation = old.generation + 1;
        let base_url = old.base_url.as_deref();
        let blob = seal_for(&self.fields(id, old.owner, ModelProvider::OpenAi, base_url, generation), secret);
        self.credential_raw(id, old.owner, ModelProvider::OpenAi, base_url, generation, Some(blob));
    }

    /// An active model `name` of `owner` with the vendor id `vendor`, on the credential `credential`.
    pub fn model(&mut self, owner: OwnerScope, name: &str, vendor: &str, credential: Uuid) -> Uuid {
        let id = self.id();
        self.set.models.push(RouteModel {
            id,
            owner,
            name: name.to_owned(),
            vendor_model: vendor.to_owned(),
            credential_id: credential,
            state: RecordState::Active,
            max_output_tokens: 4096,
            context_window_tokens: 200_000,
            prices: Prices::default(),
            api_support: None,
            ask_stream_usage: false,
            created_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("a fixed time"),
        });
        id
    }

    /// Turn on the setting `ask_stream_usage` of the model `model`.
    pub fn ask_stream_usage(&mut self, model: Uuid) {
        let found = self.set.models.iter_mut().find(|m| m.id == model).expect("a known model");
        found.ask_stream_usage = true;
    }

    /// Store `value` as the supported OpenAI API of the model `model`.
    pub fn api_support(&mut self, model: Uuid, value: ApiSupport) {
        let found = self.set.models.iter_mut().find(|m| m.id == model).expect("a known model");
        found.api_support = Some(value);
    }

    /// Grant the org model `model` to `grantee` (a team or a project PRN).
    pub fn grant(&mut self, model: Uuid, grantee_prn: String) {
        let grantee = match caller_scope_of(&grantee_prn).map(|k| k.caller) {
            Some(CallerScope::Team(t)) => Grantee::Team(t),
            Some(CallerScope::Project(p)) => Grantee::Project(p),
            _ => panic!("not a team or a project: {grantee_prn}"),
        };
        self.set.grants.push(RouteGrant { model_id: model, grantee });
    }

    /// `project` is in `team`.
    pub fn parent(&mut self, project: Uuid, team: Uuid) {
        self.set.project_teams.insert(project, team);
    }

    /// The `GetScopeModelRoutes` answer for `caller`, as IAM builds it.
    pub fn answer(&self, caller: CallerScope) -> pb::GetScopeModelRoutesResponse {
        let resolved = resolve(&self.set, caller);
        let used: BTreeMap<Uuid, &RouteCredential> = resolved.values().map(|r| (r.credential.id, r.credential)).collect();
        pb::GetScopeModelRoutesResponse {
            models: resolved.values().map(|r| self.model_pb(r.model)).collect(),
            credentials: used.values().map(|c| self.credential_pb(c)).collect(),
            ..Default::default()
        }
    }

    /// The `GetRouteCredential` answer for the scope of `caller`, as IAM builds it: the credential
    /// `id` that the scope itself owns.
    pub fn stored(&self, caller: CallerScope, id: Uuid) -> Option<pb::GetRouteCredentialResponse> {
        let own = ScopeKey { org: self.org, caller }.owner();
        let found = self.set.credentials.iter().find(|c| c.id == id && c.owner == own)?;
        Some(pb::GetRouteCredentialResponse {
            credential: Some(self.credential_pb(found)),
        })
    }

    fn model_pb(&self, m: &RouteModel) -> pb::RouteModel {
        pb::RouteModel {
            id: m.id.to_string(),
            scope_prn: scope_prn(self.org, m.owner),
            name: m.name.clone(),
            vendor_model: m.vendor_model.clone(),
            credential_id: m.credential_id.to_string(),
            prices: Some(prices_pb(&m.prices)),
            created_at: Some(prost_types::Timestamp {
                seconds: m.created_at.timestamp(),
                nanos: 0,
            }),
            max_output_tokens: m.max_output_tokens,
            context_window_tokens: m.context_window_tokens,
            state: pb_state(m.state),
            api_support: api_support_to_wire(m.api_support),
            ask_stream_usage: m.ask_stream_usage,
        }
    }

    fn credential_pb(&self, c: &RouteCredential) -> pb::RouteCredential {
        let blob = self.blobs.get(&c.id).filter(|_| c.state == RecordState::Active);
        pb::RouteCredential {
            id: c.id.to_string(),
            scope_prn: scope_prn(self.org, c.owner),
            provider: pb_provider(c.provider),
            base_url: c.base_url.clone(),
            state: pb_state(c.state),
            generation: c.generation,
            source: blob.map(|b| pb::route_credential::Source::Sealed(pb::SealedSource { blob: b.clone().into() })),
        }
    }
}

fn prices_pb(p: &Prices) -> pb::ModelPrices {
    let text = |d: &Option<Decimal>| d.as_ref().map(|d| d.as_str().to_owned());
    pb::ModelPrices {
        input: text(&p.input),
        output: text(&p.output),
        cache_read: text(&p.cache_read),
        cache_write: text(&p.cache_write),
    }
}

fn pb_state(s: RecordState) -> i32 {
    match s {
        RecordState::Active => pb::ModelState::Active as i32,
        RecordState::Disabled => pb::ModelState::Disabled as i32,
    }
}
