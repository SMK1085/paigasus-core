// SPDX-License-Identifier: Apache-2.0

//! The outbox event of the model registry (SMA-986, spec section 5.2). Each write enqueues one
//! event in its transaction, except a reseal. The gateway and the agent host drop their cached
//! routes of the organization on it.
//!
//! **A reseal sends no event** (SMA-994, spec section 5.4). The vendor key does not change, and
//! each gateway has both private keys during the reseal, so a cached old blob continues to open.
//! One event for each credential would empty the route caches again and again, and can cause 503
//! answers.

use chrono::{DateTime, Utc};
use paigasus_iam_core::{DomainEvent, EventType, IdGenerator};
use paigasus_kernel::Prn;
use serde_json::json;
use uuid::Uuid;

/// `iam.policy.models.changed`: the model registry of `org` was written. The payload holds the
/// organization only. No name, URL, secret or blob is in it.
pub(crate) fn models_changed(ids: &impl IdGenerator, corr: Uuid, actor: &Prn, org_prn: &Prn, org: Uuid, now: DateTime<Utc>) -> DomainEvent {
    DomainEvent {
        id: ids.new_event_id(),
        event_type: EventType::ModelsChanged,
        schema_version: 1,
        aggregate_prn: org_prn.canonical(),
        actor_prn: Some(actor.canonical()),
        occurred_at: now,
        payload: json!({"org_id": org.to_string()}),
        correlation_id: Some(corr),
    }
}
