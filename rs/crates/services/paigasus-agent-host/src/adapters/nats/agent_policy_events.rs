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

/// Log a server error of the NATS connection. The connection of the host uses this as its event
/// callback. A server that refuses the subscription answers with `Permissions Violation` after the
/// client has queued the SUB, so this is the only place where the refusal shows.
pub fn log_server_event(event: &async_nats::Event) {
    let async_nats::Event::ServerError(error) = event else { return };
    let text = error.to_string();
    if text.to_ascii_lowercase().contains("permissions violation") && text.contains(AGENT_POLICY_SUBJECT) {
        tracing::error!(
            subject = AGENT_POLICY_SUBJECT,
            %error,
            "the server refused the agent policy subscription; the identity has no grant for the subject, and policy changes take effect only by the cache refresh"
        );
    } else {
        tracing::warn!(%error, "the NATS server reported an error");
    }
}

/// Subscribe to [`AGENT_POLICY_SUBJECT`] and wait until the client has written the SUB to the
/// server.
///
/// `Client::subscribe` only queues the SUB. The flush returns after the client wrote it to the
/// socket. It does not wait for an answer of the server, so a refusal reaches the event callback
/// a little later. While the connection is down the flush waits for the reconnect.
///
/// # Errors
///
/// The subscribe or the flush failed.
pub async fn subscribe_confirmed(client: &async_nats::Client) -> Result<async_nats::Subscriber, String> {
    let subscriber = client.subscribe(AGENT_POLICY_SUBJECT).await.map_err(|e| e.to_string())?;
    client.flush().await.map_err(|e| e.to_string())?;
    Ok(subscriber)
}

/// How long the flush after the subscribe may take. A longer wait is treated as a failed
/// subscription: the loop logs it and tries again. The cache refresh (30 s) still applies.
const SUBSCRIBE_FLUSH_BUDGET: Duration = Duration::from_secs(5);

/// [`subscribe_confirmed`], bounded by `budget` and by `shutdown`. `None` means that the shutdown
/// came first. While the connection is down the flush waits for a reconnect, so without this bound
/// a shutdown would wait for NATS.
async fn subscribe_bounded(client: &async_nats::Client, shutdown: &CancellationToken, budget: Duration) -> Option<Result<async_nats::Subscriber, String>> {
    tokio::select! {
        () = shutdown.cancelled() => None,
        result = tokio::time::timeout(budget, subscribe_confirmed(client)) => Some(result.unwrap_or_else(|_| Err(format!("the flush did not end within {budget:?}")))),
    }
}

/// Run the subscription until `shutdown`. Each event drops its org. Each new subscription drops
/// every entry first. The client resubscribes by itself after a reconnect, so the cache refresh
/// (30 s) covers an event that was lost while the connection was down. This loop only starts the
/// subscription again if it ended or could not start.
pub async fn run_invalidation(client: async_nats::Client, source: Arc<CachedAgentPolicySource>, shutdown: CancellationToken) {
    loop {
        let Some(subscribed) = subscribe_bounded(&client, &shutdown, SUBSCRIBE_FLUSH_BUDGET).await else {
            return;
        };
        match subscribed {
            Ok(mut subscriber) => {
                source.invalidate_all();
                // The SUB is written, but the server has not answered. A refusal shows later as an error
                // from the event callback. The line says "requested": it does not claim delivery.
                tracing::info!(subject = AGENT_POLICY_SUBJECT, "the agent policy subscription is requested");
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

    /// A NATS server that speaks just enough protocol: it answers each PING and, when `refuse`
    /// is set, answers each SUB with the `Permissions Violation` error of a server that does not
    /// grant the subject. A real server sends it after the SUB, with no answer to the SUB itself.
    async fn fake_server(refuse: bool) -> std::net::SocketAddr {
        fake_server_with(refuse, false).await
    }

    /// With `stall`, the server drops the connection after the handshake and accepts no new one. The
    /// client then waits for a reconnect, and a flush does not end.
    async fn fake_server_with(refuse: bool, stall: bool) -> std::net::SocketAddr {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else { return };
            let (read, mut write) = stream.into_split();
            let info = format!(
                "INFO {{\"server_id\":\"fake\",\"version\":\"2.10.0\",\"host\":\"127.0.0.1\",\"port\":{},\"max_payload\":1048576,\"proto\":1,\"headers\":true}}\r\n",
                addr.port()
            );
            if write.write_all(info.as_bytes()).await.is_err() {
                return;
            }
            let mut lines = BufReader::new(read).lines();
            let mut pings = 0;
            while let Ok(Some(line)) = lines.next_line().await {
                let answer = if line.starts_with("PING") {
                    pings += 1;
                    "PONG\r\n".to_owned()
                } else if refuse && line.starts_with("SUB ") {
                    format!("-ERR 'Permissions Violation for Subscription to \"{AGENT_POLICY_SUBJECT}\"'\r\n")
                } else {
                    continue;
                };
                if write.write_all(answer.as_bytes()).await.is_err() {
                    return;
                }
                if stall && pings == 1 {
                    // Drop the connection and the listener: the client cannot reconnect.
                    return;
                }
            }
        });
        addr
    }

    async fn connect(addr: std::net::SocketAddr) -> async_nats::Client {
        async_nats::ConnectOptions::new()
            .event_callback(|event| async move { log_server_event(&event) })
            .connect(addr.to_string())
            .await
            .expect("connect to the fake server")
    }

    /// SMA-793 sweep, item 2: a subscription that the server refuses shows as an error in the
    /// log. The old code logged "set up" at once for a subscription that never got a message.
    #[tokio::test]
    async fn a_refused_subscription_is_logged_as_an_error() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
        let client = connect(fake_server(true).await).await;
        let _subscriber = subscribe_confirmed(&client).await.expect("the client accepts the SUB locally");
        // The client hands the event to its callback task, so the log line can follow the flush by
        // a few polls of the runtime.
        let wait = async {
            while !logs.text().contains("refused") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), wait).await;
        let text = logs.text();
        assert!(text.contains(AGENT_POLICY_SUBJECT) && text.contains("refused"), "{text}");
    }

    /// Review M4: the consumer client of production logs the refusal too. The test connects with
    /// the connect options of `connect_and_check`, so it fails if their event callback is removed.
    #[tokio::test]
    async fn the_consumer_client_logs_a_refused_subscription() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
        let opts = crate::adapters::nats::consumer::consumer_connect_options(async_nats::ConnectOptions::new());
        let client = opts.connect(fake_server(true).await.to_string()).await.expect("connect to the fake server");
        let _subscriber = subscribe_confirmed(&client).await.expect("the client accepts the SUB locally");
        let wait = async {
            while !logs.text().contains("refused") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), wait).await;
        let text = logs.text();
        assert!(text.contains(AGENT_POLICY_SUBJECT) && text.contains("refused"), "{text}");
    }

    /// The control: the same wait as above, at WARN level, and the log stays empty.
    #[tokio::test]
    async fn an_accepted_subscription_logs_no_error() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
        let client = connect(fake_server(false).await).await;
        let _subscriber = subscribe_confirmed(&client).await.expect("subscribe");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(logs.text().is_empty(), "{}", logs.text());
    }

    /// Review I2: a flush that never ends (NATS down) does not hold a shutdown.
    #[tokio::test]
    async fn a_shutdown_during_a_stalled_flush_returns_at_once() {
        let client = connect(fake_server_with(false, true).await).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let shutdown = CancellationToken::new();
        let cancel = shutdown.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        });
        let got = tokio::time::timeout(Duration::from_secs(2), subscribe_bounded(&client, &shutdown, Duration::from_secs(30)))
            .await
            .expect("the shutdown ends the wait");
        assert!(got.is_none(), "the shutdown came first");
    }

    /// A flush that does not end within the budget is an error, so the loop logs it and tries again.
    #[tokio::test]
    async fn a_stalled_flush_times_out_as_an_error() {
        let client = connect(fake_server_with(false, true).await).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let got = tokio::time::timeout(Duration::from_secs(2), subscribe_bounded(&client, &CancellationToken::new(), Duration::from_millis(100)))
            .await
            .expect("the budget ends the wait");
        assert!(matches!(got, Some(Err(_))), "{:?}", got.map(|r| r.map(|_| ())));
    }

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
