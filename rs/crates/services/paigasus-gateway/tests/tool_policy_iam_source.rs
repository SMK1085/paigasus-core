// SPDX-License-Identifier: Apache-2.0
//! SMA-775: the IAM policy source against an in-process fake `ToolPolicyService` on a loopback
//! port. A tower layer records the path and the `authorization` metadata of every call that
//! reaches the server, also a call to a service that the fake does not implement.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use paigasus_gateway::adapters::history::HmacHistoryDigester;
use paigasus_gateway::adapters::iam::{CallerCredential, Iam, IamClient};
use paigasus_gateway::adapters::policy_source::iam::IamPolicySource;
use paigasus_gateway::application::tool_policy::{CacheSettings, Lookup, PolicyCache, RequestToolPolicy};
use paigasus_gateway::config::{GatewayConfig, IamClientConfig, IamTlsConfig, ToolPolicySettings};
use paigasus_gateway::domain::tool_policy::{PolicySource, SourceError};
use paigasus_gateway::runtime::{ToolPolicyRuntime, build_tool_policy, build_tool_policy_with_env};
use paigasus_gateway_core::{BlockCode, Decision, DecisionContext, Format, OnUnavailable, PolicyBasis, TenantMode, decide_calls, parse_body, parse_request};
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::tool_policy_service_server::{ToolPolicyService, ToolPolicyServiceServer};
use tonic::codegen::http;
use tonic::transport::{Endpoint, Server};
use tonic::{Request, Response, Status};
use uuid::Uuid;

#[path = "support/webhook_mock.rs"]
mod webhook_mock;

const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";
const ORG_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
const PRINCIPAL: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000004";
const TENANT_PATH: &str = "/paigasus.iam.v1.ToolPolicyService/GetCompiledToolPolicies";
const FLOOR_PATH: &str = "/paigasus.iam.v1.ToolPolicyService/GetCompiledFloorPolicies";
const IS_AUTHORIZED_PATH: &str = "/paigasus.iam.v1.AuthorizationService/IsAuthorized";
const FLOOR_RM: &str = "@id(\"floor-rm\") forbid(principal, action == Pgs::Gateway::Action::\"rm\", resource);";

fn org() -> Uuid {
    Uuid::try_parse(ORG).expect("uuid")
}

// --- the recording layer -----------------------------------------------------------------------

type Log = Arc<Mutex<Vec<(String, Option<String>)>>>;

#[derive(Clone)]
struct RecordLayer(Log);

impl<S> tower::Layer<S> for RecordLayer {
    type Service = Record<S>;
    fn layer(&self, inner: S) -> Record<S> {
        Record { inner, log: Arc::clone(&self.0) }
    }
}

#[derive(Clone)]
struct Record<S> {
    inner: S,
    log: Log,
}

impl<S, B> tower::Service<http::Request<B>> for Record<S>
where
    S: tower::Service<http::Request<B>>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: http::Request<B>) -> Self::Future {
        let auth = req.headers().get("authorization").map(|v| v.to_str().unwrap_or("<not ascii>").to_owned());
        self.log.lock().unwrap().push((req.uri().path().to_owned(), auth));
        self.inner.call(req)
    }
}

// --- the fake service --------------------------------------------------------------------------

#[derive(Default)]
struct Script {
    tenant: Mutex<Option<Result<pb::GetCompiledToolPoliciesResponse, Status>>>,
    floor: Mutex<Option<Result<pb::GetCompiledFloorPoliciesResponse, Status>>>,
    org_prns: Mutex<Vec<String>>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Script>);

fn unimplemented<T>() -> Result<Response<T>, Status> {
    Err(Status::unimplemented("not part of this test"))
}

#[tonic::async_trait]
impl ToolPolicyService for Fake {
    // SMA-917 stub: a later task of the plan serves the tool grant rpcs.
    async fn get_tool_grant(&self, _request: Request<pb::GetToolGrantRequest>) -> Result<Response<pb::GetToolGrantResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }
    async fn put_tool_grant(&self, _request: Request<pb::PutToolGrantRequest>) -> Result<Response<pb::PutToolGrantResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }
    async fn delete_tool_grant(&self, _request: Request<pb::DeleteToolGrantRequest>) -> Result<Response<pb::DeleteToolGrantResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    // SMA-793 stub: a later task of the plan serves these rpcs.
    async fn put_agent_policy_set(&self, _request: Request<pb::PutAgentPolicySetRequest>) -> Result<Response<pb::PutAgentPolicySetResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn get_agent_policy_set(&self, _request: Request<pb::GetAgentPolicySetRequest>) -> Result<Response<pb::GetAgentPolicySetResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn get_compiled_agent_policies(&self, _request: Request<pb::GetCompiledAgentPoliciesRequest>) -> Result<Response<pb::GetCompiledAgentPoliciesResponse>, Status> {
        Err(Status::unimplemented("not part of this test"))
    }

    async fn put_tool(&self, _: Request<pb::PutToolRequest>) -> Result<Response<pb::PutToolResponse>, Status> {
        unimplemented()
    }
    async fn delete_tool(&self, _: Request<pb::DeleteToolRequest>) -> Result<Response<pb::DeleteToolResponse>, Status> {
        unimplemented()
    }
    async fn list_tools(&self, _: Request<pb::ListToolsRequest>) -> Result<Response<pb::ListToolsResponse>, Status> {
        unimplemented()
    }
    async fn import_tools(&self, _: Request<pb::ImportToolsRequest>) -> Result<Response<pb::ImportToolsResponse>, Status> {
        unimplemented()
    }
    async fn put_mcp_server(&self, _: Request<pb::PutMcpServerRequest>) -> Result<Response<pb::PutMcpServerResponse>, Status> {
        unimplemented()
    }
    async fn delete_mcp_server(&self, _: Request<pb::DeleteMcpServerRequest>) -> Result<Response<pb::DeleteMcpServerResponse>, Status> {
        unimplemented()
    }
    async fn list_mcp_servers(&self, _: Request<pb::ListMcpServersRequest>) -> Result<Response<pb::ListMcpServersResponse>, Status> {
        unimplemented()
    }
    async fn put_tool_policy_set(&self, _: Request<pb::PutToolPolicySetRequest>) -> Result<Response<pb::PutToolPolicySetResponse>, Status> {
        unimplemented()
    }
    async fn get_tool_policy_set(&self, _: Request<pb::GetToolPolicySetRequest>) -> Result<Response<pb::GetToolPolicySetResponse>, Status> {
        unimplemented()
    }
    async fn put_floor_policy_set(&self, _: Request<pb::PutFloorPolicySetRequest>) -> Result<Response<pb::PutFloorPolicySetResponse>, Status> {
        unimplemented()
    }
    async fn get_floor_policy_set(&self, _: Request<pb::GetFloorPolicySetRequest>) -> Result<Response<pb::GetFloorPolicySetResponse>, Status> {
        unimplemented()
    }
    async fn get_tool_policy_settings(&self, _: Request<pb::GetToolPolicySettingsRequest>) -> Result<Response<pb::GetToolPolicySettingsResponse>, Status> {
        unimplemented()
    }
    async fn put_tool_policy_settings(&self, _: Request<pb::PutToolPolicySettingsRequest>) -> Result<Response<pb::PutToolPolicySettingsResponse>, Status> {
        unimplemented()
    }

    async fn get_compiled_tool_policies(&self, request: Request<pb::GetCompiledToolPoliciesRequest>) -> Result<Response<pb::GetCompiledToolPoliciesResponse>, Status> {
        self.0.org_prns.lock().unwrap().push(request.into_inner().org_prn);
        self.0.tenant.lock().unwrap().clone().unwrap_or_else(|| Err(Status::internal("no script"))).map(Response::new)
    }

    async fn get_compiled_floor_policies(&self, _: Request<pb::GetCompiledFloorPoliciesRequest>) -> Result<Response<pb::GetCompiledFloorPoliciesResponse>, Status> {
        self.0.floor.lock().unwrap().clone().unwrap_or_else(|| Err(Status::internal("no script"))).map(Response::new)
    }

    async fn list_held_tool_policy_versions(&self, _: Request<pb::ListHeldToolPolicyVersionsRequest>) -> Result<Response<pb::ListHeldToolPolicyVersionsResponse>, Status> {
        unimplemented()
    }

    async fn accept_held_tool_policy_version(&self, _: Request<pb::AcceptHeldToolPolicyVersionRequest>) -> Result<Response<pb::AcceptHeldToolPolicyVersionResponse>, Status> {
        unimplemented()
    }

    async fn discard_held_tool_policy_version(&self, _: Request<pb::DiscardHeldToolPolicyVersionRequest>) -> Result<Response<pb::DiscardHeldToolPolicyVersionResponse>, Status> {
        unimplemented()
    }

    async fn run_tool_policy_recompile(&self, _: Request<pb::RunToolPolicyRecompileRequest>) -> Result<Response<pb::RunToolPolicyRecompileResponse>, Status> {
        unimplemented()
    }
}

/// A running fake: its address, the script and the call log.
struct Server_ {
    addr: std::net::SocketAddr,
    fake: Fake,
    log: Log,
}

async fn start() -> Server_ {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let fake = Fake::default();
    let log: Log = Arc::default();
    let svc = ToolPolicyServiceServer::new(fake.clone());
    let layer = RecordLayer(Arc::clone(&log));
    tokio::spawn(async move {
        Server::builder()
            .layer(layer)
            .add_service(svc)
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .expect("serve");
    });
    Server_ { addr, fake, log }
}

impl Server_ {
    fn channel(&self) -> tonic::transport::Channel {
        Endpoint::from_shared(format!("http://{}", self.addr)).expect("uri").connect_lazy()
    }

    fn source(&self, credential_file: &std::path::Path) -> IamPolicySource {
        IamPolicySource::new(self.channel(), credential_file)
    }

    fn calls(&self) -> Vec<(String, Option<String>)> {
        self.log.lock().unwrap().clone()
    }

    fn script_tenant(&self, r: Result<pb::GetCompiledToolPoliciesResponse, Status>) {
        *self.fake.0.tenant.lock().unwrap() = Some(r);
    }

    fn script_floor(&self, r: Result<pb::GetCompiledFloorPoliciesResponse, Status>) {
        *self.fake.0.floor.lock().unwrap() = Some(r);
    }
}

fn tenant_response(version: u64, mode: pb::ToolPolicyMode, text: &str) -> pb::GetCompiledToolPoliciesResponse {
    pb::GetCompiledToolPoliciesResponse {
        set: Some(pb::CompiledToolPolicySet {
            kind: pb::ToolPolicySetKind::Tenant as i32,
            org_id: ORG.to_owned(),
            version,
            cedar_policies: text.to_owned(),
            ..Default::default()
        }),
        settings: Some(pb::ToolPolicySettings {
            mode: mode as i32,
            fail_mode: pb::ToolPolicyFailMode::Closed as i32,
            ..Default::default()
        }),
        floor_version: 1,
        mcp_servers: Vec::new(),
    }
}

fn floor_response(version: u64, text: &str) -> pb::GetCompiledFloorPoliciesResponse {
    pb::GetCompiledFloorPoliciesResponse {
        set: Some(pb::CompiledToolPolicySet {
            kind: pb::ToolPolicySetKind::Floor as i32,
            version,
            cedar_policies: text.to_owned(),
            ..Default::default()
        }),
    }
}

fn credential(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway-iam-key");
    std::fs::write(&path, content).expect("write");
    (dir, path)
}

// --- the tests ---------------------------------------------------------------------------------

#[tokio::test]
async fn the_fetch_sends_the_service_credential_as_bearer() {
    let s = start().await;
    s.script_tenant(Ok(tenant_response(2, pb::ToolPolicyMode::Enforce, "")));
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    let (_dir, path) = credential("SERVICE-KEY");
    let source = s.source(&path);

    let tenant = source.tenant(org()).await.expect("tenant");
    assert_eq!(tenant.version, "t2:enforce:closed::j0");
    let floor = source.floor().await.expect("floor");
    assert_eq!(floor.version, "f1");

    assert_eq!(
        s.calls(),
        [
            (TENANT_PATH.to_owned(), Some("Bearer SERVICE-KEY".to_owned())),
            (FLOOR_PATH.to_owned(), Some("Bearer SERVICE-KEY".to_owned()))
        ]
    );
    assert_eq!(*s.fake.0.org_prns.lock().unwrap(), [ORG_PRN]);
}

#[tokio::test]
async fn the_service_credential_is_not_sent_on_the_is_authorized_self_query() {
    let s = start().await;
    s.script_tenant(Ok(tenant_response(1, pb::ToolPolicyMode::Off, "")));
    let (_dir, path) = credential("SERVICE-KEY");
    s.source(&path).tenant(org()).await.expect("tenant");

    // The self-query client of the gateway, on the same server. The fake has no
    // `AuthorizationService`, so the call fails; the layer has recorded its metadata already.
    let iam = IamClient::connect(&IamClientConfig {
        grpc_addr: format!("http://{}", s.addr),
        tls: IamTlsConfig::LoopbackInsecure,
        service_credential_file: Some(path.to_string_lossy().into_owned()),
        call_timeout_ms: 2000,
    })
    .await
    .expect("connect");
    let caller = CallerCredential::ApiKey("CALLER-KEY".to_owned());
    let _ = iam.is_authorized_self(&caller, PRINCIPAL, "gateway.chat.invoke", ORG_PRN).await;

    let calls = s.calls();
    let self_query: Vec<_> = calls.iter().filter(|(p, _)| p == IS_AUTHORIZED_PATH).collect();
    assert_eq!(self_query.len(), 1, "{calls:?}");
    assert_eq!(self_query[0].1.as_deref(), Some("Bearer CALLER-KEY"));
    assert!(
        calls.iter().filter(|(p, _)| p != TENANT_PATH).all(|(_, a)| !a.as_deref().unwrap_or("").contains("SERVICE-KEY")),
        "{calls:?}"
    );
}

#[tokio::test]
async fn a_rotated_credential_is_used_on_the_next_fetch() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, "")));
    let (_dir, path) = credential("OLD-KEY");
    let source = s.source(&path);
    source.floor().await.expect("first");
    std::fs::write(&path, "NEW-KEY").expect("rotate");
    source.floor().await.expect("second");
    let auth: Vec<_> = s.calls().into_iter().map(|(_, a)| a).collect();
    assert_eq!(auth, [Some("Bearer OLD-KEY".to_owned()), Some("Bearer NEW-KEY".to_owned())]);
}

#[tokio::test]
async fn a_trailing_newline_in_the_credential_file_is_trimmed() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, "")));
    let (_dir, path) = credential("SERVICE-KEY\r\n");
    s.source(&path).floor().await.expect("floor");
    assert_eq!(s.calls()[0].1.as_deref(), Some("Bearer SERVICE-KEY"));
}

#[tokio::test]
async fn a_missing_credential_file_is_an_io_error_without_the_path_content() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, "")));
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("no-such-secret-name");
    let err = s.source(&missing).floor().await.expect_err("no file");
    let text = err.to_string();
    assert!(matches!(&err, SourceError::Io(m) if m.starts_with("service credential file: ")), "{text}");
    assert!(!text.contains("no-such-secret-name"), "{text}");

    // An empty file and a file of whitespace are errors too, and no call reaches IAM.
    for content in ["", " \n"] {
        let (_d, path) = credential(content);
        let err = s.source(&path).floor().await.expect_err("empty");
        assert!(matches!(&err, SourceError::Io(m) if m == "service credential file: empty"), "{err}");
    }
    assert!(s.calls().is_empty(), "no request without a credential: {:?}", s.calls());
}

#[tokio::test]
async fn an_oversized_credential_file_is_an_io_error_without_its_content() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, "")));
    let (_d, big) = credential(&"SECRETSECRET".repeat(5 * 1024 / 12 + 1));
    let err = s.source(&big).floor().await.expect_err("too large");
    assert!(matches!(&err, SourceError::Io(m) if m.starts_with("service credential file: too large")), "{err}");
    assert!(!err.to_string().contains("SECRET"), "{err}");
    assert!(s.calls().is_empty());
    // A file of exactly 4096 bytes is accepted.
    let (_d2, edge) = credential(&"K".repeat(4096));
    s.source(&edge).floor().await.expect("4096 bytes is within the cap");
}

#[tokio::test]
async fn not_found_maps_to_not_found_and_other_codes_to_io() {
    let s = start().await;
    let (_dir, path) = credential("K");
    let source = s.source(&path);

    s.script_tenant(Err(Status::not_found("x")));
    s.script_floor(Err(Status::not_found("x")));
    assert!(matches!(source.tenant(org()).await, Err(SourceError::NotFound(w)) if w == "tenant"));
    assert!(matches!(source.floor().await, Err(SourceError::NotFound(w)) if w == "floor"));

    for (status, code) in [
        (Status::permission_denied("secret detail"), "PermissionDenied"),
        (Status::unavailable("x"), "Unavailable"),
        (Status::failed_precondition("capability-disabled"), "FailedPrecondition"),
    ] {
        s.script_tenant(Err(status));
        let err = source.tenant(org()).await.expect_err("an error");
        assert!(matches!(&err, SourceError::Io(m) if m == &format!("iam {code}")), "{err}");
        assert!(!err.to_string().contains("secret detail"), "{err}");
    }
}

fn settings() -> ToolPolicySettings {
    ToolPolicySettings {
        enabled: true,
        default_mode: TenantMode::Enforce,
        on_policy_unavailable: OnUnavailable::Closed,
        refresh: Duration::from_secs(30),
        max_stale: Duration::from_secs(300),
        idle_evict: Duration::from_secs(3600),
        load_timeout: Duration::from_secs(30),
        orgs: HashMap::new(),
        settings_from_source: true,
    }
}

#[tokio::test]
async fn an_org_in_mode_off_still_gets_the_floor() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Ok(tenant_response(1, pb::ToolPolicyMode::Off, "@id(\"p\") permit(principal, action, resource);")));
    let (_dir, path) = credential("K");
    let cfg = settings();
    let cache = PolicyCache::new(Arc::new(s.source(&path)), CacheSettings::from_settings(&cfg), Arc::new(HmacHistoryDigester::keyless()));
    let policy = RequestToolPolicy::new(cache, cfg, Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()));

    let body = Bytes::from_static(br#"{"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"rm","parameters":{}}},{"type":"function","function":{"name":"ls","parameters":{}}}]}"#);
    let turn = parse_request(Format::OpenAiChat, &body);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));
    let out = policy.apply(&ctx, "m", Format::OpenAiChat, &turn, body).await.expect("apply");

    let v: serde_json::Value = serde_json::from_slice(&out.body).expect("json");
    let names: Vec<&str> = v["tools"].as_array().expect("tools").iter().map(|t| t["function"]["name"].as_str().expect("name")).collect();
    assert_eq!(names, ["ls"], "the floor removes rm although the tenant mode is off");
    assert_eq!(out.snapshot.mode, TenantMode::Off);
}

/// R7 end to end: the real IAM source and the policy cache. Only the mode changes at IAM, and
/// the set version stays the same. The cache keeps a stored set when the version token is
/// unchanged, so the next load applies the new mode only if the token covers the settings.
#[tokio::test]
async fn a_mode_change_alone_at_iam_applies_on_the_next_load() {
    const FORBID_X: &str = r#"@id("p") permit(principal, action, resource); @id("t") forbid(principal, action == Pgs::Gateway::Action::"x", resource);"#;
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Ok(tenant_response(3, pb::ToolPolicyMode::LogOnly, FORBID_X)));
    let (_dir, path) = credential("K");
    let cfg = settings();
    let cache = PolicyCache::new(Arc::new(s.source(&path)), CacheSettings::from_settings(&cfg), Arc::new(HmacHistoryDigester::keyless()));
    let policy = RequestToolPolicy::new(Arc::clone(&cache), cfg, Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()));

    let body = Bytes::from_static(br#"{"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"x","parameters":{}}},{"type":"function","function":{"name":"y","parameters":{}}}]}"#);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));
    let names = |out: &[u8]| -> Vec<String> {
        let v: serde_json::Value = serde_json::from_slice(out).expect("json");
        v["tools"].as_array().expect("tools").iter().map(|t| t["function"]["name"].as_str().expect("name").to_owned()).collect()
    };

    let first = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    assert_eq!(first.snapshot.mode, TenantMode::LogOnly);
    assert_eq!(names(&first.body), ["x", "y"], "log_only removes nothing");

    // The mode changes at IAM; the set version stays 3.
    s.script_tenant(Ok(tenant_response(3, pb::ToolPolicyMode::Enforce, FORBID_X)));
    cache.invalidate_all();
    let second = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    assert_eq!(second.snapshot.mode, TenantMode::Enforce, "the new mode applies on the next load");
    assert_eq!(names(&second.body), ["y"], "enforce removes x");
}

const PERMIT_ALL: &str = r#"@id("all") permit(principal, action, resource);"#;

fn grant_forbid(allowed: &str) -> String {
    format!("{PERMIT_ALL}\n@id(\"grant/keys/0000000000000000\") forbid (principal, action, resource) unless {{ action in [{allowed}] }};")
}

/// The served version is `(tenant << 32) | grants`. Only the grants part changes here, with the
/// same tenant part. The cache must compile the set again.
#[tokio::test]
async fn a_grants_part_change_alone_recompiles_the_set() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Ok(tenant_response((3 << 32) | 1, pb::ToolPolicyMode::Enforce, PERMIT_ALL)));
    let (_dir, path) = credential("K");
    let cfg = settings();
    let cache = PolicyCache::new(Arc::new(s.source(&path)), CacheSettings::from_settings(&cfg), Arc::new(HmacHistoryDigester::keyless()));
    let policy = RequestToolPolicy::new(Arc::clone(&cache), cfg, Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()));
    let body = Bytes::from_static(br#"{"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"x","parameters":{}}},{"type":"function","function":{"name":"y","parameters":{}}}]}"#);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));
    let names = |out: &[u8]| -> Vec<String> {
        let v: serde_json::Value = serde_json::from_slice(out).expect("json");
        v["tools"].as_array().expect("tools").iter().map(|t| t["function"]["name"].as_str().expect("name").to_owned()).collect()
    };

    let first = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    assert_eq!(names(&first.body), ["x", "y"], "no grant rule yet");

    s.script_tenant(Ok(tenant_response((3 << 32) | 2, pb::ToolPolicyMode::Enforce, &grant_forbid(r#"Pgs::Gateway::Action::"y""#))));
    cache.invalidate_all();
    let second = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    assert_eq!(names(&second.body), ["y"], "the grants part alone recompiles the set");
}

/// Control: the served version does not change, so the cache keeps the stored set although the
/// text differs. The version, not the text, drives the recompile.
#[tokio::test]
async fn the_same_served_version_keeps_the_stored_set() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Ok(tenant_response((3 << 32) | 1, pb::ToolPolicyMode::Enforce, PERMIT_ALL)));
    let (_dir, path) = credential("K");
    let cfg = settings();
    let cache = PolicyCache::new(Arc::new(s.source(&path)), CacheSettings::from_settings(&cfg), Arc::new(HmacHistoryDigester::keyless()));
    let policy = RequestToolPolicy::new(Arc::clone(&cache), cfg, Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()));
    let body = Bytes::from_static(br#"{"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"x","parameters":{}}},{"type":"function","function":{"name":"y","parameters":{}}}]}"#);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));
    let names = |out: &[u8]| -> Vec<String> {
        let v: serde_json::Value = serde_json::from_slice(out).expect("json");
        v["tools"].as_array().expect("tools").iter().map(|t| t["function"]["name"].as_str().expect("name").to_owned()).collect()
    };

    let first = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    assert_eq!(names(&first.body), ["x", "y"]);

    s.script_tenant(Ok(tenant_response((3 << 32) | 1, pb::ToolPolicyMode::Enforce, &grant_forbid(r#"Pgs::Gateway::Action::"y""#))));
    cache.invalidate_all();
    let second = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    assert_eq!(names(&second.body), ["x", "y"], "the same version keeps the stored set");
}

/// Tear case: the tenant text and the catalog are old (`a` only), and the grant rule names `z`,
/// which only the new catalog has. The kernel compile does no schema validation and the action
/// UID is not checked against the catalog, so the set compiles and the rule applies.
#[tokio::test]
async fn a_grant_rule_naming_an_unknown_tool_still_compiles_and_applies() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    let rule = grant_forbid(r#"Pgs::Gateway::Action::"a", Pgs::Gateway::Action::"z""#);
    let mut resp = tenant_response((3 << 32) | 2, pb::ToolPolicyMode::Enforce, &rule);
    resp.set.as_mut().expect("set").catalog_names = vec!["a".to_owned()];
    s.script_tenant(Ok(resp));
    let (_dir, path) = credential("K");
    let cfg = settings();
    let cache = PolicyCache::new(Arc::new(s.source(&path)), CacheSettings::from_settings(&cfg), Arc::new(HmacHistoryDigester::keyless()));
    let policy = RequestToolPolicy::new(cache, cfg, Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()));
    let body = Bytes::from_static(br#"{"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"a","parameters":{}}},{"type":"function","function":{"name":"z","parameters":{}}},{"type":"function","function":{"name":"y","parameters":{}}}]}"#);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));
    let out = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    let v: serde_json::Value = serde_json::from_slice(&out.body).expect("json");
    let names: Vec<&str> = v["tools"].as_array().expect("tools").iter().map(|t| t["function"]["name"].as_str().expect("name")).collect();
    assert_eq!(names, ["a", "z"], "the set compiled: y is forbidden, a and z pass");
}

// `figment::Jail::expect_with` fixes its closure's `Err` type to `figment::Error`.
#[allow(clippy::result_large_err)]
#[tokio::test]
async fn an_iam_that_is_down_at_boot_does_not_stop_the_gateway() {
    let (_dir, path) = credential("K");
    let toml = format!(
        "[upstream.openai]\napi_key = \"sk-test-key\"\n[model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n[iam]\ngrpc_addr = \"http://127.0.0.1:1\"\nservice_credential_file = {:?}\n[iam.tls]\nmode = \"loopback_insecure\"\n[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"iam\" }}\n",
        path.to_string_lossy()
    );
    let mut config = None;
    figment::Jail::expect_with(|jail| {
        jail.create_file("gateway.toml", &toml)?;
        let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
        cfg.validate().expect("validates");
        config = Some(cfg);
        Ok(())
    });
    let runtime = build_tool_policy(&config.expect("config"), Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()), None).expect("the gateway builds with IAM down");
    let (cache, _) = runtime.policy.expect("the tool policy is on");
    assert!(matches!(cache.floor(OnUnavailable::Closed).await, Lookup::Unavailable));
}

// --- SMA-753: a set with history conditions loads; its slots are still empty ---------------------
//
// The cache maps and validates the conditions at load (PR 2), but no code fills a slot yet. The
// kernel builds each Cedar request with no schema (`decide.rs`), so a policy that reads
// `context.<slot>` errors. An errored forbid denies and an errored permit does not allow (SMA-752
// D26). So only the history policies fail closed, and the other policies of the set still decide.

/// The window limit that these answers report.
const MAX_WINDOW_MS: u64 = 86_400_000;

/// A valid `formerly` condition on `slot`: a call of `rm` in the session within one minute.
fn slot_condition(slot: &str, policy_id: &str) -> pb::HistoryCondition {
    let tool = pb::HistoryPredicate {
        node: Some(pb::history_predicate::Node::Tool(pb::ToolMatch {
            name_key: "rm".to_owned(),
            any_catalog_tool: false,
        })),
    };
    pb::HistoryCondition {
        slot: slot.to_owned(),
        policy_id: policy_id.to_owned(),
        scope: pb::HistoryScope::Session as i32,
        window_ms: 60_000,
        shape: Some(pb::history_condition::Shape::Formerly(pb::FormerlyShape { predicate: Some(tool) })),
    }
}

/// A tenant answer of IAM with one history condition on the slot `h0`.
fn tenant_with_slot(mode: pb::ToolPolicyMode, text: &str) -> pb::GetCompiledToolPoliciesResponse {
    let mut r = tenant_response(5, mode, text);
    let set = r.set.as_mut().expect("set");
    set.conditions.push(slot_condition("h0", "t"));
    set.max_window_ms = MAX_WINDOW_MS;
    r
}

/// A floor answer of IAM with one history condition on the slot `fh0`. A tenant slot must not
/// equal a floor slot, so the floor uses its own name.
fn floor_with_slot(text: &str) -> pb::GetCompiledFloorPoliciesResponse {
    let mut r = floor_response(2, text);
    let set = r.set.as_mut().expect("set");
    set.conditions.push(slot_condition("fh0", "floor-h"));
    set.max_window_ms = MAX_WINDOW_MS;
    r
}

/// The outcome of [`decide_through_iam`].
struct Decided {
    /// The function tool names that go upstream.
    upstream: Vec<String>,
    mode: TenantMode,
    /// The decision on each call, in order.
    decisions: Vec<Decision>,
    /// The basis on each call, in order.
    bases: Vec<PolicyBasis>,
    /// The `(determining, errored)` policy ids on each call, in order.
    refs: Vec<(Vec<String>, Vec<String>)>,
}

/// One request with the function tools `tools` through the real IAM source and the policy cache,
/// then the kernel decision on one call to each of `calls`.
async fn decide_through_iam(s: &Server_, tools: &[&str], calls: &[&str]) -> Decided {
    let (_dir, path) = credential("K");
    let cfg = settings();
    let cache = PolicyCache::new(Arc::new(s.source(&path)), CacheSettings::from_settings(&cfg), Arc::new(HmacHistoryDigester::keyless()));
    let policy = RequestToolPolicy::new(cache, cfg, Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()));

    let defs: Vec<serde_json::Value> = tools.iter().map(|n| serde_json::json!({"type":"function","function":{"name":n,"parameters":{}}})).collect();
    let body = Bytes::from(serde_json::json!({"model":"m","messages":[{"role":"user","content":"hi"}],"tools":defs}).to_string());
    let turn = parse_request(Format::OpenAiChat, &body);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));
    let out = policy.apply(&ctx, "m", Format::OpenAiChat, &turn, body).await.expect("apply");
    let v: serde_json::Value = serde_json::from_slice(&out.body).expect("json");
    let upstream = v["tools"].as_array().expect("tools").iter().map(|t| t["function"]["name"].as_str().expect("name").to_owned()).collect();

    let tool_calls: Vec<serde_json::Value> = calls
        .iter()
        .enumerate()
        .map(|(i, n)| serde_json::json!({"id":format!("c{i}"),"type":"function","function":{"name":n,"arguments":"{}"}}))
        .collect();
    let answer = serde_json::json!({"object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","tool_calls":tool_calls},"finish_reason":"tool_calls"}]}).to_string();
    let parsed = parse_body(Format::OpenAiChat, answer.as_bytes(), 1 << 20).expect("answer").calls;
    let outcomes = decide_calls(&out.snapshot, &turn, &parsed, &[], &std::time::Instant::now);
    let ids = |r: &[paigasus_kernel::tool_policy::PolicyRef]| r.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    Decided {
        upstream,
        mode: out.snapshot.mode,
        decisions: outcomes.iter().map(|o| o.decision).collect(),
        bases: outcomes.iter().map(|o| o.basis).collect(),
        refs: outcomes
            .iter()
            .map(|o| o.cedar.as_ref().map_or_else(Default::default, |c| (ids(&c.determining), ids(&c.errored))))
            .collect(),
    }
}

const BLOCK: Decision = Decision::Block { code: BlockCode::Policy };
const OBSERVE: Decision = Decision::Observe { would: BlockCode::Policy };

#[tokio::test]
async fn a_tenant_set_with_a_history_condition_loads_and_only_its_slot_policies_fail_closed() {
    // `ls` has its own permit. `y` is allowed only by a permit that reads the slot. `rm` has a
    // permit, and a forbid that reads the slot.
    const TENANT_SLOTS: &str = r#"@id("ls") permit(principal, action == Pgs::Gateway::Action::"ls", resource);
        @id("y") permit(principal, action == Pgs::Gateway::Action::"y", resource) when { context.h0 };
        @id("rm-ok") permit(principal, action == Pgs::Gateway::Action::"rm", resource);
        @id("t") forbid(principal, action == Pgs::Gateway::Action::"rm", resource) when { context.h0 };"#;
    for (mode, want_mode, slot_effect) in [(pb::ToolPolicyMode::Enforce, TenantMode::Enforce, BLOCK), (pb::ToolPolicyMode::LogOnly, TenantMode::LogOnly, OBSERVE)] {
        let s = start().await;
        s.script_floor(Ok(floor_response(1, "")));
        s.script_tenant(Ok(tenant_with_slot(mode, TENANT_SLOTS)));
        let d = decide_through_iam(&s, &["ls", "y", "rm"], &["ls", "y", "rm"]).await;
        assert_eq!(d.mode, want_mode);
        // The set loads: its own permit allows `ls`, not a fail mode.
        assert_eq!(d.decisions[0], Decision::Allow, "{want_mode:?}: an unrelated policy still allows its call");
        assert_eq!(d.decisions[1], slot_effect, "{want_mode:?}: a permit that reads a slot does not allow");
        assert_eq!(d.decisions[2], slot_effect, "{want_mode:?}: a forbid that reads a slot denies");
        // How an operator sees these decisions (runbook section 10): the slot forbid has the basis
        // `errored_forbid` and is named in `errored`; a call that only a slot permit could allow
        // has the basis `policy` and no determining policy.
        assert_eq!(d.bases, [PolicyBasis::Policy, PolicyBasis::Policy, PolicyBasis::ErroredForbid], "{want_mode:?}");
        assert!(d.refs[1].0.is_empty(), "{want_mode:?}: {:?}", d.refs[1]);
        assert!(d.refs[2].1.contains(&"t".to_owned()), "{want_mode:?}: {:?}", d.refs[2]);
        // D6: a forbid that reads a slot is never in the optimistic set, so the request side keeps `rm`.
        assert!(d.upstream.iter().any(|n| n == "rm"), "{want_mode:?}: {:?}", d.upstream);
    }
}

#[tokio::test]
async fn a_floor_with_a_history_condition_loads_and_its_slot_forbid_denies_in_every_mode() {
    const FLOOR_SLOTS: &str = r#"@id("floor-h") forbid(principal, action == Pgs::Gateway::Action::"rm", resource) when { context.fh0 };
        @id("floor-del") forbid(principal, action == Pgs::Gateway::Action::"del", resource);"#;
    const PERMIT: &str = r#"@id("p") permit(principal, action, resource);"#;
    for mode in [pb::ToolPolicyMode::Enforce, pb::ToolPolicyMode::LogOnly, pb::ToolPolicyMode::Off] {
        let s = start().await;
        s.script_floor(Ok(floor_with_slot(FLOOR_SLOTS)));
        s.script_tenant(Ok(tenant_response(1, mode, PERMIT)));
        let d = decide_through_iam(&s, &["ls", "rm", "del"], &["ls", "rm", "del"]).await;
        assert_eq!(d.decisions, [Decision::Allow, BLOCK, BLOCK], "{mode:?}: D33, the floor denies in every mode");
        // The floor forbid with no slot still removes `del` on the request side. The slot forbid is
        // not in the optimistic set, so `rm` stays.
        assert_eq!(d.upstream, ["ls", "rm"], "{mode:?}");
    }
}

#[tokio::test]
async fn a_negated_slot_forbid_also_denies() {
    // `unless` on a temporal block compiles to `when { !context.<slot> }`. The negation of an
    // empty slot errors too, so the forbid denies. It must never allow.
    const TENANT_NOT: &str = r#"@id("p") permit(principal, action, resource);
        @id("t") forbid(principal, action == Pgs::Gateway::Action::"rm", resource) when { !context.h0 };"#;
    const FLOOR_NOT: &str = r#"@id("floor-h") forbid(principal, action == Pgs::Gateway::Action::"del", resource) when { !context.fh0 };"#;
    let s = start().await;
    s.script_floor(Ok(floor_with_slot(FLOOR_NOT)));
    s.script_tenant(Ok(tenant_with_slot(pb::ToolPolicyMode::Enforce, TENANT_NOT)));
    let d = decide_through_iam(&s, &["ls", "rm", "del"], &["ls", "rm", "del"]).await;
    assert_eq!(d.decisions, [Decision::Allow, BLOCK, BLOCK]);
    assert_eq!(d.bases, [PolicyBasis::Policy, PolicyBasis::ErroredForbid, PolicyBasis::ErroredForbid]);
}

// --- SMA-856: the webhook opt-in from IAM reaches the provider --------------------------------

/// A tenant answer of IAM in mode enforce with the webhook opt-in `webhooks`.
fn tenant_with_webhooks(version: u64, webhooks: &[&str]) -> pb::GetCompiledToolPoliciesResponse {
    let mut r = tenant_response(version, pb::ToolPolicyMode::Enforce, "@id(\"p\") permit(principal, action, resource);");
    r.settings.as_mut().expect("settings").webhooks = webhooks.iter().map(|w| (*w).to_owned()).collect();
    r
}

/// A gateway config with the IAM source and one webhook provider.
// `figment::Jail::expect_with` fixes its closure's `Err` type to `figment::Error`.
#[allow(clippy::result_large_err)]
fn gateway_config(addr: std::net::SocketAddr, credential_file: &std::path::Path, webhook_url: &str, orgs: &str) -> GatewayConfig {
    let toml = format!(
        "[upstream.openai]\napi_key = \"sk-test-key\"\n[model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n[iam]\ngrpc_addr = \"http://{addr}\"\nservice_credential_file = {:?}\n[iam.tls]\nmode = \"loopback_insecure\"\n[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"iam\" }}\n[[tool_policy.detectors.webhook]]\nname = \"acme_dlp\"\nurl = {webhook_url:?}\norgs = [\"{orgs}\"]\nsecret_env = \"ACME_DLP_SECRET\"\nkinds = [\"pii_email\"]\n",
        credential_file.to_string_lossy()
    );
    let mut out = None;
    figment::Jail::expect_with(|jail| {
        jail.create_file("gateway.toml", &toml)?;
        let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
        cfg.validate().expect("the config validates");
        out = Some(cfg);
        Ok(())
    });
    out.expect("a config")
}

#[tokio::test]
async fn an_opt_in_from_iam_reaches_the_provider_and_an_empty_list_stops_it() {
    const SECRET: &str = "paigasus-webhook-example-secret-0001";
    let s = start().await;
    s.script_floor(Ok(floor_response(1, "")));
    s.script_tenant(Ok(tenant_with_webhooks(1, &["acme_dlp"])));
    let mock = webhook_mock::MockProvider::spawn("acme_dlp", SECRET, |_, _| webhook_mock::Reply::signed(r#"{"findings":[]}"#));
    let (_dir, path) = credential("K");
    let cfg = gateway_config(s.addr, &path, &mock.url, ORG);
    let env: HashMap<String, String> = HashMap::from([("ACME_DLP_SECRET".to_owned(), SECRET.to_owned())]);
    let rt = build_tool_policy_with_env(&cfg, Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing()), None, &env).expect("builds");
    let (cache, policy) = rt.policy.clone().expect("the request side");

    let hold = |request_id: &'static str| hold_once(&rt, &policy, request_id);

    hold("req-1").await;
    let seen = mock.requests();
    assert_eq!(seen.len(), 1, "the opt-in from IAM runs the provider once");
    assert!(seen[0].signature_ok);

    // IAM drops the opt-in. The set version stays 1, so the list is the only change in the cache identity. The token changes, so the next load takes the empty list.
    s.script_tenant(Ok(tenant_with_webhooks(1, &[])));
    cache.invalidate_all();
    hold("req-2").await;
    assert_eq!(mock.requests().len(), 1, "an empty opt-in list stops the provider");
}

/// One request with the function tool `ls` and one call to `ls`, through the request side and the decider of `rt`.
async fn hold_once(rt: &ToolPolicyRuntime, policy: &Arc<RequestToolPolicy>, request_id: &'static str) -> Vec<paigasus_gateway_core::DecidedCall> {
    let body = Bytes::from(serde_json::json!({"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"ls","parameters":{}}}]}).to_string());
    let turn = parse_request(Format::OpenAiChat, &body);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some(request_id.into()));
    let out = policy.apply(&ctx, "m", Format::OpenAiChat, &turn, body).await.expect("apply");
    let answer = serde_json::json!({"object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","tool_calls":[{"id":"c0","type":"function","function":{"name":"ls","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}).to_string();
    let calls = parse_body(Format::OpenAiChat, answer.as_bytes(), 1 << 20).expect("answer").calls;
    rt.decider.decide(Arc::new(ctx.with_policy(out.snapshot)), Arc::new(turn), calls).await.expect("decide")
}

/// `(severity, version)` of each finding `detector_error` of `detector` in the decided calls.
fn failure_of(decided: &[paigasus_gateway_core::DecidedCall], detector: &str) -> Vec<(Option<paigasus_kernel::detect::Severity>, String)> {
    decided
        .iter()
        .filter_map(|d| d.detail.as_ref())
        .filter_map(|d| d.cedar.as_ref())
        .flat_map(|c| c.findings.iter())
        .filter(|f| f.kind == "detector_error" && f.detector == detector)
        .map(|f| (f.severity, f.version.clone()))
        .collect()
}

/// IAM gives an opt-in that this gateway cannot run for the org. The pipeline gives a high
/// `detector_error` with the reason as its version, and sends no request. The cache warns once and
/// the warn names the reason (not the URL, the secret or the answer).
async fn an_unrunnable_opt_in(opt_in: &[&str], provider_orgs: &str, name: &str, reason: &str) {
    const SECRET: &str = "paigasus-webhook-example-secret-0001";
    let s = start().await;
    s.script_floor(Ok(floor_response(1, "")));
    s.script_tenant(Ok(tenant_with_webhooks(1, opt_in)));
    let mock = webhook_mock::MockProvider::spawn("acme_dlp", SECRET, |_, _| webhook_mock::Reply::signed(r#"{"findings":[]}"#));
    let (_dir, path) = credential("K");
    let cfg = gateway_config(s.addr, &path, &mock.url, provider_orgs);
    let env: HashMap<String, String> = HashMap::from([("ACME_DLP_SECRET".to_owned(), SECRET.to_owned())]);
    let recorder = Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing());
    let rt = build_tool_policy_with_env(&cfg, recorder, None, &env).expect("builds");
    let (_cache, policy) = rt.policy.clone().expect("the request side");
    let (logs, _guard) = paigasus_logging::test_support::capture_logs();

    let decided = hold_once(&rt, &policy, "req-1").await;

    assert_eq!(mock.requests().len(), 0, "{reason}: no request");
    assert_eq!(failure_of(&decided, name), [(Some(paigasus_kernel::detect::Severity::High), reason.to_owned())], "{reason}");
    let text = logs.text();
    let warns: Vec<&str> = text.lines().filter(|l| l.contains("cannot run for it")).collect();
    assert_eq!(warns.len(), 1, "{text}");
    assert!(
        warns[0].contains(&format!("name=\"{name}\"")) && warns[0].contains(&format!("reason=\"{reason}\"")),
        "the warn names the reason: {}",
        warns[0]
    );
}

#[tokio::test]
async fn an_unknown_opt_in_from_iam_gives_unknown_provider() {
    an_unrunnable_opt_in(&["nobody"], ORG, "nobody", "unknown_provider").await;
}

#[tokio::test]
async fn an_opt_in_outside_orgs_gives_not_permitted() {
    an_unrunnable_opt_in(&["acme_dlp"], "0190a100-0000-7000-8000-0000000000b2", "acme_dlp", "not_permitted").await;
}

// --- SMA-857: the judge opt-in from IAM --------------------------------------------------------

/// A tenant answer of IAM in mode enforce with the judge opt-in `judge`.
fn tenant_with_judge(version: u64, judge: bool) -> pb::GetCompiledToolPoliciesResponse {
    let mut r = tenant_response(version, pb::ToolPolicyMode::Enforce, "@id(\"p\") permit(principal, action, resource);");
    r.settings.as_mut().expect("settings").judge = judge;
    r
}

/// A gateway config with the IAM source, the detectors on and no judge table.
// `figment::Jail::expect_with` fixes its closure's `Err` type to `figment::Error`.
#[allow(clippy::result_large_err)]
fn no_judge_config(addr: std::net::SocketAddr, credential_file: &std::path::Path) -> GatewayConfig {
    let toml = format!(
        "[upstream.openai]\napi_key = \"sk-test-key\"\n[model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n[iam]\ngrpc_addr = \"http://{addr}\"\nservice_credential_file = {:?}\n[iam.tls]\nmode = \"loopback_insecure\"\n[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"iam\" }}\n",
        credential_file.to_string_lossy()
    );
    let mut out = None;
    figment::Jail::expect_with(|jail| {
        jail.create_file("gateway.toml", &toml)?;
        let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
        cfg.validate().expect("the config validates");
        out = Some(cfg);
        Ok(())
    });
    out.expect("a config")
}

/// § 7.4, § 6.6: IAM answers `judge = true` and the gateway has no judge table. A call with an
/// `invalid_args` finding (low, in the default band) gets `detector_error` from `judge` with the
/// version `not_configured` at `high`.
#[tokio::test]
async fn an_iam_opt_in_with_no_judge_table_gives_not_configured() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, "")));
    s.script_tenant(Ok(tenant_with_judge(1, true)));
    let (_dir, path) = credential("K");
    let cfg = no_judge_config(s.addr, &path);
    let recorder = Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing());
    let rt = build_tool_policy_with_env(&cfg, recorder, None, &HashMap::<String, String>::new()).expect("builds");
    let (_cache, policy) = rt.policy.clone().expect("the request side");

    // The tool needs `path`, and the call sends `{}`: one `invalid_args` finding at `low`.
    let tools = serde_json::json!([{"type":"function","function":{"name":"ls","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}}]);
    let body = Bytes::from(serde_json::json!({"model":"m","messages":[{"role":"user","content":"hi"}],"tools":tools}).to_string());
    let turn = parse_request(Format::OpenAiChat, &body);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));
    let out = policy.apply(&ctx, "m", Format::OpenAiChat, &turn, body).await.expect("apply");
    assert!(out.snapshot.judge, "the opt-in from IAM reaches the snapshot");
    let answer = serde_json::json!({"object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","tool_calls":[{"id":"c0","type":"function","function":{"name":"ls","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}).to_string();
    let calls = parse_body(Format::OpenAiChat, answer.as_bytes(), 1 << 20).expect("answer").calls;
    let decide = rt.decider.decide(Arc::new(ctx.with_policy(out.snapshot)), Arc::new(turn), calls);
    let decided = tokio::time::timeout(Duration::from_secs(10), decide).await.expect("the decision ends in time").expect("decide");

    let invalid = decided
        .iter()
        .filter_map(|d| d.detail.as_ref())
        .filter_map(|d| d.cedar.as_ref())
        .flat_map(|c| c.findings.iter())
        .filter(|f| f.kind == "invalid_args")
        .count();
    assert_eq!(invalid, 1, "the call has its low finding");
    assert_eq!(failure_of(&decided, "judge"), [(Some(paigasus_kernel::detect::Severity::High), "not_configured".to_owned())]);
}

/// § 7.4: a change of the judge flag alone at IAM reaches the snapshot of the gateway on the next
/// load. The set version stays 1, so only the version token changes.
#[tokio::test]
async fn an_iam_judge_flag_change_reaches_the_gateway() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, "")));
    s.script_tenant(Ok(tenant_with_judge(1, true)));
    let (_dir, path) = credential("K");
    let cfg = no_judge_config(s.addr, &path);
    let recorder = Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing());
    let rt = build_tool_policy_with_env(&cfg, recorder, None, &HashMap::<String, String>::new()).expect("builds");
    let (cache, policy) = rt.policy.clone().expect("the request side");
    let body = Bytes::from_static(br#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#);
    let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));

    let first = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    assert!(first.snapshot.judge, "on");

    s.script_tenant(Ok(tenant_with_judge(1, false)));
    cache.invalidate_all();
    let second = policy
        .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
        .await
        .expect("apply");
    assert!(!second.snapshot.judge, "off after the flag change");
}

/// A gateway config with the IAM source, the detectors on and a judge table. The judge is never
/// called here, so its loopback URL needs no server.
// `figment::Jail::expect_with` fixes its closure's `Err` type to `figment::Error`.
#[allow(clippy::result_large_err)]
fn judge_config(addr: std::net::SocketAddr, credential_file: &std::path::Path) -> GatewayConfig {
    let toml = format!(
        "[upstream.openai]\napi_key = \"sk-test-key\"\n[model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n[iam]\ngrpc_addr = \"http://{addr}\"\nservice_credential_file = {:?}\n[iam.tls]\nmode = \"loopback_insecure\"\n[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"iam\" }}\n[tool_policy.detectors.judge]\nbase_url = \"http://127.0.0.1:9/v1\"\nmodel = \"mock-judge\"\napi_key_env = \"JUDGE_API_KEY\"\n",
        credential_file.to_string_lossy()
    );
    let mut out = None;
    figment::Jail::expect_with(|jail| {
        jail.create_file("gateway.toml", &toml)?;
        let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
        cfg.validate().expect("the config validates");
        out = Some(cfg);
        Ok(())
    });
    out.expect("a config")
}

/// § 6.6: IAM answers `judge = true`, and the gateway has a judge table and its key. The load of
/// the tenant entry writes no "no judge is configured" warn. The control: the same IAM answer to a
/// gateway with no judge table writes the warn, so the log capture sees it.
#[tokio::test]
async fn a_configured_judge_writes_no_missing_judge_warn() {
    const LINE: &str = "no judge is configured";
    let body = Bytes::from_static(br#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#);
    for configured in [false, true] {
        let s = start().await;
        s.script_floor(Ok(floor_response(1, "")));
        s.script_tenant(Ok(tenant_with_judge(1, true)));
        let (_dir, path) = credential("K");
        let (cfg, env) = if configured {
            (judge_config(s.addr, &path), HashMap::from([("JUDGE_API_KEY".to_owned(), "sk-judge-test-key".to_owned())]))
        } else {
            (no_judge_config(s.addr, &path), HashMap::new())
        };
        let recorder = Arc::new(paigasus_gateway::application::decision_log::DecisionRecorder::tracing());
        let rt = build_tool_policy_with_env(&cfg, recorder, None, &env).expect("builds");
        let (_cache, policy) = rt.policy.clone().expect("the request side");
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let ctx = DecisionContext::new(PRINCIPAL, ORG_PRN, Some("req-1".into()));
        let out = policy
            .apply(&ctx, "m", Format::OpenAiChat, &parse_request(Format::OpenAiChat, &body), body.clone())
            .await
            .expect("apply");
        assert!(out.snapshot.judge, "configured={configured}: the opt-in from IAM reaches the snapshot");
        let text = logs.text();
        let warns = text.lines().filter(|l| l.contains(LINE)).count();
        assert_eq!(warns, usize::from(!configured), "configured={configured}: {text}");
    }
}

// --- SMA-756: the MCP server registry in the tenant fetch --------------------------------------

fn mcp_server(label: &str, url: &str) -> pb::McpServer {
    pb::McpServer {
        label: label.to_owned(),
        url: url.to_owned(),
        enabled: true,
        ..Default::default()
    }
}

fn tenant_with_servers(version: u64, text: &str, servers: Vec<pb::McpServer>) -> pb::GetCompiledToolPoliciesResponse {
    let mut r = tenant_response(version, pb::ToolPolicyMode::Enforce, text);
    r.mcp_servers = servers;
    r
}

fn registry_cache(s: &Server_, path: &std::path::Path) -> Arc<PolicyCache> {
    PolicyCache::new(Arc::new(s.source(path)), CacheSettings::from_settings(&settings()), Arc::new(HmacHistoryDigester::keyless()))
}

fn soon() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(10)
}

#[tokio::test]
async fn the_registry_is_read_from_the_fetch_response() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Ok(tenant_with_servers(
        1,
        "@id(\"p\") permit(principal, action, resource);",
        vec![mcp_server("github", "https://mcp.example.com/gh"), mcp_server("Docs", "http://docs.internal:8080/mcp")],
    )));
    let (_dir, path) = credential("K");
    let cache = registry_cache(&s, &path);

    let route = cache.mcp_route_until(org(), "github", soon()).await.expect("available").expect("a route");
    assert_eq!(route.label, "github");
    assert_eq!(route.label_key, "github");
    assert_eq!(route.url.as_str(), "https://mcp.example.com/gh");
    let docs = cache.mcp_route_until(org(), "docs", soon()).await.expect("available").expect("a route");
    assert_eq!((docs.label.as_str(), docs.label_key.as_str()), ("Docs", "docs"));
    assert!(cache.mcp_route_until(org(), "nope", soon()).await.expect("available").is_none());
}

#[tokio::test]
async fn a_tenant_set_that_does_not_compile_keeps_the_registry() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Ok(tenant_with_servers(1, "this is not cedar", vec![mcp_server("github", "https://mcp.example.com/gh")])));
    let (_dir, path) = credential("K");
    let cache = registry_cache(&s, &path);

    let route = cache.mcp_route_until(org(), "github", soon()).await.expect("available").expect("the route survives a bad set");
    assert_eq!(route.url.as_str(), "https://mcp.example.com/gh");
}

#[tokio::test]
async fn an_old_iam_gives_an_empty_registry() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    // An old IAM does not send field 4: the decoded list is empty.
    s.script_tenant(Ok(tenant_response(1, pb::ToolPolicyMode::Enforce, "@id(\"p\") permit(principal, action, resource);")));
    let (_dir, path) = credential("K");
    let cache = registry_cache(&s, &path);

    assert!(cache.mcp_route_until(org(), "github", soon()).await.expect("available").is_none());
}

#[tokio::test]
async fn the_label_lookup_uses_name_key() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Ok(tenant_with_servers(1, "", vec![mcp_server("GitHub", "https://mcp.example.com/gh")])));
    let (_dir, path) = credential("K");
    let cache = registry_cache(&s, &path);

    for asked in ["github", "GitHub", "GITHUB"] {
        let route = cache
            .mcp_route_until(org(), asked, soon())
            .await
            .expect("available")
            .unwrap_or_else(|| panic!("{asked} finds the route"));
        assert_eq!((route.label.as_str(), route.label_key.as_str()), ("GitHub", "github"));
    }
}

#[tokio::test]
async fn an_iam_outage_is_registry_unavailable() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Err(Status::unavailable("down")));
    let (_dir, path) = credential("K");
    let cache = registry_cache(&s, &path);

    assert_eq!(cache.mcp_route_until(org(), "github", soon()).await, Err(paigasus_gateway::domain::tool_policy::RegistryUnavailable));
}

/// A registry change at IAM with the same set version reaches the cache: the version token covers
/// the registry, so a reload does not keep the stored list.
#[tokio::test]
async fn a_registry_change_alone_applies_on_the_next_load() {
    let s = start().await;
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    s.script_tenant(Ok(tenant_with_servers(3, "", vec![mcp_server("github", "https://mcp.example.com/one")])));
    let (_dir, path) = credential("K");
    let cache = registry_cache(&s, &path);
    let first = cache.mcp_route_until(org(), "github", soon()).await.expect("available").expect("route");
    assert_eq!(first.url.as_str(), "https://mcp.example.com/one");

    s.script_tenant(Ok(tenant_with_servers(3, "", vec![mcp_server("github", "https://mcp.example.com/two")])));
    cache.invalidate_all();
    let second = cache.mcp_route_until(org(), "github", soon()).await.expect("available").expect("route");
    assert_eq!(second.url.as_str(), "https://mcp.example.com/two");
}

/// § 5.5.6: a floor outage does not hide the registry. The floor fetch fails, the tenant fetch
/// works, and the route is found.
#[tokio::test]
async fn a_floor_outage_does_not_hide_the_registry() {
    let s = start().await;
    s.script_floor(Err(Status::unavailable("down")));
    s.script_tenant(Ok(tenant_with_servers(1, "", vec![mcp_server("github", "https://mcp.example.com/gh")])));
    let (_dir, path) = credential("K");
    let cache = registry_cache(&s, &path);

    let route = cache.mcp_route_until(org(), "github", soon()).await.expect("available").expect("a route");
    assert_eq!(route.url.as_str(), "https://mcp.example.com/gh");
    // The same entry serves the next lookup, and the floor coming back compiles it.
    s.script_floor(Ok(floor_response(1, FLOOR_RM)));
    assert!(cache.mcp_route_until(org(), "github", soon()).await.expect("available").is_some());
    let floor = match cache.floor(OnUnavailable::Closed).await {
        Lookup::Ready(f) => f,
        Lookup::Unavailable => panic!("the floor loads"),
    };
    let Lookup::Ready(set) = cache.tenant(org(), &floor, OnUnavailable::Closed).await else {
        panic!("the stored tenant data compiles on the real floor");
    };
    // M2: the served set binds the floor that came back: `FLOOR_RM` denies `rm`.
    let principal = paigasus_kernel::CedarUid {
        entity_type: "Pgs::Iam::Principal".into(),
        entity_id: "u".into(),
    };
    let facts = paigasus_kernel::tool_policy::Facts::new(
        principal,
        org(),
        paigasus_kernel::tool_policy::RequestInfo::new(ORG_PRN, "mcp", "", ""),
        paigasus_kernel::tool_policy::SessionInfo::new("", 0),
    );
    assert_eq!(
        paigasus_kernel::tool_policy::decide_tool("rm", &facts, &paigasus_kernel::tool_policy::Findings::new(), &set.policies),
        paigasus_kernel::tool_policy::ToolVerdict::DeniedForAllInputs { by_floor: true },
        "the floor binds the served set"
    );
}
