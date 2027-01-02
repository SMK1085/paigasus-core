// SPDX-License-Identifier: Apache-2.0

//! The hint that the routes of an organization changed (SMA-1175 spec 7): one core NATS message
//! after each committed write, on [`ROUTE_CHANGED_SUBJECT`].
//!
//! **Best effort.** A write only puts the stamp in a bounded queue, and one task publishes. So a
//! NATS outage never slows and never fails a write. A full queue drops the event. A lost event is no
//! risk: the gateway finds the change at its next pull. No stream stores the subject.
//!
//! `published` means "handed to the NATS client". A publish that the server refuses shows only in
//! the server error log of the connection. Logs never hold the URL or the payload.

use std::sync::Arc;

use jiff::Timestamp;
use paigasus_agent_host_core::external_agent::RouteStamp;
use paigasus_agent_host_core::ports::RouteEventSink;
use paigasus_cloudevents::CloudEvent;
use paigasus_observability::names;
use tokio::sync::{mpsc, watch};

/// The subject of the event, and also its CloudEvents `type`.
pub const ROUTE_CHANGED_SUBJECT: &str = "agents.route.changed";
/// The CloudEvents `source` of the event.
const SOURCE: &str = "urn:paigasus:agents:routes";
/// The most events that wait for the publisher.
const QUEUE: usize = 1024;

/// The values of the label `result` of the route event counter.
const PUBLISHED: &str = "published";
const DROPPED: &str = "dropped";
const OFF: &str = "off";

fn count(result: &'static str) {
    metrics::counter!(names::AGENT_HOST_AGENT_ROUTE_EVENTS_TOTAL, "result" => result).increment(1);
}

/// Make each series of the route event counter at 0, so that `increase()` sees the first event.
pub fn prime_route_event_metrics() {
    for result in [PUBLISHED, DROPPED, OFF] {
        metrics::counter!(names::AGENT_HOST_AGENT_ROUTE_EVENTS_TOTAL, "result" => result).increment(0);
    }
}

/// The event of one change. The `id` is the change number in its epoch, and `data` holds no route.
#[must_use]
pub fn route_changed_event(stamp: &RouteStamp) -> CloudEvent {
    let id = format!("{}:{}", stamp.epoch, stamp.seq);
    CloudEvent::new_text_id(&id, SOURCE, ROUTE_CHANGED_SUBJECT, Timestamp::now())
        .expect("a UUID with a number, and two constants, are valid CloudEvents text")
        .with_data(serde_json::json!({
            "org_id": stamp.org,
            "epoch": stamp.epoch,
            "seq": stamp.seq,
            "route_seq": stamp.route_seq,
        }))
}

/// The sink of a host with no `[nats]` section. It publishes nothing.
pub struct NoRouteEvents;

impl RouteEventSink for NoRouteEvents {
    fn route_changed(&self, _stamp: &RouteStamp) {
        count(OFF);
    }
}

/// The sink of a host with a `[nats]` section.
pub struct NatsRouteEvents {
    queue: mpsc::Sender<RouteStamp>,
}

/// The sink and the receiver that its publisher reads.
fn queue() -> (NatsRouteEvents, mpsc::Receiver<RouteStamp>) {
    let (tx, rx) = mpsc::channel(QUEUE);
    (NatsRouteEvents { queue: tx }, rx)
}

impl NatsRouteEvents {
    /// Start the publisher task on `client`, and return its sink. The task ends when `shutdown`
    /// fires, also while a publish waits for the server. An event that arrives after that is
    /// dropped.
    #[must_use]
    pub fn spawn(client: async_nats::Client, mut shutdown: watch::Receiver<()>) -> Arc<dyn RouteEventSink> {
        let (sink, events) = queue();
        tokio::spawn(async move {
            tokio::select! {
                // The queue goes first, so that the events of the last writes still go out.
                biased;
                () = publish(client, events) => {}
                _ = shutdown.changed() => {}
            }
        });
        Arc::new(sink)
    }
}

async fn publish(client: async_nats::Client, mut events: mpsc::Receiver<RouteStamp>) {
    while let Some(stamp) = events.recv().await {
        let payload = route_changed_event(&stamp).to_bytes();
        match client.publish(ROUTE_CHANGED_SUBJECT, payload.into()).await {
            Ok(()) => count(PUBLISHED),
            Err(_) => {
                count(DROPPED);
                tracing::warn!(org = %stamp.org, "a route change event could not be handed to the NATS client; it is dropped");
            }
        }
    }
}

impl RouteEventSink for NatsRouteEvents {
    fn route_changed(&self, stamp: &RouteStamp) {
        if self.queue.try_send(*stamp).is_err() {
            count(DROPPED);
            tracing::warn!(org = %stamp.org, "the queue of the route change events is full or closed; the event is dropped");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use uuid::Uuid;

    use super::*;

    fn stamp(seq: i64) -> RouteStamp {
        RouteStamp {
            org: Uuid::from_u128(0x500),
            epoch: Uuid::from_u128(0xe),
            seq,
            route_seq: 0,
        }
    }

    #[test]
    fn the_event_has_the_type_the_source_and_the_four_fields() {
        let event = route_changed_event(&stamp(7));
        let parsed = paigasus_cloudevents::parse(&event.to_bytes()).expect("a CloudEvent");
        assert_eq!(parsed.ty(), "agents.route.changed");
        assert_eq!(parsed.source(), "urn:paigasus:agents:routes");
        assert_eq!(parsed.id(), "00000000-0000-0000-0000-00000000000e:7");
        assert_eq!(
            parsed.data(),
            Some(&serde_json::json!({
                "org_id": "00000000-0000-0000-0000-000000000500",
                "epoch": "00000000-0000-0000-0000-00000000000e",
                "seq": 7,
                "route_seq": 0,
            }))
        );
    }

    #[test]
    fn a_full_queue_drops_and_counts_and_does_not_block() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let started = std::time::Instant::now();
        // Nothing reads the receiver: a publisher that never reads.
        let (sink, _publisher) = queue();
        metrics::with_local_recorder(&recorder, || {
            for seq in 0..=QUEUE as i64 {
                sink.route_changed(&stamp(seq));
            }
        });
        assert!(started.elapsed() < Duration::from_secs(5), "the sink waited");
        assert_eq!(counts(snapshotter), [("dropped".to_owned(), 1)]);
    }

    #[test]
    fn a_host_with_no_nats_counts_off() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || NoRouteEvents.route_changed(&stamp(1)));
        assert_eq!(counts(snapshotter), [("off".to_owned(), 1)]);
    }

    /// The `result` label and the value of each series of the route event counter.
    fn counts(snapshotter: metrics_util::debugging::Snapshotter) -> Vec<(String, u64)> {
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(key, _, _, value)| {
                let key = key.key();
                assert_eq!(key.name(), "agent_host_agent_route_events_total");
                let result = key.labels().find(|l| l.key() == "result").expect("a result").value().to_owned();
                let DebugValue::Counter(value) = value else { panic!("not a counter") };
                (result, value)
            })
            .collect()
    }
}
