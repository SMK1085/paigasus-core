// SPDX-License-Identifier: Apache-2.0

//! The field `caller_can_approve` of `GetOperatedInbox`, through a real tonic server and a real
//! Postgres. The console shows the link to the approvals only when the field is true. The expected
//! values come from the rule of the approval desk: only the owner, and only with a token of an
//! approver client. An admin never can, also an admin of a service-account inbox.

mod support;

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host::adapters::grpc::OperatorGrpcSlot;
use paigasus_agent_host::adapters::grpc::operator_service::mount_operator_service;
use paigasus_agent_host::adapters::http::service_info::Served;
use paigasus_agent_host::adapters::iam::{Iam, IamClient};
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::application::approver_clients::ApproverClients;
use paigasus_agent_host::application::auth::MANAGE_AGENTS_ACTION;
use paigasus_agent_host::application::operator::{AccessRule, OperatorAdmin};
use paigasus_agent_host::config::{IamClientConfig, IamTlsConfig};
use paigasus_agent_host_core::ids::{InboxId, PrincipalId};
use paigasus_agent_host_core::permission::{PrincipalKind, PrincipalStanding};
use paigasus_agent_host_core::ports::{PrincipalCheck, PrincipalCheckError};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::operator_service_client::OperatorServiceClient;
use sea_orm::DatabaseConnection;
use support::approvals::{ORG, OWNER, OWNER_TOKEN, approver_clients};
use support::fake_iam::{FAKE_ISSUER, FakeIam, serve_grpc};
use support::inbox::{insert_inbox, migrated_postgres};
use tonic::Request;
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use uuid::Uuid;

/// An admin of [`ORG`]: `ManageAgents` there. Its token comes from the approver client.
const ADMIN: Uuid = Uuid::from_u128(0xb3);
const ADMIN_TOKEN: &str = "oidc-admin";
/// The owner, with a token of a client that is not an approver client.
const WRONG_CLIENT_TOKEN: &str = "oidc-owner-cli";
/// The owner, with a token that names no client.
const NO_CLIENT_TOKEN: &str = "oidc-owner-no-client";
/// The principal of the service-account inbox.
const SERVICE_ACCOUNT: Uuid = Uuid::from_u128(0xb9);

/// The inbox of the owner, a person.
const PERSON_INBOX: Uuid = Uuid::from_u128(0x2001);
/// The inbox of the service account.
const SERVICE_INBOX: Uuid = Uuid::from_u128(0x2002);

struct Kinds;

#[async_trait]
impl PrincipalCheck for Kinds {
    async fn check(&self, principal: &PrincipalId, _org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
        let kind = if principal.uuid() == SERVICE_ACCOUNT {
            PrincipalKind::ServiceAccount
        } else {
            PrincipalKind::User
        };
        Ok(PrincipalStanding { in_org: true, active: true, kind })
    }
}

/// A tonic server with the operator API. `approvers` is the list of the desk, or `None` for a host
/// with no approvals.
async fn serve(db: &DatabaseConnection, iam: &Arc<dyn Iam>, approvers: Option<ApproverClients>) -> OperatorServiceClient<Channel> {
    let kinds: Arc<dyn PrincipalCheck> = Arc::new(Kinds);
    let admin = OperatorAdmin::new(
        Arc::new(PgOperatorStore::new(db.clone())),
        AccessRule::new(Arc::clone(iam), Some(kinds)),
        support::operator_memory::operator_memory(),
    );
    let admin = match approvers {
        Some(list) => admin.with_approver_clients(list),
        None => admin,
    };
    let slot = OperatorGrpcSlot::default();
    slot.install(Arc::new(admin)).unwrap();
    let operator = mount_operator_service(
        Served {
            grpc: true,
            approvals: true,
            memory: true,
            external_credential: false,
        },
        &slot,
    )
    .expect("mounted");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(operator)
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    OperatorServiceClient::connect(format!("http://{addr}")).await.unwrap()
}

async fn can_approve(client: &mut OperatorServiceClient<Channel>, token: &str, inbox: Uuid) -> Option<bool> {
    let mut request = Request::new(pb::GetOperatedInboxRequest {
        inbox_prn: InboxId::new(ORG, inbox).as_prn().canonical(),
    });
    request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {token}")).unwrap());
    let answer = client.get_operated_inbox(request).await.unwrap_or_else(|e| panic!("{token} on {inbox}: {e}")).into_inner();
    assert!(answer.inbox.is_some(), "{token} on {inbox}: no inbox");
    answer.caller_can_approve
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_with_an_approver_client_can_approve() {
    let Some((_node, _url, db)) = migrated_postgres().await else {
        return;
    };
    insert_inbox(&db, ORG, PERSON_INBOX, Uuid::from_u128(0xc001), OWNER).await;
    insert_inbox(&db, ORG, SERVICE_INBOX, Uuid::from_u128(0xc002), SERVICE_ACCOUNT).await;

    let fake = FakeIam::new("sk-unused", OWNER);
    fake.add_oidc_user(OWNER_TOKEN, OWNER, &[ORG]);
    fake.add_oidc_user(ADMIN_TOKEN, ADMIN, &[ORG]);
    fake.add_oidc_user_from(WRONG_CLIENT_TOKEN, OWNER, &[ORG], FAKE_ISSUER, "paigasus-cli");
    fake.add_oidc_user_from(NO_CLIENT_TOKEN, OWNER, &[ORG], FAKE_ISSUER, "");
    fake.grant_action_in_org(ADMIN, MANAGE_AGENTS_ACTION, ORG);
    fake.deny_action_for(OWNER, MANAGE_AGENTS_ACTION);
    let (iam_addr, _iam_task) = serve_grpc(fake.clone()).await;
    let iam: Arc<dyn Iam> = Arc::new(
        IamClient::connect(&IamClientConfig {
            grpc_addr: format!("http://{iam_addr}"),
            tls: IamTlsConfig::LoopbackInsecure,
            call_timeout_ms: 2000,
        })
        .expect("connect the IAM client"),
    );

    let mut host = serve(&db, &iam, Some(approver_clients())).await;
    let cells = [
        (OWNER_TOKEN, PERSON_INBOX, true, "the owner with the approver client"),
        (WRONG_CLIENT_TOKEN, PERSON_INBOX, false, "the owner with another client"),
        (NO_CLIENT_TOKEN, PERSON_INBOX, false, "the owner with no client"),
        (ADMIN_TOKEN, PERSON_INBOX, false, "an admin of a person's inbox"),
        (ADMIN_TOKEN, SERVICE_INBOX, false, "an admin of a service-account inbox"),
    ];
    for (token, inbox, expected, what) in cells {
        assert_eq!(can_approve(&mut host, token, inbox).await, Some(expected), "{what}");
    }

    // A host with no approvals: the field is set, and it is false also for the owner.
    let mut bare = serve(&db, &iam, None).await;
    assert_eq!(can_approve(&mut bare, OWNER_TOKEN, PERSON_INBOX).await, Some(false), "a host with no approvals");
}
