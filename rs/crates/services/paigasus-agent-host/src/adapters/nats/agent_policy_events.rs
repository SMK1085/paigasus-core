// SPDX-License-Identifier: Apache-2.0

//! The invalidation of the agent policy cache (SMA-793, spec §5.13).
//!
//! The host opens a core subscription on [`AGENT_POLICY_SUBJECT`]. IAM writes the event
//! `iam.agent_policy.set_published` with its outbox. The relay wraps the payload in a CloudEvents
//! envelope, and the org is at `data.org_id`. Each event drops the cache entry of that org.
//!
//! The host reads these events and cannot publish them. A lost event is not a risk for the check:
//! the cache refreshes after 30 s and an entry older than 300 s is never used.
//!
//! A message that does not parse drops nothing. It is logged, and the cache stays. Logs name the
//! subject only, never the payload.

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::adapters::permissions::policy_source::CachedAgentPolicySource;

/// The subject that the `agent-host-consumer` identity subscribes to for policy events.
pub const AGENT_POLICY_SUBJECT: &str = "iam.agent_policy.>";

/// How long the loop waits before it subscribes again.
const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(5);

/// What one event means for the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalidation {
    /// Drop the entry of this org.
    Org(Uuid),
    /// The payload has no usable org. The cache stays.
    Nothing,
}

/// Read the org of an event. The payload is the CloudEvents envelope of IAM.
#[must_use]
pub fn orgs_to_drop(payload: &[u8]) -> Invalidation {
    let Ok(event) = paigasus_cloudevents::parse(payload) else {
        return Invalidation::Nothing;
    };
    event
        .data()
        .and_then(|data| data.get("org_id"))
        .and_then(serde_json::Value::as_str)
        .and_then(|org| Uuid::parse_str(org).ok())
        .map_or(Invalidation::Nothing, Invalidation::Org)
}

/// Run the subscription until `shutdown`. Each event drops its org. Each new subscription drops
/// every entry first. The client resubscribes by itself after a reconnect, so the cache refresh
/// (30 s) covers an event that was lost while the connection was down. This loop only starts the
/// subscription again if it ended or could not start.
pub async fn run_invalidation(client: async_nats::Client, source: Arc<CachedAgentPolicySource>, shutdown: CancellationToken) {
    loop {
        match client.subscribe(AGENT_POLICY_SUBJECT).await {
            Ok(mut subscriber) => {
                source.invalidate_all();
                tracing::info!(subject = AGENT_POLICY_SUBJECT, "the agent policy subscription is set up");
                loop {
                    tokio::select! {
                        () = shutdown.cancelled() => return,
                        message = subscriber.next() => match message {
                            Some(message) => match orgs_to_drop(&message.payload) {
                                Invalidation::Org(org) => source.invalidate(org),
                                Invalidation::Nothing => tracing::warn!(subject = AGENT_POLICY_SUBJECT, "an agent policy event has no usable org; the cache stays"),
                            },
                            None => {
                                tracing::warn!(subject = AGENT_POLICY_SUBJECT, "the agent policy subscription ended");
                                break;
                            }
                        },
                    }
                }
            }
            Err(error) => tracing::error!(subject = AGENT_POLICY_SUBJECT, %error, "the agent policy subscription failed"),
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(RESUBSCRIBE_DELAY) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An envelope as the IAM outbox builds it (`CloudEvent::from_domain_event`, with the
    /// payload of `agent_set_published`).
    fn envelope(data: &serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "specversion": "1.0",
            "id": "0190a1e5-0000-7000-8000-000000000001",
            "source": "iam",
            "type": "iam.agent_policy.set_published",
            "subject": "prn:pgs:iam:::organization/00000000-0000-0000-0000-000000000007",
            "time": "2026-12-05T10:00:00.000000Z",
            "datacontenttype": "application/json",
            "schemaversion": 1,
            "data": data,
        }))
        .unwrap()
    }

    #[test]
    fn an_event_names_the_org_at_data_org_id() {
        let org = Uuid::from_u128(7);
        let payload = envelope(&serde_json::json!({"org_id": org.to_string(), "version": 3}));
        assert_eq!(orgs_to_drop(&payload), Invalidation::Org(org));
    }

    #[test]
    fn a_payload_that_does_not_parse_drops_nothing() {
        let org = Uuid::from_u128(7);
        let bare = serde_json::to_vec(&serde_json::json!({"org_id": org.to_string()})).unwrap();
        for payload in [
            b"not json".as_slice(),
            b"{}".as_slice(),
            b"".as_slice(),
            bare.as_slice(),
            envelope(&serde_json::json!({"org_id": "not-a-uuid"})).as_slice(),
            envelope(&serde_json::json!({"version": 3})).as_slice(),
            envelope(&serde_json::json!({"org_id": 7})).as_slice(),
        ] {
            assert_eq!(orgs_to_drop(payload), Invalidation::Nothing, "{}", String::from_utf8_lossy(payload));
        }
    }
}
