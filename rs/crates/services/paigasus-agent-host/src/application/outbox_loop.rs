// SPDX-License-Identifier: Apache-2.0

//! The outbox dispatcher loop (SMA-792 spec 5.5).
//!
//! **Sends in flight.** The loop keeps its sends in one `JoinSet` that lives as long as the loop.
//! A claim round claims lane heads until `concurrency` sends are in flight, and each claim names
//! the channels in flight as `busy`. So this replica has at most one send in flight per channel,
//! and a slow channel holds only its own slot (final review I2). Each send runs in its own task,
//! with no transaction open (A5), under `send_timeout`, and the task records the result under
//! [`RECORD_TIMEOUT`]. The loop counts and logs each send as it ends. A round that fills every
//! slot claims again as soon as a send ends; any other round waits for `poll_interval`.
//!
//! **Send admission.** The send task checks two things just before the send. A host pause of the
//! kind that started after the claim, and a claim lease too short for the send and the record
//! (the lease started before `claim` returned, so a slow claim commit shortens it). On either, the
//! task sends nothing and releases the claim: the delivery is `pending` again, and the attempt
//! does not count.
//!
//! **Housekeeping** (the age rule, retention and the gauges) runs on its own interval,
//! [`HOUSEKEEPING_INTERVAL`], not in every round (final review I3). A run that changed a full
//! batch of rows runs again after `poll_interval`, so a backlog does not wait a minute per batch.
//! A run is one future that the loop polls next to the claims and the shutdown watch, so a run
//! that waits for a row lock does not stop the claims. It ends after [`HOUSEKEEPING_TIMEOUT`].
//!
//! **Faults.** A channel fault keeps the delivery `pending`, and the queue pauses the channel. A
//! host fault (`host_wide`, for example an SMTP 535) also pauses every send of its kind on this
//! replica, in memory, for `backoff(fault_backoff_base, n)`, where `n` counts the host faults in
//! a row of the kind. The send task starts the pause as soon as the adapter reports the fault,
//! before the record, so a slow or failed record does not delay or skip it. A recorded success
//! of the kind resets `n`, in the send task, as soon as the record is applied.
//!
//! **Shutdown.** The loop reads the shutdown watch before each claim, races each claim against
//! it, and reads it again when a claim returns. After the signal it makes no new claim, starts no
//! new send, drops a housekeeping run, and waits only for the sends in flight: each ends within
//! `send_timeout`, and its record within [`RECORD_TIMEOUT`].
//! [`OutboxLoopSettings::shutdown_bound`] is that wait, and `main` drains for at least that long.
//! A claim that is never sent or recorded (a claim that the signal cut off, or one that returned
//! after the signal) expires and is claimed again (at-least-once).
//!
//! **Errors.** A queue error is logged and ends the claim round. A housekeeping error is logged,
//! and the next run is at the next interval. A panic in a send task is logged; its claim expires.
//! The loop never returns an error.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use paigasus_agent_host_core::outbox::{Channel, ChannelKind, ClaimRequest, ClaimedSend, DeliveryQueue, FaultReason, Housekept, Recorded, SendResult, WebhookSecret, WebhookSecrets, address, backoff};
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_observability::names;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::Instant;
use tracing::Instrument as _;
use uuid::Uuid;

use crate::adapters::approvals::metrics::set_open_gauges;

/// The settings of the dispatcher. `OutboxConfig` makes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxLoopSettings {
    /// The time between two passes.
    pub poll_interval: Duration,
    /// The most claims of one pass.
    pub concurrency: usize,
    /// The time limit of one send. It must be less than the claim lease of the queue.
    pub send_timeout: Duration,
    /// The base of the host pause back-off.
    pub fault_backoff_base: Duration,
    /// The most rows that one housekeeping statement changes. A run that reaches it runs again
    /// after `poll_interval`.
    pub housekeeping_batch: u64,
    /// The claim lease of the queue. A send starts only when the lease still covers the send and
    /// the record limits.
    pub claim_ttl: Duration,
}

/// The time between two housekeeping runs when the last run had no full batch.
pub const HOUSEKEEPING_INTERVAL: Duration = Duration::from_secs(60);

/// The time limit of one housekeeping run. A run that waits longer (for example for a row lock)
/// is dropped and runs again at the next interval.
pub const HOUSEKEEPING_TIMEOUT: Duration = Duration::from_secs(30);

/// The time limit of the record after a send. A record that takes longer is dropped: its claim
/// expires and the delivery goes out again with the same idempotency key.
pub const RECORD_TIMEOUT: Duration = Duration::from_secs(10);

/// The margin of [`OutboxLoopSettings::shutdown_bound`] over the send and record limits.
const SHUTDOWN_MARGIN: Duration = Duration::from_secs(2);

impl OutboxLoopSettings {
    /// The longest wait for the sends in flight after the shutdown signal: the send limit, the
    /// record limit and a margin. `main` drains for at least this long.
    #[must_use]
    pub fn shutdown_bound(&self) -> Duration {
        self.send_timeout + RECORD_TIMEOUT + SHUTDOWN_MARGIN
    }
}

/// The channel adapters of this replica. A kind with no adapter is never claimed.
#[derive(Clone, Default)]
pub struct ChannelSet {
    pub webhook: Option<Arc<dyn Channel>>,
    pub email: Option<Arc<dyn Channel>>,
}

impl ChannelSet {
    fn get(&self, kind: ChannelKind) -> Option<&Arc<dyn Channel>> {
        match kind {
            ChannelKind::Webhook => self.webhook.as_ref(),
            ChannelKind::Email => self.email.as_ref(),
        }
    }
}

/// The in-memory host pause of one channel kind.
#[derive(Debug, Clone, Copy, Default)]
struct HostPause {
    /// Host faults in a row.
    faults: u32,
    until: Option<Instant>,
}

/// The outcome of one send task.
struct SendOutcome {
    kind: ChannelKind,
    head: Uuid,
    channel: Uuid,
    /// The claim is a digest (it has a `digest_id`).
    digest: bool,
    /// The send, or why the send task did not send and released the claim.
    sent: Result<SendResult, Refusal>,
    /// The record of the send, or the release.
    recorded: Result<Recorded, RepositoryError>,
}

/// Why a send task did not send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// A host pause of the kind started after the claim.
    HostPause,
    /// The rest of the claim lease is shorter than the send and the record limits.
    ShortLease,
}

impl Refusal {
    fn as_str(self) -> &'static str {
        match self {
            Refusal::HostPause => "a host pause of the kind started after the claim",
            Refusal::ShortLease => "the claim lease is too short for the send and the record",
        }
    }
}

/// The sends in flight. The set outlives a claim round, so a slow send holds only its channel.
#[derive(Default)]
struct InFlight {
    sends: JoinSet<SendOutcome>,
    /// The channel of each send task.
    channels: HashMap<tokio::task::Id, Uuid>,
}

impl InFlight {
    fn len(&self) -> usize {
        self.channels.len()
    }

    fn busy(&self) -> Vec<Uuid> {
        self.channels.values().copied().collect()
    }
}

/// Why a claim round ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundEnd {
    /// Every slot holds a send. The next round starts when a send ends.
    Full,
    /// No claim was ready, a claim failed, every kind is paused, or shutdown. The next round
    /// waits for `poll_interval`.
    Idle,
}

/// The outbox dispatcher.
pub struct Dispatcher {
    queue: Arc<dyn DeliveryQueue>,
    channels: ChannelSet,
    secrets: Option<Arc<dyn WebhookSecrets>>,
    settings: OutboxLoopSettings,
    pauses: Arc<HostPauses>,
}

/// The host pauses of this replica, shared with the send tasks.
struct HostPauses {
    base: Duration,
    kinds: Mutex<HashMap<ChannelKind, HostPause>>,
}

impl HostPauses {
    /// True when a host pause holds `kind` now.
    fn holds(&self, kind: ChannelKind) -> bool {
        let now = Instant::now();
        let pauses = self.kinds.lock().unwrap_or_else(PoisonError::into_inner);
        pauses.get(&kind).and_then(|p| p.until).is_some_and(|until| until > now)
    }

    /// A recorded success of `kind`: the next host fault starts at the base back-off.
    fn reset(&self, kind: ChannelKind) {
        let mut pauses = self.kinds.lock().unwrap_or_else(PoisonError::into_inner);
        pauses.entry(kind).or_default().faults = 0;
    }

    /// Start a host pause of `kind`, unless one is already running. One error log per pause.
    fn pause(&self, kind: ChannelKind, reason: FaultReason, detail: &str) {
        let now = Instant::now();
        let mut pauses = self.kinds.lock().unwrap_or_else(PoisonError::into_inner);
        let pause = pauses.entry(kind).or_default();
        if pause.until.is_some_and(|until| until > now) {
            return;
        }
        pause.faults = pause.faults.saturating_add(1);
        let wait = backoff(self.base, pause.faults);
        pause.until = Some(now + wait);
        tracing::error!(
            kind = kind.as_str(),
            reason = reason.as_str(),
            %detail,
            pause_secs = wait.as_secs(),
            faults_in_a_row = pause.faults,
            "a host fault pauses every {} send of this replica",
            kind.as_str()
        );
    }
}

impl Dispatcher {
    #[must_use]
    pub fn new(queue: Arc<dyn DeliveryQueue>, channels: ChannelSet, secrets: Option<Arc<dyn WebhookSecrets>>, settings: OutboxLoopSettings) -> Self {
        Dispatcher {
            queue,
            channels,
            secrets,
            settings,
            pauses: Arc::new(HostPauses {
                base: settings.fault_backoff_base,
                kinds: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// The longest wait for the sends in flight after the shutdown signal.
    #[must_use]
    pub fn shutdown_bound(&self) -> Duration {
        self.settings.shutdown_bound()
    }

    /// The kinds that a claim can ask for: an adapter exists and no host pause holds the kind.
    fn kinds(&self) -> Vec<ChannelKind> {
        let now = Instant::now();
        let pauses = self.pauses.kinds.lock().unwrap_or_else(PoisonError::into_inner);
        [ChannelKind::Webhook, ChannelKind::Email]
            .into_iter()
            .filter(|k| self.channels.get(*k).is_some())
            .filter(|k| pauses.get(k).and_then(|p| p.until).is_none_or(|until| until <= now))
            .collect()
    }

    /// One housekeeping run. It returns `true` when a statement changed a full batch, so that
    /// more work may wait. It never fails: an error is logged.
    async fn housekeep(&self) -> bool {
        match tokio::time::timeout(HOUSEKEEPING_TIMEOUT, self.queue.housekeep()).await {
            Ok(Ok(h)) => {
                record_housekeeping(&h);
                h.expired >= self.settings.housekeeping_batch || h.deleted >= self.settings.housekeeping_batch
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "outbox housekeeping failed; the next run tries again");
                false
            }
            Err(_) => {
                tracing::warn!(limit_secs = HOUSEKEEPING_TIMEOUT.as_secs(), "outbox housekeeping took too long; the next run tries again");
                false
            }
        }
    }

    /// Claim lane heads into the free slots, each on a channel with no send in flight, and
    /// start a send task for each. It returns the number of claims and why the round ended.
    async fn claim_round(&self, flight: &mut InFlight, shutdown: &watch::Receiver<()>) -> (usize, RoundEnd) {
        let mut claimed = 0;
        loop {
            if flight.len() >= self.settings.concurrency {
                return (claimed, RoundEnd::Full);
            }
            if shutdown.has_changed().unwrap_or(true) {
                return (claimed, RoundEnd::Idle);
            }
            let kinds = self.kinds();
            if kinds.is_empty() {
                return (claimed, RoundEnd::Idle);
            }
            // The claim lease starts after this instant, on the database clock.
            let claim_started = Instant::now();
            let mut signal = shutdown.clone();
            let request = ClaimRequest { kinds, busy: flight.busy() };
            let claimed_now = tokio::select! {
                biased;
                // The signal cuts the claim off. A claim that was not committed rolls back, and a
                // committed one expires and is claimed again.
                _ = signal.changed() => return (claimed, RoundEnd::Idle),
                claimed_now = self.queue.claim(&request) => claimed_now,
            };
            let claim = match claimed_now {
                Ok(Some(claim)) => claim,
                Ok(None) => return (claimed, RoundEnd::Idle),
                Err(error) => {
                    tracing::warn!(%error, "an outbox claim failed; the claim round ends");
                    return (claimed, RoundEnd::Idle);
                }
            };
            if shutdown.has_changed().unwrap_or(true) {
                // The signal came as the claim returned. No send starts after the signal; the
                // claim expires and is claimed again.
                return (claimed, RoundEnd::Idle);
            }
            claimed += 1;
            let Some(channel) = self.channels.get(claim.channel.kind).cloned() else {
                // The claim asked only for kinds with an adapter, so this is a queue defect. The
                // claim expires and is claimed again.
                tracing::error!(delivery = %claim.head, kind = claim.channel.kind.as_str(), "the queue returned a claim of a kind that this replica cannot send");
                continue;
            };
            let channel_id = claim.channel.id;
            let secrets = self.secrets.clone();
            let queue = self.queue.clone();
            let timeout = self.settings.send_timeout;
            let pauses = self.pauses.clone();
            let lease_end = claim_started + self.settings.claim_ttl;
            // The deliver root (SMA-798 spec 7.3). It holds no subject and no body (R13). It is
            // not in the default `root_spans`, so it exports only to an exporter that lists it.
            let span = tracing::info_span!(
                parent: None,
                "agent_host.outbox.deliver",
                paigasus.outbox.kind = claim.channel.kind.as_str(),
                paigasus.outbox.result = tracing::field::Empty,
                paigasus.run.id = tracing::field::Empty,
                paigasus.outbox.digest_size = tracing::field::Empty,
            );
            if let Some(head) = claim.items.first() {
                span.record("paigasus.run.id", tracing::field::display(head.run.uuid()));
            }
            if claim.digest_id.is_some() {
                span.record("paigasus.outbox.digest_size", claim.items.len());
            }
            let handle = flight.sends.spawn(
                async move {
                    let kind = claim.channel.kind;
                    let outcome = |sent, recorded| SendOutcome {
                        kind,
                        head: claim.head,
                        channel: claim.channel.id,
                        digest: claim.digest_id.is_some(),
                        sent,
                        recorded,
                    };
                    // Send admission (see the module docs).
                    let refusal = if pauses.holds(kind) {
                        Some(Refusal::HostPause)
                    } else if Instant::now() + timeout + RECORD_TIMEOUT > lease_end {
                        Some(Refusal::ShortLease)
                    } else {
                        None
                    };
                    if let Some(refusal) = refusal {
                        tracing::Span::current().record("paigasus.outbox.result", "refused");
                        let released = bounded(queue.release(&claim), "release").await;
                        return outcome(Err(refusal), released);
                    }
                    let result = send(&*channel, secrets.as_deref(), &claim, timeout).await;
                    tracing::Span::current().record("paigasus.outbox.result", result_label(&result));
                    // The host pause does not wait for the record (see the module docs).
                    if let SendResult::ChannelFault { reason, host_wide: true, detail } = &result {
                        pauses.pause(kind, *reason, detail);
                    }
                    let recorded = bounded(queue.record(&claim, &result), "record").await;
                    if matches!((&result, &recorded), (SendResult::Sent { .. }, Ok(Recorded::Applied))) {
                        // Here, not when the loop joins the task: a host fault of another send in
                        // between must keep its count.
                        pauses.reset(kind);
                    }
                    outcome(Ok(result), recorded)
                }
                .instrument(span),
            );
            flight.channels.insert(handle.id(), channel_id);
        }
    }

    /// Wait for the next send of `flight` to end, free its channel, and count it. `None` when
    /// nothing is in flight.
    async fn join_one(&self, flight: &mut InFlight) -> Option<()> {
        let joined = flight.sends.join_next_with_id().await?;
        match joined {
            Ok((id, outcome)) => {
                flight.channels.remove(&id);
                self.finish(outcome);
            }
            Err(error) => {
                flight.channels.remove(&error.id());
                tracing::error!(%error, "an outbox send task ended without a result; its claim expires and is claimed again");
            }
        }
        Some(())
    }

    /// Housekeeping, one claim round, and then every send of the round to its end. It returns the
    /// number of claims. The tests drive the steps of the loop with it; [`Dispatcher::run`] does
    /// not call it.
    pub async fn run_pass(&self, shutdown: &watch::Receiver<()>) -> usize {
        self.housekeep().await;
        let mut flight = InFlight::default();
        let (claimed, _) = self.claim_round(&mut flight, shutdown).await;
        while self.join_one(&mut flight).await.is_some() {}
        claimed
    }

    /// Count, log and apply the host pause for one send.
    fn finish(&self, outcome: SendOutcome) {
        let SendOutcome {
            kind,
            head,
            channel,
            digest,
            sent,
            recorded,
        } = outcome;
        let result = match sent {
            Ok(result) => result,
            Err(refusal) => {
                match recorded {
                    Ok(Recorded::Applied) => tracing::info!(delivery = %head, %channel, kind = kind.as_str(), why = refusal.as_str(), "an outbox claim was released without a send"),
                    Ok(Recorded::Superseded) => {}
                    Err(error) => tracing::warn!(%error, delivery = %head, %channel, why = refusal.as_str(), "an outbox claim was not released; it expires and is claimed again"),
                }
                return;
            }
        };
        match recorded {
            Ok(Recorded::Applied) => {}
            Ok(Recorded::Superseded) => {
                tracing::info!(delivery = %head, %channel, "a newer claim took the outbox delivery; the result is dropped");
                return;
            }
            Err(error) => {
                tracing::warn!(%error, delivery = %head, %channel, "the outbox send result was not recorded; the claim expires and is claimed again");
                return;
            }
        }
        let label = match &result {
            SendResult::Sent { .. } => Some("sent"),
            SendResult::Transient(_) => Some("retry"),
            SendResult::Permanent(_) => Some("dead"),
            SendResult::ChannelFault { .. } => None,
        };
        // A digest is one send, so it counts once here, as a single send does. A dead digest also
        // counts once, although every member row goes `dead`.
        match label {
            Some("dead") => count_dead(kind, 1),
            Some(label) => metrics::counter!(names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, "kind" => kind.as_str(), "result" => label).increment(1),
            None => {}
        }
        if digest && matches!(result, SendResult::Sent { .. }) {
            metrics::counter!(names::AGENT_HOST_OUTBOX_DIGESTS_TOTAL, "kind" => kind.as_str()).increment(1);
        }
        match result {
            // The send task reset the host fault count.
            SendResult::Sent { .. } | SendResult::Transient(_) => {}
            SendResult::Permanent(error) => {
                tracing::warn!(delivery = %head, %channel, kind = kind.as_str(), %error, "an outbox delivery failed for good");
            }
            SendResult::ChannelFault { reason, detail, .. } => {
                // The send task already started a host pause for a `host_wide` fault.
                metrics::counter!(names::AGENT_HOST_OUTBOX_CHANNEL_FAULTS_TOTAL, "kind" => kind.as_str(), "reason" => reason.as_str()).increment(1);
                tracing::warn!(%channel, kind = kind.as_str(), reason = reason.as_str(), %detail, "an outbox channel faulted; the channel is paused");
            }
        }
    }

    /// Run until the shutdown watch changes: housekeeping on its interval, claim rounds, and
    /// each send counted as it ends. After the signal, no new claim, and every send in flight
    /// runs to its end (see the module docs).
    ///
    /// # Errors
    ///
    /// None. `main` treats an ended task as fatal, so the loop returns `Ok(())` only on shutdown.
    pub async fn run(self, mut shutdown: watch::Receiver<()>) -> anyhow::Result<()> {
        let mut flight = InFlight::default();
        // Absolute deadlines: a relative `sleep` in a `select!` restarts on every arm.
        let mut next_housekeep = Instant::now();
        let mut next_claim = Instant::now();
        // The last round filled every slot: a send that ends starts the next round at once.
        let mut full = false;
        // The housekeeping run in progress. The `select!` below polls it with the other arms.
        let mut housekeeping: Option<Pin<Box<dyn Future<Output = bool> + Send + '_>>> = None;
        loop {
            if shutdown.has_changed().unwrap_or(true) {
                break;
            }
            if housekeeping.is_none() && Instant::now() >= next_housekeep {
                housekeeping = Some(Box::pin(self.housekeep()));
            }
            if !full && Instant::now() >= next_claim {
                // The housekeeping run is polled during the round: a claim that waits for a row
                // lock must not stop the run from reaching its time limit.
                let round = self.claim_round(&mut flight, &shutdown);
                tokio::pin!(round);
                let (_, end) = loop {
                    tokio::select! {
                        round_result = &mut round => break round_result,
                        // The next run starts on its deadline even while the claim waits.
                        () = sleep_until_some(housekeeping.is_none().then_some(next_housekeep)) => {
                            housekeeping = Some(Box::pin(self.housekeep()));
                        }
                        more = poll_some(&mut housekeeping) => {
                            housekeeping = None;
                            next_housekeep = Instant::now() + if more { self.settings.poll_interval } else { HOUSEKEEPING_INTERVAL };
                        }
                    }
                };
                full = end == RoundEnd::Full;
                next_claim = Instant::now() + self.settings.poll_interval;
            }
            // The next wake-up of the timers. A housekeeping run in progress wakes the loop itself.
            let wake = match (full, housekeeping.is_some()) {
                (false, false) => Some(next_claim.min(next_housekeep)),
                (false, true) => Some(next_claim),
                (true, false) => Some(next_housekeep),
                (true, true) => None,
            };
            tokio::select! {
                () = sleep_until_some(wake) => {}
                more = poll_some(&mut housekeeping) => {
                    housekeeping = None;
                    next_housekeep = Instant::now() + if more { self.settings.poll_interval } else { HOUSEKEEPING_INTERVAL };
                }
                Some(()) = self.join_one(&mut flight), if flight.len() > 0 => {
                    if full {
                        // A slot is free: claim again at once, as a full pass did.
                        full = false;
                        next_claim = Instant::now();
                    }
                }
                _ = shutdown.changed() => break,
            }
        }
        // A housekeeping run in progress is dropped: its next run is on another start.
        drop(housekeeping);
        while self.join_one(&mut flight).await.is_some() {}
        Ok(())
    }
}

/// Sleep until `at`, or forever when there is no time.
async fn sleep_until_some(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The output of the future in `slot`, or never when the slot is empty.
async fn poll_some<T>(slot: &mut Option<Pin<Box<dyn Future<Output = T> + Send + '_>>>) -> T {
    match slot {
        Some(future) => future.await,
        None => std::future::pending().await,
    }
}

/// `op` under [`RECORD_TIMEOUT`]: a record or a release that takes longer is dropped.
async fn bounded(op: impl Future<Output = Result<Recorded, RepositoryError>>, what: &str) -> Result<Recorded, RepositoryError> {
    match tokio::time::timeout(RECORD_TIMEOUT, op).await {
        Ok(recorded) => recorded,
        Err(_) => Err(RepositoryError::Store(format!("the {what} took longer than {} s", RECORD_TIMEOUT.as_secs()))),
    }
}

/// Set the gauges and count the expiries of one housekeeping pass.
fn record_housekeeping(h: &Housekept) {
    for (kind, age) in &h.oldest_pending_secs {
        metrics::gauge!(names::AGENT_HOST_OUTBOX_OLDEST_PENDING_AGE_SECONDS, "kind" => kind.as_str()).set(*age);
    }
    #[allow(clippy::cast_precision_loss, reason = "a count of rows far below 2^52")]
    metrics::gauge!(names::AGENT_HOST_OUTBOX_DEAD_DELIVERIES).set(h.dead as f64);
    for (kind, n) in &h.expired_by_kind {
        count_dead(*kind, *n);
    }
    set_open_gauges(h.approvals_open, h.approvals_oldest_open_secs);
}

/// Counts `n` outbox deliveries of `kind` that went to dead, and sets the last-dead gauge to the
/// Unix time in seconds. A permanent result and an expiry both call it.
fn count_dead(kind: ChannelKind, n: u64) {
    metrics::counter!(names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, "kind" => kind.as_str(), "result" => "dead").increment(n);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    metrics::gauge!(names::AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS).set(now);
}

/// Sets the dead series of every channel kind to 0, so that the first dead delivery of each kind
/// is visible to `increase()`.
pub fn prime_outbox_metrics() {
    for kind in [ChannelKind::Webhook, ChannelKind::Email] {
        metrics::counter!(names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, "kind" => kind.as_str(), "result" => "dead").increment(0);
    }
}

/// The `paigasus.outbox.result` of a send on the deliver span.
fn result_label(result: &SendResult) -> &'static str {
    match result {
        SendResult::Sent { .. } => "sent",
        SendResult::Transient(_) => "transient",
        SendResult::Permanent(_) => "permanent",
        SendResult::ChannelFault { .. } => "channel_fault",
    }
}

/// Open the secrets (webhook only, F20), then send under the time limit.
async fn send(channel: &dyn Channel, secrets: Option<&dyn WebhookSecrets>, claim: &ClaimedSend, timeout: Duration) -> SendResult {
    let open = match claim.channel.kind {
        ChannelKind::Webhook => match open_secrets(secrets, claim) {
            Ok(open) => open,
            Err(detail) => {
                return SendResult::ChannelFault {
                    reason: FaultReason::Secret,
                    host_wide: false,
                    detail: detail.to_string(),
                };
            }
        },
        ChannelKind::Email => Vec::new(),
    };
    if let Ok(result) = tokio::time::timeout(timeout, channel.send(claim, &open)).await {
        result
    } else {
        tracing::debug!(delivery = %claim.head, kind = claim.channel.kind.as_str(), target = redacted_target(claim).as_deref(), "an outbox send timed out");
        SendResult::Transient("timeout".to_string())
    }
}

/// The current secret, then the previous one inside its grace time. The error text holds no
/// secret.
fn open_secrets(secrets: Option<&dyn WebhookSecrets>, claim: &ClaimedSend) -> Result<Vec<WebhookSecret>, &'static str> {
    let secrets = secrets.ok_or("no secret key is configured")?;
    let current = claim.channel.secret.as_deref().ok_or("the channel has no secret")?;
    let mut open = vec![secrets.open(claim.channel.id, current).map_err(|_| "the secret did not open")?];
    if let Some(previous) = claim.channel.previous_secret.as_deref() {
        open.push(secrets.open(claim.channel.id, previous).map_err(|_| "the previous secret did not open")?);
    }
    Ok(open)
}

/// The target as a log may show it: scheme and host only for a webhook, and nothing for an
/// email, because the recipient address is personal data.
fn redacted_target(claim: &ClaimedSend) -> Option<String> {
    match claim.channel.kind {
        ChannelKind::Webhook => Some(address::redact_url(&claim.channel.target)),
        ChannelKind::Email => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use jiff::Timestamp;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_agent_host_core::ids::{AgentId, InboxId, OutboxMessageId, PrincipalId, RunId, ThreadId};
    use paigasus_agent_host_core::outbox::SealedSecret;
    use paigasus_agent_host_core::outbox::{
        Channel, ChannelKind, ChannelSnapshot, ClaimRequest, ClaimedItem, ClaimedSend, DeliveryQueue, FaultReason, Housekept, OutboxKind, Recorded, SecretError, SendResult, WebhookSecret,
        WebhookSecrets,
    };
    use paigasus_agent_host_core::ports::RepositoryError;
    use paigasus_observability::names;
    use tokio::sync::watch;
    use uuid::Uuid;

    use super::{ChannelSet, Dispatcher, OutboxLoopSettings};

    /// A queue that hands out scripted claims and keeps every request and record.
    #[derive(Default)]
    struct FakeQueue {
        claims: Mutex<VecDeque<Result<Option<ClaimedSend>, RepositoryError>>>,
        requests: Mutex<Vec<ClaimRequest>>,
        records: Mutex<Vec<(ClaimedSend, SendResult)>>,
        housekept: Mutex<Option<Housekept>>,
        /// The number of housekeeping runs.
        housekeeps: Mutex<usize>,
        /// A record never answers: only the record time limit ends it.
        hang_record: Mutex<bool>,
        /// The claims given back with `release`.
        releases: Mutex<Vec<ClaimedSend>>,
        /// Each claim takes this long.
        claim_delay: Mutex<Duration>,
        /// A claim never answers.
        hang_claim: Mutex<bool>,
        /// A housekeeping run never answers.
        hang_housekeep: Mutex<bool>,
        /// Sent inside each claim, when set.
        on_claim: Mutex<Option<watch::Sender<()>>>,
    }

    impl FakeQueue {
        fn new(claims: Vec<Result<Option<ClaimedSend>, RepositoryError>>) -> Arc<Self> {
            Arc::new(FakeQueue {
                claims: Mutex::new(claims.into()),
                ..FakeQueue::default()
            })
        }
        fn requests(&self) -> Vec<ClaimRequest> {
            self.requests.lock().unwrap().clone()
        }
        fn records(&self) -> Vec<SendResult> {
            self.records.lock().unwrap().iter().map(|(_, r)| r.clone()).collect()
        }
        fn push(&self, claim: ClaimedSend) {
            self.claims.lock().unwrap().push_back(Ok(Some(claim)));
        }
    }

    #[async_trait]
    impl DeliveryQueue for FakeQueue {
        /// The first scripted claim whose channel is not busy, as the real queue skips a busy
        /// channel. A scripted error at the front is returned as it is.
        async fn claim(&self, req: &ClaimRequest) -> Result<Option<ClaimedSend>, RepositoryError> {
            self.requests.lock().unwrap().push(req.clone());
            if *self.hang_claim.lock().unwrap() {
                std::future::pending::<()>().await;
            }
            let delay = *self.claim_delay.lock().unwrap();
            tokio::time::sleep(delay).await;
            if let Some(tx) = &*self.on_claim.lock().unwrap() {
                tx.send(()).unwrap();
            }
            let mut claims = self.claims.lock().unwrap();
            if matches!(claims.front(), Some(Err(_) | Ok(None))) {
                return claims.pop_front().unwrap_or(Ok(None));
            }
            let free = claims.iter().position(|c| matches!(c, Ok(Some(c)) if !req.busy.contains(&c.channel.id)));
            Ok(free.and_then(|i| claims.remove(i)).transpose()?.flatten())
        }
        async fn record(&self, claim: &ClaimedSend, result: &SendResult) -> Result<Recorded, RepositoryError> {
            self.records.lock().unwrap().push((claim.clone(), result.clone()));
            if *self.hang_record.lock().unwrap() {
                std::future::pending::<()>().await;
            }
            Ok(Recorded::Applied)
        }
        async fn release(&self, claim: &ClaimedSend) -> Result<Recorded, RepositoryError> {
            self.releases.lock().unwrap().push(claim.clone());
            Ok(Recorded::Applied)
        }
        async fn housekeep(&self) -> Result<Housekept, RepositoryError> {
            *self.housekeeps.lock().unwrap() += 1;
            if *self.hang_housekeep.lock().unwrap() {
                std::future::pending::<()>().await;
            }
            Ok(self.housekept.lock().unwrap().take().unwrap_or(Housekept {
                expired: 0,
                deleted: 0,
                oldest_pending_secs: vec![(ChannelKind::Webhook, 0.0), (ChannelKind::Email, 0.0)],
                dead: 0,
                expired_by_kind: vec![],
                approvals_open: 0,
                approvals_oldest_open_secs: 0.0,
            }))
        }
    }

    type Behaviour = Box<dyn Fn() -> SendResult + Send + Sync>;

    /// A channel that answers with a fixed behaviour after an optional delay.
    struct FakeChannel {
        kind: ChannelKind,
        delay: Duration,
        answer: Behaviour,
        calls: Mutex<Vec<usize>>,
        /// Sent inside each call, when set.
        on_send: Option<watch::Sender<()>>,
        /// A send on this channel ID never answers: only the send time limit ends it.
        hang: Option<Uuid>,
        /// A send on this channel ID is a host fault.
        host_fault: Option<Uuid>,
    }

    impl FakeChannel {
        fn new(kind: ChannelKind, answer: Behaviour) -> Self {
            FakeChannel {
                kind,
                delay: Duration::ZERO,
                answer,
                calls: Mutex::new(Vec::new()),
                on_send: None,
                hang: None,
                host_fault: None,
            }
        }
        fn calls(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }

    #[async_trait]
    impl Channel for FakeChannel {
        fn kind(&self) -> ChannelKind {
            self.kind
        }
        async fn send(&self, claim: &ClaimedSend, secrets: &[WebhookSecret]) -> SendResult {
            self.calls.lock().unwrap().push(secrets.len());
            if let Some(tx) = &self.on_send {
                tx.send(()).unwrap();
            }
            if self.hang == Some(claim.channel.id) {
                std::future::pending::<()>().await;
            }
            tokio::time::sleep(self.delay).await;
            if self.host_fault == Some(claim.channel.id) {
                return SendResult::ChannelFault {
                    reason: FaultReason::Auth,
                    host_wide: true,
                    detail: "smtp 535".into(),
                };
            }
            (self.answer)()
        }
    }

    /// Opens every sealed secret as its own bytes.
    struct OpenAll;

    impl WebhookSecrets for OpenAll {
        fn generate(&self) -> Result<WebhookSecret, SecretError> {
            Ok(WebhookSecret::new(vec![1; 32]))
        }
        fn seal(&self, _channel: Uuid, _secret: &WebhookSecret) -> Result<SealedSecret, SecretError> {
            Err(SecretError::NoKey)
        }
        fn open(&self, _channel: Uuid, sealed: &[u8]) -> Result<WebhookSecret, SecretError> {
            Ok(WebhookSecret::new(sealed.to_vec()))
        }
    }

    fn sent() -> Behaviour {
        Box::new(|| SendResult::Sent { provider_id: None })
    }

    fn settings() -> OutboxLoopSettings {
        OutboxLoopSettings {
            poll_interval: Duration::from_secs(2),
            concurrency: 8,
            send_timeout: Duration::from_secs(30),
            fault_backoff_base: Duration::from_secs(30),
            housekeeping_batch: 100,
            claim_ttl: Duration::from_secs(120),
        }
    }

    fn claim(kind: ChannelKind) -> ClaimedSend {
        let org = Uuid::from_u128(1);
        ClaimedSend {
            head: Uuid::new_v4(),
            attempts: 1,
            claim_seq: 1,
            digest_id: None,
            channel: ChannelSnapshot {
                id: Uuid::new_v4(),
                kind,
                target: match kind {
                    ChannelKind::Webhook => "https://example.com/hook".into(),
                    ChannelKind::Email => "a@example.com".into(),
                },
                org,
                principal: PrincipalId::from_uuid(Uuid::from_u128(4)),
                secret: (kind == ChannelKind::Webhook).then(|| vec![7; 40]),
                previous_secret: None,
            },
            items: vec![ClaimedItem {
                delivery: Uuid::new_v4(),
                message: OutboxMessageId::from_uuid(Uuid::new_v4()),
                seq: 1,
                kind: OutboxKind::Message,
                inbox: InboxId::new(org, Uuid::from_u128(2)),
                agent: AgentId::new(org, Uuid::from_u128(3)),
                agent_name: "agent".into(),
                thread: ThreadId::from_uuid(Uuid::from_u128(6)),
                run: RunId::new(org, Uuid::from_u128(5)),
                subject: None,
                body: "body".into(),
                payload: serde_json::json!({"kind": "message", "subject": null, "body": "body"}),
                created_at: Timestamp::UNIX_EPOCH,
            }],
        }
    }

    fn dispatcher(queue: Arc<FakeQueue>, webhook: Option<Arc<FakeChannel>>, email: Option<Arc<FakeChannel>>, secrets: bool) -> Dispatcher {
        let channels = ChannelSet {
            webhook: webhook.map(|c| c as Arc<dyn Channel>),
            email: email.map(|c| c as Arc<dyn Channel>),
        };
        let secrets = secrets.then(|| Arc::new(OpenAll) as Arc<dyn WebhookSecrets>);
        Dispatcher::new(queue, channels, secrets, settings())
    }

    fn counter(recorder: &DebuggingRecorder, name: &str, labels: &[(&str, &str)]) -> u64 {
        recorder
            .snapshotter()
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, v)| {
                let DebugValue::Counter(n) = v else { return None };
                let key = key.key();
                (key.name() == name && labels.iter().all(|(k, want)| key.labels().any(|l| l.key() == *k && l.value() == *want))).then_some(n)
            })
            .sum()
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_is_transient() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        let mut slow = FakeChannel::new(ChannelKind::Webhook, sent());
        slow.delay = settings().send_timeout * 2;
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(slow)), None, true);
        assert_eq!(d.run_pass(&rx).await, 1);
        assert_eq!(queue.records(), vec![SendResult::Transient("timeout".into())]);
    }

    /// Local review: the timeout log of an email send does not show the recipient address.
    #[tokio::test(start_paused = true)]
    async fn an_email_timeout_log_has_no_recipient() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Email)))]);
        let mut slow = FakeChannel::new(ChannelKind::Email, sent());
        slow.delay = settings().send_timeout * 2;
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), None, Some(Arc::new(slow)), false);
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        d.run_pass(&rx).await;
        assert_eq!(queue.records(), vec![SendResult::Transient("timeout".into())]);
        assert!(logs.text().contains("an outbox send timed out"), "{}", logs.text());
        assert!(logs.text().contains("kind=\"email\"") || logs.text().contains("kind=email"), "{}", logs.text());
        assert!(!logs.text().contains("a@example.com"), "{}", logs.text());
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_fault_pauses_every_email_send() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Email)))]);
        let email = Arc::new(FakeChannel::new(
            ChannelKind::Email,
            Box::new(|| SendResult::ChannelFault {
                reason: FaultReason::Auth,
                host_wide: true,
                detail: "smtp 535".into(),
            }),
        ));
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(webhook), Some(email.clone()), true);
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::ERROR);
        d.run_pass(&rx).await;
        assert_eq!(email.calls(), 1);
        assert_eq!(logs.text().matches("pauses every email send").count(), 1, "{}", logs.text());
        let before = queue.requests().len();
        d.run_pass(&rx).await;
        let requests = queue.requests();
        assert_eq!(requests[before].kinds, vec![ChannelKind::Webhook], "the email kind is paused");
        // The pause is `backoff(base, 1)` = 30 s. After it, email is claimed again.
        tokio::time::advance(Duration::from_secs(31)).await;
        let before = queue.requests().len();
        d.run_pass(&rx).await;
        assert_eq!(queue.requests()[before].kinds, vec![ChannelKind::Webhook, ChannelKind::Email]);
    }

    /// Local review: the host pause starts when the adapter reports the fault. It does not wait
    /// for the record, and a record that fails or times out does not cancel it.
    #[tokio::test(start_paused = true)]
    async fn a_host_fault_pauses_email_before_the_record_ends() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Email)))]);
        *queue.hang_record.lock().unwrap() = true;
        let email = Arc::new(FakeChannel::new(
            ChannelKind::Email,
            Box::new(|| SendResult::ChannelFault {
                reason: FaultReason::Auth,
                host_wide: true,
                detail: "smtp 535".into(),
            }),
        ));
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(webhook), Some(email.clone()), true);
        let task = tokio::spawn(d.run(rx));
        // The record hangs for its 10 s limit. The claim rounds in that time skip email.
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(email.calls(), 1);
        // The first round makes two requests: the email claim, then an empty one before the send.
        let requests = queue.requests();
        assert!(requests.len() >= 3, "{requests:?}");
        assert!(requests.iter().skip(2).all(|r| r.kinds == vec![ChannelKind::Webhook]), "{requests:?}");
        // After the record times out, email stays paused for the rest of the 30 s pause.
        tokio::time::sleep(Duration::from_secs(10)).await;
        let before = queue.requests().len();
        tokio::time::sleep(Duration::from_secs(5)).await;
        let requests = queue.requests();
        assert!(requests.len() > before);
        assert!(requests[before..].iter().all(|r| r.kinds == vec![ChannelKind::Webhook]), "{requests:?}");
        tx.send(()).unwrap();
        task.await.expect("join").expect("never an error");
    }

    #[tokio::test]
    async fn a_missing_secret_is_a_channel_fault_without_a_send() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(webhook.clone()), None, false);
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        assert_eq!(d.run_pass(&rx).await, 1);
        assert_eq!(webhook.calls(), 0);
        let records = queue.records();
        assert!(
            matches!(
                records.as_slice(),
                [SendResult::ChannelFault {
                    reason: FaultReason::Secret,
                    host_wide: false,
                    ..
                }]
            ),
            "{records:?}"
        );
        assert_eq!(counter(&recorder, names::AGENT_HOST_OUTBOX_CHANNEL_FAULTS_TOTAL, &[("kind", "webhook"), ("reason", "secret")]), 1);
    }

    #[tokio::test]
    async fn an_email_send_needs_no_secret() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Email)))]);
        let email = Arc::new(FakeChannel::new(ChannelKind::Email, sent()));
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), None, Some(email.clone()), false);
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        d.run_pass(&rx).await;
        assert_eq!(*email.calls.lock().unwrap(), vec![0], "one send with no secret");
        assert_eq!(queue.records(), vec![SendResult::Sent { provider_id: None }]);
        assert_eq!(counter(&recorder, names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, &[("kind", "email"), ("result", "sent")]), 1);
    }

    #[tokio::test]
    async fn a_webhook_send_gets_the_current_and_the_previous_secret() {
        let mut c = claim(ChannelKind::Webhook);
        c.channel.previous_secret = Some(vec![9; 40]);
        let queue = FakeQueue::new(vec![Ok(Some(c))]);
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let (_tx, rx) = watch::channel(());
        dispatcher(queue, Some(webhook.clone()), None, true).run_pass(&rx).await;
        assert_eq!(*webhook.calls.lock().unwrap(), vec![2]);
    }

    #[tokio::test]
    async fn a_pass_claims_one_head_per_channel_up_to_concurrency() {
        let queue = FakeQueue::new(vec![]);
        for _ in 0..10 {
            queue.push(claim(ChannelKind::Webhook));
        }
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(webhook.clone()), None, true);
        assert_eq!(d.run_pass(&rx).await, 8, "a full pass");
        let requests = queue.requests();
        assert_eq!(requests.len(), 8);
        for (i, r) in requests.iter().enumerate() {
            assert_eq!(r.busy.len(), i, "each claimed channel is busy for the rest of the pass");
        }
        assert_eq!(webhook.calls(), 8);
        assert_eq!(d.run_pass(&rx).await, 2);
    }

    #[tokio::test]
    async fn housekeeping_sets_the_approval_gauges() {
        let queue = FakeQueue::new(vec![]);
        *queue.housekept.lock().unwrap() = Some(Housekept {
            expired: 0,
            deleted: 0,
            oldest_pending_secs: vec![],
            dead: 0,
            expired_by_kind: vec![],
            approvals_open: 2,
            approvals_oldest_open_secs: 90.0,
        });
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue, None, None, false);
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        d.run_pass(&rx).await;
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        let gauge = |name: &str| snapshot.iter().find(|(key, _, _, _)| key.key().name() == name).map(|entry| &entry.3);
        assert_eq!(gauge(names::AGENT_HOST_APPROVALS_OPEN), Some(&DebugValue::Gauge(2.0.into())));
        assert_eq!(gauge(names::AGENT_HOST_APPROVAL_OLDEST_OPEN_SECONDS), Some(&DebugValue::Gauge(90.0.into())));
    }

    #[tokio::test]
    async fn housekeeping_expiry_counts_as_dead() {
        let queue = FakeQueue::new(vec![]);
        *queue.housekept.lock().unwrap() = Some(Housekept {
            expired: 1,
            deleted: 0,
            oldest_pending_secs: vec![(ChannelKind::Webhook, 12.0), (ChannelKind::Email, 0.0)],
            dead: 5,
            expired_by_kind: vec![(ChannelKind::Webhook, 2), (ChannelKind::Email, 1)],
            approvals_open: 0,
            approvals_oldest_open_secs: 0.0,
        });
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue, None, None, false);
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        d.run_pass(&rx).await;
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        let value = |name: &str, labels: &[(&str, &str)]| {
            snapshot
                .iter()
                .find(|(key, _, _, _)| key.key().name() == name && labels.iter().all(|(k, want)| key.key().labels().any(|l| l.key() == *k && l.value() == *want)))
                .map(|entry| &entry.3)
        };
        assert_eq!(
            value(names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, &[("kind", "webhook"), ("result", "dead")]),
            Some(&DebugValue::Counter(2))
        );
        assert_eq!(
            value(names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, &[("kind", "email"), ("result", "dead")]),
            Some(&DebugValue::Counter(1))
        );
        assert_eq!(value(names::AGENT_HOST_OUTBOX_DEAD_DELIVERIES, &[]), Some(&DebugValue::Gauge(5.0.into())));
        assert_eq!(
            value(names::AGENT_HOST_OUTBOX_OLDEST_PENDING_AGE_SECONDS, &[("kind", "webhook")]),
            Some(&DebugValue::Gauge(12.0.into()))
        );
        let Some(&DebugValue::Gauge(stamp)) = value(names::AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS, &[]) else {
            panic!("the expiry did not set the last-dead gauge");
        };
        assert!(stamp.into_inner() > 1_700_000_000.0, "{stamp}");
    }

    /// The value of the first sample of `name` that carries all `labels`.
    fn sample<'a>(snapshot: &'a [(metrics_util::CompositeKey, Option<metrics::Unit>, Option<metrics::SharedString>, DebugValue)], name: &str, labels: &[(&str, &str)]) -> Option<&'a DebugValue> {
        snapshot
            .iter()
            .find(|(key, _, _, _)| key.key().name() == name && labels.iter().all(|(k, want)| key.key().labels().any(|l| l.key() == *k && l.value() == *want)))
            .map(|entry| &entry.3)
    }

    #[test]
    fn prime_outbox_metrics_sets_both_dead_series_to_zero() {
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        super::prime_outbox_metrics();
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        for kind in ["webhook", "email"] {
            assert_eq!(
                sample(&snapshot, names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, &[("kind", kind), ("result", "dead")]),
                Some(&DebugValue::Counter(0)),
                "{kind}"
            );
        }
        assert_eq!(snapshot.len(), 2, "the prime sets the two dead series and nothing else");
    }

    #[tokio::test]
    async fn a_permanent_result_stamps_the_last_dead_gauge() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, Box::new(|| SendResult::Permanent("http 400".into()))));
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue, Some(webhook), None, true);
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        d.run_pass(&rx).await;
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        assert_eq!(
            sample(&snapshot, names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, &[("kind", "webhook"), ("result", "dead")]),
            Some(&DebugValue::Counter(1))
        );
        let Some(&DebugValue::Gauge(stamp)) = sample(&snapshot, names::AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS, &[]) else {
            panic!("a permanent result did not set the last-dead gauge");
        };
        assert!(stamp.into_inner() > 1_700_000_000.0, "{stamp}");
    }

    #[tokio::test]
    async fn a_sent_result_sets_no_last_dead_gauge() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue, Some(webhook), None, true);
        let recorder = DebuggingRecorder::new();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        d.run_pass(&rx).await;
        let snapshot = recorder.snapshotter().snapshot().into_vec();
        assert_eq!(
            sample(&snapshot, names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, &[("kind", "webhook"), ("result", "sent")]),
            Some(&DebugValue::Counter(1))
        );
        assert_eq!(sample(&snapshot, names::AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS, &[]), None);
    }

    #[tokio::test]
    async fn shutdown_starts_no_new_claim() {
        // A signal before the pass: no claim at all.
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        let (tx, rx) = watch::channel(());
        tx.send(()).unwrap();
        let d = dispatcher(queue.clone(), Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()))), None, true);
        assert_eq!(d.run_pass(&rx).await, 0);
        assert!(queue.requests().is_empty());

        // A signal during a send: the send is recorded, and the loop claims nothing more, even
        // though the pass was full.
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook))), Ok(Some(claim(ChannelKind::Webhook)))]);
        let (tx, rx) = watch::channel(());
        let mut webhook = FakeChannel::new(ChannelKind::Webhook, sent());
        webhook.on_send = Some(tx);
        let mut s = settings();
        s.concurrency = 1;
        let channels = ChannelSet {
            webhook: Some(Arc::new(webhook)),
            email: None,
        };
        let d = Dispatcher::new(queue.clone(), channels, Some(Arc::new(OpenAll)), s);
        tokio::time::timeout(Duration::from_secs(10), d.run(rx)).await.expect("the loop ends").expect("never an error");
        assert_eq!(queue.requests().len(), 1);
        assert_eq!(queue.records(), vec![SendResult::Sent { provider_id: None }]);
    }

    /// Final review I2: a receiver that accepts and then sends nothing holds only its own
    /// channel. The other channel's deliveries go out long before the hang's time limit.
    #[tokio::test(start_paused = true)]
    async fn a_hanging_send_holds_only_its_own_channel() {
        let hung = claim(ChannelKind::Webhook);
        let other = claim(ChannelKind::Webhook);
        let queue = FakeQueue::new(vec![]);
        queue.push(hung.clone());
        for _ in 0..3 {
            let mut next = claim(ChannelKind::Webhook);
            next.channel = other.channel.clone();
            queue.push(next);
        }
        let mut webhook = FakeChannel::new(ChannelKind::Webhook, sent());
        webhook.hang = Some(hung.channel.id);
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(webhook)), None, true);
        let task = tokio::spawn(d.run(rx));
        // Three sends of the other channel, one at a time, take at most three poll intervals.
        // The hang's time limit is 30 s.
        tokio::time::sleep(Duration::from_secs(10)).await;
        let records = queue.records.lock().unwrap().clone();
        let other_sent = records.iter().filter(|(c, r)| c.channel.id == other.channel.id && *r == SendResult::Sent { provider_id: None }).count();
        assert_eq!(other_sent, 3, "every delivery of the other channel is sent; records: {records:?}");
        assert!(records.iter().all(|(c, _)| c.channel.id != hung.channel.id), "the hung send is still in flight");
        // Each claim names the hung channel as busy while its send is in flight.
        assert!(queue.requests().iter().skip(1).all(|r| r.busy.contains(&hung.channel.id)));
        tx.send(()).unwrap();
        task.await.expect("join").expect("never an error");
        // Shutdown waits for the hung send, which ends as a timeout and is recorded.
        let records = queue.records.lock().unwrap().clone();
        assert!(records.iter().any(|(c, r)| c.channel.id == hung.channel.id && *r == SendResult::Transient("timeout".into())));
    }

    /// Final review P8: after the signal the loop waits for a send in flight, up to the send
    /// limit, and records it.
    #[tokio::test(start_paused = true)]
    async fn shutdown_waits_for_a_send_in_flight() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        let mut slow = FakeChannel::new(ChannelKind::Webhook, sent());
        slow.delay = Duration::from_secs(25);
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(slow)), None, true);
        let bound = d.shutdown_bound();
        assert!(bound > settings().send_timeout + super::RECORD_TIMEOUT, "{bound:?}");
        let started = tokio::time::Instant::now();
        let task = tokio::spawn(d.run(rx));
        tokio::time::sleep(Duration::from_secs(1)).await;
        tx.send(()).unwrap();
        task.await.expect("join").expect("never an error");
        assert!(started.elapsed() >= Duration::from_secs(25), "the loop waited for the send");
        assert_eq!(queue.records(), vec![SendResult::Sent { provider_id: None }]);
    }

    /// Final review P8: a record that never answers ends at its own limit, so the shutdown wait
    /// stays inside the bound.
    #[tokio::test(start_paused = true)]
    async fn a_hanging_record_ends_at_its_limit() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        *queue.hang_record.lock().unwrap() = true;
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()))), None, true);
        let bound = d.shutdown_bound();
        let started = tokio::time::Instant::now();
        let task = tokio::spawn(d.run(rx));
        tokio::time::sleep(Duration::from_secs(1)).await;
        tx.send(()).unwrap();
        tokio::time::timeout(bound, task).await.expect("the loop ends inside the bound").expect("join").expect("never an error");
        assert!(started.elapsed() >= super::RECORD_TIMEOUT, "the loop waited for the record limit");
        assert_eq!(queue.records().len(), 1);
    }

    /// Final review I3: housekeeping runs once per interval, not once per claim round.
    #[tokio::test(start_paused = true)]
    async fn housekeeping_runs_on_its_own_interval() {
        let queue = FakeQueue::new(vec![]);
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()))), None, true);
        let task = tokio::spawn(d.run(rx));
        // 59 s: about 30 claim rounds, one housekeeping run.
        tokio::time::sleep(Duration::from_secs(59)).await;
        assert!(queue.requests().len() >= 25, "{} claim rounds", queue.requests().len());
        assert_eq!(*queue.housekeeps.lock().unwrap(), 1);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(*queue.housekeeps.lock().unwrap(), 2);
        // A run that changes a full batch runs again after the poll interval.
        *queue.housekept.lock().unwrap() = Some(Housekept {
            expired: 0,
            deleted: 100,
            oldest_pending_secs: vec![],
            dead: 0,
            expired_by_kind: vec![],
            approvals_open: 0,
            approvals_oldest_open_secs: 0.0,
        });
        // t = 61 s. The run at 120 s changes a full batch, so one more runs at 122 s.
        tokio::time::sleep(Duration::from_secs(62)).await;
        assert_eq!(*queue.housekeeps.lock().unwrap(), 4, "the full batch run, then one more after the poll interval");
        tx.send(()).unwrap();
        task.await.expect("join").expect("never an error");
    }

    #[tokio::test(start_paused = true)]
    async fn a_queue_error_does_not_end_the_loop() {
        let queue = FakeQueue::new(vec![Err(RepositoryError::Store("boom".into())), Ok(Some(claim(ChannelKind::Webhook)))]);
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()))), None, true);
        let task = tokio::spawn(d.run(rx));
        // The first tick fails; the next tick (2 s later) sends.
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!task.is_finished(), "the loop runs on after a queue error");
        assert_eq!(queue.records(), vec![SendResult::Sent { provider_id: None }]);
        tx.send(()).unwrap();
        task.await.expect("join").expect("never an error");
    }

    /// PR review: a host pause that starts while a claim is pending stops the send of that
    /// claim. The claim is released, and nothing is recorded. A webhook send is not affected.
    #[tokio::test]
    async fn a_host_pause_after_the_claim_releases_an_email_claim() {
        let queue = FakeQueue::new(vec![]);
        let mail = claim(ChannelKind::Email);
        let hook = claim(ChannelKind::Webhook);
        queue.push(mail.clone());
        queue.push(hook.clone());
        let email = Arc::new(FakeChannel::new(ChannelKind::Email, sent()));
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(webhook.clone()), Some(email.clone()), true);
        // The pause starts after the claim request named the kinds (the fake ignores `kinds`).
        d.pauses.pause(ChannelKind::Email, FaultReason::Auth, "smtp 535");
        d.run_pass(&rx).await;
        assert_eq!(email.calls(), 0, "no email send in the pause");
        assert_eq!(webhook.calls(), 1);
        let released: Vec<Uuid> = queue.releases.lock().unwrap().iter().map(|c| c.head).collect();
        assert_eq!(released, vec![mail.head]);
        assert_eq!(queue.records(), vec![SendResult::Sent { provider_id: None }], "only the webhook send");
    }

    /// PR review: a send starts only when the claim lease still covers the send and the record.
    /// A slow claim leaves too little lease: the claim is released, not sent.
    #[tokio::test(start_paused = true)]
    async fn a_claim_with_a_short_lease_is_released_not_sent() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        // 120 s lease - 30 s send - 10 s record = 80 s of slack.
        *queue.claim_delay.lock().unwrap() = Duration::from_secs(81);
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(webhook.clone()), None, true);
        d.run_pass(&rx).await;
        assert_eq!(webhook.calls(), 0);
        assert_eq!(queue.releases.lock().unwrap().len(), 1);
        assert!(queue.records().is_empty());
        // A claim inside the slack is sent.
        queue.push(claim(ChannelKind::Webhook));
        *queue.claim_delay.lock().unwrap() = Duration::from_secs(79);
        d.run_pass(&rx).await;
        assert_eq!(webhook.calls(), 1);
    }

    /// PR review: the send task resets the host fault count when it records a success. The loop
    /// may join that task after a host fault of another send, and the join must not clear it.
    #[tokio::test]
    async fn a_late_join_of_a_success_keeps_a_newer_host_fault() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Email)))]);
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), None, Some(Arc::new(FakeChannel::new(ChannelKind::Email, sent()))), false);
        let faults = || d.pauses.kinds.lock().unwrap().get(&ChannelKind::Email).map(|p| p.faults);
        d.pauses.kinds.lock().unwrap().entry(ChannelKind::Email).or_default().faults = 3;
        let mut flight = super::InFlight::default();
        d.claim_round(&mut flight, &rx).await;
        // The success is recorded, and the loop has not joined its task yet.
        while queue.records().is_empty() {
            tokio::task::yield_now().await;
        }
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        assert_eq!(faults(), Some(0), "the send task reset the count");
        // Another email send reports a host fault before the join.
        d.pauses.pause(ChannelKind::Email, FaultReason::Auth, "smtp 535");
        assert_eq!(faults(), Some(1));
        assert!(d.join_one(&mut flight).await.is_some());
        assert_eq!(faults(), Some(1), "the join keeps the newer host fault");
    }

    /// PR review: a claim that returns after the shutdown signal starts no send.
    #[tokio::test]
    async fn a_claim_that_returns_after_the_signal_starts_no_send() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        let (tx, rx) = watch::channel(());
        *queue.on_claim.lock().unwrap() = Some(tx);
        let webhook = Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()));
        let d = dispatcher(queue.clone(), Some(webhook.clone()), None, true);
        tokio::time::timeout(Duration::from_secs(10), d.run(rx)).await.expect("the loop ends").expect("never an error");
        assert_eq!(queue.requests().len(), 1);
        assert_eq!(webhook.calls(), 0, "no send after the signal");
        assert!(queue.records().is_empty());
    }

    /// PR review: a housekeeping run that waits (for example for a row lock) does not stop the
    /// claims, and the shutdown does not wait for it.
    #[tokio::test(start_paused = true)]
    async fn a_hanging_housekeeping_run_blocks_neither_claims_nor_shutdown() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        *queue.hang_housekeep.lock().unwrap() = true;
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()))), None, true);
        let task = tokio::spawn(d.run(rx));
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(queue.records(), vec![SendResult::Sent { provider_id: None }], "the claim went on");
        // The run ends at its time limit; the next one starts at the next interval.
        tokio::time::sleep(super::HOUSEKEEPING_TIMEOUT + super::HOUSEKEEPING_INTERVAL).await;
        assert_eq!(*queue.housekeeps.lock().unwrap(), 2);
        let signalled = tokio::time::Instant::now();
        tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("the loop ends").expect("join").expect("never an error");
        assert!(signalled.elapsed() < Duration::from_secs(1), "the shutdown did not wait for housekeeping");
    }

    /// PR review: a claim that waits for the database is cut off by the shutdown signal.
    #[tokio::test(start_paused = true)]
    async fn a_hanging_claim_does_not_delay_shutdown() {
        let queue = FakeQueue::new(vec![]);
        *queue.hang_claim.lock().unwrap() = true;
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()))), None, true);
        let task = tokio::spawn(d.run(rx));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(queue.requests().len(), 1, "the claim is pending");
        let signalled = tokio::time::Instant::now();
        tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("the loop ends").expect("join").expect("never an error");
        assert!(signalled.elapsed() < Duration::from_secs(1), "the shutdown did not wait for the claim");
    }

    /// PR review round 2: a claim that waits (for example for a row lock) does not stop a
    /// housekeeping run from starting, so its time limit of 30 s holds.
    #[tokio::test(start_paused = true)]
    async fn a_slow_claim_does_not_stop_housekeeping_from_running() {
        let queue = FakeQueue::new(vec![]);
        *queue.claim_delay.lock().unwrap() = Duration::from_secs(300);
        *queue.hang_housekeep.lock().unwrap() = true;
        let (tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()))), None, true);
        let task = tokio::spawn(d.run(rx));
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert_eq!(queue.requests().len(), 1, "the claim is still pending");
        assert_eq!(*queue.housekeeps.lock().unwrap(), 1, "the housekeeping run was polled during the claim");
        // The run ends at 30 s and the next one starts at 90 s, while the same claim still waits.
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(queue.requests().len(), 1, "the claim is still pending");
        assert_eq!(*queue.housekeeps.lock().unwrap(), 2, "a second housekeeping run started during the claim");
        tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("the loop ends").expect("join").expect("never an error");
    }

    /// The deliver root of the trace export (SMA-798 spec 7.3), captured with an exporter that
    /// lists it.
    fn deliver_capture() -> (paigasus_telemetry::testing::Capture, tracing::subscriber::DefaultGuard) {
        paigasus_telemetry::testing::capture(&paigasus_telemetry::testing::traces_config(&[("a", &["agent_host.outbox.deliver"], true)]))
    }

    fn one_deliver(cap: &paigasus_telemetry::testing::Capture) -> paigasus_telemetry::testing::FinishedSpan {
        let spans: Vec<_> = cap.spans("a").into_iter().filter(|s| s.name == "agent_host.outbox.deliver").collect();
        assert_eq!(spans.len(), 1, "{spans:#?}");
        let span = spans.into_iter().next().expect("one span");
        assert_eq!(span.parent_span_id, "0000000000000000", "a root: {span:?}");
        // A delivery is not part of a run trace, so it holds no Langfuse id.
        for key in [paigasus_telemetry::SESSION_ID_KEY, paigasus_telemetry::USER_ID_KEY] {
            assert!(!span.attributes.contains_key(key), "{key}: {span:?}");
        }
        span
    }

    #[tokio::test]
    async fn the_deliver_span_has_the_head_run_and_the_digest_size() {
        let mut digest = claim(ChannelKind::Webhook);
        digest.digest_id = Some(Uuid::new_v4());
        let template = digest.items[0].clone();
        digest.items = (0..3u128)
            .map(|i| ClaimedItem {
                delivery: Uuid::new_v4(),
                seq: i64::try_from(i).unwrap() + 1,
                run: RunId::new(template.run.org(), Uuid::from_u128(50 + i)),
                subject: Some(format!("SUBJECT-MARK-{i}")),
                body: format!("BODY-MARK-{i}"),
                ..template.clone()
            })
            .collect();
        let head_run = digest.items[0].run.uuid();
        let texts: Vec<String> = digest.items.iter().flat_map(|i| [i.subject.clone().unwrap(), i.body.clone()]).collect();
        let queue = FakeQueue::new(vec![Ok(Some(digest))]);
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(queue.clone(), Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent()))), None, true);
        let (cap, _guard) = deliver_capture();
        assert_eq!(d.run_pass(&rx).await, 1);
        let span = one_deliver(&cap);
        let a = &span.attributes;
        assert_eq!(a["paigasus.outbox.kind"], "webhook");
        assert_eq!(a["paigasus.outbox.result"], "sent");
        assert_eq!(a["paigasus.run.id"], head_run.to_string());
        assert_eq!(a["paigasus.outbox.digest_size"], "3");
        assert!(a.keys().all(|k| !k.contains("subject") && !k.contains("body")), "{a:?}");
        for text in &texts {
            assert!(a.values().all(|v| !v.contains(text.as_str())), "{text} in {a:?}");
        }
        // An event inside the send becomes a span event. It must not carry a subject or a body.
        for event in &span.events {
            let e = &event.attributes;
            assert!(e.keys().all(|k| !k.contains("subject") && !k.contains("body")), "{event:?}");
            for text in &texts {
                assert!(!event.name.contains(text.as_str()), "{text} in {event:?}");
                assert!(e.values().all(|v| !v.contains(text.as_str())), "{text} in {event:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_single_send_has_no_digest_size() {
        let single = claim(ChannelKind::Webhook);
        let head_run = single.items[0].run.uuid();
        let queue = FakeQueue::new(vec![Ok(Some(single))]);
        let (_tx, rx) = watch::channel(());
        let d = dispatcher(
            queue.clone(),
            Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, Box::new(|| SendResult::Permanent("410".into()))))),
            None,
            true,
        );
        let (cap, _guard) = deliver_capture();
        assert_eq!(d.run_pass(&rx).await, 1);
        let span = one_deliver(&cap);
        assert_eq!(span.attributes["paigasus.outbox.result"], "permanent");
        assert_eq!(span.attributes["paigasus.run.id"], head_run.to_string());
        assert!(!span.attributes.contains_key("paigasus.outbox.digest_size"), "{span:?}");
    }

    #[tokio::test]
    async fn a_refused_send_has_the_result_refused() {
        let queue = FakeQueue::new(vec![Ok(Some(claim(ChannelKind::Webhook)))]);
        let (_tx, rx) = watch::channel(());
        let channels = ChannelSet {
            webhook: Some(Arc::new(FakeChannel::new(ChannelKind::Webhook, sent())) as Arc<dyn Channel>),
            email: None,
        };
        // A claim lease shorter than the send time limit: the send task refuses the send.
        let short = OutboxLoopSettings {
            claim_ttl: Duration::from_secs(1),
            ..settings()
        };
        let d = Dispatcher::new(queue.clone(), channels, Some(Arc::new(OpenAll) as Arc<dyn WebhookSecrets>), short);
        let (cap, _guard) = deliver_capture();
        assert_eq!(d.run_pass(&rx).await, 1);
        assert_eq!(queue.releases.lock().unwrap().len(), 1, "the claim was released");
        assert_eq!(one_deliver(&cap).attributes["paigasus.outbox.result"], "refused");
    }
}
