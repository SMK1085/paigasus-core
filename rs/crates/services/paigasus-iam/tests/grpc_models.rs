// SPDX-License-Identifier: Apache-2.0

//! `ModelService` over gRPC (SMA-986 Task 12): the capability, the denials, the gateway reads
//! (SMA-1014), the put-then-list round trip, the reseal RPCs (SMA-994), and the proto walk that proves no response can carry a clear key.
//! The Docker-gated tests use the harness of `grpc_mcp_servers.rs`.

mod support;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::application::error::TenancyError;
use paigasus_iam::application::models::SecretInput;
use paigasus_iam_core::PrincipalId;
use paigasus_iam_core::model_registry::{ModelProvider, RecordState};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1 as pb;
use paigasus_proto::paigasus::iam::v1::authorization_service_client::AuthorizationServiceClient;
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use prost::Message;
use support::MockIdp;
use support::model_reseal::{NEW_PK, Sealed, new_key_id, old_key_id};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use zeroize::Zeroizing;

const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";
// RFC 7748 section 6.1 public key (Alice).
const PK1: [u8; 32] = [
    0x85, 0x20, 0xf0, 0x09, 0x89, 0x30, 0xa7, 0x54, 0x74, 0x8b, 0x7d, 0xdc, 0xb4, 0x3e, 0xf7, 0x5a, 0x0d, 0xbf, 0x3a, 0x0d, 0x26, 0x38, 0x1a, 0xf4, 0xeb, 0xa4, 0xa9, 0x8e, 0xaa, 0x9b, 0x4e, 0x6a,
];

// --- the proto walk (no Docker) ------------------------------------------------------------------

type Messages<'a> = std::collections::HashMap<String, &'a prost_types::DescriptorProto>;

/// Every message type of the set by full name (`.pkg.Outer.Inner`), nested types and map entries
/// included.
fn index_messages(set: &prost_types::FileDescriptorSet) -> Messages<'_> {
    fn add<'a>(out: &mut Messages<'a>, prefix: &str, m: &'a prost_types::DescriptorProto) {
        let name = format!("{prefix}.{}", m.name());
        for n in &m.nested_type {
            add(out, &name, n);
        }
        out.insert(name, m);
    }
    let mut out = Messages::new();
    for file in &set.file {
        for m in &file.message_type {
            add(&mut out, &format!(".{}", file.package()), m);
        }
    }
    out
}

/// Walks every message that `root` reaches (through nested types and map values too) and returns
/// the reached full names. Fails on a type it cannot inspect.
fn reachable(msgs: &Messages<'_>, root: &str, out: &mut HashSet<String>) -> Result<(), String> {
    if !out.insert(root.to_owned()) {
        return Ok(());
    }
    // The one external type of the set. It is a leaf with no secret.
    if root == ".google.protobuf.Timestamp" {
        return Ok(());
    }
    let m = msgs.get(root).ok_or_else(|| format!("cannot inspect the message type {root}"))?;
    for f in &m.field {
        match f.r#type() {
            prost_types::field_descriptor_proto::Type::Message | prost_types::field_descriptor_proto::Type::Group => reachable(msgs, f.type_name(), out)?,
            _ => {}
        }
    }
    Ok(())
}

/// The one bytes field outside `SealedSource` that a response can have. It is not a secret: it is
/// the start of the hash of a public key.
const KEY_ID_FIELD: (&str, &str) = (".paigasus.iam.v1.ListResealCandidatesResponse", "recipient_key_id");

/// The A1 rules for one response type. `allow_sealed` is true for the three route RPCs and for
/// `ListResealCandidates` only.
fn check_response(msgs: &Messages<'_>, method: &str, output: &str, allow_sealed: bool) -> Result<HashSet<String>, String> {
    let mut reach = HashSet::new();
    reachable(msgs, output, &mut reach)?;
    if reach.contains(".paigasus.iam.v1.ModelCredentialSecret") {
        return Err(format!("{method} reaches ModelCredentialSecret"));
    }
    if !allow_sealed && reach.contains(".paigasus.iam.v1.SealedSource") {
        return Err(format!("{method} reaches SealedSource"));
    }
    for name in &reach {
        // `reachable` refused every type it cannot inspect, so a miss here is the Timestamp leaf.
        let Some(m) = msgs.get(name.as_str()) else { continue };
        for f in &m.field {
            if matches!(f.name(), "value" | "secret" | "key" | "api_key") {
                return Err(format!("{method}: {name}.{} is a secret field name", f.name()));
            }
            if f.r#type() == prost_types::field_descriptor_proto::Type::Bytes && name != ".paigasus.iam.v1.SealedSource" && (name.as_str(), f.name()) != KEY_ID_FIELD {
                return Err(format!("{method}: {name}.{} is a bytes field outside SealedSource", f.name()));
            }
        }
    }
    Ok(reach)
}

#[test]
fn no_model_service_response_can_carry_a_clear_secret() {
    let set = prost_types::FileDescriptorSet::decode(pb::FILE_DESCRIPTOR_SET).expect("the descriptor set decodes");
    let msgs = index_messages(&set);
    let service = set
        .file
        .iter()
        .flat_map(|f| f.service.iter())
        .find(|s| s.name() == "ModelService")
        .expect("ModelService is in the descriptor set");
    assert_eq!(service.method.len(), 16);
    for method in &service.method {
        let sealed = matches!(method.name(), "GetModelRoutes" | "GetScopeModelRoutes" | "GetRouteCredential" | "ListResealCandidates");
        let reach = check_response(&msgs, method.name(), method.output_type(), sealed).unwrap_or_else(|e| panic!("{e}"));
        if sealed {
            assert!(reach.contains(".paigasus.iam.v1.SealedSource"), "the walk must descend to the nested messages");
        }
    }
}

/// The walk bites: a nested type, a map value and an unknown type are each refused.
#[test]
fn the_response_walk_refuses_a_nested_bytes_field_a_nested_secret_name_and_an_unknown_type() {
    use prost_types::field_descriptor_proto::Type;
    use prost_types::{DescriptorProto, FieldDescriptorProto, FileDescriptorProto, FileDescriptorSet};
    let field = |name: &str, ty: Type, type_name: &str| FieldDescriptorProto {
        name: Some(name.to_owned()),
        r#type: Some(ty as i32),
        type_name: (!type_name.is_empty()).then(|| type_name.to_owned()),
        ..Default::default()
    };
    let msg = |name: &str, fields: Vec<FieldDescriptorProto>, nested: Vec<DescriptorProto>| DescriptorProto {
        name: Some(name.to_owned()),
        field: fields,
        nested_type: nested,
        ..Default::default()
    };
    let build_with = |inner_fields: Vec<FieldDescriptorProto>, with_map: bool| {
        // Outer { Inner inner; map<string, Inner> by_name } with Inner and the entry nested.
        let mut fields = vec![field("inner", Type::Message, ".t.Outer.Inner")];
        let mut nested = vec![msg("Inner", inner_fields, vec![])];
        if with_map {
            fields.push(field("by_name", Type::Message, ".t.Outer.ByNameEntry"));
            nested.push(msg("ByNameEntry", vec![field("k", Type::String, ""), field("v", Type::Message, ".t.Outer.Inner")], vec![]));
        }
        let outer = msg("Outer", fields, nested);
        FileDescriptorSet {
            file: vec![FileDescriptorProto {
                package: Some("t".to_owned()),
                message_type: vec![outer],
                ..Default::default()
            }],
        }
    };
    let build = |f: Vec<FieldDescriptorProto>| build_with(f, false);
    // A nested bytes field.
    let set = build(vec![field("blob", Type::Bytes, "")]);
    let err = check_response(&index_messages(&set), "M", ".t.Outer", false).unwrap_err();
    assert!(err.contains("bytes field outside SealedSource"), "{err}");
    // The name of the permitted key id field, in another message.
    let set = build(vec![field("recipient_key_id", Type::Bytes, "")]);
    let err = check_response(&index_messages(&set), "M", ".t.Outer", true).unwrap_err();
    assert!(err.contains("recipient_key_id is a bytes field outside SealedSource"), "{err}");
    // A nested field with a secret name.
    let set = build(vec![field("api_key", Type::String, "")]);
    assert!(check_response(&index_messages(&set), "M", ".t.Outer", false).unwrap_err().contains("secret field name"));
    // A clean nested type passes.
    let set = build(vec![field("ok", Type::String, "")]);
    check_response(&index_messages(&set), "M", ".t.Outer", false).expect("a clean nested type passes");
    // A map value type is walked: a nested bytes field behind a map is refused.
    let set = build_with(vec![field("blob", Type::Bytes, "")], true);
    let reach = check_response(&index_messages(&set), "M", ".t.Outer", false).unwrap_err();
    assert!(reach.contains("bytes field outside SealedSource"), "{reach}");
    let set = build_with(vec![field("ok", Type::String, "")], true);
    let reach = check_response(&index_messages(&set), "M", ".t.Outer", false).expect("clean");
    assert!(reach.contains(".t.Outer.ByNameEntry"), "the map entry type is walked");
    // A type that the set does not hold.
    let set = FileDescriptorSet {
        file: vec![FileDescriptorProto {
            package: Some("t".to_owned()),
            message_type: vec![msg("Outer", vec![field("x", Type::Message, ".t.Missing")], vec![])],
            ..Default::default()
        }],
    };
    assert!(check_response(&index_messages(&set), "M", ".t.Outer", false).unwrap_err().contains("cannot inspect"));
}

// --- the Docker harness --------------------------------------------------------------------------

struct Env {
    _node: support::TestPostgres,
    _dir: TempDir,
    state: AppState,
    idp: MockIdp,
    ch: Channel,
    server: JoinHandle<()>,
    admin: String,
    admin_prn: String,
    org_prn: String,
    org_uuid: uuid::Uuid,
}

impl Env {
    fn client(&self) -> ModelServiceClient<Channel> {
        ModelServiceClient::new(self.ch.clone())
    }

    async fn principal_with(&self, sub: &str, role: &str, node_prn: &str) -> String {
        let token = self.idp.bearer(sub, Some(&format!("{sub}@example.com")), "paigasus", 3600);
        let prn = support::provision(&self.state, &token).await;
        support::seed_org_role(&self.state, &prn, node_prn, role).await;
        token
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn setup(with_key: bool) -> Option<Env> {
    let (node, db) = support::start_migrated_postgres().await?;
    let dir = TempDir::new().expect("tempdir");
    let idp = support::start_mock_idp().await;
    let mut cfg = support::test_config(&idp);
    if with_key {
        let path = dir.path().join("model.pub");
        std::fs::write(&path, PK1).unwrap();
        cfg.model_credentials.recipient_public_key_file = Some(path);
    }
    let state = AppState::new(db, &cfg).await.expect("AppState::new").with_models(&cfg.model_credentials, &cfg.models);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state.clone(), Duration::from_secs(10)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    let ch = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    let admin = idp.bearer("model-admin", Some("model-admin@example.com"), "paigasus", 3600);
    let admin_prn = support::provision_platform_admin(&state, &admin).await;
    let out = state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&admin_prn).unwrap()), "acme", "Acme")
        .await
        .expect("create the organization");
    let org_prn = out.organization.id.canonical();
    let org_uuid = out.organization.id.uuid();
    Some(Env {
        _node: node,
        _dir: dir,
        state,
        idp,
        ch,
        server,
        admin,
        admin_prn,
        org_prn,
        org_uuid,
    })
}

fn authed<T>(msg: T, token: &str) -> Request<T> {
    let mut req = Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

fn secret(v: &str) -> Option<pb::ModelCredentialSecret> {
    Some(pb::ModelCredentialSecret {
        source: Some(pb::model_credential_secret::Source::Value(v.to_owned())),
    })
}

fn put_cred(scope: &str, name: &str) -> pb::PutModelCredentialRequest {
    pb::PutModelCredentialRequest {
        scope_prn: scope.to_owned(),
        name: name.to_owned(),
        provider: pb::ModelProvider::Anthropic as i32,
        base_url: None,
        state: pb::ModelState::Active as i32,
        secret: secret(SECRET),
        id: None,
    }
}

fn put_model(scope: &str, name: &str, credential_id: &str) -> pb::PutModelRequest {
    pb::PutModelRequest {
        scope_prn: scope.to_owned(),
        name: name.to_owned(),
        credential_id: credential_id.to_owned(),
        vendor_model: "claude-test".to_owned(),
        state: pb::ModelState::Active as i32,
        max_output_tokens: 1024,
        context_window_tokens: 8192,
        prices: None,
        api_support: None,
        ..Default::default()
    }
}

fn grants_by_owner(scope: &str) -> pb::ListModelGrantsRequest {
    pb::ListModelGrantsRequest {
        subject: Some(pb::list_model_grants_request::Subject::OwnerScopePrn(scope.to_owned())),
    }
}

fn assert_status(status: &Status, code: Code, reason: &str) {
    assert_eq!((status.code(), support::reason_of(status).as_str()), (code, reason), "{status:?}");
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

// --- the tests -----------------------------------------------------------------------------------

#[tokio::test]
async fn the_capability_is_off_without_the_key_file_and_the_rpcs_say_capability_disabled() {
    let Some(env) = setup(false).await else { return };
    assert!(!env.state.capabilities.models);
    let mut c = env.client();
    let status = c.put_model_credential(authed(put_cred(&env.org_prn, "main"), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::Unimplemented, &support::wire(paigasus_proto::paigasus::common::v1::ErrorReason::CapabilityDisabled));
    let details = tonic_types::StatusExt::get_error_details(&status);
    assert_eq!(details.error_info().and_then(|i| i.metadata.get("capability")).map(String::as_str), Some("iam.models"));
    let status = c.list_models(authed(pb::ListModelsRequest { scope_prn: env.org_prn.clone() }, &env.admin)).await.unwrap_err();
    assert_eq!(status.code(), Code::Unimplemented);
    // The gateway log kind `unsupported` depends on this code.
    for status in [
        c.get_scope_model_routes(authed(pb::GetScopeModelRoutesRequest { scope_prn: env.org_prn.clone() }, &env.admin))
            .await
            .unwrap_err(),
        c.get_route_credential(authed(route_credential_request(&env.org_prn, &uuid::Uuid::from_u128(1).to_string()), &env.admin))
            .await
            .unwrap_err(),
        c.list_reseal_candidates(authed(pb::ListResealCandidatesRequest::default(), &env.admin)).await.unwrap_err(),
        c.reseal_model_credential(authed(pb::ResealModelCredentialRequest::default(), &env.admin)).await.unwrap_err(),
    ] {
        assert_status(&status, Code::Unimplemented, &support::wire(paigasus_proto::paigasus::common::v1::ErrorReason::CapabilityDisabled));
    }

    // The service exists, with a sealer that always fails: a write of a secret fails closed and
    // stores nothing.
    let svc = env.state.models.as_ref().expect("the service is built without the key");
    let actor = Prn::parse(&env.admin_prn).unwrap();
    let scope = Prn::parse(&env.org_prn).unwrap();
    let err = svc
        .put_credential(
            &actor,
            &scope,
            None,
            "main",
            ModelProvider::Anthropic,
            None,
            RecordState::Active,
            Some(SecretInput::Value(Zeroizing::new(SECRET.to_owned()))),
        )
        .await
        .unwrap_err();
    assert_eq!(err, TenancyError::Internal);
    assert!(svc.list_credentials(&actor, &scope).await.unwrap().is_empty(), "no row was stored");
}

/// `iam.models` is in the served descriptor exactly when the key file is set.
#[tokio::test]
async fn the_service_info_advertises_iam_models_only_with_the_key_file() {
    use paigasus_proto::paigasus::common::v1::GetServiceInfoRequest;
    use paigasus_proto::paigasus::common::v1::service_info_service_client::ServiceInfoServiceClient;
    for with_key in [true, false] {
        let Some(env) = setup(with_key).await else { return };
        let info = ServiceInfoServiceClient::new(env.ch.clone())
            .get_service_info(authed(GetServiceInfoRequest {}, &env.admin))
            .await
            .expect("the descriptor")
            .into_inner()
            .service_info
            .expect("a descriptor");
        assert_eq!(info.capabilities.iter().any(|c| c == "iam.models"), with_key, "{:?}", info.capabilities);
    }
}

#[tokio::test]
async fn every_rpc_denies_an_org_admin_of_another_org() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let cred = c
        .put_model_credential(authed(put_cred(&org, "main"), &env.admin))
        .await
        .expect("the credential")
        .into_inner()
        .credential
        .unwrap();
    let model = c
        .put_model(authed(put_model(&org, "claude", &cred.id), &env.admin))
        .await
        .expect("the model")
        .into_inner()
        .model
        .unwrap();
    let other = env
        .state
        .orgs
        .create(&PrincipalId::from_prn(Prn::parse(&env.admin_prn).unwrap()), "globex", "Globex")
        .await
        .unwrap()
        .organization
        .id
        .canonical();
    let foreign = env.principal_with("model-foreign-admin", "org_admin", &other).await;
    let grantee = format!("prn:pgs:iam:::team/{}", uuid::Uuid::from_u128(5));
    let answers = vec![
        c.put_model_credential(authed(put_cred(&org, "evil"), &foreign)).await.unwrap_err(),
        c.replace_model_credential_secret(authed(
            pb::ReplaceModelCredentialSecretRequest {
                scope_prn: org.clone(),
                name: "main".into(),
                secret: secret("sk-evil-0123456789"),
                provider: None,
                base_url: None,
                clear_base_url: false,
            },
            &foreign,
        ))
        .await
        .unwrap_err(),
        c.delete_model_credential(authed(
            pb::DeleteModelCredentialRequest {
                scope_prn: org.clone(),
                name: "main".into(),
            },
            &foreign,
        ))
        .await
        .unwrap_err(),
        c.list_model_credentials(authed(pb::ListModelCredentialsRequest { scope_prn: org.clone() }, &foreign))
            .await
            .unwrap_err(),
        c.put_model(authed(put_model(&org, "evil", &cred.id), &foreign)).await.unwrap_err(),
        c.delete_model(authed(
            pb::DeleteModelRequest {
                scope_prn: org.clone(),
                name: "claude".into(),
            },
            &foreign,
        ))
        .await
        .unwrap_err(),
        c.list_models(authed(pb::ListModelsRequest { scope_prn: org.clone() }, &foreign)).await.unwrap_err(),
        c.put_model_grant(authed(
            pb::PutModelGrantRequest {
                model_id: model.id.clone(),
                grantee_prn: grantee.clone(),
            },
            &foreign,
        ))
        .await
        .unwrap_err(),
        c.delete_model_grant(authed(
            pb::DeleteModelGrantRequest {
                model_id: model.id.clone(),
                grantee_prn: grantee,
            },
            &foreign,
        ))
        .await
        .unwrap_err(),
        c.list_model_grants(authed(
            pb::ListModelGrantsRequest {
                subject: Some(pb::list_model_grants_request::Subject::ModelId(model.id.clone())),
            },
            &foreign,
        ))
        .await
        .unwrap_err(),
        c.list_available_models(authed(pb::ListAvailableModelsRequest { scope_prn: org.clone() }, &foreign)).await.unwrap_err(),
        c.list_model_grants(authed(grants_by_owner(&org), &foreign)).await.unwrap_err(),
        c.get_model_routes(authed(pb::GetModelRoutesRequest { org_prn: org.clone() }, &foreign)).await.unwrap_err(),
        c.get_scope_model_routes(authed(pb::GetScopeModelRoutesRequest { scope_prn: org.clone() }, &foreign)).await.unwrap_err(),
        c.get_route_credential(authed(route_credential_request(&org, &cred.id), &foreign)).await.unwrap_err(),
    ];
    assert_eq!(answers.len(), 15);
    for status in &answers {
        assert_status(status, Code::PermissionDenied, "forbidden");
    }
    let listed = c.list_models(authed(pb::ListModelsRequest { scope_prn: org }, &env.admin)).await.unwrap().into_inner();
    assert_eq!(listed.models.len(), 1, "nothing changed");
}

/// `org_member` holds `ReadModels` at its organization and below it, and no more.
#[tokio::test]
async fn org_member_reads_models_at_each_level_and_writes_none() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let cred = c.put_model_credential(authed(put_cred(&org, "main"), &env.admin)).await.unwrap().into_inner().credential.unwrap();
    let model = c.put_model(authed(put_model(&org, "claude", &cred.id), &env.admin)).await.unwrap().into_inner().model.unwrap();
    let admin_id = PrincipalId::from_prn(Prn::parse(&env.admin_prn).unwrap());
    let team = env.state.teams.create(env.org_uuid, "platform", "Platform", &admin_id).await.expect("create the team");
    let project = env.state.projects.create(team.node.id.uuid(), "live", "Live", &admin_id).await.expect("create the project");
    let team_prn = team.node.id.canonical();
    let project_prn = project.node.id.canonical();

    let member = env.principal_with("model-org-member", "org_member", &org).await;
    let member_prn = support::provision(&env.state, &member).await;

    for scope in [&org, &team_prn, &project_prn] {
        c.list_models(authed(pb::ListModelsRequest { scope_prn: scope.clone() }, &member))
            .await
            .unwrap_or_else(|e| panic!("ListModels at {scope}: {e:?}"));
        c.list_available_models(authed(pb::ListAvailableModelsRequest { scope_prn: scope.clone() }, &member))
            .await
            .unwrap_or_else(|e| panic!("ListAvailableModels at {scope}: {e:?}"));
        c.list_model_credentials(authed(pb::ListModelCredentialsRequest { scope_prn: scope.clone() }, &member))
            .await
            .unwrap_or_else(|e| panic!("ListModelCredentials at {scope}: {e:?}"));
        c.list_model_grants(authed(grants_by_owner(scope), &member))
            .await
            .unwrap_or_else(|e| panic!("ListModelGrants at {scope}: {e:?}"));
    }

    let grantee = team_prn.clone();
    let mut denied = Vec::new();
    for scope in [&org, &team_prn, &project_prn] {
        denied.push(c.put_model(authed(put_model(scope, "evil", &cred.id), &member)).await.unwrap_err());
        denied.push(c.put_model_credential(authed(put_cred(scope, "evil"), &member)).await.unwrap_err());
    }
    denied.push(
        c.put_model_grant(authed(
            pb::PutModelGrantRequest {
                model_id: model.id.clone(),
                grantee_prn: grantee,
            },
            &member,
        ))
        .await
        .unwrap_err(),
    );
    denied.push(
        c.delete_model(authed(
            pb::DeleteModelRequest {
                scope_prn: org.clone(),
                name: "claude".into(),
            },
            &member,
        ))
        .await
        .unwrap_err(),
    );
    denied.push(
        c.delete_model_credential(authed(
            pb::DeleteModelCredentialRequest {
                scope_prn: org.clone(),
                name: "main".into(),
            },
            &member,
        ))
        .await
        .unwrap_err(),
    );
    denied.push(c.get_model_routes(authed(pb::GetModelRoutesRequest { org_prn: org.clone() }, &member)).await.unwrap_err());
    for status in &denied {
        assert_status(status, Code::PermissionDenied, "forbidden");
    }

    let mut authz = AuthorizationServiceClient::new(env.ch.clone());
    for scope in [&org, &team_prn, &project_prn] {
        for (action, expected) in [("ReadModels", true), ("InvokeModel", false)] {
            let request = pb::IsAuthorizedRequest {
                principal_prn: member_prn.clone(),
                action: action.to_owned(),
                resource_prn: scope.clone(),
                context: Default::default(),
            };
            let decision = authz.is_authorized(authed(request, &member)).await.expect("IsAuthorized").into_inner();
            assert_eq!(decision.allowed, expected, "{action} at {scope}: {decision:?}");
        }
    }
}

#[tokio::test]
async fn a_gateway_service_principal_can_call_get_model_routes() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let cred = c.put_model_credential(authed(put_cred(&org, "main"), &env.admin)).await.unwrap().into_inner().credential.unwrap();
    c.put_model(authed(put_model(&org, "claude", &cred.id), &env.admin)).await.unwrap();
    let (_, key) = support::gateway_reader_key(&env.state, &Prn::parse(&env.admin_prn).unwrap()).await;
    let routes = c
        .get_model_routes(authed(pb::GetModelRoutesRequest { org_prn: org }, &key))
        .await
        .expect("the gateway reads the routes")
        .into_inner();
    assert_eq!(routes.models.len(), 1);
    assert_eq!(routes.credentials.len(), 1);
    let Some(pb::route_credential::Source::Sealed(sealed)) = &routes.credentials[0].source else {
        panic!("an active credential carries its sealed blob");
    };
    assert_eq!(sealed.blob[0], 1, "blob version");
    assert!(!contains(&sealed.blob, SECRET.as_bytes()));
}

#[tokio::test]
async fn get_model_routes_carries_the_state_of_each_model() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let cred = c.put_model_credential(authed(put_cred(&org, "main"), &env.admin)).await.unwrap().into_inner().credential.unwrap();
    c.put_model(authed(put_model(&org, "on", &cred.id), &env.admin)).await.unwrap();
    let off = pb::PutModelRequest {
        state: pb::ModelState::Disabled as i32,
        ..put_model(&org, "off", &cred.id)
    };
    c.put_model(authed(off, &env.admin)).await.unwrap();
    let (_, key) = support::gateway_reader_key(&env.state, &Prn::parse(&env.admin_prn).unwrap()).await;
    let routes = c.get_model_routes(authed(pb::GetModelRoutesRequest { org_prn: org }, &key)).await.unwrap().into_inner();
    let state_of = |name: &str| routes.models.iter().find(|m| m.name == name).map(|m| m.state);
    assert_eq!(state_of("on"), Some(pb::ModelState::Active as i32));
    assert_eq!(state_of("off"), Some(pb::ModelState::Disabled as i32));
}

#[tokio::test]
async fn put_then_list_credentials_returns_the_hint_and_the_generation_and_no_blob() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let put = c.put_model_credential(authed(put_cred(&org, "main"), &env.admin)).await.expect("the put").into_inner();
    assert!(put.created);
    let cred = put.credential.clone().unwrap();
    assert_eq!((cred.secret_hint.as_str(), cred.generation, cred.scope_prn.as_str()), ("WXYZ", 1, org.as_str()));
    let list = c
        .list_model_credentials(authed(pb::ListModelCredentialsRequest { scope_prn: org.clone() }, &env.admin))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(list.credentials.len(), 1);
    assert_eq!(list.credentials[0].secret_hint, "WXYZ");

    // The sealed blob, as the gateway reads it. Neither response holds it, or the clear key.
    let (_, key) = support::gateway_reader_key(&env.state, &Prn::parse(&env.admin_prn).unwrap()).await;
    let routes = c.get_model_routes(authed(pb::GetModelRoutesRequest { org_prn: org.clone() }, &key)).await.unwrap().into_inner();
    let Some(pb::route_credential::Source::Sealed(sealed)) = &routes.credentials[0].source else {
        panic!("no blob")
    };
    let blob = sealed.blob.to_vec();
    for bytes in [put.encode_to_vec(), list.encode_to_vec()] {
        assert!(!contains(&bytes, SECRET.as_bytes()), "no clear key");
        assert!(!contains(&bytes, &blob), "no sealed blob");
        assert!(!contains(&bytes, &blob[..16]), "no part of the sealed blob");
    }

    // A rename by id keeps the generation.
    let renamed = c
        .put_model_credential(authed(
            pb::PutModelCredentialRequest {
                name: "primary".into(),
                secret: None,
                id: Some(cred.id.clone()),
                ..put_cred(&org, "main")
            },
            &env.admin,
        ))
        .await
        .expect("the rename")
        .into_inner();
    assert!(!renamed.created);
    let renamed = renamed.credential.unwrap();
    assert_eq!((renamed.id, renamed.name, renamed.generation), (cred.id, "primary".to_owned(), 1));
}

#[tokio::test]
async fn a_credential_in_use_names_its_models_in_the_error_metadata() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let cred = c.put_model_credential(authed(put_cred(&org, "main"), &env.admin)).await.unwrap().into_inner().credential.unwrap();
    c.put_model(authed(put_model(&org, "alpha", &cred.id), &env.admin)).await.unwrap();
    c.put_model(authed(put_model(&org, "beta", &cred.id), &env.admin)).await.unwrap();
    let status = c
        .delete_model_credential(authed(pb::DeleteModelCredentialRequest { scope_prn: org, name: "main".into() }, &env.admin))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::FailedPrecondition, "{status:?}");
    assert_eq!(support::reason_of(&status), "model-credential-in-use");
    let details = tonic_types::StatusExt::get_error_details(&status);
    let models = details.error_info().and_then(|i| i.metadata.get("models")).cloned().expect("a models entry");
    let mut names: Vec<&str> = models.split(',').collect();
    names.sort_unstable();
    assert_eq!(names, ["alpha", "beta"]);
    assert!(!status.message().contains("alpha"), "the message holds no model name");
}

/// A team and a project of the organization of `env`. Returns their PRNs.
async fn team_and_project(env: &Env) -> (String, String) {
    let actor = PrincipalId::from_prn(Prn::parse(&env.admin_prn).unwrap());
    let org = Prn::parse(&env.org_prn).unwrap().resource_id();
    let team = env.state.teams.create(org, "core", "Core", &actor).await.expect("team").node.id;
    let project = env.state.projects.create(team.uuid(), "app", "App", &actor).await.expect("project").node.id;
    (team.canonical(), project.canonical())
}

#[tokio::test]
async fn a_gateway_service_principal_can_read_the_routes_of_an_org_a_team_and_a_project() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let (team, project) = team_and_project(&env).await;
    for scope in [&org, &team, &project] {
        let cred = c.put_model_credential(authed(put_cred(scope, "main"), &env.admin)).await.unwrap().into_inner().credential.unwrap();
        let name = format!("own-{}", Prn::parse(scope).unwrap().resource_type());
        c.put_model(authed(put_model(scope, &name, &cred.id), &env.admin)).await.unwrap();
    }
    let (_, key) = support::gateway_reader_key(&env.state, &Prn::parse(&env.admin_prn).unwrap()).await;
    for (scope, name) in [(&org, "own-organization"), (&team, "own-team"), (&project, "own-project")] {
        let routes = c
            .get_scope_model_routes(authed(pb::GetScopeModelRoutesRequest { scope_prn: scope.clone() }, &key))
            .await
            .expect("the gateway reads the routes")
            .into_inner();
        let names: Vec<(&str, &str)> = routes.models.iter().map(|m| (m.name.as_str(), m.scope_prn.as_str())).collect();
        assert_eq!(names, [(name, scope.as_str())]);
        // The team and the names of the scope (SMA-1121). Each one is empty when it does not apply.
        let team_uuid = Prn::parse(&team).unwrap().resource_id().to_string();
        let want = if scope == &org {
            ("", "", "")
        } else if scope == &team {
            (team_uuid.as_str(), "Core", "")
        } else {
            (team_uuid.as_str(), "Core", "App")
        };
        assert_eq!((routes.team_id.as_str(), routes.team_name.as_str(), routes.project_name.as_str()), want, "{scope}");
        assert_eq!(routes.credentials.len(), 1, "{scope}");
        assert_eq!(routes.credentials[0].id, routes.models[0].credential_id);
        let Some(pb::route_credential::Source::Sealed(sealed)) = &routes.credentials[0].source else {
            panic!("an active credential carries its sealed blob");
        };
        assert!(!contains(&sealed.blob, SECRET.as_bytes()));
    }
    // A team of this organization that does not exist gives an empty answer.
    let unknown = format!("prn:pgs:iam::{}:team/{}", Prn::parse(&org).unwrap().resource_id(), uuid::Uuid::from_u128(5));
    let routes = c
        .get_scope_model_routes(authed(pb::GetScopeModelRoutesRequest { scope_prn: unknown }, &key))
        .await
        .expect("an unknown team")
        .into_inner();
    assert!(routes.models.is_empty() && routes.credentials.is_empty(), "{routes:?}");
}

#[tokio::test]
async fn get_scope_model_routes_refuses_a_bad_scope_and_an_org_admin() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let (team, project) = team_and_project(&env).await;
    let id = uuid::Uuid::from_u128(5);
    for bad in [
        paigasus_iam_core::authz::model::root_prn().canonical(),
        env.admin_prn.clone(),
        format!("prn:pgs:iam:::team/{id}"),
        format!("prn:pgs:iam:::project/{id}"),
        "not-a-prn".to_owned(),
    ] {
        let status = c
            .get_scope_model_routes(authed(pb::GetScopeModelRoutesRequest { scope_prn: bad.clone() }, &env.admin))
            .await
            .unwrap_err();
        assert_status(&status, Code::InvalidArgument, "invalid-prn");
    }
    let org_admin = env.principal_with("model-org-admin", "org_admin", &org).await;
    for scope in [org, team, project] {
        let status = c.get_scope_model_routes(authed(pb::GetScopeModelRoutesRequest { scope_prn: scope }, &org_admin)).await.unwrap_err();
        assert_status(&status, Code::PermissionDenied, "forbidden");
    }
}

fn route_credential_request(scope_prn: &str, credential_id: &str) -> pb::GetRouteCredentialRequest {
    pb::GetRouteCredentialRequest {
        scope_prn: scope_prn.to_owned(),
        credential_id: credential_id.to_owned(),
    }
}

#[tokio::test]
async fn a_gateway_service_principal_reads_one_route_credential_of_each_level() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let (team, project) = team_and_project(&env).await;
    let (_, key) = support::gateway_reader_key(&env.state, &Prn::parse(&env.admin_prn).unwrap()).await;
    let mut ids = Vec::new();
    for scope in [&org, &team, &project] {
        // No model uses the credential.
        let cred = c.put_model_credential(authed(put_cred(scope, "main"), &env.admin)).await.unwrap().into_inner().credential.unwrap();
        let answer = c
            .get_route_credential(authed(route_credential_request(scope, &cred.id), &key))
            .await
            .expect("the gateway reads the credential")
            .into_inner();
        let got = answer.credential.expect("a credential");
        assert_eq!((got.id.as_str(), got.scope_prn.as_str(), got.generation), (cred.id.as_str(), scope.as_str(), 1));
        let Some(pb::route_credential::Source::Sealed(sealed)) = &got.source else {
            panic!("an active credential carries its sealed blob");
        };
        assert!(!contains(&sealed.blob, SECRET.as_bytes()));
        ids.push(cred.id);
    }
    // Another scope owns the id, or no scope does.
    for (scope, id) in [
        (&org, ids[1].clone()),
        (&team, ids[0].clone()),
        (&project, ids[1].clone()),
        (&org, uuid::Uuid::from_u128(5).to_string()),
    ] {
        let status = c.get_route_credential(authed(route_credential_request(scope, &id), &key)).await.unwrap_err();
        assert_status(&status, Code::NotFound, "model-credential-not-found");
    }
}

#[tokio::test]
async fn get_route_credential_refuses_a_bad_request_and_an_org_admin() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let (team, project) = team_and_project(&env).await;
    let cred = c.put_model_credential(authed(put_cred(&org, "main"), &env.admin)).await.unwrap().into_inner().credential.unwrap();
    for bad in [
        paigasus_iam_core::authz::model::root_prn().canonical(),
        env.admin_prn.clone(),
        format!("prn:pgs:iam:::team/{}", uuid::Uuid::from_u128(5)),
        "not-a-prn".to_owned(),
    ] {
        let status = c.get_route_credential(authed(route_credential_request(&bad, &cred.id), &env.admin)).await.unwrap_err();
        assert_status(&status, Code::InvalidArgument, "invalid-prn");
    }
    let status = c.get_route_credential(authed(route_credential_request(&org, "not-a-uuid"), &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, "invalid-uuid");
    let org_admin = env.principal_with("model-org-admin", "org_admin", &org).await;
    for scope in [org, team, project] {
        // The id exists in the org only. The denial is the same for each scope.
        let status = c.get_route_credential(authed(route_credential_request(&scope, &cred.id), &org_admin)).await.unwrap_err();
        assert_status(&status, Code::PermissionDenied, "forbidden");
    }
}

/// The owner subject gives the grants of the models of a scope, with the models. The answer names
/// no key and no vendor detail.
#[tokio::test]
async fn list_model_grants_by_owner_names_the_models_and_no_key_detail() {
    const BASE_URL: &str = "https://upstream.example.test/private-prefix";
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let org = env.org_prn.clone();
    let request = pb::PutModelCredentialRequest {
        base_url: Some(BASE_URL.to_owned()),
        ..put_cred(&org, "quartz-key")
    };
    let cred = c.put_model_credential(authed(request, &env.admin)).await.unwrap().into_inner().credential.unwrap();
    let request = pb::PutModelRequest {
        vendor_model: "vendor-secret-model".to_owned(),
        ..put_model(&org, "claude", &cred.id)
    };
    let model = c.put_model(authed(request, &env.admin)).await.unwrap().into_inner().model.unwrap();
    let admin_id = PrincipalId::from_prn(Prn::parse(&env.admin_prn).unwrap());
    let team = env.state.teams.create(env.org_uuid, "platform", "Platform", &admin_id).await.expect("create the team");
    let team_prn = team.node.id.canonical();
    c.put_model_grant(authed(
        pb::PutModelGrantRequest {
            model_id: model.id.clone(),
            grantee_prn: team_prn.clone(),
        },
        &env.admin,
    ))
    .await
    .unwrap();

    let got = c.list_model_grants(authed(grants_by_owner(&org), &env.admin)).await.expect("by owner").into_inner();
    assert_eq!(got.grants.len(), 1);
    assert_eq!((got.grants[0].model_id.as_str(), got.grants[0].grantee_prn.as_str()), (model.id.as_str(), team_prn.as_str()));
    assert_eq!(
        got.models,
        vec![pb::GrantedModel {
            id: model.id.clone(),
            name: "claude".to_owned(),
            provider: pb::ModelProvider::Anthropic as i32,
            owner_scope_prn: org.clone(),
            state: pb::ModelState::Active as i32,
            credential_state: pb::ModelState::Active as i32,
        }]
    );
    let bytes = got.encode_to_vec();
    for hidden in [BASE_URL, "private-prefix", "quartz-key", "WXYZ", "vendor-secret-model"] {
        assert!(!contains(&bytes, hidden.as_bytes()), "the answer holds {hidden}");
    }
    // A team with no model of its own gives two empty lists.
    let empty = c.list_model_grants(authed(grants_by_owner(&team_prn), &env.admin)).await.expect("team owner").into_inner();
    assert!(empty.grants.is_empty() && empty.models.is_empty());
}

// --- api_support (SMA-1029) ----------------------------------------------------------------------

/// A credential of `provider` at the organization. Returns its id.
async fn credential_of(env: &Env, name: &str, provider: pb::ModelProvider) -> String {
    let request = pb::PutModelCredentialRequest {
        provider: provider as i32,
        ..put_cred(&env.org_prn, name)
    };
    env.client()
        .put_model_credential(authed(request, &env.admin))
        .await
        .expect("the credential")
        .into_inner()
        .credential
        .unwrap()
        .id
}

/// Puts `name` with `api_support` and returns the value of the answer.
async fn put_with_support(env: &Env, name: &str, credential_id: &str, api_support: Option<i32>) -> Result<i32, Status> {
    let request = pb::PutModelRequest {
        api_support,
        ..put_model(&env.org_prn, name, credential_id)
    };
    Ok(env.client().put_model(authed(request, &env.admin)).await?.into_inner().model.unwrap().api_support)
}

/// The value of model `name` in `ListModels`, `ListAvailableModels`, `GetModelRoutes` and
/// `GetScopeModelRoutes`.
async fn support_in_the_reads(env: &Env, name: &str) -> [i32; 4] {
    let mut c = env.client();
    let org = env.org_prn.clone();
    let listed = c.list_models(authed(pb::ListModelsRequest { scope_prn: org.clone() }, &env.admin)).await.unwrap().into_inner();
    let available = c
        .list_available_models(authed(pb::ListAvailableModelsRequest { scope_prn: org.clone() }, &env.admin))
        .await
        .unwrap()
        .into_inner();
    let routes = c.get_model_routes(authed(pb::GetModelRoutesRequest { org_prn: org.clone() }, &env.admin)).await.unwrap().into_inner();
    let scoped = c
        .get_scope_model_routes(authed(pb::GetScopeModelRoutesRequest { scope_prn: org }, &env.admin))
        .await
        .unwrap()
        .into_inner();
    [
        listed.models.iter().find(|m| m.name == name).expect("listed").api_support,
        available.models.iter().find(|m| m.name == name).expect("available").api_support,
        routes.models.iter().find(|m| m.name == name).expect("routed").api_support,
        scoped.models.iter().find(|m| m.name == name).expect("routed for the scope").api_support,
    ]
}

#[tokio::test]
async fn put_model_api_support_absent_unspecified_and_set() {
    use pb::ModelApiSupport as S;
    let Some(env) = setup(true).await else { return };
    let cred = credential_of(&env, "main", pb::ModelProvider::Openai).await;
    let put = |value: Option<S>| put_with_support(&env, "gpt", &cred, value.map(|v| v as i32));
    assert_eq!(put(None).await.unwrap(), S::Both as i32, "a create with no value");
    assert_eq!(put(Some(S::Responses)).await.unwrap(), S::Responses as i32);
    assert_eq!(put(None).await.unwrap(), S::Responses as i32, "an update with no value keeps it");
    assert_eq!(put(Some(S::ChatCompletions)).await.unwrap(), S::ChatCompletions as i32);
    assert_eq!(put(Some(S::Both)).await.unwrap(), S::Both as i32);
    assert_eq!(put(Some(S::Responses)).await.unwrap(), S::Responses as i32);
    assert_eq!(put(Some(S::Unspecified)).await.unwrap(), S::Both as i32, "UNSPECIFIED stores no value");
}

#[tokio::test]
async fn put_model_unknown_api_support_is_model_field_invalid() {
    let Some(env) = setup(true).await else { return };
    let cred = credential_of(&env, "main", pb::ModelProvider::Openai).await;
    let status = put_with_support(&env, "gpt", &cred, Some(99)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, "model-field-invalid");
    let details = tonic_types::StatusExt::get_error_details(&status);
    assert_eq!(details.error_info().and_then(|i| i.metadata.get("field")).map(String::as_str), Some("api_support"));
    let listed = env
        .client()
        .list_models(authed(pb::ListModelsRequest { scope_prn: env.org_prn.clone() }, &env.admin))
        .await
        .unwrap()
        .into_inner();
    assert!(listed.models.is_empty(), "nothing was stored");
}

#[tokio::test]
async fn an_anthropic_model_reads_unspecified_in_all_four_reads() {
    let Some(env) = setup(true).await else { return };
    let cred = credential_of(&env, "main", pb::ModelProvider::Anthropic).await;
    assert_eq!(put_with_support(&env, "claude", &cred, None).await.unwrap(), 0, "PutModel");
    assert_eq!(support_in_the_reads(&env, "claude").await, [0; 4]);
}

#[tokio::test]
async fn an_openai_model_reads_its_value_in_all_four_reads() {
    use pb::ModelApiSupport as S;
    let Some(env) = setup(true).await else { return };
    let cred = credential_of(&env, "main", pb::ModelProvider::Openai).await;
    // No stored value.
    assert_eq!(put_with_support(&env, "unset", &cred, None).await.unwrap(), S::Both as i32, "PutModel");
    assert_eq!(support_in_the_reads(&env, "unset").await, [S::Both as i32; 4]);
    // A stored value.
    let chat = S::ChatCompletions as i32;
    assert_eq!(put_with_support(&env, "chat", &cred, Some(chat)).await.unwrap(), chat, "PutModel");
    assert_eq!(support_in_the_reads(&env, "chat").await, [chat; 4]);
}

/// Replaces the secret of credential `name` with a secret of `provider`.
async fn change_provider(env: &Env, name: &str, provider: pb::ModelProvider) {
    let request = pb::ReplaceModelCredentialSecretRequest {
        scope_prn: env.org_prn.clone(),
        name: name.into(),
        secret: secret(SECRET),
        provider: Some(provider as i32),
        base_url: None,
        clear_base_url: false,
    };
    env.client().replace_model_credential_secret(authed(request, &env.admin)).await.expect("the replace");
}

#[tokio::test]
async fn a_provider_change_hides_and_shows_api_support_in_all_four_reads() {
    use pb::ModelApiSupport as S;
    let Some(env) = setup(true).await else { return };
    let cred = credential_of(&env, "main", pb::ModelProvider::Openai).await;
    let responses = S::Responses as i32;
    assert_eq!(put_with_support(&env, "gpt", &cred, Some(responses)).await.unwrap(), responses);
    assert_eq!(support_in_the_reads(&env, "gpt").await, [responses; 4]);

    change_provider(&env, "main", pb::ModelProvider::Anthropic).await;
    assert_eq!(support_in_the_reads(&env, "gpt").await, [S::Unspecified as i32; 4], "an Anthropic model has no value");

    change_provider(&env, "main", pb::ModelProvider::Openai).await;
    assert_eq!(support_in_the_reads(&env, "gpt").await, [responses; 4], "the stored value stays");
}

// --- ask_stream_usage (SMA-1124) -----------------------------------------------------------------

/// Puts `name` with `ask_stream_usage` and returns the value of the answer.
async fn put_with_ask(env: &Env, name: &str, credential_id: &str, ask_stream_usage: Option<bool>) -> Result<bool, Status> {
    let request = pb::PutModelRequest {
        ask_stream_usage,
        ..put_model(&env.org_prn, name, credential_id)
    };
    Ok(env.client().put_model(authed(request, &env.admin)).await?.into_inner().model.unwrap().ask_stream_usage)
}

/// The value of model `name` in `ListModels`, `GetModelRoutes` and `GetScopeModelRoutes`.
/// `ListAvailableModels` does not carry the setting.
async fn ask_in_the_reads(env: &Env, name: &str) -> [bool; 3] {
    let mut c = env.client();
    let org = env.org_prn.clone();
    let listed = c.list_models(authed(pb::ListModelsRequest { scope_prn: org.clone() }, &env.admin)).await.unwrap().into_inner();
    let routes = c.get_model_routes(authed(pb::GetModelRoutesRequest { org_prn: org.clone() }, &env.admin)).await.unwrap().into_inner();
    let scoped = c
        .get_scope_model_routes(authed(pb::GetScopeModelRoutesRequest { scope_prn: org }, &env.admin))
        .await
        .unwrap()
        .into_inner();
    [
        listed.models.iter().find(|m| m.name == name).expect("listed").ask_stream_usage,
        routes.models.iter().find(|m| m.name == name).expect("routed").ask_stream_usage,
        scoped.models.iter().find(|m| m.name == name).expect("routed for the scope").ask_stream_usage,
    ]
}

#[tokio::test]
async fn a_provider_change_hides_and_shows_ask_stream_usage_in_all_four_reads() {
    let Some(env) = setup(true).await else { return };
    let cred = credential_of(&env, "main", pb::ModelProvider::Openai).await;
    assert!(!put_with_ask(&env, "gpt", &cred, None).await.unwrap(), "a create with no value");
    assert_eq!(ask_in_the_reads(&env, "gpt").await, [false; 3]);
    assert!(put_with_ask(&env, "gpt", &cred, Some(true)).await.unwrap(), "PutModel");
    assert_eq!(ask_in_the_reads(&env, "gpt").await, [true; 3]);
    // A writer that does not know the field sends none.
    assert!(put_with_ask(&env, "gpt", &cred, None).await.unwrap(), "an update with no value keeps it");

    change_provider(&env, "main", pb::ModelProvider::Anthropic).await;
    assert_eq!(ask_in_the_reads(&env, "gpt").await, [false; 3], "an Anthropic model reads false");

    change_provider(&env, "main", pb::ModelProvider::Openai).await;
    assert_eq!(ask_in_the_reads(&env, "gpt").await, [true; 3], "the stored value stays");
}

#[tokio::test]
async fn ask_stream_usage_with_an_anthropic_credential_is_model_field_invalid() {
    let Some(env) = setup(true).await else { return };
    let cred = credential_of(&env, "main", pb::ModelProvider::Anthropic).await;
    let status = put_with_ask(&env, "claude", &cred, Some(true)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, "model-field-invalid");
    assert_eq!(field_of(&status).as_deref(), Some("ask_stream_usage"));
    let listed = env
        .client()
        .list_models(authed(pb::ListModelsRequest { scope_prn: env.org_prn.clone() }, &env.admin))
        .await
        .unwrap()
        .into_inner();
    assert!(listed.models.is_empty(), "nothing was stored");
    assert!(!put_with_ask(&env, "claude", &cred, Some(false)).await.unwrap(), "false is accepted");
}

// --- the reseal RPCs (SMA-994) -------------------------------------------------------------------

/// A credential of the organization, sealed to the old key. Then IAM gets the new key. Returns a
/// complete and correct reseal request.
async fn put_then_rotate(env: &Env) -> pb::ResealModelCredentialRequest {
    let mut c = env.client();
    let cred = c
        .put_model_credential(authed(put_cred(&env.org_prn, "main"), &env.admin))
        .await
        .expect("the credential")
        .into_inner()
        .credential
        .unwrap();
    std::fs::write(env._dir.path().join("model.pub"), NEW_PK).unwrap();
    let answer = c
        .get_route_credential(authed(route_credential_request(&env.org_prn, &cred.id), &env.admin))
        .await
        .expect("the stored blob")
        .into_inner();
    let Some(pb::route_credential::Source::Sealed(sealed)) = answer.credential.expect("a credential").source else {
        panic!("an active credential carries its sealed blob");
    };
    let old = Sealed {
        scope_prn: env.org_prn.clone(),
        credential_id: cred.id.clone(),
        provider: "anthropic",
        base_url: None,
        generation: 1,
        blob: sealed.blob.to_vec(),
    };
    pb::ResealModelCredentialRequest {
        scope_prn: env.org_prn.clone(),
        credential_id: cred.id,
        expected_generation: 1,
        expected_key_id: old_key_id().to_vec().into(),
        sealed_blob: old.reseal().into(),
    }
}

/// The `field` of the error metadata.
fn field_of(status: &Status) -> Option<String> {
    let details = tonic_types::StatusExt::get_error_details(status);
    details.error_info().and_then(|i| i.metadata.get("field")).cloned()
}

#[tokio::test]
async fn both_reseal_rpcs_deny_a_gateway_service_principal_and_an_org_admin() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let request = put_then_rotate(&env).await;
    let (_, gateway) = support::gateway_reader_key(&env.state, &Prn::parse(&env.admin_prn).unwrap()).await;
    let org_admin = env.principal_with("model-org-admin", "org_admin", &env.org_prn).await;
    for (who, token) in [("tool_policy_reader", &gateway), ("org_admin", &org_admin)] {
        let status = c.list_reseal_candidates(authed(pb::ListResealCandidatesRequest::default(), token)).await.expect_err(who);
        assert_status(&status, Code::PermissionDenied, "forbidden");
        let status = c.reseal_model_credential(authed(request.clone(), token)).await.expect_err(who);
        assert_status(&status, Code::PermissionDenied, "forbidden");
    }
    // The same two requests are correct: only the role made the difference.
    let list = c
        .list_reseal_candidates(authed(pb::ListResealCandidatesRequest::default(), &env.admin))
        .await
        .expect("the list")
        .into_inner();
    assert_eq!(list.recipient_key_id.as_ref(), new_key_id());
    assert_eq!(list.candidates.iter().map(|x| x.credential_id.as_str()).collect::<Vec<_>>(), [request.credential_id.as_str()]);
    let done = c.reseal_model_credential(authed(request, &env.admin)).await.expect("the reseal").into_inner();
    assert_eq!(done.generation, 2);
}

#[tokio::test]
async fn a_reseal_with_a_bad_request_names_the_field() {
    let Some(env) = setup(true).await else { return };
    let mut c = env.client();
    let good = put_then_rotate(&env).await;
    for len in [0, 7, 9] {
        let bad = pb::ResealModelCredentialRequest {
            expected_key_id: vec![1; len].into(),
            ..good.clone()
        };
        let status = c.reseal_model_credential(authed(bad, &env.admin)).await.unwrap_err();
        assert_status(&status, Code::InvalidArgument, "model-field-invalid");
        assert_eq!(field_of(&status).as_deref(), Some("expected_key_id"), "{len} bytes");
    }
    let bad = pb::ResealModelCredentialRequest {
        sealed_blob: vec![1; 80].into(),
        ..good.clone()
    };
    let status = c.reseal_model_credential(authed(bad, &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, "model-field-invalid");
    assert_eq!(field_of(&status).as_deref(), Some("sealed_blob"));
    let bad = pb::ResealModelCredentialRequest {
        credential_id: "not-a-uuid".to_owned(),
        ..good.clone()
    };
    let status = c.reseal_model_credential(authed(bad, &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, "invalid-uuid");
    let bad = pb::ResealModelCredentialRequest {
        scope_prn: "not-a-prn".to_owned(),
        ..good.clone()
    };
    let status = c.reseal_model_credential(authed(bad, &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, "invalid-prn");

    let bad = pb::ListResealCandidatesRequest {
        cursor: "not-a-uuid".to_owned(),
        limit: 0,
        reseals_usage_export: false,
    };
    let status = c.list_reseal_candidates(authed(bad, &env.admin)).await.unwrap_err();
    assert_status(&status, Code::InvalidArgument, "invalid-uuid");
    assert!(status.message().contains("cursor"), "{status:?}");

    // Nothing changed: the good request is still correct.
    assert_eq!(c.reseal_model_credential(authed(good, &env.admin)).await.expect("the reseal").into_inner().generation, 2);
}
