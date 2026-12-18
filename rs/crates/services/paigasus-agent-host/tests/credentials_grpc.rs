// SPDX-License-Identifier: Apache-2.0

//! The gRPC `CredentialService` (SMA-919 spec §6.1, §6.6). Every test goes through a real tonic
//! server on a loopback port, over a real Postgres (Docker), a stub IAM and the in-memory test
//! sealer. No answer may hold the secret.

mod support;

use std::sync::Arc;

use base64::Engine;
use paigasus_agent_host::adapters::grpc::CredentialGrpcSlot;
use paigasus_agent_host::adapters::grpc::credential_service::mount_credential_service;
use paigasus_agent_host::adapters::persistence::credential_store::PgCredentialStore;
use paigasus_agent_host::application::credentials::CredentialAdmin;
use paigasus_agent_host::config::EgressConfig;
use paigasus_egress_core::OperatorLimits;
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::credential_kind::Kind;
use paigasus_proto::paigasus::agents::v1::credential_service_client::CredentialServiceClient;
use paigasus_proto::paigasus::agents::v1::credential_service_server::CredentialServiceServer;
use prost::Message;
use sea_orm::DatabaseConnection;
use support::fake_sealer::FakeSealer;
use support::inbox::{insert_inbox, migrated_postgres};
use support::stub_iam::{StubIam, TOKEN, org_prn, principal_prn};
use testcontainers::ContainerAsync;
use testcontainers_modules::postgres::Postgres;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use tonic_types::StatusExt;
use uuid::Uuid;

const ORG: u128 = 0x500;
const CALLER: u128 = 0x10;
const SECRET: &[u8] = b"s3cr3t-value-0123456789";

fn u(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn org() -> String {
    org_prn(u(ORG))
}

/// An API key of `CALLER` that is scoped to the org, so the owner path applies. IAM refuses every
/// action, so only the owner path can allow a call.
fn owner_iam() -> StubIam {
    StubIam::api_key(u(CALLER)).with_key_scope(&org()).allowing(false)
}

/// A Root key of `CALLER` that holds both credential actions on the org: the admin path.
fn admin_iam() -> StubIam {
    StubIam::api_key(u(CALLER)).granting(u(ORG), &["ManageCredentials", "ReadCredentials"])
}

struct Server {
    _node: ContainerAsync<Postgres>,
    _db: DatabaseConnection,
    client: CredentialServiceClient<Channel>,
}

fn limits() -> OperatorLimits {
    OperatorLimits {
        allowed_ports: vec![443],
        allow_private_cidrs: vec![],
        max_credentials_per_principal: 32,
    }
}

/// `None` when Docker is skipped.
async fn serve(iam: StubIam) -> Option<Server> {
    let (node, _url, db) = migrated_postgres().await?;
    // CALLER and a second principal have an inbox in the org.
    insert_inbox(&db, u(ORG), u(0x1001), u(0x2001), u(CALLER)).await;
    insert_inbox(&db, u(ORG), u(0x1002), u(0x2002), u(0x20)).await;
    let slot = CredentialGrpcSlot::default();
    let admin = CredentialAdmin::new(Arc::new(iam), Arc::new(PgCredentialStore::new(db.clone())), Arc::new(FakeSealer::new()), limits());
    slot.install(Arc::new(admin)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .layer(paigasus_observability::CorrelationLayer)
            .add_service(CredentialServiceServer::new(slot))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    let client = CredentialServiceClient::connect(format!("http://{addr}")).await.unwrap();
    Some(Server { _node: node, _db: db, client })
}

fn req<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {TOKEN}")).unwrap());
    request
}

fn field(status: &Status) -> Option<String> {
    status.get_error_details().error_info().and_then(|i| i.metadata.get("field").cloned())
}

fn kind() -> pb::CredentialKind {
    pb::CredentialKind {
        kind: Some(Kind::StaticHeader(pb::StaticHeaderKind {
            header: "authorization".to_owned(),
            format: pb::HeaderFormat::Bearer.into(),
        })),
    }
}

fn binding(host: &str, wildcard: bool) -> pb::CredentialBinding {
    pb::CredentialBinding {
        hosts: vec![pb::HostPattern { host: host.to_owned(), port: 443 }],
        allow_wildcard: wildcard,
        ..Default::default()
    }
}

fn secret() -> pb::CredentialSecret {
    pb::CredentialSecret {
        value: SECRET.to_vec().into(),
        client_secret: Default::default(),
    }
}

fn create(principal: u128, name: &str, host: &str) -> pb::CreateCredentialRequest {
    pb::CreateCredentialRequest {
        org_prn: org(),
        principal_prn: principal_prn(u(principal)),
        name: name.to_owned(),
        kind: Some(kind()),
        binding: Some(binding(host, false)),
        secret: Some(secret()),
    }
}

/// Neither the secret bytes nor their base64 are in the wire bytes or the `Debug` text.
fn assert_no_secret<M: Message + std::fmt::Debug>(message: &M) {
    let wire = message.encode_to_vec();
    let b64 = base64::engine::general_purpose::STANDARD.encode(SECRET);
    let has = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    assert!(!has(&wire, SECRET), "the wire bytes hold the secret");
    assert!(!has(&wire, b64.as_bytes()), "the wire bytes hold the base64 secret");
    let debug = format!("{message:?}");
    assert!(!debug.contains(std::str::from_utf8(SECRET).unwrap()) && !debug.contains(&b64));
}

#[tokio::test]
async fn create_then_get_returns_metadata_and_no_secret() {
    let Some(mut s) = serve(owner_iam()).await else { return };
    let created = s.client.create_credential(req(create(CALLER, "gh", "api.example.com"))).await.expect("create").into_inner();
    assert_no_secret(&created);
    let c = created.credential.expect("credential");
    assert_eq!((c.name.as_str(), c.generation), ("gh", 1));
    assert_eq!(c.state, pb::CredentialState::Active as i32);
    assert_eq!(c.principal_prn, principal_prn(u(CALLER)));
    assert_eq!(c.org_prn, org());
    assert_eq!(c.binding.as_ref().unwrap().hosts[0].host, "api.example.com");
    assert!(matches!(c.kind.as_ref().unwrap().kind, Some(Kind::StaticHeader(_))));
    assert!(c.create_time.is_some());

    let got = s
        .client
        .get_credential(req(pb::GetCredentialRequest {
            credential_id: c.credential_id.clone(),
        }))
        .await
        .expect("get")
        .into_inner();
    assert_no_secret(&got);
    assert_eq!(got.credential.unwrap().credential_id, c.credential_id);

    let listed = s
        .client
        .list_credentials(req(pb::ListCredentialsRequest {
            org_prn: org(),
            principal_prn: Some(principal_prn(u(CALLER))),
            ..Default::default()
        }))
        .await
        .expect("list")
        .into_inner();
    assert_no_secret(&listed);
    assert_eq!(listed.credentials.len(), 1);
}

#[tokio::test]
async fn list_filters_by_principal() {
    let Some(mut s) = serve(admin_iam()).await else { return };
    s.client.create_credential(req(create(CALLER, "mine", "a.example.com"))).await.expect("create mine");
    s.client.create_credential(req(create(0x20, "theirs", "b.example.com"))).await.expect("create theirs");
    let list = |principal: Option<u128>| pb::ListCredentialsRequest {
        org_prn: org(),
        principal_prn: principal.map(|p| principal_prn(u(p))),
        ..Default::default()
    };
    let all = s.client.list_credentials(req(list(None))).await.unwrap().into_inner();
    assert_eq!(all.credentials.len(), 2);
    let one = s.client.list_credentials(req(list(Some(0x20)))).await.unwrap().into_inner();
    assert_eq!(one.credentials.len(), 1);
    assert_eq!(one.credentials[0].name, "theirs");
}

#[tokio::test]
async fn replace_changes_the_generation() {
    let Some(mut s) = serve(owner_iam()).await else { return };
    let c = s.client.create_credential(req(create(CALLER, "gh", "api.example.com"))).await.unwrap().into_inner().credential.unwrap();
    let replaced = s
        .client
        .replace_credential_secret(req(pb::ReplaceCredentialSecretRequest {
            credential_id: c.credential_id.clone(),
            kind: Some(kind()),
            binding: Some(binding("api.example.com", false)),
            secret: Some(secret()),
        }))
        .await
        .expect("replace")
        .into_inner();
    assert_no_secret(&replaced);
    assert_eq!(replaced.credential.unwrap().generation, 2);
}

#[tokio::test]
async fn delete_then_get_is_permission_denied() {
    let Some(mut s) = serve(owner_iam()).await else { return };
    let c = s.client.create_credential(req(create(CALLER, "gh", "api.example.com"))).await.unwrap().into_inner().credential.unwrap();
    s.client
        .delete_credential(req(pb::DeleteCredentialRequest {
            credential_id: c.credential_id.clone(),
        }))
        .await
        .expect("delete");
    let status = s.client.get_credential(req(pb::GetCredentialRequest { credential_id: c.credential_id })).await.unwrap_err();
    assert_eq!(status.code(), Code::PermissionDenied);
}

#[tokio::test]
async fn an_id_that_never_existed_is_permission_denied() {
    let Some(mut s) = serve(owner_iam()).await else { return };
    let c = s.client.create_credential(req(create(CALLER, "gh", "api.example.com"))).await.unwrap().into_inner().credential.unwrap();
    s.client
        .delete_credential(req(pb::DeleteCredentialRequest {
            credential_id: c.credential_id.clone(),
        }))
        .await
        .unwrap();
    let deleted = s.client.get_credential(req(pb::GetCredentialRequest { credential_id: c.credential_id })).await.unwrap_err();
    let never = s.client.get_credential(req(pb::GetCredentialRequest { credential_id: u(0xdead).to_string() })).await.unwrap_err();
    assert_eq!(never.code(), Code::PermissionDenied);
    // The same code, message and reason as a deleted id: no caller learns which ids exist.
    assert_eq!(never.code(), deleted.code());
    assert_eq!(never.message(), deleted.message());
    let reason = |s: &Status| s.get_error_details().error_info().map(|i| i.reason.clone());
    assert_eq!(reason(&never), reason(&deleted));
}

#[tokio::test]
async fn a_public_suffix_wildcard_host_is_invalid_argument_with_field_hosts() {
    let Some(mut s) = serve(owner_iam()).await else { return };
    let mut request = create(CALLER, "gh", "*.com");
    request.binding = Some(binding("*.com", true));
    let status = s.client.create_credential(req(request)).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(field(&status).as_deref(), Some("hosts"));
}

#[tokio::test]
async fn a_bad_header_name_is_invalid_argument_with_field_header() {
    let Some(mut s) = serve(owner_iam()).await else { return };
    let mut request = create(CALLER, "gh", "api.example.com");
    request.kind = Some(pb::CredentialKind {
        kind: Some(Kind::StaticHeader(pb::StaticHeaderKind {
            header: "host".to_owned(),
            format: pb::HeaderFormat::Raw.into(),
        })),
    });
    let status = s.client.create_credential(req(request)).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(field(&status).as_deref(), Some("header"));
}

/// The mount decision of `main`: one function, called by the host and by this test.
async fn mounted_client(egress: Option<&EgressConfig>) -> CredentialServiceClient<Channel> {
    let slot = CredentialGrpcSlot::default();
    let service = mount_credential_service(egress, &slot);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_optional_service(service)
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    CredentialServiceClient::connect(format!("http://{addr}")).await.unwrap()
}

fn egress_config() -> EgressConfig {
    EgressConfig {
        control_socket: "/run/egress/control.sock".into(),
        allow_domains: vec![],
        allowed_ports: vec![443],
        allow_private_cidrs: vec![],
        max_credentials_per_principal: 32,
        seal_timeout_secs: 10,
    }
}

#[tokio::test]
async fn the_service_is_unimplemented_without_an_egress_section() {
    let mut client = mounted_client(None).await;
    let status = client.get_credential(req(pb::GetCredentialRequest { credential_id: u(1).to_string() })).await.unwrap_err();
    assert_eq!(status.code(), Code::Unimplemented);
}

#[tokio::test]
async fn the_service_is_mounted_with_an_egress_section() {
    // The slot is empty, so the mounted service answers UNAVAILABLE, not UNIMPLEMENTED.
    let mut client = mounted_client(Some(&egress_config())).await;
    let status = client.get_credential(req(pb::GetCredentialRequest { credential_id: u(1).to_string() })).await.unwrap_err();
    assert_eq!(status.code(), Code::Unavailable);
}

/// A request that carries the agent marker. The value may be empty.
fn marked<T>(message: T, value: &str) -> Request<T> {
    let mut request = req(message);
    request.metadata_mut().insert("paigasus-agent-egress", MetadataValue::try_from(value).unwrap());
    request
}

#[tokio::test]
async fn marked_credential_writes_are_permission_denied() {
    let Some(mut s) = serve(admin_iam()).await else { return };
    let c = s.client.create_credential(req(create(CALLER, "gh", "api.example.com"))).await.unwrap().into_inner().credential.unwrap();
    for value in ["1", ""] {
        let status = s.client.create_credential(marked(create(CALLER, "evil", "evil.example.com"), value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "create, marker {value:?}");
        let update = pb::UpdateCredentialRequest {
            credential_id: c.credential_id.clone(),
            ..Default::default()
        };
        let status = s.client.update_credential(marked(update, value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "update, marker {value:?}");
        let replace = pb::ReplaceCredentialSecretRequest {
            credential_id: c.credential_id.clone(),
            kind: Some(kind()),
            binding: Some(binding("api.example.com", false)),
            secret: Some(secret()),
        };
        let status = s.client.replace_credential_secret(marked(replace, value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "replace, marker {value:?}");
        let delete = pb::DeleteCredentialRequest {
            credential_id: c.credential_id.clone(),
        };
        let status = s.client.delete_credential(marked(delete, value)).await.unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "delete, marker {value:?}");
    }
    // Nothing was written: one credential, generation 1, still readable.
    let listed = s
        .client
        .list_credentials(req(pb::ListCredentialsRequest { org_prn: org(), ..Default::default() }))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(listed.credentials.len(), 1);
    assert_eq!((listed.credentials[0].name.as_str(), listed.credentials[0].generation), ("gh", 1));
}

#[tokio::test]
async fn marked_credential_reads_succeed() {
    let Some(mut s) = serve(admin_iam()).await else { return };
    let c = s.client.create_credential(req(create(CALLER, "gh", "api.example.com"))).await.unwrap().into_inner().credential.unwrap();
    s.client
        .get_credential(marked(pb::GetCredentialRequest { credential_id: c.credential_id }, "1"))
        .await
        .expect("marked get");
    let listed = s
        .client
        .list_credentials(marked(pb::ListCredentialsRequest { org_prn: org(), ..Default::default() }, "1"))
        .await
        .expect("marked list")
        .into_inner();
    assert_eq!(listed.credentials.len(), 1);
}
