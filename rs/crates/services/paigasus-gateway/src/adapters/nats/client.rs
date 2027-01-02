// SPDX-License-Identifier: Apache-2.0

//! The connection of the gateway event subscriptions, its event callback, and the loop that each
//! subscription runs.
//!
//! The client has one callback for both subscriptions. A connection event concerns both of them. A
//! slow-consumer event names one subscription, so the callback reads its id: a burst of route events
//! must not clear the policy caches, and a slow policy subscription must not ask for a route pull
//! (SMA-1175 § 8.9).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures::StreamExt;
use metrics::{counter, gauge};
use paigasus_observability::names;
use secrecy::ExposeSecret;
use tokio::sync::watch;

use super::policy_events::POLICY_SUBJECT;
use super::route_events::ROUTE_SUBJECT;
use crate::application::agent_routes::RouteEventTarget;
use crate::application::tool_policy::Invalidate;
use crate::config::ToolPolicyNatsConfig;

/// The inbox prefix of `gateway-consumer` (`ops/nats/permissions.md` § 7). Another prefix does not
/// fail at connect: every request on it would time out.
pub const INBOX_PREFIX: &str = "_INBOX_GW";
/// The client name the broker shows for this connection.
const CLIENT_NAME: &str = "paigasus-gateway-tool-policy";
/// How long a subscription loop waits before it subscribes again after its subscription ended.
const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(5);

/// Why a subscription could not start. The `Display` texts never hold the URL.
#[derive(Debug, thiserror::Error)]
pub enum NatsError {
    /// The creds file could not be read.
    #[error("tool_policy.nats.creds_file {path} could not be read")]
    Credentials {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// The creds file is not a creds file or a bare nkey seed.
    #[error("tool_policy.nats.creds_file {path} could not be parsed")]
    CredentialsParse {
        path: String,
        #[source]
        source: paigasus_nats_creds::CredsError,
    },
    /// The client could not be built. Only the error kind is kept: the source of an address error
    /// can quote the URL, which can hold credentials.
    #[error("tool_policy.nats connect failed: {0}")]
    Connect(async_nats::ConnectErrorKind),
    /// The subscription on the policy events could not be sent to the client.
    #[error("tool_policy.nats subscribe to {POLICY_SUBJECT} failed")]
    Subscribe(#[source] async_nats::SubscribeError),
    /// The subscription on the route events could not be sent to the client.
    #[error("iam_events.nats subscribe to {ROUTE_SUBJECT} failed")]
    SubscribeRoutes(#[source] async_nats::SubscribeError),
}

/// What the event callback and the route subscription share.
#[derive(Clone)]
pub(super) struct RouteSlot {
    pub(super) target: Arc<dyn RouteEventTarget>,
    /// The id of the route subscription. 0 before the first one: the client gives 0 to no subscriber.
    sid: Arc<AtomicU64>,
}

impl RouteSlot {
    pub(super) fn new(target: Arc<dyn RouteEventTarget>) -> Self {
        Self { target, sid: Arc::default() }
    }

    /// Keep the id of the subscription that is now the route subscription.
    pub(super) fn hold(&self, subscriber: &async_nats::Subscriber) {
        match sid_of(subscriber) {
            Some(sid) => self.sid.store(sid, Ordering::Relaxed),
            // Its slow-consumer events then clear the policy caches. The pull each 30 s still finds
            // the changes.
            None => tracing::error!(subject = ROUTE_SUBJECT, "the id of the NATS subscription could not be read"),
        }
    }
}

/// The id that `Event::SlowConsumer` uses for `subscriber`. async-nats 0.53 has no accessor, so this
/// reads the `Debug` text. A test fails when a new release changes that text.
fn sid_of(subscriber: &async_nats::Subscriber) -> Option<u64> {
    format!("{subscriber:?}").strip_prefix("Subscriber { sid: ")?.split(',').next()?.parse().ok()
}

/// Build the client, with the event callback for `policy` and `routes`.
///
/// The creds file is read and parsed once here, so a missing or bad file is a boot error that
/// names the path. Then the callback re-reads it on every connect attempt (SMA-493 D8), so a
/// rotation takes effect on the next reconnect. An optional `ca_file` REPLACES the system trust
/// store (`add_root_certificates`), as `outbox.publisher.root_ca_bundle` does in IAM. async-nats 0.53 makes `add_root_certificates`
/// imply `require_tls(true)`, so config validation refuses a `ca_file` with a plain `nats://` url.
///
/// Reconnect backoff (§ 8, the builder's choice): the async-nats 0.51 defaults. That is no limit
/// on reconnects (`max_reconnects(None)`), a delay of 0 for the first attempt and then
/// `2^(n-1)` ms capped at 4 s, and a 5 s connection timeout per attempt. A replica that cannot
/// reach NATS keeps trying, and its refresh loops keep the caches current.
pub(super) async fn connect_client(cfg: &ToolPolicyNatsConfig, policy: Arc<dyn Invalidate>, routes: Option<RouteSlot>) -> Result<async_nats::Client, NatsError> {
    let mut opts = match &cfg.creds_file {
        Some(path) => {
            let raw = tokio::fs::read_to_string(path).await.map_err(|source| NatsError::Credentials { path: path.clone(), source })?;
            paigasus_nats_creds::parse_credentials(&raw).map_err(|source| NatsError::CredentialsParse { path: path.clone(), source })?;
            let path = path.clone();
            async_nats::ConnectOptions::with_auth_callback(move |nonce| {
                let path = path.clone();
                async move { paigasus_nats_creds::auth_from_credentials(&path, &nonce).await }
            })
        }
        None => async_nats::ConnectOptions::new(),
    };
    opts = opts.name(CLIENT_NAME).custom_inbox_prefix(INBOX_PREFIX).retry_on_initial_connect().max_reconnects(None);
    if let Some(ca) = &cfg.ca_file {
        opts = opts.add_root_certificates(PathBuf::from(ca));
    }

    gauge!(names::GATEWAY_TOOL_POLICY_NATS_CONNECTED).set(0.0);
    opts = opts.event_callback(move |event| {
        let policy = Arc::clone(&policy);
        let routes = routes.clone();
        async move { handle_event(&event, policy.as_ref(), routes.as_ref()) }
    });

    opts.connect(cfg.url.expose_secret()).await.map_err(|e| NatsError::Connect(e.kind()))
}

/// A connection event: a connect invalidates and asks for a route pull (messages may have been
/// missed), and sets the gauge.
fn handle_event(event: &async_nats::Event, policy: &dyn Invalidate, routes: Option<&RouteSlot>) {
    match event {
        async_nats::Event::Connected => {
            gauge!(names::GATEWAY_TOOL_POLICY_NATS_CONNECTED).set(1.0);
            policy.invalidate_all();
            counter!(names::GATEWAY_TOOL_POLICY_NATS_INVALIDATIONS_TOTAL, "cause" => "connect").increment(1);
            tracing::info!("tool-policy NATS connected; the policy cache is invalidated");
            if let Some(routes) = routes {
                routes.target.request_pull();
            }
        }
        async_nats::Event::Disconnected | async_nats::Event::Closed => {
            gauge!(names::GATEWAY_TOOL_POLICY_NATS_CONNECTED).set(0.0);
            tracing::warn!(event = %event, "tool-policy NATS connection event; the cache refresh is the backstop");
        }
        // The client dropped messages for one subscription. For the route events, a pull finds them.
        // For all other ids, a dropped message can be a policy event, so the cache is invalidated.
        async_nats::Event::SlowConsumer(sid) => match routes.filter(|r| r.sid.load(Ordering::Relaxed) == *sid) {
            Some(routes) => {
                routes.target.request_pull();
                tracing::warn!(event = %event, subject = ROUTE_SUBJECT, "NATS slow consumer; a read of the route changes is asked for");
            }
            None => {
                policy.invalidate_all();
                counter!(names::GATEWAY_TOOL_POLICY_NATS_INVALIDATIONS_TOTAL, "cause" => "slow_consumer").increment(1);
                tracing::warn!(event = %event, "tool-policy NATS slow consumer; the policy cache is invalidated");
            }
        },
        // A permission violation names the subject, and nothing else.
        async_nats::Event::ServerError(e) => tracing::error!("tool-policy NATS server error: {e}"),
        async_nats::Event::ClientError(e) => tracing::error!("tool-policy NATS client error: {e}"),
        _ => tracing::info!(event = %event, "tool-policy NATS connection event"),
    }
}

/// What one subscription of the client does at each step of [`Subscription::run`]. Each handler writes
/// its own log lines and counts its own metrics. No line may hold a payload.
pub(super) trait SubscriptionHandler: Send + Sync {
    /// The subject of the subscription: a valid constant.
    const SUBJECT: &'static str;

    /// A message arrived.
    fn on_message(&self, message: &async_nats::Message);

    /// The subscription ended. The loop subscribes again after [`RESUBSCRIBE_DELAY`].
    fn on_end(&self);

    /// `subscriber` is the new subscription. Messages may have been missed in the gap.
    fn on_resubscribed(&self, subscriber: &async_nats::Subscriber);

    /// The client is closed, so there is no subscription until the shutdown.
    fn on_closed(&self, error: &async_nats::SubscribeError);
}

/// One subscription of the client, with its handler.
pub(super) struct Subscription<H> {
    client: async_nats::Client,
    subscriber: async_nats::Subscriber,
    handler: H,
}

impl<H: SubscriptionHandler> Subscription<H> {
    /// Subscribe on the subject of `handler`.
    pub(super) async fn start(client: async_nats::Client, handler: H) -> Result<Self, async_nats::SubscribeError> {
        let subscriber = client.subscribe(H::SUBJECT).await?;
        Ok(Self { client, subscriber, handler })
    }

    pub(super) fn client(&self) -> &async_nats::Client {
        &self.client
    }

    pub(super) fn subscriber(&self) -> &async_nats::Subscriber {
        &self.subscriber
    }

    /// Unsubscribe while the client stays open, for tests.
    pub(super) async fn end(&mut self) -> Result<(), async_nats::UnsubscribeError> {
        self.subscriber.unsubscribe().await
    }

    /// Hand each message to the handler until `shutdown` changes (or its sender is dropped).
    ///
    /// The subscription ends only when the client removes it: an unsubscribe, or a client that
    /// closed. A permission violation from the server does not end it; it arrives as a
    /// [`async_nats::Event::ServerError`]. A broker outage does not end it either: the client
    /// subscribes again on each reconnect.
    ///
    /// When the subscription ends, the loop subscribes again after [`RESUBSCRIBE_DELAY`]. When the
    /// subscribe fails, the client is closed: the subject is a valid constant, so no other error kind
    /// is possible. A closed client never opens again, so the loop waits for `shutdown`. The loop never
    /// ends the server task for this: a NATS problem must not stop the gateway (§ 6.3.5), and the
    /// supervisor stops the gateway when any task ends.
    pub(super) async fn run(self, mut shutdown: watch::Receiver<()>) {
        let Self { client, mut subscriber, handler } = self;
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                message = subscriber.next() => match message {
                    Some(message) => handler.on_message(&message),
                    None => {
                        handler.on_end();
                        tokio::select! {
                            _ = shutdown.changed() => return,
                            () = tokio::time::sleep(RESUBSCRIBE_DELAY) => {}
                        }
                        match client.subscribe(H::SUBJECT).await {
                            Ok(new) => {
                                subscriber = new;
                                handler.on_resubscribed(&subscriber);
                            }
                            Err(e) => {
                                handler.on_closed(&e);
                                let _ = shutdown.changed().await;
                                return;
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
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::application::agent_routes::RouteNotice;

    #[derive(Default)]
    struct Counting(AtomicUsize);

    impl Counting {
        fn get(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    impl Invalidate for Counting {
        fn invalidate_all(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Counts the pulls. A connection event never gives a notice.
    #[derive(Default)]
    struct Pulls(AtomicUsize);

    impl RouteEventTarget for Pulls {
        fn notice(&self, _notice: &RouteNotice) -> bool {
            panic!("a connection event gave a notice");
        }

        fn request_pull(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn routes(sid: u64) -> (RouteSlot, Arc<Pulls>) {
        let pulls = Arc::new(Pulls::default());
        let slot = RouteSlot::new(Arc::clone(&pulls) as Arc<dyn RouteEventTarget>);
        slot.sid.store(sid, Ordering::SeqCst);
        (slot, pulls)
    }

    /// A slow consumer drops messages, and a dropped message can be a policy event, so the event
    /// invalidates.
    #[test]
    fn a_slow_consumer_invalidates() {
        let target = Counting::default();
        handle_event(&async_nats::Event::SlowConsumer(1), &target, None);
        assert_eq!(target.get(), 1);
    }

    /// A disconnect does not invalidate: the connect that follows does.
    #[test]
    fn a_disconnect_does_not_invalidate() {
        let target = Counting::default();
        let (slot, pulls) = routes(2);
        handle_event(&async_nats::Event::Disconnected, &target, Some(&slot));
        assert_eq!(target.get(), 0);
        assert_eq!(pulls.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_connect_and_a_reconnect_each_ask_for_one_pull() {
        let target = Counting::default();
        let (slot, pulls) = routes(2);
        for n in 1..=2 {
            handle_event(&async_nats::Event::Connected, &target, Some(&slot));
            assert_eq!(pulls.0.load(Ordering::SeqCst), n);
            assert_eq!(target.get(), n);
        }
    }

    #[test]
    fn a_slow_consumer_event_of_the_route_subscription_asks_for_a_pull_and_does_not_clear_the_policy_caches() {
        let target = Counting::default();
        let (slot, pulls) = routes(2);
        handle_event(&async_nats::Event::SlowConsumer(2), &target, Some(&slot));
        assert_eq!(pulls.0.load(Ordering::SeqCst), 1);
        assert_eq!(target.get(), 0);
    }

    #[test]
    fn a_slow_consumer_event_of_the_policy_subscription_clears_the_policy_caches_and_asks_for_no_pull() {
        let target = Counting::default();
        let (slot, pulls) = routes(2);
        handle_event(&async_nats::Event::SlowConsumer(1), &target, Some(&slot));
        assert_eq!(pulls.0.load(Ordering::SeqCst), 0);
        assert_eq!(target.get(), 1);
    }

    /// `sid_of` reads the `Debug` text of a subscriber, because async-nats gives no other way. This test
    /// fails when a new release changes that text or the numbers of the subscriptions.
    #[tokio::test]
    async fn the_subscription_id_is_read_from_the_subscriber() {
        let client = async_nats::ConnectOptions::new().retry_on_initial_connect().connect("nats://127.0.0.1:1").await.expect("a client");
        let first = client.subscribe("a").await.expect("subscribe");
        let second = client.subscribe("b").await.expect("subscribe");
        assert_eq!((sid_of(&first), sid_of(&second)), (Some(1), Some(2)));
    }
}
