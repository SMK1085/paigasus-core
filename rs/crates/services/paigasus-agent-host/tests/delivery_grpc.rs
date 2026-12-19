// SPDX-License-Identifier: Apache-2.0

//! The gRPC `DeliverySettingsService` (SMA-792 spec §5.4). Every test goes through a real tonic
//! server on a loopback port, over a real Postgres (Docker) and a stub IAM.

mod support;

use std::sync::Arc;

use paigasus_agent_host::adapters::grpc::DeliveryGrpcSlot;
use paigasus_proto::paigasus::agents::v1::delivery_settings_service_client::DeliverySettingsServiceClient;
use paigasus_proto::paigasus::agents::v1::delivery_settings_service_server::DeliverySettingsServiceServer;
use paigasus_proto::paigasus::agents::v1::{
    ChannelKind, DeleteChannelRequest, GetDeliverySettingsRequest, ListDeadDeliveriesRequest, PutChannelRequest, PutDeliverySettingsRequest, QuietHours, RedriveDeliveryRequest,
    RotateWebhookSecretRequest,
};
use sea_orm::ConnectionTrait;
use support::delivery::{CALLER, Fixture, ORG, OTHER, STRANGER, fixture, fixture_with, prn, seed_dead_delivery, snapshot, u};
use support::outbox::{insert_channel, insert_delivery, insert_message};
use support::stub_iam::{StubIam, TOKEN, org_prn, principal_prn};
use tonic::metadata::MetadataValue;
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use tonic_types::StatusExt;

const WEBHOOK: &str = "https://hooks.example.com/services/T000/B000/secret-path?token=abc";
const WEBHOOK_REDACTED: &str = "https://hooks.example.com";

fn org() -> String {
    org_prn(u(ORG))
}

/// An API key of `CALLER`. The key may manage agents in the org, so it also takes the admin path.
fn admin_iam() -> StubIam {
    StubIam::api_key(u(CALLER)).granting(u(ORG), &["ManageAgents"]).with_email("me@example.com")
}

/// A key of `CALLER` that may not manage agents.
fn plain_iam() -> StubIam {
    StubIam::api_key(u(CALLER)).allowing(false).with_email("me@example.com")
}

async fn serve(f: &Fixture) -> DeliverySettingsServiceClient<Channel> {
    let slot = DeliveryGrpcSlot::default();
    slot.install(Arc::clone(&f.admin)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .layer(paigasus_observability::CorrelationLayer)
            .add_service(DeliverySettingsServiceServer::new(slot))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await
            .unwrap();
    });
    DeliverySettingsServiceClient::connect(format!("http://{addr}")).await.unwrap()
}

fn req<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.metadata_mut().insert("authorization", MetadataValue::try_from(format!("Bearer {TOKEN}")).unwrap());
    request
}

fn reason(status: &Status) -> String {
    status.get_error_details().error_info().expect("an ErrorInfo").reason.clone()
}

fn put_channel(principal: u128, kind: ChannelKind, target: Option<&str>, rate: Option<u32>) -> PutChannelRequest {
    PutChannelRequest {
        org_prn: org(),
        principal_prn: principal_prn(u(principal)),
        kind: kind.into(),
        target: target.map(str::to_owned),
        enabled: true,
        rate_limit_per_hour: rate,
    }
}

#[tokio::test]
async fn grpc_self_put_then_get() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let mut client = serve(&f).await;
    let put = client
        .put_delivery_settings(req(PutDeliverySettingsRequest {
            org_prn: org(),
            principal_prn: principal_prn(u(CALLER)),
            time_zone: "Europe/Berlin".into(),
            quiet_hours: Some(QuietHours {
                start: "22:00".into(),
                end: "07:00".into(),
            }),
        }))
        .await
        .expect("put")
        .into_inner();
    assert_eq!(put.settings.expect("settings").time_zone, "Europe/Berlin");
    let got = client
        .get_delivery_settings(req(GetDeliverySettingsRequest {
            org_prn: org(),
            principal_prn: principal_prn(u(CALLER)),
        }))
        .await
        .expect("get")
        .into_inner();
    let settings = got.settings.expect("settings");
    assert_eq!(settings.time_zone, "Europe/Berlin");
    let quiet = settings.quiet_hours.expect("quiet hours");
    assert_eq!((quiet.start.as_str(), quiet.end.as_str()), ("22:00", "07:00"));
    assert_eq!(settings.updated_by, prn(CALLER));
}

#[tokio::test]
async fn grpc_another_principal_is_permission_denied() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let mut client = serve(&f).await;
    let ask = |principal: u128| GetDeliverySettingsRequest {
        org_prn: org(),
        principal_prn: principal_prn(u(principal)),
    };
    let existing = client.get_delivery_settings(req(ask(OTHER))).await.expect_err("denied");
    let unknown = client.get_delivery_settings(req(ask(STRANGER))).await.expect_err("denied");
    assert_eq!(existing.code(), Code::PermissionDenied);
    assert_eq!(unknown.code(), Code::PermissionDenied);
    // The answer does not show whether the principal has an inbox or settings.
    assert_eq!(existing.message(), unknown.message());
    assert_eq!(reason(&existing), reason(&unknown));
}

#[tokio::test]
async fn grpc_bad_org_prn_names_the_field() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let mut client = serve(&f).await;
    let status = client
        .get_delivery_settings(req(GetDeliverySettingsRequest {
            org_prn: "not-a-prn".into(),
            principal_prn: principal_prn(u(CALLER)),
        }))
        .await
        .expect_err("invalid");
    assert_eq!(status.code(), Code::InvalidArgument);
    let details = status.get_error_details();
    let info = details.error_info().expect("an ErrorInfo");
    assert_eq!(info.reason, "invalid-agent-field");
    assert_eq!(info.metadata.get("field").map(String::as_str), Some("org_prn"));
}

#[tokio::test]
async fn grpc_webhook_secret_once_and_rotate() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let mut client = serve(&f).await;
    let first = client
        .put_channel(req(put_channel(CALLER, ChannelKind::Webhook, Some(WEBHOOK), Some(5))))
        .await
        .expect("create")
        .into_inner();
    assert!(first.secret.starts_with("whsec_"), "{}", first.secret);
    // The owner sees the whole target.
    assert_eq!(first.channel.expect("channel").target, WEBHOOK);
    let second = client
        .put_channel(req(put_channel(CALLER, ChannelKind::Webhook, Some(WEBHOOK), Some(5))))
        .await
        .expect("update")
        .into_inner();
    assert_eq!(second.secret, "");
    let rotated = client
        .rotate_webhook_secret(req(RotateWebhookSecretRequest {
            org_prn: org(),
            principal_prn: principal_prn(u(CALLER)),
        }))
        .await
        .expect("rotate")
        .into_inner();
    assert!(rotated.secret.starts_with("whsec_"));
    assert_ne!(rotated.secret, first.secret);
    // The owner reads the whole target back.
    let got = client
        .get_delivery_settings(req(GetDeliverySettingsRequest {
            org_prn: org(),
            principal_prn: principal_prn(u(CALLER)),
        }))
        .await
        .expect("get")
        .into_inner();
    assert_eq!(got.channels[0].target, WEBHOOK);
}

#[tokio::test]
async fn grpc_admin_sees_a_webhook_target_as_scheme_and_host_only() {
    let Some(f) = fixture(admin_iam(), true).await else { return };
    let mut client = serve(&f).await;
    // The caller is not `OTHER`, so this is the admin path.
    let saved = client
        .put_channel(req(put_channel(OTHER, ChannelKind::Webhook, Some(WEBHOOK), None)))
        .await
        .expect("create")
        .into_inner();
    assert_eq!(saved.channel.expect("channel").target, WEBHOOK_REDACTED);
    let got = client
        .get_delivery_settings(req(GetDeliverySettingsRequest {
            org_prn: org(),
            principal_prn: principal_prn(u(OTHER)),
        }))
        .await
        .expect("get")
        .into_inner();
    assert_eq!(got.channels[0].target, WEBHOOK_REDACTED);
    assert!(!format!("{got:?}").contains("secret-path"));
}

#[tokio::test]
async fn grpc_admin_disable_with_no_target_keeps_the_webhook_url() {
    let Some(f) = fixture(admin_iam(), true).await else { return };
    let mut client = serve(&f).await;
    client.put_channel(req(put_channel(OTHER, ChannelKind::Webhook, Some(WEBHOOK), None))).await.expect("create");
    // The admin sees only the scheme and the host. It disables the channel and sends no target.
    let mut disable = put_channel(OTHER, ChannelKind::Webhook, None, None);
    disable.enabled = false;
    let saved = client.put_channel(req(disable)).await.expect("update").into_inner();
    let channel = saved.channel.expect("channel");
    assert!(!channel.enabled);
    assert_eq!(channel.target, WEBHOOK_REDACTED);
    let row =
        f.db.query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            format!("SELECT target, enabled FROM delivery_channel WHERE principal_id = '{}'", u(OTHER)),
        ))
        .await
        .expect("query")
        .expect("the channel");
    assert_eq!(row.try_get::<String>("", "target").expect("target"), WEBHOOK, "the principal's URL stays");
    assert!(!row.try_get::<bool>("", "enabled").expect("enabled"));
}

#[tokio::test]
async fn grpc_private_target_is_invalid_argument_with_the_generic_text() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let mut client = serve(&f).await;
    let status = client
        .put_channel(req(put_channel(CALLER, ChannelKind::Webhook, Some("https://127.0.0.1/hook"), None)))
        .await
        .expect_err("refused");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(status.message(), "target not allowed or not reachable");
    assert_eq!(reason(&status), "target-not-allowed");
}

#[tokio::test]
async fn grpc_unset_target_and_limit_are_none_on_the_self_email_path() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let mut client = serve(&f).await;
    // proto3 clients that leave the fields out may send "" and 0.
    let saved = client.put_channel(req(put_channel(CALLER, ChannelKind::Email, Some(""), Some(0)))).await.expect("create").into_inner();
    let channel = saved.channel.expect("channel");
    assert_eq!(channel.target, "me@example.com");
    assert_eq!(channel.rate_limit_per_hour, 10);
    // The fields not set at all do the same.
    let again = client.put_channel(req(put_channel(CALLER, ChannelKind::Email, None, None))).await.expect("update").into_inner();
    assert_eq!(again.channel.expect("channel").rate_limit_per_hour, 10);
}

#[tokio::test]
async fn grpc_redrive_of_a_deleted_channel_is_failed_precondition() {
    let Some(f) = fixture(plain_iam(), true).await else { return };
    let mut client = serve(&f).await;
    support::lease::insert_run(&f.db, u(0x1001), u(0x3001), u(0x4001), 1).await;
    let chan = insert_channel(&f.db, u(ORG), u(CALLER), "email", true).await;
    let seq = insert_message(&f.db, u(ORG), u(0x1001), u(CALLER), u(0x3001), u(0x4001), u(0x5001), "subj").await;
    insert_delivery(&f.db, u(0x5001), Some(chan), u(0x1001), seq, "pending", 0).await;
    client
        .delete_channel(req(DeleteChannelRequest {
            org_prn: org(),
            principal_prn: principal_prn(u(CALLER)),
            kind: ChannelKind::Email.into(),
        }))
        .await
        .expect("delete");
    let listed = client
        .list_dead_deliveries(req(ListDeadDeliveriesRequest {
            org_prn: org(),
            principal_prn: principal_prn(u(CALLER)),
            page_size: 0,
            page_token: String::new(),
        }))
        .await
        .expect("list")
        .into_inner();
    assert_eq!(listed.deliveries.len(), 1);
    assert_eq!(listed.deliveries[0].channel_kind, i32::from(ChannelKind::Unspecified));
    let status = client
        .redrive_delivery(req(RedriveDeliveryRequest {
            org_prn: org(),
            principal_prn: principal_prn(u(CALLER)),
            delivery_id: listed.deliveries[0].delivery_id.clone(),
        }))
        .await
        .expect_err("refused");
    assert_eq!(status.code(), Code::FailedPrecondition);
    assert_eq!(reason(&status), "delivery-precondition-failed");
}

/// A request that carries the agent marker. The value may be empty.
fn marked<T>(message: T, value: &str) -> Request<T> {
    let mut request = req(message);
    request.metadata_mut().insert("paigasus-agent-egress", MetadataValue::try_from(value).unwrap());
    request
}

#[tokio::test]
async fn grpc_marked_delivery_writes_are_permission_denied() {
    for value in ["1", ""] {
        let iam = Arc::new(admin_iam());
        let Some(f) = fixture_with(Arc::clone(&iam), true).await else { return };
        let seeded = seed_dead_delivery(&f).await;
        let mut client = serve(&f).await;
        let before = snapshot(&f, &seeded).await;
        let principal = principal_prn(u(CALLER));
        let status = client
            .put_delivery_settings(marked(
                PutDeliverySettingsRequest {
                    org_prn: org(),
                    principal_prn: principal.clone(),
                    time_zone: "Europe/Berlin".into(),
                    quiet_hours: None,
                },
                value,
            ))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "put settings, marker {value:?}");
        let status = client
            .put_channel(marked(put_channel(CALLER, ChannelKind::Email, Some("me@example.com"), None), value))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "put channel, marker {value:?}");
        let status = client
            .delete_channel(marked(
                DeleteChannelRequest {
                    org_prn: org(),
                    principal_prn: principal.clone(),
                    kind: ChannelKind::Webhook.into(),
                },
                value,
            ))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "delete channel, marker {value:?}");
        let status = client
            .rotate_webhook_secret(marked(
                RotateWebhookSecretRequest {
                    org_prn: org(),
                    principal_prn: principal.clone(),
                },
                value,
            ))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "rotate secret, marker {value:?}");
        let status = client
            .redrive_delivery(marked(
                RedriveDeliveryRequest {
                    org_prn: org(),
                    principal_prn: principal,
                    delivery_id: seeded.delivery.to_string(),
                },
                value,
            ))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::PermissionDenied, "redrive, marker {value:?}");
        assert!(iam.calls().is_empty(), "no IAM call, marker {value:?}: {:?}", iam.calls());
        assert_eq!(snapshot(&f, &seeded).await, before, "nothing written, marker {value:?}");
    }
}

#[tokio::test]
async fn grpc_marked_delivery_reads_succeed_and_an_unmarked_write_gets_past_the_marker_check() {
    let iam = Arc::new(admin_iam());
    let Some(f) = fixture_with(Arc::clone(&iam), true).await else { return };
    let seeded = seed_dead_delivery(&f).await;
    let mut client = serve(&f).await;
    let principal = principal_prn(u(CALLER));
    client
        .get_delivery_settings(marked(
            GetDeliverySettingsRequest {
                org_prn: org(),
                principal_prn: principal.clone(),
            },
            "1",
        ))
        .await
        .expect("marked get");
    let listed = client
        .list_dead_deliveries(marked(
            ListDeadDeliveriesRequest {
                org_prn: org(),
                principal_prn: principal.clone(),
                page_size: 0,
                page_token: String::new(),
            },
            "",
        ))
        .await
        .expect("marked list")
        .into_inner();
    assert_eq!(listed.deliveries.len(), 1);
    // The control: the same redrive without the marker passes the check and changes the row.
    client
        .redrive_delivery(req(RedriveDeliveryRequest {
            org_prn: org(),
            principal_prn: principal,
            delivery_id: seeded.delivery.to_string(),
        }))
        .await
        .expect("unmarked redrive");
    assert_eq!(snapshot(&f, &seeded).await.3, "pending");
    assert!(!iam.calls().is_empty());
}
