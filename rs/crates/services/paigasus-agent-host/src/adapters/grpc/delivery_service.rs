// SPDX-License-Identifier: Apache-2.0

//! The gRPC `DeliverySettingsService` (SMA-792 spec §5.4). Each RPC authenticates the caller
//! through the IAM link of `DeliveryAdmin`, maps the request and calls `DeliveryAdmin`, which
//! owns the authorization and the rules. It is the counterpart of the REST routes.
//!
//! The order of a call: the slot (before boot installs the admin, `UNAVAILABLE`), the
//! authentication, the PRN fields, then `DeliveryAdmin`. No log line here holds a target.

use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::outbox::{ChannelKind, ChannelRecord, DeadDelivery, DeliveryView};
use paigasus_proto::paigasus::agents::v1 as pb;
use paigasus_proto::paigasus::agents::v1::delivery_settings_service_server::DeliverySettingsService;
use tonic::{Request, Response, Status};
use uuid::Uuid;

use super::status::{from_api_error, migrating, to_status};
use crate::adapters::http::agents::dto::parse_org_prn;
use crate::adapters::http::auth::{authenticate, bearer_token};
use crate::adapters::http::delivery::dto::{format_hhmm, settings_of};
use crate::application::agents::AdminError;
use crate::application::auth::Caller;
use crate::application::delivery::DeliveryAdmin;

/// The service name of the metrics.
const SERVICE: &str = "DeliverySettingsService";

/// Holds the admin once boot installs it. Before that, each RPC is `UNAVAILABLE` with the
/// `service-migrating` reason. A clone shares the slot.
#[derive(Clone, Default)]
pub struct DeliveryGrpcSlot(Arc<OnceLock<Arc<DeliveryAdmin>>>);

impl DeliveryGrpcSlot {
    /// Fills the slot. `install` has one call site, so a second call is a wiring defect.
    pub fn install(&self, admin: Arc<DeliveryAdmin>) -> anyhow::Result<()> {
        self.0.set(admin).map_err(|_| anyhow::anyhow!("the gRPC delivery slot was already installed"))
    }

    async fn call<T, R, F, Fut>(&self, method: &'static str, request: Request<T>, f: F) -> Result<Response<R>, Status>
    where
        F: FnOnce(Arc<DeliveryAdmin>, Caller, T) -> Fut,
        Fut: Future<Output = Result<R, AdminError>>,
    {
        let started = Instant::now();
        let result = self.guarded(request, f).await;
        paigasus_observability::record_grpc(SERVICE, method, started, &result);
        result
    }

    async fn guarded<T, R, F, Fut>(&self, request: Request<T>, f: F) -> Result<Response<R>, Status>
    where
        F: FnOnce(Arc<DeliveryAdmin>, Caller, T) -> Fut,
        Fut: Future<Output = Result<R, AdminError>>,
    {
        let admin = Arc::clone(self.0.get().ok_or_else(migrating)?);
        let token = bearer_token(&request.metadata().clone().into_headers()).map_err(|e| to_status(&from_api_error(e)))?;
        let caller = authenticate(admin.iam().as_ref(), &token).await.map_err(|e| to_status(&from_api_error(e)))?;
        f(admin, caller, request.into_inner()).await.map(Response::new).map_err(|e| to_status(&e))
    }
}

/// The org and the principal of a request. The error names the field.
fn who(org_prn: &str, principal_prn: &str) -> Result<(Uuid, PrincipalId), AdminError> {
    let org = parse_org_prn(org_prn).map_err(|_| AdminError::InvalidField("org_prn"))?;
    let principal = PrincipalId::parse(principal_prn).map_err(|_| AdminError::InvalidField("principal_prn"))?;
    Ok((org, principal))
}

/// The kind of a request value. `UNSPECIFIED` and a number outside the enum are invalid.
fn kind_of(number: i32) -> Result<ChannelKind, AdminError> {
    match pb::ChannelKind::try_from(number) {
        Ok(pb::ChannelKind::Webhook) => Ok(ChannelKind::Webhook),
        Ok(pb::ChannelKind::Email) => Ok(ChannelKind::Email),
        Ok(pb::ChannelKind::Unspecified) | Err(_) => Err(AdminError::InvalidField("kind")),
    }
}

fn kind_number(kind: ChannelKind) -> pb::ChannelKind {
    match kind {
        ChannelKind::Webhook => pb::ChannelKind::Webhook,
        ChannelKind::Email => pb::ChannelKind::Email,
    }
}

fn timestamp(time: jiff::Timestamp) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: time.as_second(),
        nanos: time.subsec_nanosecond(),
    }
}

fn channel_message(channel: &ChannelRecord) -> pb::Channel {
    pb::Channel {
        id: channel.id.to_string(),
        kind: kind_number(channel.kind).into(),
        target: channel.target.clone(),
        enabled: channel.enabled,
        rate_limit_per_hour: channel.rate_limit_per_hour,
        updated_at: Some(timestamp(channel.updated_at)),
        updated_by: channel.updated_by.clone(),
    }
}

fn settings_message(view: &DeliveryView) -> Option<pb::DeliverySettings> {
    view.settings.as_ref().map(|(settings, at, by)| pb::DeliverySettings {
        time_zone: settings.time_zone.clone(),
        quiet_hours: settings.quiet.map(|q| pb::QuietHours {
            start: format_hhmm(q.start),
            end: format_hhmm(q.end),
        }),
        updated_at: Some(timestamp(*at)),
        updated_by: by.clone(),
    })
}

fn dead_message(dead: &DeadDelivery) -> pb::DeadDelivery {
    pb::DeadDelivery {
        delivery_id: dead.id.to_string(),
        message_id: dead.message.uuid().to_string(),
        channel_kind: dead.channel_kind.map_or(pb::ChannelKind::Unspecified, kind_number).into(),
        subject: dead.subject.clone(),
        last_error: dead.last_error.clone(),
        created_at: Some(timestamp(dead.created_at)),
        attempts: dead.attempts,
    }
}

#[tonic::async_trait]
impl DeliverySettingsService for DeliveryGrpcSlot {
    async fn get_delivery_settings(&self, request: Request<pb::GetDeliverySettingsRequest>) -> Result<Response<pb::GetDeliverySettingsResponse>, Status> {
        self.call("GetDeliverySettings", request, |admin, caller, m| async move {
            let (org, principal) = who(&m.org_prn, &m.principal_prn)?;
            let view = admin.get(&caller, org, &principal).await?;
            Ok(pb::GetDeliverySettingsResponse {
                settings: settings_message(&view),
                channels: view.channels.iter().map(channel_message).collect(),
            })
        })
        .await
    }

    async fn put_delivery_settings(&self, request: Request<pb::PutDeliverySettingsRequest>) -> Result<Response<pb::PutDeliverySettingsResponse>, Status> {
        self.call("PutDeliverySettings", request, |admin, caller, m| async move {
            let (org, principal) = who(&m.org_prn, &m.principal_prn)?;
            let settings = settings_of(m.time_zone, m.quiet_hours.as_ref().map(|q| (q.start.as_str(), q.end.as_str())))?;
            let view = admin.put_settings(&caller, org, &principal, settings).await?;
            Ok(pb::PutDeliverySettingsResponse {
                settings: settings_message(&view),
                channels: view.channels.iter().map(channel_message).collect(),
            })
        })
        .await
    }

    async fn put_channel(&self, request: Request<pb::PutChannelRequest>) -> Result<Response<pb::PutChannelResponse>, Status> {
        self.call("PutChannel", request, |admin, caller, m| async move {
            let (org, principal) = who(&m.org_prn, &m.principal_prn)?;
            let kind = kind_of(m.kind)?;
            // proto3 clients send an empty target and a limit of 0 when they leave the field out.
            // Both mean "not set".
            let target = m.target.filter(|t| !t.is_empty());
            let limit = m.rate_limit_per_hour.filter(|n| *n != 0);
            let saved = admin.put_channel(&caller, org, &principal, kind, target, m.enabled, limit).await?;
            Ok(pb::PutChannelResponse {
                channel: Some(channel_message(&saved.channel)),
                secret: saved.secret.unwrap_or_default(),
            })
        })
        .await
    }

    async fn delete_channel(&self, request: Request<pb::DeleteChannelRequest>) -> Result<Response<pb::DeleteChannelResponse>, Status> {
        self.call("DeleteChannel", request, |admin, caller, m| async move {
            let (org, principal) = who(&m.org_prn, &m.principal_prn)?;
            admin.delete_channel(&caller, org, &principal, kind_of(m.kind)?).await?;
            Ok(pb::DeleteChannelResponse {})
        })
        .await
    }

    async fn rotate_webhook_secret(&self, request: Request<pb::RotateWebhookSecretRequest>) -> Result<Response<pb::RotateWebhookSecretResponse>, Status> {
        self.call("RotateWebhookSecret", request, |admin, caller, m| async move {
            let (org, principal) = who(&m.org_prn, &m.principal_prn)?;
            Ok(pb::RotateWebhookSecretResponse {
                secret: admin.rotate_webhook_secret(&caller, org, &principal).await?,
            })
        })
        .await
    }

    async fn list_dead_deliveries(&self, request: Request<pb::ListDeadDeliveriesRequest>) -> Result<Response<pb::ListDeadDeliveriesResponse>, Status> {
        self.call("ListDeadDeliveries", request, |admin, caller, m| async move {
            let (org, principal) = who(&m.org_prn, &m.principal_prn)?;
            let (items, next) = admin.list_dead(&caller, org, &principal, m.page_size, &m.page_token).await?;
            Ok(pb::ListDeadDeliveriesResponse {
                deliveries: items.iter().map(dead_message).collect(),
                next_page_token: next.unwrap_or_default(),
            })
        })
        .await
    }

    async fn redrive_delivery(&self, request: Request<pb::RedriveDeliveryRequest>) -> Result<Response<pb::RedriveDeliveryResponse>, Status> {
        self.call("RedriveDelivery", request, |admin, caller, m| async move {
            let (org, principal) = who(&m.org_prn, &m.principal_prn)?;
            let delivery = Uuid::parse_str(&m.delivery_id).map_err(|_| AdminError::InvalidField("delivery_id"))?;
            admin.redrive(&caller, org, &principal, delivery).await?;
            Ok(pb::RedriveDeliveryResponse {})
        })
        .await
    }
}
