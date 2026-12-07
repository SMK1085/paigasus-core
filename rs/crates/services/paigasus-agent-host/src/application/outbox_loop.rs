// SPDX-License-Identifier: Apache-2.0

//! The outbox dispatcher loop (SMA-792 spec 5.5).
//!
//! **A pass.** Housekeeping first (the age rule, retention and the gauges). Then claim up to
//! `concurrency` lane heads, each on another channel: every claimed channel is `busy` for the
//! rest of the pass, so one pass sends at most one head per channel. Each claim is sent in its
//! own task, with no transaction open (A5), under `send_timeout`, and then recorded. A pass that
//! claims `concurrency` heads is full, and the loop runs the next pass at once.
//!
//! **Faults.** A channel fault keeps the delivery `pending`, and the queue pauses the channel. A
//! host fault (`host_wide`, for example an SMTP 535) also pauses every send of its kind on this
//! replica, in memory, for `backoff(fault_backoff_base, n)`, where `n` counts the host faults in
//! a row of the kind. A success of the kind resets `n`.
//!
//! **Shutdown.** The pass reads the shutdown watch before each claim. After the signal it makes
//! no new claim, and the sends in flight end within `send_timeout` and are recorded. A claim that
//! is never recorded expires and is claimed again (at-least-once).
//!
//! **Errors.** A queue error is logged and ends the claims of the pass. A housekeeping error is
//! logged and the pass goes on to claim. A panic in a send task is logged; its claim expires. The
//! loop never returns an error.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use paigasus_agent_host_core::outbox::{Channel, ChannelKind, ClaimRequest, ClaimedSend, DeliveryQueue, FaultReason, Housekept, Recorded, SendResult, WebhookSecret, WebhookSecrets, address, backoff};
use paigasus_agent_host_core::ports::RepositoryError;
use paigasus_observability::names;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::Instant;
use uuid::Uuid;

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
    result: SendResult,
    recorded: Result<Recorded, RepositoryError>,
}

/// The outbox dispatcher.
pub struct Dispatcher {
    queue: Arc<dyn DeliveryQueue>,
    channels: ChannelSet,
    secrets: Option<Arc<dyn WebhookSecrets>>,
    settings: OutboxLoopSettings,
    pauses: Mutex<HashMap<ChannelKind, HostPause>>,
}

impl Dispatcher {
    #[must_use]
    pub fn new(queue: Arc<dyn DeliveryQueue>, channels: ChannelSet, secrets: Option<Arc<dyn WebhookSecrets>>, settings: OutboxLoopSettings) -> Self {
        Dispatcher {
            queue,
            channels,
            secrets,
            settings,
            pauses: Mutex::new(HashMap::new()),
        }
    }

    /// The kinds that a claim can ask for: an adapter exists and no host pause holds the kind.
    fn kinds(&self) -> Vec<ChannelKind> {
        let now = Instant::now();
        let pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        [ChannelKind::Webhook, ChannelKind::Email]
            .into_iter()
            .filter(|k| self.channels.get(*k).is_some())
            .filter(|k| pauses.get(k).and_then(|p| p.until).is_none_or(|until| until <= now))
            .collect()
    }

    /// One pass. It returns the number of claims. It never fails: an error is logged.
    pub async fn run_pass(&self, shutdown: &watch::Receiver<()>) -> usize {
        match self.queue.housekeep().await {
            Ok(h) => record_housekeeping(&h),
            Err(error) => tracing::warn!(%error, "outbox housekeeping failed; the next pass tries again"),
        }
        let mut busy = Vec::new();
        let mut sends = JoinSet::new();
        while busy.len() < self.settings.concurrency {
            if shutdown.has_changed().unwrap_or(true) {
                break;
            }
            let kinds = self.kinds();
            if kinds.is_empty() {
                break;
            }
            let claim = match self.queue.claim(&ClaimRequest { kinds, busy: busy.clone() }).await {
                Ok(Some(claim)) => claim,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "an outbox claim failed; the pass ends");
                    break;
                }
            };
            busy.push(claim.channel.id);
            let Some(channel) = self.channels.get(claim.channel.kind).cloned() else {
                // The claim asked only for kinds with an adapter, so this is a queue defect. The
                // claim expires and is claimed again.
                tracing::error!(delivery = %claim.head, kind = claim.channel.kind.as_str(), "the queue returned a claim of a kind that this replica cannot send");
                continue;
            };
            let secrets = self.secrets.clone();
            let queue = self.queue.clone();
            let timeout = self.settings.send_timeout;
            sends.spawn(async move {
                let result = send(&*channel, secrets.as_deref(), &claim, timeout).await;
                let recorded = queue.record(&claim, &result).await;
                SendOutcome {
                    kind: claim.channel.kind,
                    head: claim.head,
                    channel: claim.channel.id,
                    result,
                    recorded,
                }
            });
        }
        while let Some(joined) = sends.join_next().await {
            match joined {
                Ok(outcome) => self.finish(outcome),
                Err(error) => tracing::error!(%error, "an outbox send task ended without a result; its claim expires and is claimed again"),
            }
        }
        busy.len()
    }

    /// Count, log and apply the host pause for one send.
    fn finish(&self, outcome: SendOutcome) {
        let SendOutcome {
            kind,
            head,
            channel,
            result,
            recorded,
        } = outcome;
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
        if let Some(label) = label {
            metrics::counter!(names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, "kind" => kind.as_str(), "result" => label).increment(1);
        }
        match result {
            SendResult::Sent { .. } => {
                let mut pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
                pauses.entry(kind).or_default().faults = 0;
            }
            SendResult::Permanent(error) => {
                tracing::warn!(delivery = %head, %channel, kind = kind.as_str(), %error, "an outbox delivery failed for good");
            }
            SendResult::Transient(_) => {}
            SendResult::ChannelFault { reason, host_wide, detail } => {
                metrics::counter!(names::AGENT_HOST_OUTBOX_CHANNEL_FAULTS_TOTAL, "kind" => kind.as_str(), "reason" => reason.as_str()).increment(1);
                tracing::warn!(%channel, kind = kind.as_str(), reason = reason.as_str(), %detail, "an outbox channel faulted; the channel is paused");
                if host_wide {
                    self.pause_host(kind, reason, &detail);
                }
            }
        }
    }

    /// Start a host pause of `kind`, unless one is already running. One error log per pause.
    fn pause_host(&self, kind: ChannelKind, reason: FaultReason, detail: &str) {
        let now = Instant::now();
        let mut pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        let pause = pauses.entry(kind).or_default();
        if pause.until.is_some_and(|until| until > now) {
            return;
        }
        pause.faults = pause.faults.saturating_add(1);
        let wait = backoff(self.settings.fault_backoff_base, pause.faults);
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

    /// Run a pass at each tick until the shutdown watch changes. A full pass starts the next pass
    /// at once. A pass is never cut short by the shutdown arm: it reads the watch itself.
    ///
    /// # Errors
    ///
    /// None. `main` treats an ended task as fatal, so the loop returns `Ok(())` only on shutdown.
    pub async fn run(self, mut shutdown: watch::Receiver<()>) -> anyhow::Result<()> {
        // An absolute deadline: a relative `sleep` in a `select!` restarts on every arm.
        let mut next = Instant::now();
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(next) => {}
                _ = shutdown.changed() => return Ok(()),
            }
            loop {
                let claimed = self.run_pass(&shutdown).await;
                if shutdown.has_changed().unwrap_or(true) {
                    return Ok(());
                }
                if claimed < self.settings.concurrency {
                    break;
                }
            }
            next = Instant::now() + self.settings.poll_interval;
        }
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
        metrics::counter!(names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL, "kind" => kind.as_str(), "result" => "dead").increment(*n);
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
        tracing::debug!(delivery = %claim.head, target = %redacted_target(claim), "an outbox send timed out");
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

/// The target as a log may show it: scheme and host only for a webhook.
fn redacted_target(claim: &ClaimedSend) -> String {
    match claim.channel.kind {
        ChannelKind::Webhook => address::redact_url(&claim.channel.target),
        ChannelKind::Email => claim.channel.target.clone(),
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
        async fn claim(&self, req: &ClaimRequest) -> Result<Option<ClaimedSend>, RepositoryError> {
            self.requests.lock().unwrap().push(req.clone());
            self.claims.lock().unwrap().pop_front().unwrap_or(Ok(None))
        }
        async fn record(&self, claim: &ClaimedSend, result: &SendResult) -> Result<Recorded, RepositoryError> {
            self.records.lock().unwrap().push((claim.clone(), result.clone()));
            Ok(Recorded::Applied)
        }
        async fn housekeep(&self) -> Result<Housekept, RepositoryError> {
            Ok(self.housekept.lock().unwrap().take().unwrap_or(Housekept {
                expired: 0,
                deleted: 0,
                oldest_pending_secs: vec![(ChannelKind::Webhook, 0.0), (ChannelKind::Email, 0.0)],
                dead: 0,
                expired_by_kind: vec![],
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
    }

    impl FakeChannel {
        fn new(kind: ChannelKind, answer: Behaviour) -> Self {
            FakeChannel {
                kind,
                delay: Duration::ZERO,
                answer,
                calls: Mutex::new(Vec::new()),
                on_send: None,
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
        async fn send(&self, _claim: &ClaimedSend, secrets: &[WebhookSecret]) -> SendResult {
            self.calls.lock().unwrap().push(secrets.len());
            if let Some(tx) = &self.on_send {
                tx.send(()).unwrap();
            }
            tokio::time::sleep(self.delay).await;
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
        }
    }

    fn claim(kind: ChannelKind) -> ClaimedSend {
        let org = Uuid::from_u128(1);
        ClaimedSend {
            head: Uuid::new_v4(),
            attempts: 1,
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
    async fn housekeeping_expiry_counts_as_dead() {
        let queue = FakeQueue::new(vec![]);
        *queue.housekept.lock().unwrap() = Some(Housekept {
            expired: 1,
            deleted: 0,
            oldest_pending_secs: vec![(ChannelKind::Webhook, 12.0), (ChannelKind::Email, 0.0)],
            dead: 5,
            expired_by_kind: vec![(ChannelKind::Webhook, 2), (ChannelKind::Email, 1)],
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
}
