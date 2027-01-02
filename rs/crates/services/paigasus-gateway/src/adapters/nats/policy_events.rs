// SPDX-License-Identifier: Apache-2.0

//! The tool-policy invalidation subscription (SMA-752 § 6.3.5, D4, Q1-A).
//!
//! Each gateway replica opens a CORE NATS subscription on [`POLICY_SUBJECT`]. A JetStream publish
//! is also delivered to the core subscribers of its subject, so each replica gets each event
//! (measured against `nats:2.10.14`, D24). The client acks nothing and makes no JetStream API call:
//! the `gateway-consumer` grant is one `subscribe` on `iam.policy.>` (`ops/nats/permissions.md`
//! § 3.1).
//!
//! - Each message calls [`Invalidate::invalidate_all`] (D16). The payload is not read: an event
//!   has no tenant scope, so every event clears every tenant.
//! - Each connect and each reconnect also calls it, because messages may have been missed while
//!   the client was away. So do a new subscription after the old one ended and a slow-consumer
//!   event (the client dropped messages). Delivery is at most once; the cache refresh is the
//!   backstop.
//! - A NATS outage never blocks a request: [`connect_iam_events`] returns at once and the client
//!   connects in the background (`retry_on_initial_connect`).
//!
//! Logs and metrics name the subject only. They never hold a payload, the URL or a credential.

use std::sync::Arc;

use metrics::counter;
use paigasus_observability::names;
use tokio::sync::watch;

use super::client::{NatsError, RouteSlot, Subscription, SubscriptionHandler, connect_client};
use super::route_events::RouteEvents;
use crate::application::agent_routes::RouteEventTarget;
use crate::application::tool_policy::Invalidate;
use crate::config::ToolPolicyNatsConfig;

/// The policy subject. The `gateway-consumer` identity may subscribe to it, to
/// [`super::ROUTE_SUBJECT`] and to its inbox.
pub const POLICY_SUBJECT: &str = "iam.policy.>";

/// A connected (or connecting) client with its subscription on [`POLICY_SUBJECT`].
pub struct PolicyEvents(Subscription<PolicyHandler>);

/// Invalidates the target on each message and after each new subscription.
struct PolicyHandler(Arc<dyn Invalidate>);

impl SubscriptionHandler for PolicyHandler {
    const SUBJECT: &'static str = POLICY_SUBJECT;

    fn on_message(&self, message: &async_nats::Message) {
        self.0.invalidate_all();
        counter!(names::GATEWAY_TOOL_POLICY_NATS_INVALIDATIONS_TOTAL, "cause" => "message").increment(1);
        tracing::debug!(subject = %message.subject, "tool-policy event; the policy cache is invalidated");
    }

    fn on_end(&self) {
        tracing::error!(subject = POLICY_SUBJECT, "the tool-policy NATS subscription ended; subscribing again");
    }

    fn on_resubscribed(&self, _subscriber: &async_nats::Subscriber) {
        self.0.invalidate_all();
        counter!(names::GATEWAY_TOOL_POLICY_NATS_INVALIDATIONS_TOTAL, "cause" => "resubscribe").increment(1);
        tracing::info!(subject = POLICY_SUBJECT, "tool-policy NATS subscribed again; the policy cache is invalidated");
    }

    fn on_closed(&self, e: &async_nats::SubscribeError) {
        tracing::error!(
            subject = POLICY_SUBJECT,
            "tool-policy NATS subscribe failed ({e}); the client is closed, so only the cache refresh invalidates until shutdown"
        );
    }
}

/// Build one client and subscribe on [`POLICY_SUBJECT`] and, with `routes`, also on
/// [`super::ROUTE_SUBJECT`] (SMA-1175). The caller runs each subscription as its own task.
///
/// # Errors
///
/// [`NatsError`] when the creds file cannot be read or parsed, when the options are refused, or
/// when a subscribe command cannot be sent. A broker that is down is NOT an error.
pub async fn connect_iam_events(cfg: &ToolPolicyNatsConfig, target: Arc<dyn Invalidate>, routes: Option<Arc<dyn RouteEventTarget>>) -> Result<(PolicyEvents, Option<RouteEvents>), NatsError> {
    let slot = routes.map(RouteSlot::new);
    let client = connect_client(cfg, Arc::clone(&target), slot.clone()).await?;
    let policy_events = Subscription::start(client.clone(), PolicyHandler(target)).await.map_err(NatsError::Subscribe)?;
    tracing::info!(subject = POLICY_SUBJECT, "the tool-policy NATS subscription is set up; the client connects in the background");
    let route_events = match slot {
        Some(slot) => Some(RouteEvents::subscribe(client, slot).await?),
        None => None,
    };
    Ok((PolicyEvents(policy_events), route_events))
}

impl PolicyEvents {
    /// The client, for tests (`force_reconnect`, `flush`).
    pub fn client(&self) -> &async_nats::Client {
        self.0.client()
    }

    /// Unsubscribe while the client stays open, for tests: [`Self::run`] then sees the
    /// subscription end and subscribes again.
    ///
    /// # Errors
    ///
    /// [`async_nats::UnsubscribeError`] when the client is closed.
    #[doc(hidden)]
    pub async fn end_subscription(&mut self) -> Result<(), async_nats::UnsubscribeError> {
        self.0.end().await
    }

    /// Invalidate on each message until `shutdown` changes (or its sender is dropped).
    ///
    /// When the subscription ends, the loop subscribes again after 5 s. Events may have been missed in
    /// the gap, so a new subscription invalidates (`cause="resubscribe"`). When the client is closed,
    /// the cache refresh is the only backstop, and the loop waits for `shutdown`.
    ///
    /// # Errors
    ///
    /// None today; the `Result` is the shape of a server task in the composition root.
    pub async fn run(self, shutdown: watch::Receiver<()>) -> anyhow::Result<()> {
        self.0.run(shutdown).await;
        Ok(())
    }
}
