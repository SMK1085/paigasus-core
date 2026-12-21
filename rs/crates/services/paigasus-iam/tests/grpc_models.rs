// SPDX-License-Identifier: Apache-2.0

//! `ModelService` over gRPC (SMA-986 Task 12): the capability, the denials, the gateway read, the
//! put-then-list round trip, and the proto walk that proves no response can carry a clear key.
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
use paigasus_proto::paigasus::iam::v1::model_service_client::ModelServiceClient;
use prost::Message;
use support::MockIdp;
use tempfile::TempDir;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::ContainerAsync;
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

/// Every message type that `root` reaches through its fields, as full names.
fn reachable(set: &prost_types::FileDescriptorSet, root: &str, out: &mut HashSet<String>) {
    if !out.insert(root.to_owned()) {
        return;
    }
    for file in &set.file {
        let pkg = file.package();
        for m in &file.message_type {
            if format!(".{pkg}.{}", m.name()) == root {
                for f in &m.field {
                    if f.type_name().starts_with('.') && f.r#type() == prost_types::field_descriptor_proto::Type::Message {
                        reachable(set, f.type_name(), out);
                    }
                }
            }
        }
    }
}

#[test]
fn no_model_service_response_can_carry_a_clear_secret() {
    let set = prost_types::FileDescriptorSet::decode(pb::FILE_DESCRIPTOR_SET).expect("the descriptor set decodes");
    let service = set
        .file
        .iter()
        .flat_map(|f| f.service.iter())
        .find(|s| s.name() == "ModelService")
        .expect("ModelService is in the descriptor set");
    assert_eq!(service.method.len(), 12);
    let mut checked = 0;
    for method in &service.method {
        let output = method.output_type().to_owned();
        let mut reach = HashSet::new();
        reachable(&set, &output, &mut reach);
        assert!(!reach.contains(".paigasus.iam.v1.ModelCredentialSecret"), "{} reaches ModelCredentialSecret", method.name());
        let sealed_ok = method.name() == "GetModelRoutes";
        if sealed_ok {
            assert!(reach.contains(".paigasus.iam.v1.SealedSource"), "the walk must descend to the nested messages");
        }
        assert!(sealed_ok || !reach.contains(".paigasus.iam.v1.SealedSource"), "{} reaches SealedSource", method.name());
        for file in &set.file {
            let pkg = file.package();
            for m in &file.message_type {
                if !reach.contains(&format!(".{pkg}.{}", m.name())) {
                    continue;
                }
                for f in &m.field {
                    assert!(
                        !matches!(f.name(), "value" | "secret" | "key" | "api_key"),
                        "{}: {}.{} is a secret field name",
                        method.name(),
                        m.name(),
                        f.name()
                    );
                    let is_bytes = f.r#type() == prost_types::field_descriptor_proto::Type::Bytes;
                    assert!(
                        !is_bytes || m.name() == "SealedSource",
                        "{}: {}.{} is a bytes field outside SealedSource",
                        method.name(),
                        m.name(),
                        f.name()
                    );
                }
            }
        }
        checked += 1;
    }
    assert_eq!(checked, 12);
}

// --- the Docker harness --------------------------------------------------------------------------

struct Env {
    _node: ContainerAsync<Postgres>,
    _dir: TempDir,
    state: AppState,
    idp: MockIdp,
    ch: Channel,
    server: JoinHandle<()>,
    admin: String,
    admin_prn: String,
    org_prn: String,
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
        c.get_model_routes(authed(pb::GetModelRoutesRequest { org_prn: org.clone() }, &foreign)).await.unwrap_err(),
    ];
    assert_eq!(answers.len(), 12);
    for status in &answers {
        assert_status(status, Code::PermissionDenied, "forbidden");
    }
    let listed = c.list_models(authed(pb::ListModelsRequest { scope_prn: org }, &env.admin)).await.unwrap().into_inner();
    assert_eq!(listed.models.len(), 1, "nothing changed");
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
