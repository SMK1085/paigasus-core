// SPDX-License-Identifier: Apache-2.0

//! The outbox event of the usage export targets (SMA-1178). A Put and a Delete enqueue one event
//! in their transaction. A reseal sends none, because the old blob continues to open. The gateway
//! drops its cached target of the organization on it.

use chrono::{DateTime, Utc};
use paigasus_iam_core::{DomainEvent, EventType, IdGenerator};
use paigasus_kernel::Prn;
use serde_json::json;
use uuid::Uuid;

/// `iam.policy.usage_export.changed`: the target of `org` was written or removed. The payload
/// holds the organization only.
pub(crate) fn usage_export_changed(ids: &impl IdGenerator, corr: Uuid, actor: &Prn, org_prn: &Prn, org: Uuid, now: DateTime<Utc>) -> DomainEvent {
    DomainEvent {
        id: ids.new_event_id(),
        event_type: EventType::UsageExportChanged,
        schema_version: 1,
        aggregate_prn: org_prn.canonical(),
        actor_prn: Some(actor.canonical()),
        occurred_at: now,
        payload: json!({"org_id": org.to_string()}),
        correlation_id: Some(corr),
    }
}
