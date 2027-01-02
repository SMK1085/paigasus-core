// SPDX-License-Identifier: Apache-2.0

//! The subscription on the route change events of the agent host (SMA-1175 § 7, § 8.9).
//!
//! It is a second core subscription on the client of the policy events. Each message is a hint: it
//! makes a change fast, and the change feed gives the same fact later. So no event drops or marks
//! entries on its own, and a lost one costs only time.
//!
//! - A message that reads as an event goes to the route cache.
//! - A message that does not, and a new subscription after the old one ended, ask for a pull. So do
//!   a connect, a reconnect and a slow-consumer event of this subscription (see `client`).
//!
//! Logs and metrics name the subject only. They never hold a payload, the URL or a credential.

use std::sync::Arc;

use futures::StreamExt;
use metrics::counter;
use paigasus_observability::names;
use serde_json::Value;
use tokio::sync::watch;
use uuid::Uuid;

use super::client::{NatsError, RESUBSCRIBE_DELAY, RouteSlot};
use crate::application::agent_routes::{RouteEventTarget, RouteNotice};

/// The subject of the events, and also their CloudEvents `type`.
pub const ROUTE_SUBJECT: &str = "agents.route.changed";
/// The CloudEvents `source` of the events.
const SOURCE: &str = "urn:paigasus:agents:routes";

/// The values of the label `result` of the route event counter.
const APPLIED: &str = "applied";
const IGNORED: &str = "ignored";
const INVALID: &str = "invalid";

/// The notice of one event, as the agent host writes it. `None` for anything else.
#[must_use]
pub fn notice_of(payload: &[u8]) -> Option<RouteNotice> {
    let event = paigasus_cloudevents::parse(payload).ok()?;
    if event.ty() != ROUTE_SUBJECT || event.source() != SOURCE {
        return None;
    }
    let data = event.data()?;
    let text = |field| data.get(field).and_then(Value::as_str);
    let number = |field, min| data.get(field).and_then(Value::as_i64).filter(|n| *n >= min);
    let epoch = text("epoch")?;
    Uuid::try_parse(epoch).ok()?;
    Some(RouteNotice {
        org: Uuid::try_parse(text("org_id")?).ok()?,
        epoch: epoch.to_owned(),
        seq: number("seq", 1)?,
        route_seq: number("route_seq", 0)?,
    })
}

fn on_message(payload: &[u8], target: &dyn RouteEventTarget) {
    let result = match notice_of(payload) {
        Some(notice) if target.notice(&notice) => APPLIED,
        Some(_) => IGNORED,
        None => {
            // The event can be of a change, so read the feed.
            target.request_pull();
            tracing::warn!(subject = ROUTE_SUBJECT, "a route change event could not be read; a read of the route changes is asked for");
            INVALID
        }
    };
    counter!(names::GATEWAY_AGENT_ROUTE_EVENTS_TOTAL, "result" => result).increment(1);
}

/// The subscription on [`ROUTE_SUBJECT`].
pub struct RouteEvents {
    client: async_nats::Client,
    subscriber: async_nats::Subscriber,
    slot: RouteSlot,
}

impl RouteEvents {
    /// Subscribe on the client that was built with `slot`.
    pub(super) async fn subscribe(client: async_nats::Client, slot: RouteSlot) -> Result<Self, NatsError> {
        for result in [APPLIED, IGNORED, INVALID] {
            counter!(names::GATEWAY_AGENT_ROUTE_EVENTS_TOTAL, "result" => result).increment(0);
        }
        let subscriber = client.subscribe(ROUTE_SUBJECT).await.map_err(NatsError::SubscribeRoutes)?;
        slot.hold(&subscriber);
        tracing::info!(subject = ROUTE_SUBJECT, "the route change NATS subscription is set up");
        Ok(Self { client, subscriber, slot })
    }

    /// The client, for tests (`flush`).
    pub fn client(&self) -> &async_nats::Client {
        &self.client
    }

    /// Unsubscribe while the client stays open, for tests.
    ///
    /// # Errors
    ///
    /// [`async_nats::UnsubscribeError`] when the client is closed.
    #[doc(hidden)]
    pub async fn end_subscription(&mut self) -> Result<(), async_nats::UnsubscribeError> {
        self.subscriber.unsubscribe().await
    }

    /// Hand each event to the route cache until `shutdown` changes (or its sender is dropped).
    ///
    /// When the subscription ends, the loop subscribes again after `RESUBSCRIBE_DELAY`, as
    /// [`super::PolicyEvents::run`] does, and asks for a pull. When the client is closed, the pull
    /// each 30 s is the only way to learn of a change, and the loop waits for `shutdown`.
    ///
    /// # Errors
    ///
    /// None today; the `Result` is the shape of a server task in the composition root.
    pub async fn run(self, mut shutdown: watch::Receiver<()>) -> anyhow::Result<()> {
        let RouteEvents { client, mut subscriber, slot } = self;
        let target: &Arc<dyn RouteEventTarget> = &slot.target;
        loop {
            tokio::select! {
                _ = shutdown.changed() => return Ok(()),
                msg = subscriber.next() => match msg {
                    Some(msg) => on_message(&msg.payload, target.as_ref()),
                    None => {
                        tracing::error!(subject = ROUTE_SUBJECT, "the route change NATS subscription ended; subscribing again");
                        tokio::select! {
                            _ = shutdown.changed() => return Ok(()),
                            () = tokio::time::sleep(RESUBSCRIBE_DELAY) => {}
                        }
                        match client.subscribe(ROUTE_SUBJECT).await {
                            Ok(s) => {
                                subscriber = s;
                                slot.hold(&subscriber);
                                target.request_pull();
                                tracing::info!(subject = ROUTE_SUBJECT, "the route change NATS subscription is set up again");
                            }
                            Err(e) => {
                                tracing::error!(
                                    subject = ROUTE_SUBJECT,
                                    "the route change NATS subscribe failed ({e}); the client is closed, so only the pull finds changes until shutdown"
                                );
                                let _ = shutdown.changed().await;
                                return Ok(());
                            }
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use paigasus_logging::test_support::capture_logs;
    use uuid::Uuid;

    use super::*;

    const ORG: &str = "00000000-0000-0000-0000-000000000500";
    const EPOCH: &str = "00000000-0000-0000-0000-00000000000e";
    /// A text that a payload holds and that no log line may hold.
    const MARKER: &str = "PAYLOAD-MARKER";

    #[derive(Default)]
    pub(crate) struct Recording {
        pub notices: Mutex<Vec<RouteNotice>>,
        pub pulls: Mutex<usize>,
        /// What `notice` answers.
        pub applies: bool,
    }

    impl Recording {
        fn pulls(&self) -> usize {
            *self.pulls.lock().expect("pulls")
        }

        fn notices(&self) -> Vec<RouteNotice> {
            self.notices.lock().expect("notices").clone()
        }
    }

    impl RouteEventTarget for Recording {
        fn notice(&self, notice: &RouteNotice) -> bool {
            self.notices.lock().expect("notices").push(notice.clone());
            self.applies
        }

        fn request_pull(&self) {
            *self.pulls.lock().expect("pulls") += 1;
        }
    }

    fn envelope(ty: &str, source: &str, data: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"specversion": "1.0", "id": format!("{EPOCH}:7"), "source": source, "type": ty, "data": data})).expect("json")
    }

    fn event(data: serde_json::Value) -> Vec<u8> {
        envelope("agents.route.changed", "urn:paigasus:agents:routes", data)
    }

    fn data() -> serde_json::Value {
        serde_json::json!({"org_id": ORG, "epoch": EPOCH, "seq": 7, "route_seq": 0, "extra": MARKER})
    }

    fn with(field: &str, value: serde_json::Value) -> Vec<u8> {
        let mut data = data();
        data[field] = value;
        event(data)
    }

    fn without(field: &str) -> Vec<u8> {
        let mut data = data();
        data.as_object_mut().expect("an object").remove(field);
        event(data)
    }

    fn bad_payloads() -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("not JSON", MARKER.as_bytes().to_vec()),
            ("no envelope", serde_json::to_vec(&data()).expect("json")),
            ("another type", envelope("agents.route.other", "urn:paigasus:agents:routes", data())),
            ("another source", envelope("agents.route.changed", "urn:paigasus:other", data())),
            ("data is a string", event(serde_json::json!(MARKER))),
            ("no data", event(serde_json::Value::Null)),
            ("org_id is no UUID", with("org_id", serde_json::json!(MARKER))),
            ("epoch is no UUID", with("epoch", serde_json::json!(MARKER))),
            ("no org_id", without("org_id")),
            ("no epoch", without("epoch")),
            ("no seq", without("seq")),
            ("seq is 0", with("seq", serde_json::json!(0))),
            ("seq is a string", with("seq", serde_json::json!("7"))),
            ("no route_seq", without("route_seq")),
            ("route_seq is below 0", with("route_seq", serde_json::json!(-1))),
        ]
    }

    /// The `result` label and the value of each series of the event counter since the last call.
    fn counts(snapshotter: &Snapshotter) -> Vec<(String, u64)> {
        let mut counts: Vec<_> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(key, ..)| key.key().name() == "gateway_agent_route_events_total")
            .map(|(key, _, _, value)| {
                let result = key.key().labels().find(|l| l.key() == "result").expect("a result").value().to_owned();
                let DebugValue::Counter(value) = value else { panic!("not a counter") };
                (result, value)
            })
            .filter(|(_, value)| *value > 0)
            .collect();
        counts.sort();
        counts
    }

    #[test]
    fn notice_of_reads_the_four_fields() {
        let notice = notice_of(&event(data())).expect("a notice");
        assert_eq!(
            notice,
            RouteNotice {
                org: Uuid::from_u128(0x500),
                epoch: EPOCH.to_owned(),
                seq: 7,
                route_seq: 0,
            }
        );
    }

    #[test]
    fn a_bad_payload_gives_no_notice() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let (logs, _guard) = capture_logs();
        let target = Recording::default();
        metrics::with_local_recorder(&recorder, || {
            for (i, (what, payload)) in bad_payloads().into_iter().enumerate() {
                assert_eq!(notice_of(&payload), None, "{what}");
                on_message(&payload, &target);
                assert_eq!(target.pulls(), i + 1, "{what}: one pull");
                assert_eq!(counts(&snapshotter), [("invalid".to_owned(), 1)], "{what}");
            }
        });
        assert!(target.notices().is_empty());
        let text = logs.text();
        assert!(text.contains("agents.route.changed"), "the lines are captured: {text}");
        assert!(!text.contains(MARKER), "a log line holds the payload: {text}");
    }

    #[test]
    fn a_good_event_counts_applied_or_ignored_and_asks_for_no_pull() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            for (applies, result) in [(true, "applied"), (false, "ignored")] {
                let target = Recording { applies, ..Recording::default() };
                on_message(&event(data()), &target);
                assert_eq!(target.notices().len(), 1);
                assert_eq!(target.pulls(), 0);
                assert_eq!(counts(&snapshotter), [(result.to_owned(), 1)]);
            }
        });
    }

    /// The client runs on the current thread and never connects, so no event of a server arrives.
    #[tokio::test(start_paused = true)]
    async fn a_connect_a_reconnect_and_a_new_subscription_ask_for_one_pull_and_mark_nothing() {
        let target = Arc::new(Recording::default());
        let cfg = crate::config::ToolPolicyNatsConfig {
            url: secrecy::SecretString::from("nats://127.0.0.1:1".to_owned()),
            creds_file: None,
            ca_file: None,
        };
        let policy = Arc::new(Ignore);
        let (_policy_events, route_events) = crate::adapters::nats::connect_iam_events(&cfg, policy, Some(Arc::clone(&target) as Arc<dyn RouteEventTarget>))
            .await
            .expect("a broker that is down is no error");
        let mut route_events = route_events.expect("a route subscription");

        route_events.end_subscription().await.expect("unsubscribe");
        let (stop, stopped) = tokio::sync::watch::channel(());
        let task = tokio::spawn(route_events.run(stopped));
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(target.pulls(), 1, "a new subscription asks for one pull");
        assert!(target.notices().is_empty());
        stop.send(()).expect("the task listens");
        task.await.expect("join").expect("ok");
    }

    struct Ignore;

    impl crate::application::tool_policy::Invalidate for Ignore {
        fn invalidate_all(&self) {}
    }
}
