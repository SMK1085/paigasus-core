// SPDX-License-Identifier: Apache-2.0

//! Layered configuration: defaults, then `agent-host.toml`, then `AGENT_HOST_*` variables.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use figment::providers::{Env, Format, Serialized, Toml};
use figment::{Figment, error::Error as FigmentError};
use ipnet::IpNet;
use paigasus_agent_host_core::claim::ClaimConfig;
use paigasus_agent_host_core::external_agent::ProbeTiming;
use paigasus_agent_host_core::memory::MemoryCaps;
use paigasus_agent_host_core::mid_run::MidRunPolicy;
use paigasus_agent_host_core::retry::RetryPolicy;
use paigasus_agent_host_core::timer::{TimerCaps, WALK_BOUND};
use paigasus_egress_core::{HostPattern, OperatorLimits, parse_domain_pattern};
use paigasus_tls::listener::GrpcTlsConfig;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::adapters::approvals::issuer::IssuerSettings;
use crate::adapters::approvals::token::TokenKeys;
use crate::adapters::helikon::gateway_model::IN_RUN_RETRY_AFTER_MAX;
use crate::adapters::memory_s3::keys::{KeyPrefix, PrefixError};
use crate::adapters::nats::channels::filters_overlap;
use crate::adapters::nats::{DURABLE_NAME, STREAM_NAME};
use crate::adapters::persistence::delivery_queue::QueueSettings;
use crate::adapters::persistence::scheduler::SchedulerSettings;
use crate::application::approver_clients::{ApproverClients, ApproverClientsError};
use crate::application::inbox_sampler::SamplerSettings;
use crate::application::lease_keeper::{KeeperTiming, KeeperTimingError};
use crate::application::outbox_loop::{OutboxLoopSettings, RECORD_TIMEOUT};
use crate::application::scheduler_loop::LoopSettings;
use crate::application::worker::breaker::HostFaultSettings;

/// A connection URL that can hold a password. `Debug` and `Serialize` print a fixed placeholder.
/// Read the real value with [`RedactedUrl::as_str`].
#[derive(Clone, PartialEq, Eq)]
pub struct RedactedUrl(String);

impl RedactedUrl {
    /// The real URL, for a connection constructor. Never log the result.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for RedactedUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RedactedUrl").field(&"<redacted>").finish()
    }
}

impl<'de> Deserialize<'de> for RedactedUrl {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer).map(RedactedUrl)
    }
}

impl Serialize for RedactedUrl {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str("<redacted>")
    }
}

/// The top-level keys that [`Config`] reads. A test compares the list with the struct.
const KNOWN_KEYS: &[&str] = &[
    "http_addr",
    "database_url",
    "log_level",
    "metrics",
    "migration",
    "worker",
    "lease",
    "claim",
    "ingress",
    "iam",
    "mid_run",
    "nats",
    "memory",
    "screen",
    "timers",
    "inbox_sampler",
    "outbox",
    "approvals",
    "run",
    "retry",
    "grpc_addr",
    "grpc_tls",
    "agents",
    "gateway",
    "models",
    "permissions",
    "egress",
    "sandbox",
    "telemetry",
    "external_agents",
];

/// The service configuration.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    pub http_addr: SocketAddr,
    /// The Postgres connection string. The agent host needs its own database.
    pub database_url: RedactedUrl,
    pub log_level: String,
    pub metrics: MetricsConfig,
    pub migration: MigrationConfig,
    pub worker: WorkerConfig,
    pub lease: LeaseConfig,
    pub claim: ClaimSettings,
    pub ingress: IngressConfig,
    /// The IAM link of the ingress. The HTTP ingress is on only when this section is set.
    #[serde(default)]
    pub iam: Option<IamClientConfig>,
    pub mid_run: MidRunConfig,
    /// The NATS source (spec §9.1). No `[nats]` section means no NATS task.
    #[serde(default)]
    pub nats: Option<NatsConfig>,
    pub memory: MemoryConfig,
    /// The screen of inbox events (SMA-853).
    pub screen: ScreenConfig,
    pub timers: TimersConfig,
    /// The inbox sampler (SMA-910). It runs with the worker pool.
    pub inbox_sampler: InboxSamplerConfig,
    /// The outbox of `send_message` (SMA-792).
    pub outbox: OutboxConfig,
    /// The approval requests of deferred tool calls. No `[approvals]` section means that a new
    /// deferral stays a deny. It needs `[iam]` and the outbox.
    #[serde(default)]
    pub approvals: Option<ApprovalsConfig>,
    /// The run limits of the worker (spec §6.12).
    pub run: RunSettings,
    /// The retry delay of a failed run (spec §6.9, §6.12).
    pub retry: RetrySettings,
    /// The gRPC listener of `AgentService` (spec §6.5). Needs `[iam]`.
    #[serde(default)]
    pub grpc_addr: Option<SocketAddr>,
    /// The certificate of the gRPC listener (SMA-1064). `None` (the default): the listener is plain
    /// text. Needs `grpc_addr`.
    #[serde(default)]
    pub grpc_tls: Option<GrpcTlsConfig>,
    /// The removed `[[agents]]` key. Only `validate` reads it, to refuse it (spec §6.9, A5).
    #[serde(default, rename = "agents", skip_serializing)]
    pub removed_agents: Option<figment::value::Value>,
    /// The model gateway (spec §7.4). The live model catalog reads the models of its key from IAM
    /// (`ModelService`, SMA-986), so a host that runs agents needs `[gateway]` and `[iam]`.
    #[serde(default)]
    pub gateway: Option<GatewayConfig>,
    /// The removed `[[models]]` key. Only `validate` reads it, to refuse it (SMA-986).
    #[serde(default, rename = "models", skip_serializing)]
    pub removed_models: Option<figment::value::Value>,
    /// The tool-call permission check (SMA-793). The worker needs it. It needs `[iam]`,
    /// `[gateway]` and `[nats]`.
    #[serde(default)]
    pub permissions: Option<PermissionsConfig>,
    /// The egress proxy and the credential vault (SMA-919). No `[egress]` section means no
    /// credential API.
    #[serde(default)]
    pub egress: Option<EgressConfig>,
    /// The OS sandbox of the Bash tool (SMA-925). No `[sandbox]` section means no Bash tool. It
    /// needs `[egress]`.
    #[serde(default)]
    pub sandbox: Option<SandboxConfig>,
    /// The trace export (SMA-798 phase 2). No exporter means no trace layer.
    #[serde(default)]
    pub telemetry: TelemetryConfig,
    /// The registry of external agents (SMA-1039).
    #[serde(default)]
    pub external_agents: ExternalAgentsConfig,
}

/// The `[external_agents]` section (SMA-1039).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExternalAgentsConfig {
    /// The most active external agents of one organization. Range 1 to 500. The list of routes for
    /// the gateway has no pages. 500 routes with the longest credential, URL and description can
    /// exceed the 4 MiB limit of a gRPC message, so the gateway permits more
    /// (`AGENT_ROUTES_DECODE_LIMIT` in `paigasus-gateway`). If you change this range or one of these
    /// lengths, change that limit too.
    pub max_per_org: u32,
    /// The file with the public key of the gateway, 32 bytes (SMA-1045). The host seals the
    /// credential of an external agent to it. The path must be absolute. The host reads the file on
    /// each seal, so a missing file does not stop the start. With no setting, the host refuses each
    /// write of a credential.
    pub recipient_public_key_file: Option<PathBuf>,
    /// The time from a claim of a health probe to the next due time, before the jitter (SMA-1047).
    /// Range 10 to 3600.
    pub health_period_secs: u64,
    /// The length of a claim of a probe. Range 10 to 3600.
    pub claim_secs: u64,
    /// The time from a stored detection of the framework to the next detection probe, before the jitter
    /// (SMA-1052). Range 3600 to 604800.
    pub detection_period_secs: u64,
}

impl ExternalAgentsConfig {
    /// The times of the health probe.
    #[must_use]
    pub fn probe_timing(&self) -> ProbeTiming {
        ProbeTiming {
            period: Duration::from_secs(self.health_period_secs),
            claim: Duration::from_secs(self.claim_secs),
        }
    }
}

impl Default for ExternalAgentsConfig {
    fn default() -> Self {
        Self {
            max_per_org: 50,
            recipient_public_key_file: None,
            health_period_secs: 60,
            claim_secs: 60,
            detection_period_secs: 86_400,
        }
    }
}

/// The `[telemetry]` section. It holds only `[telemetry.traces]` today.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TelemetryConfig {
    /// The trace exporters and their shared settings (spec 7.2).
    pub traces: paigasus_telemetry::TracesConfig,
}

/// The event screen (SMA-853). `min_severity` has no effect with `adapter = "allow_all"`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenConfig {
    pub adapter: ScreenAdapter,
    pub min_severity: ScreenSeverity,
}

/// The event screen adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenAdapter {
    /// Pass every event.
    AllowAll,
    /// Flag an event that holds an injection marker.
    InjectionMarkers,
}

/// The lowest severity that flags an event. A copy of the kernel enum, so that the config does
/// not depend on the serde form of the kernel type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenSeverity {
    Info,
    Low,
    Medium,
    High,
}

impl ScreenSeverity {
    /// The config spelling of the value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// The kernel severity.
    #[must_use]
    pub fn to_severity(self) -> paigasus_agent_host_core::screen::Severity {
        use paigasus_agent_host_core::screen::Severity;
        match self {
            Self::Info => Severity::Info,
            Self::Low => Severity::Low,
            Self::Medium => Severity::Medium,
            Self::High => Severity::High,
        }
    }
}

/// The outbox of the `send_message` tool (SMA-792). Every number has a range that
/// [`Config::validate`] checks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct OutboxConfig {
    /// Run the dispatcher loop. `false` stops only the dispatcher: `send_message` still queues
    /// messages.
    pub enabled: bool,
    /// The time between two claim rounds of the dispatcher. When every slot is full, a send that
    /// ends starts the next round at once. Range 1 to 300.
    pub poll_interval_secs: u64,
    /// The most sends in flight on this replica, each on another channel. Range 1 to 64.
    pub concurrency: u32,
    /// The time limit of one send. A send that takes longer is a transient error. Range 1 to
    /// 3600, and more than [`SMTP_SEND_TIMEOUT_SECS`] when `smtp` is set. `claim_ttl_secs` must
    /// be more than this plus the record limit plus [`OUTBOX_CLAIM_MARGIN_SECS`].
    pub send_timeout_secs: u64,
    /// The most messages that one run can queue. Range 1 to 50.
    pub max_messages_per_run: u32,
    /// The claim lease of a send: a claim that is not recorded in this time is claimed again.
    /// Range 10 to 3600, and more than `send_timeout_secs` plus the record limit
    /// ([`RECORD_TIMEOUT`], 10 s) plus [`OUTBOX_CLAIM_MARGIN_SECS`].
    pub claim_ttl_secs: u64,
    /// A delivery older than this goes `dead` with `last_error = 'expired'`. The age starts at the
    /// message's `created_at`, or at `redriven_at` after a redrive. Range 1 to 8760.
    pub max_age_hours: u64,
    /// The first retry delay. It doubles with each attempt, up to 1 hour. Range 1 to 3600.
    pub backoff_base_secs: u64,
    /// Sent, digested and dead deliveries older than this are deleted. Range 1 to 3650, and
    /// `retention_days * 24` must be more than `max_age_hours`.
    pub retention_days: u32,
    /// The hourly rate limit of the exempt deliveries (approval requests) of one channel. It is
    /// separate from the channel's own `rate_limit_per_hour`. Range 1 to 1000.
    pub exempt_rate_limit_per_hour: u32,
    /// The most held messages of one lane in one digest. Range 2 to 500.
    pub digest_max_items: u32,
    /// The most characters of one message body in a digest; a longer body is cut. Range 100 to
    /// 16384 (the body limit of `send_message`).
    pub digest_item_max_chars: u32,
    /// The file with the 32-byte key that seals webhook secrets. `None` means no key.
    #[serde(default)]
    pub secret_key_file: Option<std::path::PathBuf>,
    /// The webhook channel.
    #[serde(default)]
    pub webhook: OutboxWebhookConfig,
    /// The SMTP relay of the email channel. `None` means the email channel is off: this replica
    /// never claims an `email` delivery.
    #[serde(default)]
    pub smtp: Option<SmtpConfig>,
}

/// The margin of `outbox.claim_ttl_secs` over the send limit and the record limit, for the time
/// between the claim and the start of the send.
pub const OUTBOX_CLAIM_MARGIN_SECS: u64 = 5;

/// The time limit of one SMTP step and of a whole SMTP send, in seconds. The email adapter uses
/// it. `outbox.send_timeout_secs` must be more than it when `outbox.smtp` is set, so that the
/// adapter, not the outer limit, classifies a slow relay.
pub const SMTP_SEND_TIMEOUT_SECS: u64 = 20;

/// The most rows that one outbox housekeeping statement changes (the age rule and retention). A
/// pass that has more work leaves it for the next pass.
pub const OUTBOX_HOUSEKEEPING_BATCH: u32 = 100;

impl OutboxConfig {
    /// The settings of the dispatcher loop. The host pause after a host fault (for example an
    /// SMTP 535) uses the same back-off base as a delivery retry.
    #[must_use]
    pub fn loop_settings(&self) -> OutboxLoopSettings {
        OutboxLoopSettings {
            poll_interval: Duration::from_secs(self.poll_interval_secs),
            // `validate` holds the value in 1 to 64.
            concurrency: self.concurrency as usize,
            send_timeout: Duration::from_secs(self.send_timeout_secs),
            fault_backoff_base: Duration::from_secs(self.backoff_base_secs),
            housekeeping_batch: u64::from(OUTBOX_HOUSEKEEPING_BATCH),
            claim_ttl: Duration::from_secs(self.claim_ttl_secs),
        }
    }

    /// The settings of the Postgres delivery queue.
    #[must_use]
    pub fn queue_settings(&self) -> QueueSettings {
        QueueSettings {
            claim_ttl: Duration::from_secs(self.claim_ttl_secs),
            max_age: Duration::from_secs(self.max_age_hours.saturating_mul(3600)),
            backoff_base: Duration::from_secs(self.backoff_base_secs),
            retention_days: self.retention_days,
            batch: OUTBOX_HOUSEKEEPING_BATCH,
            exempt_rate_limit_per_hour: self.exempt_rate_limit_per_hour,
            digest_max_items: self.digest_max_items,
        }
    }
}

/// How the SMTP connection is secured (`outbox.smtp.tls`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SmtpTls {
    /// Connect in plain text, then upgrade with `STARTTLS`. The upgrade is required.
    Starttls,
    /// TLS from the first byte (SMTPS).
    Implicit,
    /// No TLS. Only with `allow_plaintext = true`: a development flag.
    None,
}

/// The SMTP relay of the email channel (SMA-792, spec §5.8). It holds no password: the password
/// is read from `password_file` at start and is never logged.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SmtpConfig {
    /// The relay host name.
    pub host: String,
    /// The relay port.
    pub port: u16,
    /// How the connection is secured. Default `starttls`.
    #[serde(default = "default_smtp_tls")]
    pub tls: SmtpTls,
    /// The login name. It goes with `password_file`: set both or neither.
    #[serde(default)]
    pub username: Option<String>,
    /// A file with the password (a trailing line break is removed).
    #[serde(default)]
    pub password_file: Option<std::path::PathBuf>,
    /// The one fixed sender address (`From`). Its domain is the domain of every `Message-ID`.
    pub from: String,
    /// A PEM file of extra trust anchors for the relay. It ADDS to the root store of the SMTP
    /// client. It does not replace it. The bundle must hold roots only.
    #[serde(default)]
    pub extra_ca_bundle_path: Option<std::path::PathBuf>,
    /// A development flag: allow `tls = "none"`. Default `false`.
    #[serde(default)]
    pub allow_plaintext: bool,
}

fn default_smtp_tls() -> SmtpTls {
    SmtpTls::Starttls
}

/// The webhook channel of the outbox (SMA-792).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct OutboxWebhookConfig {
    /// A development flag: allow a webhook target with a private or other not globally
    /// reachable address. Default `false`. [`Config::validate`] logs a warning when it is on.
    #[serde(default)]
    pub allow_private_targets: bool,
    /// A PEM file of extra trust anchors for webhook targets. It ADDS to the platform roots. It
    /// does not replace them. The bundle must hold roots only.
    /// `adapters::outbox::webhook::read_extra_roots` reads it.
    #[serde(default)]
    pub extra_ca_bundle_path: Option<std::path::PathBuf>,
}

/// The `[approvals]` section: the approval requests of deferred tool calls. The section is
/// optional. Without it, a new deferral stays a deny and the reply routes are not mounted.
/// Every number has a range that [`Config::validate`] checks. The section holds paths, not keys.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsConfig {
    /// The file with the HMAC key of the tokens: at least 32 bytes. The whole file is the key.
    /// Every replica reads the same file.
    pub token_key_file: PathBuf,
    /// The file with the old key of a rotation: at least 32 bytes. It only verifies tokens.
    #[serde(default)]
    pub previous_token_key_file: Option<PathBuf>,
    /// The base of the confirmation page. An `https` URL with no query and no fragment.
    pub link_base_url: String,
    /// The time from the defer commit to the expiry. Range 300 to 2592000.
    #[serde(default = "default_approvals_ttl_secs")]
    pub ttl_secs: u32,
    /// The cut length of the display copy of the arguments. Range 256 to 16384.
    #[serde(default = "default_approvals_display_args_max_bytes")]
    pub display_args_max_bytes: usize,
    /// The most open calls of one inbox. Range 1 to 500.
    #[serde(default = "default_approvals_max_open_per_inbox")]
    pub max_open_per_inbox: u32,
    /// A development flag: allow an `http` link. Default `false`.
    #[serde(default)]
    pub allow_plaintext_link: bool,
    /// The OAuth clients whose access tokens can read and decide an approval (SMA-954). Required:
    /// 1 to 16 entries. The issuer must equal the issuer that IAM reports, byte for byte.
    #[serde(default)]
    pub approver_clients: Vec<ApproverClientConfig>,
}

/// One approver client: an issuer and a client id (spec 6.3).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApproverClientConfig {
    pub issuer: String,
    pub client_id: String,
}

fn default_approvals_ttl_secs() -> u32 {
    259_200
}

fn default_approvals_display_args_max_bytes() -> usize {
    4096
}

fn default_approvals_max_open_per_inbox() -> u32 {
    20
}

impl ApprovalsConfig {
    /// The settings of the approval issuer.
    #[must_use]
    pub fn issuer_settings(&self) -> IssuerSettings {
        IssuerSettings {
            link_base_url: self.link_base_url.clone(),
            ttl_secs: self.ttl_secs,
            display_args_max_bytes: self.display_args_max_bytes,
        }
    }

    /// The validated approver clients.
    ///
    /// # Errors
    /// An [`ApproverClientsError`] when the list breaks a rule of spec 6.3.
    pub fn approver_clients(&self) -> Result<ApproverClients, ApproverClientsError> {
        ApproverClients::new(self.approver_clients.iter().map(|c| (c.issuer.clone(), c.client_id.clone())).collect())
    }

    /// The checks of the section alone. The key files are read last.
    fn validate(&self) -> Result<(), ConfigError> {
        self.approver_clients().map_err(ConfigError::ApproverClients)?;
        for (key, value, min, max) in [
            ("approvals.ttl_secs", u64::from(self.ttl_secs), 300, 2_592_000),
            ("approvals.display_args_max_bytes", self.display_args_max_bytes as u64, 256, 16_384),
            ("approvals.max_open_per_inbox", u64::from(self.max_open_per_inbox), 1, 500),
        ] {
            if !(min..=max).contains(&value) {
                return Err(ConfigError::ValueOutOfRange { key, value, min, max });
            }
        }
        let url = url::Url::parse(&self.link_base_url).map_err(|_| ConfigError::ApprovalsLinkUnparsable)?;
        match url.scheme() {
            "https" => {}
            "http" if self.allow_plaintext_link => {}
            "http" => return Err(ConfigError::ApprovalsLinkPlaintext),
            _ => return Err(ConfigError::ApprovalsLinkScheme),
        }
        if url.query().is_some() {
            return Err(ConfigError::ApprovalsLinkQuery);
        }
        if url.fragment().is_some() {
            return Err(ConfigError::ApprovalsLinkFragment);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ConfigError::ApprovalsLinkUserinfo);
        }
        // The issuer uses the raw text. So the raw text must be the URL that was checked. The
        // parser adds a `/` to an empty path, so one trailing `/` may differ.
        let normal = url.as_str();
        if normal != self.link_base_url && normal.strip_suffix('/') != Some(self.link_base_url.as_str()) {
            return Err(ConfigError::ApprovalsLinkNotNormal);
        }
        TokenKeys::from_files(&self.token_key_file, self.previous_token_key_file.as_deref()).map(|_| ())
    }
}

/// The timers (spec §9.1, §9.2). Every number has a range that [`Config::validate`] checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct TimersConfig {
    /// Run the scheduler loop. `false` stops only the loop. The tools still work.
    pub enabled: bool,
    /// The time between two passes. Range 1 to 300.
    pub poll_interval_secs: u64,
    /// The most rows that one pass processes. Range 1 to 1000.
    pub pass_limit: u32,
    /// `SET LOCAL statement_timeout` for each fire transaction. Range 100 to 60000.
    pub statement_timeout_ms: u64,
    /// The smallest civil gap between two slots of a schedule. Range 60 to 86400.
    pub min_schedule_interval_secs: u64,
    /// The most active `agent` timers of one inbox. Range 1 to 1000.
    pub max_active_per_inbox: u32,
    /// The latest follow-up, and the window for the first slot of a schedule. Range 1 to 366.
    /// The cap is the window of the civil gap check (`CIVIL_GAP_WINDOW_DAYS`), so a slot that the
    /// check does not see is never inside the horizon.
    pub max_horizon_days: u32,
    /// The failed fire attempts after which a timer goes to `failed`. Range 1 to 1000.
    pub max_fire_attempts: u32,
    /// The shortest follow-up, from the time of the tool call. Range 1 to 86400.
    pub min_follow_up_delay_secs: u64,
    /// The most `agent` timers that one inbox can make in a rolling 24 hours. Range 1 to 10000.
    pub max_agent_timers_created_per_day: u32,
}

impl TimersConfig {
    /// The caps of the timer tools, as the core type.
    #[must_use]
    pub fn to_caps(&self) -> TimerCaps {
        TimerCaps {
            min_schedule_interval_secs: self.min_schedule_interval_secs,
            max_active_per_inbox: self.max_active_per_inbox,
            max_horizon_days: self.max_horizon_days,
            min_follow_up_delay_secs: self.min_follow_up_delay_secs,
            max_agent_timers_created_per_day: self.max_agent_timers_created_per_day,
        }
    }

    /// The time between two passes.
    #[must_use]
    pub fn poll_interval(&self) -> Duration {
        Duration::from_secs(self.poll_interval_secs)
    }

    /// The statement timeout of one fire transaction.
    #[must_use]
    pub fn statement_timeout(&self) -> Duration {
        Duration::from_millis(self.statement_timeout_ms)
    }

    /// The settings of the scheduler loop.
    #[must_use]
    pub fn loop_settings(&self) -> LoopSettings {
        LoopSettings {
            poll_interval: self.poll_interval(),
            pass_limit: self.pass_limit,
        }
    }

    /// The settings of the scheduler. The back-off base is the poll interval.
    #[must_use]
    pub fn scheduler_settings(&self) -> SchedulerSettings {
        SchedulerSettings {
            statement_timeout: self.statement_timeout(),
            max_fire_attempts: self.max_fire_attempts,
            backoff_base: self.poll_interval(),
            walk_bound: WALK_BOUND,
        }
    }
}

/// The inbox sampler (SMA-910 spec §5.3): the task that reads the inbox lag, the pending count and
/// the archived-pending count. [`Config::validate`] checks the ranges and that `timeout_secs` is
/// less than `interval_secs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InboxSamplerConfig {
    /// The time between two reads. Range 1 to 60.
    pub interval_secs: u64,
    /// The statement timeout and the client deadline of one read. Range 1 to 60, and less than
    /// `interval_secs`.
    pub timeout_secs: u64,
}

impl InboxSamplerConfig {
    /// The settings of the sampler loop.
    #[must_use]
    pub fn settings(&self) -> SamplerSettings {
        SamplerSettings {
            interval: Duration::from_secs(self.interval_secs),
            timeout: Duration::from_secs(self.timeout_secs),
        }
    }
}

/// The agent memory store.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MemoryConfig {
    /// The store backend. A backend switch does not move data (spec 6.8).
    pub backend: MemoryBackend,
    pub caps: MemoryCapsConfig,
    /// The S3 settings. Required when `backend` is `s3`. Not allowed with another backend.
    #[serde(default)]
    pub s3: Option<MemoryS3Config>,
}

/// The memory backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryBackend {
    Postgres,
    S3,
}

/// The settings of the S3 memory backend. No credential key exists here: the client reads
/// credentials only from the environment (see the README).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MemoryS3Config {
    /// The bucket name. 3 to 63 characters of `a-z`, `0-9`, `.` and `-`. It starts and ends with a
    /// letter or a digit. It has no `..`.
    pub bucket: String,
    /// The key prefix of the store. The rules of `KeyPrefix::parse` apply.
    pub prefix: String,
    /// The region. The default is `us-east-1`.
    #[serde(default = "default_s3_region")]
    pub region: String,
    /// The endpoint URL of an S3-compatible store. Not set means AWS. It has the scheme `http` or
    /// `https`, and no user name, password, query or fragment.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// Use path-style addressing. The default is `true` when `endpoint` is set or the bucket name
    /// has a `.`, else `false`. With `false` and an `endpoint`, the endpoint must already hold
    /// the bucket.
    #[serde(default)]
    pub path_style: Option<bool>,
    /// Allow an `http` endpoint. For local tests and development only.
    #[serde(default)]
    pub allow_http: bool,
    /// A PEM file of extra trust anchors. It ADDs to the platform roots. It does not replace them.
    /// The bundle must hold roots only. The client reads the file once at boot.
    #[serde(default)]
    pub extra_ca_bundle_path: Option<String>,
    /// The time limit of one change set, in seconds. At least 1, and less than `lease.ttl_secs`.
    #[serde(default = "default_s3_apply_deadline_secs")]
    pub apply_deadline_secs: u64,
}

fn default_s3_region() -> String {
    "us-east-1".to_string()
}

fn default_s3_apply_deadline_secs() -> u64 {
    10
}

impl MemoryS3Config {
    /// Whether the client uses path-style addressing.
    #[must_use]
    pub fn path_style(&self) -> bool {
        // A bucket name with a `.` gives a host name that the AWS wildcard certificate does not
        // match, so the AWS default is path-style for it.
        self.path_style.unwrap_or(self.endpoint.is_some() || self.bucket.contains('.'))
    }

    /// The parsed key prefix. Call it only after [`Config::validate`] returned `Ok`.
    #[must_use]
    pub fn prefix(&self) -> KeyPrefix {
        KeyPrefix::parse(&self.prefix).expect("memory.s3.prefix is valid: call Config::validate first")
    }

    /// The checks of the S3 section. The error texts hold no endpoint text.
    fn validate(&self, lease_ttl_secs: u64) -> Result<(), ConfigError> {
        let b = &self.bucket;
        let edge = |c: Option<char>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if !(3..=63).contains(&b.len())
            || !b.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
            || !edge(b.chars().next())
            || !edge(b.chars().next_back())
            || b.contains("..")
        {
            return Err(ConfigError::MemoryS3Bucket(b.clone()));
        }
        KeyPrefix::parse(&self.prefix).map_err(ConfigError::MemoryS3Prefix)?;
        if let Some(endpoint) = &self.endpoint {
            let url = reqwest::Url::parse(endpoint).map_err(|_| ConfigError::MemoryS3EndpointUnparsable)?;
            if url.scheme() != "http" && url.scheme() != "https" {
                return Err(ConfigError::MemoryS3EndpointScheme);
            }
            if !url.username().is_empty() || url.password().is_some() {
                return Err(ConfigError::MemoryS3EndpointUserinfo);
            }
            if url.query().is_some() {
                return Err(ConfigError::MemoryS3EndpointQuery);
            }
            if url.fragment().is_some() {
                return Err(ConfigError::MemoryS3EndpointFragment);
            }
            if url.scheme() == "http" && !self.allow_http {
                return Err(ConfigError::MemoryS3HttpNotAllowed);
            }
        }
        // `Some("")` is what an empty environment variable gives. Padding would reach `fs::read`.
        if let Some(path) = self.extra_ca_bundle_path.as_deref()
            && (path.is_empty() || path != path.trim())
        {
            return Err(ConfigError::MemoryS3CaPathBlank);
        }
        if self.apply_deadline_secs < 1 || self.apply_deadline_secs >= lease_ttl_secs {
            return Err(ConfigError::MemoryS3DeadlineOutOfRange {
                deadline: self.apply_deadline_secs,
                ttl: lease_ttl_secs,
            });
        }
        Ok(())
    }
}

/// The memory limits. Every value is greater than 0. `max_loaded_file_bytes` is at most `max_file_bytes`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MemoryCapsConfig {
    pub max_file_bytes: u64,
    pub max_store_bytes: u64,
    pub max_store_files: u64,
    pub max_loaded_file_bytes: u64,
}

impl MemoryCapsConfig {
    /// The limits as the core type.
    #[must_use]
    pub fn to_caps(&self) -> MemoryCaps {
        MemoryCaps {
            max_file_bytes: self.max_file_bytes,
            max_store_bytes: self.max_store_bytes,
            max_store_files: self.max_store_files,
            max_loaded_file_bytes: self.max_loaded_file_bytes,
        }
    }
}

/// The NATS source (spec §9.1).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NatsConfig {
    pub url: RedactedUrl,
    /// The credentials file of the `agent-host-consumer` identity.
    #[serde(default)]
    pub creds_file: Option<String>,
    /// A CA bundle for the NATS TLS link. The bundle replaces the system root certificates, so it
    /// must hold every root that the server chain needs.
    #[serde(default)]
    pub ca_file: Option<String>,
    pub stream: String,
    pub durable: String,
    pub channels: Vec<ChannelConfig>,
}

/// The NATS connection of the decision recorder (SMA-793 spec §5.8): the identity
/// `agent-host-decision-publisher` in the `PAIGASUS_GATEWAY` account. The `[permissions]` section
/// holds it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionsNatsConfig {
    pub url: RedactedUrl,
    /// The credentials file of the `agent-host-decision-publisher` identity.
    #[serde(default)]
    pub creds_file: Option<String>,
    /// A CA bundle for the NATS TLS link. The bundle REPLACES the system root certificates, so it
    /// must hold every root that the server chain needs.
    #[serde(default)]
    pub ca_file: Option<String>,
}

/// The default of `permissions.decision_timeout_ms` (SMA-793 spec §5.7).
pub const DEFAULT_DECISION_TIMEOUT_MS: u64 = 5000;

fn default_decision_timeout_ms() -> u64 {
    DEFAULT_DECISION_TIMEOUT_MS
}

fn default_egress_ports() -> Vec<u16> {
    vec![443]
}

fn default_egress_max_credentials() -> u32 {
    32
}

fn default_egress_seal_timeout_secs() -> u64 {
    10
}

/// The `[egress]` section (SMA-919). No key holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EgressConfig {
    /// The control socket of the sidecar. An absolute path.
    pub control_socket: PathBuf,
    /// The host patterns that an agent may name in `egress_domains`. Exact hosts and `*.base`.
    /// This does not limit the hosts of a credential.
    #[serde(default)]
    pub allow_domains: Vec<String>,
    /// The ports that a credential host may use.
    #[serde(default = "default_egress_ports")]
    pub allowed_ports: Vec<u16>,
    /// The private ranges that a credential may allow, as CIDR text.
    #[serde(default)]
    pub allow_private_cidrs: Vec<String>,
    /// The most credentials of one principal. Range 1 to 1024.
    #[serde(default = "default_egress_max_credentials")]
    pub max_credentials_per_principal: u32,
    /// The time limit of one seal call. Range 1 to 60.
    #[serde(default = "default_egress_seal_timeout_secs")]
    pub seal_timeout_secs: u64,
}

impl EgressConfig {
    /// The operator limits of the credential validation. Call it after `Config::validate`: an
    /// entry that does not parse is left out.
    #[must_use]
    pub fn limits(&self) -> OperatorLimits {
        OperatorLimits {
            allowed_ports: self.allowed_ports.clone(),
            allow_private_cidrs: self.allow_private_cidrs.iter().filter_map(|c| c.parse::<IpNet>().ok()).collect(),
            max_credentials_per_principal: self.max_credentials_per_principal,
        }
    }

    /// The parsed `allow_domains`. Call it after `Config::validate`: an entry that does not
    /// parse is left out.
    #[must_use]
    pub fn domain_limit(&self) -> Vec<HostPattern> {
        self.allow_domains.iter().filter_map(|d| parse_domain_pattern(d).ok()).collect()
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if !self.control_socket.is_absolute() {
            return Err(ConfigError::EgressControlSocketRelative);
        }
        for (i, entry) in self.allow_domains.iter().enumerate() {
            if parse_domain_pattern(entry).is_err() {
                return Err(ConfigError::EgressDomain(i));
            }
        }
        let mut seen = std::collections::HashSet::new();
        if self.allowed_ports.is_empty() || self.allowed_ports.iter().any(|p| *p == 0 || !seen.insert(*p)) {
            return Err(ConfigError::EgressPorts);
        }
        // The sidecar uses an egress domain on port 443 only, and it refuses to start when
        // `allow_domains` is set without 443. Refuse the same setting here.
        if !self.allow_domains.is_empty() && !self.allowed_ports.contains(&443) {
            return Err(ConfigError::EgressDomainsNeed443);
        }
        for (i, cidr) in self.allow_private_cidrs.iter().enumerate() {
            if cidr.parse::<IpNet>().is_err() {
                return Err(ConfigError::EgressPrivateCidr(i));
            }
        }
        if !(1..=1024).contains(&self.max_credentials_per_principal) {
            return Err(ConfigError::EgressMaxCredentials);
        }
        if !(1..=60).contains(&self.seal_timeout_secs) {
            return Err(ConfigError::EgressSealTimeout);
        }
        Ok(())
    }
}

fn default_sandbox_timeout_secs() -> u64 {
    30
}

fn default_sandbox_max_output_bytes() -> u64 {
    1 << 20
}

fn default_sandbox_tmp_size_bytes() -> u64 {
    256 << 20
}

fn default_sandbox_max_processes() -> u64 {
    512
}

fn default_sandbox_max_open_files() -> u64 {
    1024
}

fn default_sandbox_max_relay_connections() -> u64 {
    64
}

/// The `[sandbox]` section (SMA-925). No key holds a secret. The section is valid on every OS.
/// Only Linux builds the sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxConfig {
    /// The root file system of the sandbox. An absolute path. It is not inside `workspace_dir`.
    pub rootfs_dir: PathBuf,
    /// The parent of the work directories. An absolute path. It is not `/`, and it is not inside
    /// `rootfs_dir`. Use one directory for each agent-host process.
    pub workspace_dir: PathBuf,
    /// The time limit of one command, setup included. Range 1 to `run.timeout_secs`.
    #[serde(default = "default_sandbox_timeout_secs")]
    pub timeout_secs: u64,
    /// The most output bytes of one command. Range 1 KiB to 16 MiB.
    #[serde(default = "default_sandbox_max_output_bytes")]
    pub max_output_bytes: u64,
    /// The CPU time limit of one command. 1 or more, if set.
    #[serde(default)]
    pub cpu_seconds: Option<u64>,
    /// The largest file that a command may write. 1 MiB or more, if set.
    #[serde(default)]
    pub file_size_bytes: Option<u64>,
    /// The address space limit of one command. 64 MiB or more, if set.
    #[serde(default)]
    pub address_space_bytes: Option<u64>,
    /// The size of the `/tmp` file system. Range 1 MiB to 4 GiB.
    #[serde(default = "default_sandbox_tmp_size_bytes")]
    pub tmp_size_bytes: u64,
    /// The most processes of one command. Range 16 to 4096.
    #[serde(default = "default_sandbox_max_processes")]
    pub max_processes: u64,
    /// The most open files of one command. Range 16 to 65536.
    #[serde(default = "default_sandbox_max_open_files")]
    pub max_open_files: u64,
    /// The most connections that the relay in the sandbox accepts. Range 1 to 1024.
    #[serde(default = "default_sandbox_max_relay_connections")]
    pub max_relay_connections: u64,
}

/// Resolve `.` and `..` and drop a trailing `/`, with no file system access. The paths may not
/// exist on the build host. A `..` at the root is dropped.
fn normalize_lexically(path: &std::path::Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // A `..` at the root stays at the root: drop it. Any other path pops one part.
                if out.parent().is_some() {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

impl SandboxConfig {
    fn validate(&self, run_timeout_secs: u64) -> Result<(), ConfigError> {
        if !self.rootfs_dir.is_absolute() {
            return Err(ConfigError::SandboxPathRelative("sandbox.rootfs_dir"));
        }
        if !self.workspace_dir.is_absolute() {
            return Err(ConfigError::SandboxPathRelative("sandbox.workspace_dir"));
        }
        let rootfs = normalize_lexically(&self.rootfs_dir);
        let workspace = normalize_lexically(&self.workspace_dir);
        if workspace == std::path::Path::new("/") {
            return Err(ConfigError::SandboxWorkspaceIsRoot);
        }
        if workspace.starts_with(&rootfs) || rootfs.starts_with(&workspace) {
            return Err(ConfigError::SandboxPathsNested);
        }
        let check = |key: &'static str, value: u64, min: u64, max: u64| {
            if (min..=max).contains(&value) {
                Ok(())
            } else {
                Err(ConfigError::ValueOutOfRange { key, value, min, max })
            }
        };
        check("sandbox.timeout_secs", self.timeout_secs, 1, run_timeout_secs)?;
        check("sandbox.max_output_bytes", self.max_output_bytes, 1024, 16 << 20)?;
        if let Some(v) = self.cpu_seconds {
            check("sandbox.cpu_seconds", v, 1, u64::MAX)?;
        }
        if let Some(v) = self.file_size_bytes {
            check("sandbox.file_size_bytes", v, 1 << 20, u64::MAX)?;
        }
        if let Some(v) = self.address_space_bytes {
            check("sandbox.address_space_bytes", v, 64 << 20, u64::MAX)?;
        }
        check("sandbox.tmp_size_bytes", self.tmp_size_bytes, 1 << 20, 4 << 30)?;
        check("sandbox.max_processes", self.max_processes, 16, 4096)?;
        check("sandbox.max_open_files", self.max_open_files, 16, 65536)?;
        check("sandbox.max_relay_connections", self.max_relay_connections, 1, 1024)
    }
}

/// The `[permissions]` section (SMA-793 spec §5.7, §5.8). No key holds a secret: each `*_file`
/// key names a file that the boot reads once.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionsConfig {
    /// The IAM API key file for the policy source. One line.
    pub iam_api_key_file: String,
    /// The deadline of one decision, in ms. Range 1 to 60000. Raise it when the webhook or judge
    /// budgets of the gateway go up.
    #[serde(default = "default_decision_timeout_ms")]
    pub decision_timeout_ms: u64,
    /// The file that holds the key of the argument digest.
    pub digest_key_file: String,
    /// The id of the digest key. The record holds it.
    pub digest_key_id: String,
    /// The NATS link of the decision recorder.
    pub decisions: DecisionsNatsConfig,
}

/// One channel: one subject filter that feeds exactly one inbox (spec §9.1).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChannelConfig {
    pub subject: String,
    pub inbox: Uuid,
    /// The CloudEvents `source` of the events of this channel. It starts with `urn:paigasus:agents:nats:`.
    pub source: String,
}

/// The required prefix of a channel `source`.
const NATS_SOURCE_PREFIX: &str = "urn:paigasus:agents:nats:";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetricsConfig {
    pub enabled: bool,
    /// A separate metrics listener. Its port must differ from the port of `http_addr`.
    pub addr: Option<SocketAddr>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MigrationConfig {
    /// Seconds to wait for the migration advisory lock. Range 1 to 3600.
    pub lock_wait_secs: u64,
}

impl MigrationConfig {
    /// The configured wait as a `Duration`.
    #[must_use]
    pub fn lock_wait(&self) -> Duration {
        Duration::from_secs(self.lock_wait_secs)
    }
}

/// The worker (spec §6.1, §6.12). Every number has a range that [`Config::validate`] checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct WorkerConfig {
    pub enabled: bool,
    /// The number of runs that execute at the same time. Range 1 to 64.
    pub concurrency: u32,
    /// The time between two polls of the inbox claim. Range 100 to 60000.
    pub poll_interval_ms: u64,
    /// The most runs that one lease serves. Range 1 to 1000.
    pub max_runs_per_lease: u32,
    /// The number of host faults in a row after which the worker pauses its claims. Range 1 to 100.
    pub host_fault_pause_after: u32,
    /// The first pause after a series of host faults, in seconds. Each next pause is double, up to
    /// 600 seconds. Range 1 to 600.
    pub host_fault_pause_secs: u64,
}

impl WorkerConfig {
    /// The settings of the pause after host faults in a row.
    #[must_use]
    pub fn host_fault_settings(&self) -> HostFaultSettings {
        HostFaultSettings {
            pause_after: self.host_fault_pause_after,
            pause: Duration::from_secs(self.host_fault_pause_secs),
        }
    }
}

/// The limits of one run. Every number has a range that [`Config::validate`] checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct RunSettings {
    /// The most model turns of one run. Range 1 to 256.
    pub max_turns: u32,
    /// The time limit of one run. Range 1 to 3600.
    pub timeout_secs: u64,
}

/// The retry delay of a failed run. Every number has a range that [`Config::validate`] checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct RetrySettings {
    /// The delay before the first retry. Range 1 to 3600.
    pub base_delay_secs: u64,
    /// The cap of the delay. Range 1 to 86400, and at least the base.
    pub max_delay_secs: u64,
}

impl RetrySettings {
    /// The policy for the retry delay.
    #[must_use]
    pub fn to_policy(&self) -> RetryPolicy {
        RetryPolicy {
            base: Duration::from_secs(self.base_delay_secs),
            max: Duration::from_secs(self.max_delay_secs),
        }
    }
}

/// The model calls of one turn: the first call and two retries.
pub const IN_RUN_ATTEMPTS: u32 = 3;

/// The model gateway (spec §7.4). The API key is not in the config: `api_key_file` is the path of
/// a file that holds it. `Debug` and `Serialize` never write a user name or a password of
/// `base_url`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct GatewayConfig {
    /// The gateway URL. The scheme is `https`, or `http` for a loopback host. It has no user name,
    /// password, query or fragment. A path prefix is allowed.
    pub base_url: String,
    /// The path of the file that holds the gateway API key. It is not empty and has no spaces at
    /// the start or end.
    pub api_key_file: String,
    /// A PEM file of trust anchors. It REPLACES the platform roots. The file must hold every root
    /// that the gateway chain needs.
    #[serde(default)]
    pub ca_file: Option<String>,
    /// The time limit to make the connection. Range 100 to 60000. It counts in the run budget of
    /// `read_timeout_ms`, which has the rule.
    #[serde(default = "default_gateway_connect_timeout_ms")]
    pub connect_timeout_ms: u64,
    /// The time limit of each read, also of the wait for the response head. It must be more than
    /// the longest silent gap of the gateway stream: the tool-hold `ping` interval (SMA-750 D12,
    /// `tool_interception.keepalive_secs`, default 15 s) and the time that a model is silent. The
    /// gateway limits that time of a stream only with `stream_idle_timeout_secs` (default 300 s).
    /// Keep this value less than that. Range 1000 to 600000. Three times the sum of
    /// `connect_timeout_ms` and this value, plus two waits of 5000 ms, must be less than
    /// `run.timeout_secs` in milliseconds.
    #[serde(default = "default_gateway_read_timeout_ms")]
    pub read_timeout_ms: u64,
}

fn default_gateway_connect_timeout_ms() -> u64 {
    5000
}

fn default_gateway_read_timeout_ms() -> u64 {
    60_000
}

/// `base_url` without a user name and a password. A value that does not parse gives a fixed text.
fn redact_base_url(base_url: &str) -> String {
    match reqwest::Url::parse(base_url) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.to_string()
        }
        Err(_) => "<unparsable>".to_owned(),
    }
}

impl std::fmt::Debug for GatewayConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayConfig")
            .field("base_url", &redact_base_url(&self.base_url))
            .field("api_key_file", &self.api_key_file)
            .field("ca_file", &self.ca_file)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("read_timeout_ms", &self.read_timeout_ms)
            .finish()
    }
}

impl Serialize for GatewayConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("GatewayConfig", 5)?;
        st.serialize_field("base_url", &redact_base_url(&self.base_url))?;
        st.serialize_field("api_key_file", &self.api_key_file)?;
        st.serialize_field("ca_file", &self.ca_file)?;
        st.serialize_field("connect_timeout_ms", &self.connect_timeout_ms)?;
        st.serialize_field("read_timeout_ms", &self.read_timeout_ms)?;
        st.end()
    }
}

impl GatewayConfig {
    /// The checks of the `[gateway]` section. They do no I/O. The error texts name a key and hold
    /// no value of `base_url`.
    fn validate(&self, run_timeout_secs: u64) -> Result<(), ConfigError> {
        let url = reqwest::Url::parse(&self.base_url).map_err(|_| ConfigError::GatewayBaseUrlUnparsable)?;
        let scheme_ok = match url.scheme() {
            "https" => true,
            "http" => is_loopback_host(&self.base_url),
            _ => false,
        };
        if !scheme_ok {
            return Err(ConfigError::GatewayBaseUrlScheme);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(ConfigError::GatewayBaseUrlUserinfo);
        }
        if url.query().is_some() {
            return Err(ConfigError::GatewayBaseUrlQuery);
        }
        if url.fragment().is_some() {
            return Err(ConfigError::GatewayBaseUrlFragment);
        }
        if self.api_key_file.is_empty() || self.api_key_file != self.api_key_file.trim() {
            return Err(ConfigError::GatewayKeyPathBlank);
        }
        if let Some(path) = self.ca_file.as_deref()
            && (path.is_empty() || path != path.trim())
        {
            return Err(ConfigError::GatewayCaPathBlank);
        }
        for (key, value, min, max) in [
            ("gateway.connect_timeout_ms", self.connect_timeout_ms, 100, 60_000),
            ("gateway.read_timeout_ms", self.read_timeout_ms, 1000, 600_000),
        ] {
            if !(min..=max).contains(&value) {
                return Err(ConfigError::ValueOutOfRange { key, value, min, max });
            }
        }
        // Both values are in range here, and `run.timeout_secs` is at most 3600, so the products
        // cannot overflow. The connect and read timeouts of all attempts (the first call and two
        // retries) and the waits between them must fit in a run. A wait is at most the
        // `retry-after` cap, which is also the largest back-off delay. This is a lower bound, not
        // a guarantee: a read timeout bounds one read, so a stream that keeps sending data resets
        // it and one attempt can last longer.
        let attempts = u64::from(IN_RUN_ATTEMPTS);
        let wait_ms = IN_RUN_RETRY_AFTER_MAX.as_millis() as u64;
        if attempts * (self.connect_timeout_ms + self.read_timeout_ms) + (attempts - 1) * wait_ms >= run_timeout_secs * 1000 {
            return Err(ConfigError::GatewayReadTimeoutTooLong {
                connect_timeout_ms: self.connect_timeout_ms,
                read_timeout_ms: self.read_timeout_ms,
                run_timeout_secs,
            });
        }
        Ok(())
    }
}

/// The inbox lease (spec §8.6, §8.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct LeaseConfig {
    /// The time to live of a lease. Range 3 to 600, and at least three heartbeat intervals.
    pub ttl_secs: u64,
    /// The time between two heartbeats. Range 1 to 200.
    pub heartbeat_interval_secs: u64,
}

impl LeaseConfig {
    /// The keeper timing of this config. After [`Config::validate`] it is always `Ok`.
    pub fn keeper_timing(&self) -> Result<KeeperTiming, KeeperTimingError> {
        KeeperTiming::new(Duration::from_secs(self.ttl_secs), Duration::from_secs(self.heartbeat_interval_secs))
    }

    /// The statement timeout of one heartbeat: half the heartbeat interval, and at least 1 ms.
    /// It is shorter than the interval (spec §8.6). It is never 0 ms, because a Postgres
    /// `statement_timeout` of 0 removes the bound.
    #[must_use]
    pub fn heartbeat_statement_timeout(&self) -> Duration {
        (Duration::from_secs(self.heartbeat_interval_secs) / 2).max(Duration::from_millis(1))
    }
}

/// The claim settings (spec §8.4, §8.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct ClaimSettings {
    /// The maximum number of events in one claim. Range 1 to 500.
    pub batch_limit: u32,
    /// The attempts after which an event is dead. Range 1 to 100.
    pub max_attempts: u32,
    /// The time to live of a thread. Range 60 to 31536000.
    pub thread_ttl_secs: u64,
}

impl ClaimSettings {
    /// The `ClaimConfig` of the core crate.
    #[must_use]
    pub fn to_claim_config(&self) -> ClaimConfig {
        ClaimConfig {
            batch_limit: self.batch_limit,
            max_attempts: self.max_attempts,
            thread_ttl: Duration::from_secs(self.thread_ttl_secs),
        }
    }
}

/// The HTTP ingress (spec §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct IngressConfig {
    /// The largest request body. Range 1024 to 4194304.
    pub max_body_bytes: usize,
}

/// The outbound IAM gRPC link (spec §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct IamClientConfig {
    pub grpc_addr: String,
    pub tls: IamTlsConfig,
    /// The timeout of one IAM call. Range 100 to 30000.
    #[serde(default = "default_call_timeout_ms")]
    pub call_timeout_ms: u64,
}

fn default_call_timeout_ms() -> u64 {
    2000
}

/// D8: TLS is the default transport to `paigasus-iam`'s gRPC endpoint — the introspect call
/// carries raw caller-presented API keys, so the link must be encrypted unless an operator
/// EXPLICITLY opts into `loopback_insecure`, and even then only when `iam.grpc_addr` resolves
/// to a loopback host (checked in [`Config::validate`] — `Deserialize` alone can't see
/// the sibling `grpc_addr` field to validate against). An enum (rather than a `bool` `enabled`
/// flag + always-present cert-path options) makes "insecure but cert paths configured" or
/// "secure but disabled" unrepresentable at the type level; G4 matches on this to build the
/// tonic channel.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum IamTlsConfig {
    Tls {
        /// Custom CA bundle to trust. The client PINS to this CA alone — it REPLACES the
        /// system trust store, not adds to it. `None` = system trust store only.
        #[serde(default)]
        ca_cert_path: Option<String>,
        /// mTLS client certificate. Must be set together with `client_key_path` or not at
        /// all — G4 validates that pairing when it builds the tonic channel.
        #[serde(default)]
        client_cert_path: Option<String>,
        #[serde(default)]
        client_key_path: Option<String>,
    },
    LoopbackInsecure,
}

/// The mid-run policy (spec §11). Only `queue` passes [`Config::validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct MidRunConfig {
    pub policy: MidRunPolicy,
}

/// The config name of a mid-run policy, for the boot error.
fn policy_name(policy: &MidRunPolicy) -> &'static str {
    match policy {
        MidRunPolicy::Queue => "queue",
        MidRunPolicy::Fold => "fold",
        MidRunPolicy::Interrupt => "interrupt",
    }
}

/// A configuration value that is not valid.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("approvals.approver_clients: {0}")]
    ApproverClients(ApproverClientsError),
    #[error("metrics.addr must use a different port than http_addr")]
    MetricsPortClash,
    #[error("migration.lock_wait_secs must be between 1 and 3600 (got {0})")]
    LockWaitOutOfRange(u64),
    #[error("lease.ttl_secs must be between 3 and 600 (got {0})")]
    LeaseTtlOutOfRange(u64),
    #[error("lease.heartbeat_interval_secs must be between 1 and 200 (got {0})")]
    HeartbeatIntervalOutOfRange(u64),
    #[error("lease.ttl_secs ({ttl}) must be at least 3 x lease.heartbeat_interval_secs ({interval})")]
    LeaseTtlBelowThreeHeartbeats { ttl: u64, interval: u64 },
    #[error("claim.batch_limit must be between 1 and 500 (got {0})")]
    BatchLimitOutOfRange(u32),
    #[error("claim.max_attempts must be between 1 and 100 (got {0})")]
    MaxAttemptsOutOfRange(u32),
    #[error("claim.thread_ttl_secs must be between 60 and 31536000 (got {0})")]
    ThreadTtlOutOfRange(u64),
    #[error("ingress.max_body_bytes must be between 1024 and 4194304 (got {0})")]
    MaxBodyBytesOutOfRange(usize),
    #[error("external_agents.max_per_org must be between 1 and 500 (got {0})")]
    ExternalAgentsLimitOutOfRange(u32),
    #[error("external_agents.recipient_public_key_file must be an absolute path")]
    ExternalAgentsKeyFileRelative,
    #[error("iam.call_timeout_ms must be between 100 and 30000 (got {0})")]
    IamCallTimeoutOutOfRange(u64),
    #[error("iam.tls = \"loopback_insecure\" needs iam.grpc_addr to be a loopback host (127.0.0.0/8, localhost or ::1): the link carries raw credentials")]
    IamLoopbackInsecureNotLoopback,
    #[error("iam.tls = \"tls\" needs iam.grpc_addr to use the https scheme: an http address sends the credentials in plain text")]
    IamTlsNeedsHttps,
    #[error("mid_run.policy = \"{}\" is not supported: it needs the Helikon turn-boundary change (ADR (h)); use \"queue\"", policy_name(.0))]
    MidRunPolicyNotSupported(MidRunPolicy),
    #[error("nats.channels: the filters \"{a}\" and \"{b}\" can match the same subject")]
    NatsChannelsOverlap { a: String, b: String },
    #[error("nats.channels: the source \"{0}\" must start with \"urn:paigasus:agents:nats:\"")]
    NatsSourcePrefix(String),
    #[error("nats.channels: the source \"{0}\" has nothing after \"urn:paigasus:agents:nats:\"")]
    NatsSourceEmpty(String),
    #[error("nats.channels: a source has {0} characters; the limit is {1}")]
    NatsSourceTooLong(usize, usize),
    #[error("nats.channels: the source \"{0}\" is not a URI-reference (RFC 3986)")]
    NatsSourceNotUri(String),
    #[error("nats.channels: the source \"{0}\" is used by two channels")]
    NatsDuplicateSource(String),
    #[error("nats: the section needs at least one channel")]
    NatsNoChannel,
    #[error("nats.durable must be \"agent-host-inbox\" (got \"{0}\"): the NATS identity grants only that durable")]
    NatsDurableName(String),
    #[error("nats.stream must be \"IAM_EVENTS\" (got \"{0}\"): the NATS identity grants only that stream")]
    NatsStreamName(String),
    #[error("memory.caps.{0} must be greater than 0")]
    MemoryCapZero(&'static str),
    #[error("memory.caps.max_loaded_file_bytes must not be greater than memory.caps.max_file_bytes")]
    MemoryLoadedOverFile,
    #[error("memory.backend = \"s3\" needs a [memory.s3] section")]
    MemoryS3Missing,
    #[error("the [memory.s3] section is set, but memory.backend is not \"s3\"")]
    MemoryS3Unused,
    #[error("memory.s3.bucket \"{0}\" is not a valid bucket name: use 3 to 63 characters of a-z, 0-9, \".\" and \"-\", start and end with a letter or digit, and do not use \"..\"")]
    MemoryS3Bucket(String),
    #[error("memory.s3.prefix is not valid: {0}")]
    MemoryS3Prefix(PrefixError),
    #[error("memory.s3.endpoint is not a valid URL")]
    MemoryS3EndpointUnparsable,
    #[error("memory.s3.endpoint must use the scheme http or https")]
    MemoryS3EndpointScheme,
    #[error("memory.s3.endpoint must not hold a user name or a password")]
    MemoryS3EndpointUserinfo,
    #[error("memory.s3.endpoint must not hold a query")]
    MemoryS3EndpointQuery,
    #[error("memory.s3.endpoint must not hold a fragment")]
    MemoryS3EndpointFragment,
    #[error("memory.s3.endpoint uses http: set memory.s3.allow_http = true to allow it")]
    MemoryS3HttpNotAllowed,
    #[error("memory.s3.extra_ca_bundle_path must not be empty or have spaces at the start or end (leave the key out to add no bundle)")]
    MemoryS3CaPathBlank,
    #[error("memory.s3.apply_deadline_secs must be at least 1 and less than lease.ttl_secs (got {deadline}, lease.ttl_secs is {ttl})")]
    MemoryS3DeadlineOutOfRange { deadline: u64, ttl: u64 },
    /// The worker pool starts and the S3 memory store is selected. The run commit of the worker
    /// supports only the Postgres store until its S3 commit semantics are decided.
    #[error(
        "memory.backend is \"s3\", and the worker pool starts (worker.enabled is true): the worker supports only the Postgres memory store for now. Set memory.backend = \"postgres\", or set worker.enabled = false"
    )]
    WorkerNeedsPostgresMemory,
    #[error("timers.{key} must be between {min} and {max} (got {value})")]
    TimerValueOutOfRange { key: &'static str, value: u64, min: u64, max: u64 },
    #[error("{key} must be between {min} and {max} (got {value})")]
    ValueOutOfRange { key: &'static str, value: u64, min: u64, max: u64 },
    #[error("inbox_sampler.timeout_secs ({timeout}) must be less than inbox_sampler.interval_secs ({interval})")]
    InboxSamplerTimeoutNotBelowInterval { timeout: u64, interval: u64 },
    #[error("retry.max_delay_secs ({max}) must be at least retry.base_delay_secs ({base})")]
    RetryMaxBelowBase { base: u64, max: u64 },
    #[error("outbox.retention_days * 24 ({retention_days} days) must be more than outbox.max_age_hours ({max_age_hours})")]
    OutboxRetentionBelowMaxAge { retention_days: u32, max_age_hours: u64 },
    #[error("outbox.claim_ttl_secs ({claim_ttl}) must be more than outbox.send_timeout_secs ({send_timeout}) plus the record limit ({record} s) plus a margin ({margin} s)")]
    OutboxClaimTtlTooShort { send_timeout: u64, record: u64, margin: u64, claim_ttl: u64 },
    #[error("outbox.send_timeout_secs ({send_timeout}) must be more than the SMTP send limit ({smtp} s) when outbox.smtp is set")]
    OutboxSendTimeoutNotAboveSmtp { send_timeout: u64, smtp: u64 },
    #[error("outbox.smtp.tls is \"none\": set outbox.smtp.allow_plaintext = true to send mail without TLS (development only)")]
    OutboxSmtpPlaintext,
    #[error("outbox.smtp.username and outbox.smtp.password_file must be set together")]
    OutboxSmtpCredentials,
    #[error("the worker needs a [permissions] section (SMA-793)")]
    PermissionsMissing,
    #[error("[permissions] needs an [iam] section")]
    PermissionsNeedIam,
    #[error("[permissions] needs a [gateway] section")]
    PermissionsNeedGateway,
    #[error("[permissions] needs a [nats] section")]
    PermissionsNeedNats,
    #[error("{0} must not be blank")]
    PermissionsBlank(&'static str),
    #[error("egress.control_socket must be an absolute path")]
    EgressControlSocketRelative,
    #[error("egress.allow_domains entry {0} is not a valid host pattern (the index counts from 0)")]
    EgressDomain(usize),
    #[error("egress.allowed_ports must hold at least one port, each from 1 to 65535, with no repeat")]
    EgressPorts,
    #[error("egress.allow_domains is not empty, so egress.allowed_ports must hold 443: an egress domain always uses port 443")]
    EgressDomainsNeed443,
    #[error("egress.allow_private_cidrs entry {0} is not a CIDR range (the index counts from 0)")]
    EgressPrivateCidr(usize),
    #[error("egress.max_credentials_per_principal must be between 1 and 1024")]
    EgressMaxCredentials,
    #[error("egress.seal_timeout_secs must be between 1 and 60")]
    EgressSealTimeout,
    /// Ruling RF3: a hung IAM call must end before the decision deadline, so the stale policy
    /// entry can still be used.
    #[error("iam.call_timeout_ms ({iam}) must be less than permissions.decision_timeout_ms ({decision}): a hung IAM call must end before the decision deadline, so the stale policy can still be used")]
    IamCallTimeoutNotBelowDecisionTimeout { iam: u64, decision: u64 },
    #[error("`[[agents]]` is removed; use the agent API (SMA-852)")]
    AgentsRemoved,
    #[error("[egress] needs an [iam] section")]
    EgressNeedsIam,
    #[error("[sandbox] needs an [egress] section")]
    SandboxNeedsEgress,
    #[error("{0} must be an absolute path")]
    SandboxPathRelative(&'static str),
    #[error("sandbox.workspace_dir and sandbox.rootfs_dir must not be inside each other")]
    SandboxPathsNested,
    #[error("sandbox.workspace_dir must not be /")]
    SandboxWorkspaceIsRoot,
    #[error("grpc_addr needs an [iam] section")]
    GrpcNeedsIam,
    #[error("grpc_addr must use a different port than http_addr and metrics.addr")]
    GrpcPortClash,
    #[error("[grpc_tls] needs grpc_addr: without it there is no gRPC listener")]
    GrpcTlsNeedsAddr,
    /// It never holds the value: an operator can put the key itself there.
    #[error("grpc_tls.{0} must be an absolute path: a relative path depends on the working directory of the agent host")]
    GrpcTlsPathRelative(&'static str),
    /// The removed `[[models]]` key (SMA-986). The models come from IAM.
    #[error("[[models]] is no longer read: make the models in IAM (ModelService) and remove [[models]] from agent-host.toml")]
    ModelsRemoved,
    /// The `[gateway]` section has no model source: the live model catalog needs the `[iam]`
    /// section (SMA-986).
    #[error("the [gateway] section is set, but no [iam] section exists for the model catalog")]
    GatewayUnused,
    #[error("gateway.base_url is not a valid URL")]
    GatewayBaseUrlUnparsable,
    #[error("gateway.base_url must use https, or http with a loopback host")]
    GatewayBaseUrlScheme,
    #[error("gateway.base_url must not hold a user name or a password")]
    GatewayBaseUrlUserinfo,
    #[error("gateway.base_url must not hold a query")]
    GatewayBaseUrlQuery,
    #[error("gateway.base_url must not hold a fragment")]
    GatewayBaseUrlFragment,
    #[error("gateway.api_key_file must not be empty or have spaces at the start or end")]
    GatewayKeyPathBlank,
    #[error("gateway.ca_file must not be empty or have spaces at the start or end (leave the key out to use the platform roots)")]
    GatewayCaPathBlank,
    #[error(
        "the connect and read timeouts of all attempts and the waits between them (3 x (gateway.connect_timeout_ms ({connect_timeout_ms}) + gateway.read_timeout_ms ({read_timeout_ms})) + 2 x 5000 ms) must be less than run.timeout_secs ({run_timeout_secs}) in milliseconds"
    )]
    GatewayReadTimeoutTooLong { connect_timeout_ms: u64, read_timeout_ms: u64, run_timeout_secs: u64 },
    #[error("[approvals] needs an [iam] section")]
    ApprovalsNeedIam,
    #[error("[approvals] needs the outbox: outbox.enabled must be true")]
    ApprovalsNeedOutbox,
    #[error("[approvals] with worker.enabled = true needs timers.enabled = true: the expiry timers run on the replica that defers")]
    ApprovalsNeedTimers,
    #[error("approvals.link_base_url is not a valid URL")]
    ApprovalsLinkUnparsable,
    #[error("approvals.link_base_url must use https")]
    ApprovalsLinkScheme,
    #[error("approvals.link_base_url uses http: set approvals.allow_plaintext_link = true to allow it (development only)")]
    ApprovalsLinkPlaintext,
    #[error("approvals.link_base_url must not hold a query")]
    ApprovalsLinkQuery,
    #[error("approvals.link_base_url must not hold a fragment")]
    ApprovalsLinkFragment,
    #[error("{key}: the file {} cannot be read", path.display())]
    ApprovalsKeyRead { key: &'static str, path: PathBuf },
    #[error("{key}: the file {} must hold at least {min} bytes", path.display(), min = crate::adapters::approvals::token::MIN_KEY_BYTES)]
    ApprovalsKeyShort { key: &'static str, path: PathBuf },
    #[error("{key}: the file {} must hold at most {max} bytes", path.display(), max = crate::adapters::approvals::token::MAX_KEY_BYTES)]
    ApprovalsKeyLong { key: &'static str, path: PathBuf },
    #[error("approvals.link_base_url must not hold a user name or a password")]
    ApprovalsLinkUserinfo,
    #[error("approvals.link_base_url must be in its normal URL form (no spaces, tabs, line breaks or backslashes, and \"//\" after the scheme)")]
    ApprovalsLinkNotNormal,
    // Each check error already names its key, so the variant adds no prefix.
    #[error(transparent)]
    Telemetry(paigasus_telemetry::ConfigCheckError),
}

/// The defaults. `database_url` has none: it is required. `iam` has none: no `[iam]` section
/// means no ingress.
#[derive(Serialize)]
struct Defaults {
    http_addr: &'static str,
    log_level: &'static str,
    metrics: MetricsDefaults,
    migration: MigrationConfigDefaults,
    worker: WorkerConfig,
    lease: LeaseConfig,
    claim: ClaimSettings,
    ingress: IngressConfig,
    mid_run: MidRunConfig,
    memory: MemoryDefaults,
    screen: ScreenConfig,
    timers: TimersConfig,
    inbox_sampler: InboxSamplerConfig,
    outbox: OutboxConfig,
    run: RunSettings,
    retry: RetrySettings,
    telemetry: TelemetryConfig,
}

#[derive(Serialize)]
struct MemoryDefaults {
    backend: &'static str,
    caps: MemoryCapsDefaults,
}

#[derive(Serialize)]
struct MemoryCapsDefaults {
    max_file_bytes: u64,
    max_store_bytes: u64,
    max_store_files: u64,
    max_loaded_file_bytes: u64,
}

#[derive(Serialize)]
struct MetricsDefaults {
    enabled: bool,
}

#[derive(Serialize)]
struct MigrationConfigDefaults {
    lock_wait_secs: u64,
}

/// True when `grpc_addr`'s host is a loopback address (`127.0.0.0/8`, `localhost`, or an IPv6
/// loopback such as `::1`).
///
/// The host comes from the URI AUTHORITY, parsed by the `http` crate's `Uri`: the same parser
/// that `tonic::transport::Channel::from_shared` uses, so this check reads the host that the
/// channel connects to. A text split is not safe here. The old `split("://").last()` read the
/// text after the LAST `://`, so `http://192.0.2.10:9090/p/http://127.0.0.1:9090` passed the
/// check while the channel connected to `192.0.2.10` in plaintext. A userinfo part is not the
/// host either: in `http://127.0.0.1@192.0.2.10/` the host is `192.0.2.10`. A value that does
/// not parse as a URI with a host is not loopback.
///
/// The host is then classified by parsing it as a real IP and asking
/// [`Ipv4Addr::is_loopback`]/[`Ipv6Addr::is_loopback`] — NOT a string prefix match. A prefix
/// match like `host.starts_with("127.")` is trivially bypassable: `127.evil.com` and
/// `127.0.0.1.attacker.com` both pass it yet are DNS-resolvable to arbitrary addresses, which
/// would let an operator disable TLS on a link that then carries raw API keys off-loopback
/// (D8). `localhost` is matched by whole-name equality for the same reason (`localhost.evil.com`
/// must NOT match). The comparison ignores ASCII case, because host names are case-insensitive.
///
/// [`Ipv4Addr::is_loopback`]: std::net::Ipv4Addr::is_loopback
/// [`Ipv6Addr::is_loopback`]: std::net::Ipv6Addr::is_loopback
fn is_loopback_host(grpc_addr: &str) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr};

    let Ok(uri) = grpc_addr.parse::<axum::http::Uri>() else {
        return false;
    };
    let Some(host) = uri.host() else {
        return false;
    };
    // `Uri::host` keeps the brackets of an IPv6 literal ("[::1]"). Strip them, so the
    // `Ipv6Addr` parse below succeeds.
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);

    host.eq_ignore_ascii_case("localhost") || host.parse::<Ipv4Addr>().map(|ip| ip.is_loopback()).unwrap_or(false) || host.parse::<Ipv6Addr>().map(|ip| ip.is_loopback()).unwrap_or(false)
}

/// True when `s` is a URI-reference (RFC 3986 section 4.1): it uses only the characters that RFC
/// 3986 allows, each `%` starts a valid percent escape, and each component holds only its own
/// characters. A space, a control character and a non-ASCII character are not allowed. The
/// characters `<>"{}|\^` and the backtick are not allowed either.
///
/// The component rules: the first `#` starts the fragment, and the fragment has no second `#`.
/// `[` and `]` are allowed only in the authority (an IP literal), never in the path, the query or
/// the fragment. So `urn:paigasus:agents:nats:a#b#c` is refused.
fn is_uri_reference(s: &str) -> bool {
    if !has_uri_characters(s) {
        return false;
    }
    let (before_fragment, fragment) = s.split_once('#').unwrap_or((s, ""));
    if fragment.contains(['#', '[', ']']) {
        return false;
    }
    let (hier, query) = before_fragment.split_once('?').unwrap_or((before_fragment, ""));
    if query.contains(['[', ']']) {
        return false;
    }
    // The scheme ends at the first `:` before any `/`. A `//` after it (or at the start of a
    // relative reference) starts the authority, which ends at the next `/`.
    let after_scheme = match hier.find([':', '/']) {
        Some(i) if hier.as_bytes()[i] == b':' => &hier[i + 1..],
        _ => hier,
    };
    let path = match after_scheme.strip_prefix("//") {
        Some(rest) => rest.find('/').map_or("", |i| &rest[i..]),
        None => after_scheme,
    };
    !path.contains(['[', ']'])
}

/// True when `s` uses only the characters that RFC 3986 allows in a URI-reference, and each `%`
/// starts a valid percent escape.
fn has_uri_characters(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                if !(i + 2 < b.len() && b[i + 1].is_ascii_hexdigit() && b[i + 2].is_ascii_hexdigit()) {
                    return false;
                }
                i += 3;
                continue;
            }
            c if c.is_ascii_alphanumeric() => {}
            b'-' | b'.' | b'_' | b'~' | b':' | b'/' | b'?' | b'#' | b'[' | b']' | b'@' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' => {}
            _ => return false,
        }
        i += 1;
    }
    true
}

/// The channel rules of spec §9.1.
fn validate_nats_channels(channels: &[ChannelConfig]) -> Result<(), ConfigError> {
    if channels.is_empty() {
        return Err(ConfigError::NatsNoChannel);
    }
    for (i, a) in channels.iter().enumerate() {
        if !a.source.starts_with(NATS_SOURCE_PREFIX) {
            return Err(ConfigError::NatsSourcePrefix(a.source.clone()));
        }
        if a.source.len() == NATS_SOURCE_PREFIX.len() {
            return Err(ConfigError::NatsSourceEmpty(a.source.clone()));
        }
        // The CloudEvents `source` is a URI. A longer one makes the consumer refuse every event.
        let chars = a.source.chars().count();
        if chars > paigasus_cloudevents::URI_MAX_CHARS {
            return Err(ConfigError::NatsSourceTooLong(chars, paigasus_cloudevents::URI_MAX_CHARS));
        }
        if !is_uri_reference(&a.source) {
            return Err(ConfigError::NatsSourceNotUri(a.source.clone()));
        }
        for b in &channels[i + 1..] {
            if a.source == b.source {
                return Err(ConfigError::NatsDuplicateSource(a.source.clone()));
            }
            if filters_overlap(&a.subject, &b.subject) {
                return Err(ConfigError::NatsChannelsOverlap {
                    a: a.subject.clone(),
                    b: b.subject.clone(),
                });
            }
        }
    }
    Ok(())
}

impl Config {
    /// The figment chain: defaults, `agent-host.toml`, then `AGENT_HOST_*` (nested split `__`).
    #[must_use]
    pub fn figment() -> Figment {
        Figment::from(Serialized::defaults(Defaults {
            http_addr: "0.0.0.0:8086",
            log_level: "info",
            metrics: MetricsDefaults { enabled: true },
            migration: MigrationConfigDefaults { lock_wait_secs: 120 },
            worker: WorkerConfig {
                enabled: true,
                concurrency: 4,
                poll_interval_ms: 1000,
                max_runs_per_lease: 8,
                host_fault_pause_after: 3,
                host_fault_pause_secs: 30,
            },
            lease: LeaseConfig {
                ttl_secs: 30,
                heartbeat_interval_secs: 10,
            },
            claim: ClaimSettings {
                batch_limit: 20,
                max_attempts: 5,
                thread_ttl_secs: 86_400,
            },
            ingress: IngressConfig { max_body_bytes: 262_144 },
            mid_run: MidRunConfig { policy: MidRunPolicy::Queue },
            memory: MemoryDefaults {
                backend: "postgres",
                caps: MemoryCapsDefaults {
                    max_file_bytes: 65_536,
                    max_store_bytes: 1_048_576,
                    max_store_files: 512,
                    max_loaded_file_bytes: 8_192,
                },
            },
            screen: ScreenConfig {
                adapter: ScreenAdapter::InjectionMarkers,
                min_severity: ScreenSeverity::Medium,
            },
            timers: TimersConfig {
                enabled: true,
                poll_interval_secs: 5,
                pass_limit: 100,
                statement_timeout_ms: 5000,
                min_schedule_interval_secs: 900,
                max_active_per_inbox: 50,
                max_horizon_days: 366,
                max_fire_attempts: 10,
                min_follow_up_delay_secs: 60,
                max_agent_timers_created_per_day: 100,
            },
            inbox_sampler: InboxSamplerConfig { interval_secs: 15, timeout_secs: 5 },
            outbox: OutboxConfig {
                enabled: true,
                poll_interval_secs: 2,
                concurrency: 8,
                send_timeout_secs: 30,
                max_messages_per_run: 5,
                claim_ttl_secs: 120,
                max_age_hours: 168,
                backoff_base_secs: 30,
                retention_days: 30,
                exempt_rate_limit_per_hour: 30,
                digest_max_items: 50,
                digest_item_max_chars: 2000,
                secret_key_file: None,
                webhook: OutboxWebhookConfig::default(),
                smtp: None,
            },
            run: RunSettings { max_turns: 16, timeout_secs: 300 },
            retry: RetrySettings {
                base_delay_secs: 30,
                max_delay_secs: 1800,
            },
            telemetry: TelemetryConfig::default(),
        }))
        .merge(Toml::file("agent-host.toml"))
        .merge(Env::prefixed("AGENT_HOST_").split("__"))
    }

    // `figment::Error` is large (about 200 bytes), and clippy flags it in a `Result`. The public
    // signature returns it directly, so the lint is allowed here.
    #[allow(clippy::result_large_err)]
    pub fn load() -> Result<Self, FigmentError> {
        Self::figment().extract()
    }

    /// The warnings of a valid configuration that is unsafe outside local tests. `serve` logs
    /// them after the log subscriber exists; `validate` runs before it and logs nothing.
    #[must_use]
    pub fn startup_warnings(&self) -> Vec<&'static str> {
        let mut warnings = Vec::new();
        if self.outbox.webhook.allow_private_targets {
            warnings.push("outbox.webhook.allow_private_targets is on: a webhook can reach a private address; use it for local tests only");
        }
        if self.outbox.smtp.as_ref().is_some_and(|smtp| smtp.tls == SmtpTls::None) {
            warnings.push("outbox.smtp.tls is none: mail goes to the relay in plain text; use it for local tests only");
        }
        if self.approvals.as_ref().is_some_and(|a| a.allow_plaintext_link) {
            warnings.push("approvals.allow_plaintext_link is on: an approval link can use http; use it for local tests only");
        }
        warnings
    }

    /// The top-level keys of `figment` that no field of [`Config`] reads, for example a misspelt
    /// `[grpc-tls]`, or `AGENT_HOST_GRPC_TLS_CERT_PATH` with one underscore. serde ignores them, so
    /// `serve` logs each name. It is no error: Kubernetes adds variables such as
    /// `AGENT_HOST_SERVICE_HOST` for a Service with the name `agent-host`.
    #[must_use]
    pub fn unknown_keys(figment: &Figment) -> Vec<String> {
        let Ok(keys) = figment.extract::<figment::value::Dict>() else {
            return Vec::new();
        };
        keys.into_keys().filter(|key| !KNOWN_KEYS.contains(&key.as_str())).collect()
    }

    /// Boot-time checks that serde does not make. Each range check runs before the rule that
    /// pairs `lease.ttl_secs` with `lease.heartbeat_interval_secs`.
    pub fn validate(&self) -> Result<(), ConfigError> {
        // The key is removed. Any value refuses the boot, so a stale config cannot start silently.
        if self.removed_agents.is_some() {
            return Err(ConfigError::AgentsRemoved);
        }
        // Compare the port only. Two addresses with one port still fail at bind time.
        if let Some(addr) = self.metrics.addr
            && addr.port() == self.http_addr.port()
        {
            return Err(ConfigError::MetricsPortClash);
        }
        if let Some(grpc) = self.grpc_addr {
            if self.iam.is_none() {
                return Err(ConfigError::GrpcNeedsIam);
            }
            if grpc.port() == self.http_addr.port() || self.metrics.addr.is_some_and(|m| m.port() == grpc.port()) {
                return Err(ConfigError::GrpcPortClash);
            }
        }
        if let Some(tls) = &self.grpc_tls {
            if self.grpc_addr.is_none() {
                return Err(ConfigError::GrpcTlsNeedsAddr);
            }
            for (key, path) in [("cert_path", &tls.cert_path), ("key_path", &tls.key_path)] {
                if !path.is_absolute() {
                    return Err(ConfigError::GrpcTlsPathRelative(key));
                }
            }
        }
        if !(1..=3600).contains(&self.migration.lock_wait_secs) {
            return Err(ConfigError::LockWaitOutOfRange(self.migration.lock_wait_secs));
        }
        let lease = &self.lease;
        if !(3..=600).contains(&lease.ttl_secs) {
            return Err(ConfigError::LeaseTtlOutOfRange(lease.ttl_secs));
        }
        if !(1..=200).contains(&lease.heartbeat_interval_secs) {
            return Err(ConfigError::HeartbeatIntervalOutOfRange(lease.heartbeat_interval_secs));
        }
        // Both values are in range here, so the product cannot overflow.
        if lease.ttl_secs < 3 * lease.heartbeat_interval_secs {
            return Err(ConfigError::LeaseTtlBelowThreeHeartbeats {
                ttl: lease.ttl_secs,
                interval: lease.heartbeat_interval_secs,
            });
        }
        if !(1..=500).contains(&self.claim.batch_limit) {
            return Err(ConfigError::BatchLimitOutOfRange(self.claim.batch_limit));
        }
        if !(1..=100).contains(&self.claim.max_attempts) {
            return Err(ConfigError::MaxAttemptsOutOfRange(self.claim.max_attempts));
        }
        if !(60..=31_536_000).contains(&self.claim.thread_ttl_secs) {
            return Err(ConfigError::ThreadTtlOutOfRange(self.claim.thread_ttl_secs));
        }
        if !(1024..=4_194_304).contains(&self.ingress.max_body_bytes) {
            return Err(ConfigError::MaxBodyBytesOutOfRange(self.ingress.max_body_bytes));
        }
        if !(1..=500).contains(&self.external_agents.max_per_org) {
            return Err(ConfigError::ExternalAgentsLimitOutOfRange(self.external_agents.max_per_org));
        }
        if self.external_agents.recipient_public_key_file.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err(ConfigError::ExternalAgentsKeyFileRelative);
        }
        if let Some(iam) = &self.iam {
            if !(100..=30_000).contains(&iam.call_timeout_ms) {
                return Err(ConfigError::IamCallTimeoutOutOfRange(iam.call_timeout_ms));
            }
            if matches!(iam.tls, IamTlsConfig::LoopbackInsecure) && !is_loopback_host(&iam.grpc_addr) {
                return Err(ConfigError::IamLoopbackInsecureNotLoopback);
            }
            // tonic picks the transport from the scheme: an `http://` address stays plain text,
            // also when a TLS config is set.
            if matches!(iam.tls, IamTlsConfig::Tls { .. }) && !iam.grpc_addr.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) {
                return Err(ConfigError::IamTlsNeedsHttps);
            }
        }
        if self.mid_run.policy != MidRunPolicy::Queue {
            return Err(ConfigError::MidRunPolicyNotSupported(self.mid_run.policy));
        }
        if let Some(nats) = &self.nats {
            if nats.durable != DURABLE_NAME {
                return Err(ConfigError::NatsDurableName(nats.durable.clone()));
            }
            if nats.stream != STREAM_NAME {
                return Err(ConfigError::NatsStreamName(nats.stream.clone()));
            }
            validate_nats_channels(&nats.channels)?;
        }
        let caps = &self.memory.caps;
        for (name, value) in [
            ("max_file_bytes", caps.max_file_bytes),
            ("max_store_bytes", caps.max_store_bytes),
            ("max_store_files", caps.max_store_files),
            ("max_loaded_file_bytes", caps.max_loaded_file_bytes),
        ] {
            if value == 0 {
                return Err(ConfigError::MemoryCapZero(name));
            }
        }
        if caps.max_loaded_file_bytes > caps.max_file_bytes {
            return Err(ConfigError::MemoryLoadedOverFile);
        }
        match (self.memory.backend, &self.memory.s3) {
            (MemoryBackend::S3, None) => return Err(ConfigError::MemoryS3Missing),
            (MemoryBackend::Postgres, Some(_)) => return Err(ConfigError::MemoryS3Unused),
            (MemoryBackend::S3, Some(s3)) => s3.validate(lease.ttl_secs)?,
            (MemoryBackend::Postgres, None) => {}
        }
        let t = &self.timers;
        for (key, value, min, max) in [
            ("poll_interval_secs", t.poll_interval_secs, 1, 300),
            ("pass_limit", u64::from(t.pass_limit), 1, 1000),
            ("statement_timeout_ms", t.statement_timeout_ms, 100, 60_000),
            ("min_schedule_interval_secs", t.min_schedule_interval_secs, 60, 86_400),
            ("max_active_per_inbox", u64::from(t.max_active_per_inbox), 1, 1000),
            ("max_horizon_days", u64::from(t.max_horizon_days), 1, u64::from(paigasus_agent_host_core::timer::CIVIL_GAP_WINDOW_DAYS)),
            ("max_fire_attempts", u64::from(t.max_fire_attempts), 1, 1000),
            ("min_follow_up_delay_secs", t.min_follow_up_delay_secs, 1, 86_400),
            ("max_agent_timers_created_per_day", u64::from(t.max_agent_timers_created_per_day), 1, 10_000),
        ] {
            if !(min..=max).contains(&value) {
                return Err(ConfigError::TimerValueOutOfRange { key, value, min, max });
            }
        }
        let (w, r, retry) = (&self.worker, &self.run, &self.retry);
        for (key, value, min, max) in [
            ("outbox.max_messages_per_run", u64::from(self.outbox.max_messages_per_run), 1, 50),
            ("outbox.claim_ttl_secs", self.outbox.claim_ttl_secs, 10, 3600),
            ("outbox.poll_interval_secs", self.outbox.poll_interval_secs, 1, 300),
            ("outbox.concurrency", u64::from(self.outbox.concurrency), 1, 64),
            ("outbox.send_timeout_secs", self.outbox.send_timeout_secs, 1, 3600),
            ("outbox.max_age_hours", self.outbox.max_age_hours, 1, 8760),
            ("outbox.backoff_base_secs", self.outbox.backoff_base_secs, 1, 3600),
            ("outbox.retention_days", u64::from(self.outbox.retention_days), 1, 3650),
            ("outbox.exempt_rate_limit_per_hour", u64::from(self.outbox.exempt_rate_limit_per_hour), 1, 1000),
            ("outbox.digest_max_items", u64::from(self.outbox.digest_max_items), 2, 500),
            ("outbox.digest_item_max_chars", u64::from(self.outbox.digest_item_max_chars), 100, 16_384),
            ("worker.concurrency", u64::from(w.concurrency), 1, 64),
            ("worker.poll_interval_ms", w.poll_interval_ms, 100, 60_000),
            ("worker.max_runs_per_lease", u64::from(w.max_runs_per_lease), 1, 1000),
            ("worker.host_fault_pause_after", u64::from(w.host_fault_pause_after), 1, 100),
            ("worker.host_fault_pause_secs", w.host_fault_pause_secs, 1, 600),
            ("run.max_turns", u64::from(r.max_turns), 1, 256),
            ("run.timeout_secs", r.timeout_secs, 1, 3600),
            ("retry.base_delay_secs", retry.base_delay_secs, 1, 3600),
            ("retry.max_delay_secs", retry.max_delay_secs, 1, 86_400),
            ("inbox_sampler.interval_secs", self.inbox_sampler.interval_secs, 1, 60),
            ("inbox_sampler.timeout_secs", self.inbox_sampler.timeout_secs, 1, 60),
            ("external_agents.health_period_secs", self.external_agents.health_period_secs, 10, 3600),
            ("external_agents.claim_secs", self.external_agents.claim_secs, 10, 3600),
            ("external_agents.detection_period_secs", self.external_agents.detection_period_secs, 3600, 604_800),
        ] {
            if !(min..=max).contains(&value) {
                return Err(ConfigError::ValueOutOfRange { key, value, min, max });
            }
        }
        // A read that is not cut before the next tick would delay every later tick.
        if self.inbox_sampler.timeout_secs >= self.inbox_sampler.interval_secs {
            return Err(ConfigError::InboxSamplerTimeoutNotBelowInterval {
                timeout: self.inbox_sampler.timeout_secs,
                interval: self.inbox_sampler.interval_secs,
            });
        }
        // The claim lease starts at the claim and is not renewed. The send, then the record, must
        // end before it expires, or a second dispatcher sends the delivery again.
        let record = RECORD_TIMEOUT.as_secs();
        if self.outbox.send_timeout_secs + record + OUTBOX_CLAIM_MARGIN_SECS >= self.outbox.claim_ttl_secs {
            return Err(ConfigError::OutboxClaimTtlTooShort {
                send_timeout: self.outbox.send_timeout_secs,
                record,
                margin: OUTBOX_CLAIM_MARGIN_SECS,
                claim_ttl: self.outbox.claim_ttl_secs,
            });
        }
        if u64::from(self.outbox.retention_days) * 24 <= self.outbox.max_age_hours {
            return Err(ConfigError::OutboxRetentionBelowMaxAge {
                retention_days: self.outbox.retention_days,
                max_age_hours: self.outbox.max_age_hours,
            });
        }
        if let Some(smtp) = &self.outbox.smtp {
            if smtp.tls == SmtpTls::None && !smtp.allow_plaintext {
                return Err(ConfigError::OutboxSmtpPlaintext);
            }
            if smtp.username.is_some() != smtp.password_file.is_some() {
                return Err(ConfigError::OutboxSmtpCredentials);
            }
            // The SMTP adapter ends a slow send itself and classifies it. An outer limit that is
            // not longer cuts the send first, and a relay fault becomes a plain timeout.
            if self.outbox.send_timeout_secs <= SMTP_SEND_TIMEOUT_SECS {
                return Err(ConfigError::OutboxSendTimeoutNotAboveSmtp {
                    send_timeout: self.outbox.send_timeout_secs,
                    smtp: SMTP_SEND_TIMEOUT_SECS,
                });
            }
        }
        if retry.max_delay_secs < retry.base_delay_secs {
            return Err(ConfigError::RetryMaxBelowBase {
                base: retry.base_delay_secs,
                max: retry.max_delay_secs,
            });
        }
        self.telemetry.traces.validate().map_err(ConfigError::Telemetry)?;
        self.validate_models()?;
        // The worker pool starts with `worker.enabled`. Its run commit cannot commit an external
        // memory store yet, so that pair stops the boot. The S3 store stays usable when the pool
        // does not start.
        if matches!(self.memory.backend, MemoryBackend::S3) && self.worker.enabled {
            return Err(ConfigError::WorkerNeedsPostgresMemory);
        }
        if let Some(egress) = &self.egress {
            egress.validate()?;
            // The credential API authenticates through the IAM link.
            if self.iam.is_none() {
                return Err(ConfigError::EgressNeedsIam);
            }
        }
        if let Some(sandbox) = &self.sandbox {
            if self.egress.is_none() {
                return Err(ConfigError::SandboxNeedsEgress);
            }
            sandbox.validate(self.run.timeout_secs)?;
        }
        self.validate_permissions()?;
        self.validate_approvals()
    }

    /// The rules of `[approvals]`. `validate` calls it last, so it reads the key files only
    /// when every other rule holds.
    fn validate_approvals(&self) -> Result<(), ConfigError> {
        let Some(approvals) = &self.approvals else {
            return Ok(());
        };
        if self.iam.is_none() {
            return Err(ConfigError::ApprovalsNeedIam);
        }
        if !self.outbox.enabled {
            return Err(ConfigError::ApprovalsNeedOutbox);
        }
        // Only a replica whose worker can defer a call needs the scheduler next to it.
        if self.worker.enabled && !self.timers.enabled {
            return Err(ConfigError::ApprovalsNeedTimers);
        }
        approvals.validate()
    }

    /// The rules of `[permissions]`. `validate` calls it before `[approvals]`.
    fn validate_permissions(&self) -> Result<(), ConfigError> {
        let Some(perm) = &self.permissions else {
            return if self.worker.enabled { Err(ConfigError::PermissionsMissing) } else { Ok(()) };
        };
        if self.iam.is_none() {
            return Err(ConfigError::PermissionsNeedIam);
        }
        if self.gateway.is_none() {
            return Err(ConfigError::PermissionsNeedGateway);
        }
        if self.nats.is_none() {
            return Err(ConfigError::PermissionsNeedNats);
        }
        let decisions = &perm.decisions;
        for (key, text) in [
            ("permissions.iam_api_key_file", Some(perm.iam_api_key_file.as_str())),
            ("permissions.digest_key_file", Some(perm.digest_key_file.as_str())),
            ("permissions.digest_key_id", Some(perm.digest_key_id.as_str())),
            ("permissions.decisions.creds_file", decisions.creds_file.as_deref()),
            ("permissions.decisions.ca_file", decisions.ca_file.as_deref()),
        ] {
            if text.is_some_and(|t| t.trim().is_empty()) {
                return Err(ConfigError::PermissionsBlank(key));
            }
        }
        let (value, min, max) = (perm.decision_timeout_ms, 1, 60_000);
        if !(min..=max).contains(&value) {
            return Err(ConfigError::ValueOutOfRange {
                key: "permissions.decision_timeout_ms",
                value,
                min,
                max,
            });
        }
        // `validate_permissions` returned above when `[iam]` is missing.
        if let Some(iam) = &self.iam
            && iam.call_timeout_ms >= perm.decision_timeout_ms
        {
            return Err(ConfigError::IamCallTimeoutNotBelowDecisionTimeout {
                iam: iam.call_timeout_ms,
                decision: perm.decision_timeout_ms,
            });
        }
        Ok(())
    }

    /// The rules of `[gateway]`. Call it after the range check of `run.timeout_secs`. The models
    /// come from IAM (SMA-986), so `[gateway]` needs `[iam]`, and a `[[models]]` key is refused.
    fn validate_models(&self) -> Result<(), ConfigError> {
        if self.removed_models.is_some() {
            return Err(ConfigError::ModelsRemoved);
        }
        match &self.gateway {
            None => Ok(()),
            Some(_) if self.iam.is_none() => Err(ConfigError::GatewayUnused),
            Some(gateway) => gateway.validate(self.run.timeout_secs),
        }
    }
}

// `figment::Jail::expect_with` fixes its closure error type to `figment::Error`.
#[cfg(test)]
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;

    /// The config as the loader gives it: the worker is on by default.
    fn raw_url() -> Config {
        Config::figment().extract().expect("config")
    }

    /// Like [`raw_url`], with the worker off when the test names no `[permissions]` and no S3
    /// store. The worker needs `[permissions]` (SMA-793), and these tests check other rules.
    /// The S3 store stays, because its refusal needs the worker on.
    fn with_url() -> Config {
        let mut cfg = raw_url();
        if cfg.permissions.is_none() && cfg.memory.s3.is_none() {
            cfg.worker.enabled = false;
        }
        cfg
    }

    #[test]
    fn defaults_bind_the_container_port() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            assert_eq!(cfg.http_addr.to_string(), "0.0.0.0:8086");
            assert_eq!(cfg.log_level, "info");
            assert!(cfg.metrics.enabled);
            assert_eq!(cfg.metrics.addr, None);
            assert_eq!(cfg.migration.lock_wait_secs, 120);
            assert_eq!(cfg.database_url.as_str(), "postgres://u:p@localhost/db");
            Ok(())
        });
    }

    #[test]
    fn the_telemetry_section_defaults_to_no_exporter() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            assert_eq!(cfg.telemetry.traces, paigasus_telemetry::TracesConfig::default());
            assert!(cfg.telemetry.traces.exporters.is_empty());
            assert_eq!(cfg.telemetry.traces.shutdown_timeout_secs, 5);
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn an_exporter_loads_from_the_toml_file() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file(
                "agent-host.toml",
                "[telemetry.traces]\nsample_ratio = 0.5\n\n[[telemetry.traces.exporters]]\nkind = \"otlp\"\nname = \"tempo\"\nendpoint = \"http://localhost:4318/v1/traces\"\n",
            )?;
            let cfg = with_url();
            let traces = &cfg.telemetry.traces;
            assert_eq!(traces.exporter_names(), ["tempo"]);
            assert!((traces.sample_ratio - 0.5).abs() < f64::EPSILON);
            // The default of a key that the file does not set stays.
            assert_eq!(traces.shutdown_timeout_secs, 5);
            let paigasus_telemetry::ExporterConfig::Otlp(o) = &traces.exporters[0];
            assert_eq!(o.endpoint, "http://localhost:4318/v1/traces");
            assert_eq!(o.root_spans, paigasus_telemetry::DEFAULT_ROOT_SPANS);
            assert_eq!(o.timeout_secs, 10);
            assert!(!o.capture_content);
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn a_bad_exporter_fails_validate() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let toml = |name: &str| format!("[[telemetry.traces.exporters]]\nkind = \"otlp\"\nname = \"{name}\"\nendpoint = \"http://localhost:4318/v1/traces\"\n");
            jail.create_file("agent-host.toml", &toml("Bad"))?;
            let err = with_url().validate().expect_err("an upper-case name is refused");
            assert_eq!(err, ConfigError::Telemetry(paigasus_telemetry::ConfigCheckError::Name { index: 0 }));
            assert_eq!(err.to_string(), "telemetry.traces.exporters[0].name must match [a-z0-9_-]{1,32}");
            // Positive control: the same exporter with a valid name passes.
            jail.create_file("agent-host.toml", &toml("bad"))?;
            assert_eq!(with_url().validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn database_url_is_required() {
        figment::Jail::expect_with(|jail| {
            jail.clear_env();
            let err = Config::load().expect_err("database_url is missing");
            assert!(err.to_string().contains("database_url"), "the error must name database_url: {err}");
            // Positive control: with the variable set, the same load succeeds.
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            assert!(Config::load().is_ok());
            Ok(())
        });
    }

    #[test]
    fn debug_redacts_the_database_url() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:s3cret@localhost/db");
            let cfg = with_url();
            assert!(!format!("{cfg:?}").contains("s3cret"));
            Ok(())
        });
    }

    #[test]
    fn the_toml_file_and_nested_env_keys_are_read() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_METRICS__ADDR", "127.0.0.1:9100");
            jail.create_file("agent-host.toml", "log_level = \"debug\"\n")?;
            let cfg = Config::load()?;
            assert_eq!(cfg.log_level, "debug");
            assert_eq!(cfg.metrics.addr, Some("127.0.0.1:9100".parse().unwrap()));
            Ok(())
        });
    }

    #[test]
    fn metrics_addr_on_the_http_port_is_rejected() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_METRICS__ADDR", "127.0.0.1:8086");
            let cfg = with_url();
            assert_eq!(cfg.validate(), Err(ConfigError::MetricsPortClash));
            // The negative half: a different port is accepted.
            jail.set_env("AGENT_HOST_METRICS__ADDR", "127.0.0.1:9100");
            assert_eq!(with_url().validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn lock_wait_outside_1_to_3600_is_rejected() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            for (secs, ok) in [(0, false), (1, true), (3600, true), (3601, false)] {
                cfg.migration.lock_wait_secs = secs;
                assert_eq!(cfg.validate().is_ok(), ok, "lock_wait_secs = {secs}");
            }
            Ok(())
        });
    }

    fn loopback_iam() -> IamClientConfig {
        IamClientConfig {
            grpc_addr: "http://127.0.0.1:9090".to_owned(),
            tls: IamTlsConfig::LoopbackInsecure,
            call_timeout_ms: 2000,
        }
    }

    #[test]
    fn the_new_defaults_match_the_spec() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = raw_url();
            assert!(cfg.worker.enabled);
            assert_eq!(cfg.lease.ttl_secs, 30);
            assert_eq!(cfg.lease.heartbeat_interval_secs, 10);
            assert_eq!(cfg.claim.batch_limit, 20);
            assert_eq!(cfg.claim.max_attempts, 5);
            assert_eq!(cfg.claim.thread_ttl_secs, 86400);
            assert_eq!(cfg.ingress.max_body_bytes, 262_144);
            assert_eq!(cfg.mid_run.policy, MidRunPolicy::Queue);
            assert_eq!(cfg.iam, None);
            // The worker is on by default and needs `[permissions]`; this test checks other rules.
            let mut cfg = cfg;
            cfg.worker.enabled = false;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn memory_defaults() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            assert_eq!(cfg.memory.backend, MemoryBackend::Postgres);
            let caps = cfg.memory.caps.to_caps();
            assert_eq!(caps.max_file_bytes, 65_536);
            assert_eq!(caps.max_store_bytes, 1_048_576);
            assert_eq!(caps.max_store_files, 512);
            assert_eq!(caps.max_loaded_file_bytes, 8_192);
            assert_eq!(caps, MemoryCaps::default());
            assert_eq!(cfg.memory.s3, None);
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn screen_defaults() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            assert_eq!(
                cfg.screen,
                ScreenConfig {
                    adapter: ScreenAdapter::InjectionMarkers,
                    min_severity: ScreenSeverity::Medium
                }
            );
            Ok(())
        });
    }

    #[test]
    fn screen_from_env() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_SCREEN__ADAPTER", "allow_all");
            jail.set_env("AGENT_HOST_SCREEN__MIN_SEVERITY", "high");
            let cfg = with_url();
            assert_eq!(cfg.screen.adapter, ScreenAdapter::AllowAll);
            assert_eq!(cfg.screen.min_severity, ScreenSeverity::High);
            Ok(())
        });
    }

    #[test]
    fn screen_from_toml() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", "[screen]\nadapter = \"allow_all\"\nmin_severity = \"low\"\n")?;
            let cfg = with_url();
            assert_eq!(cfg.screen.adapter, ScreenAdapter::AllowAll);
            assert_eq!(cfg.screen.min_severity, ScreenSeverity::Low);
            Ok(())
        });
    }

    #[test]
    fn screen_rejects_unknown_values_and_keys() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", "[screen]\nadapter = \"deny_all\"\n")?;
            assert!(Config::figment().extract::<Config>().is_err());
            jail.create_file("agent-host.toml", "[screen]\nmin_severty = \"high\"\n")?;
            assert!(Config::figment().extract::<Config>().is_err());
            Ok(())
        });
    }

    #[test]
    fn screen_severity_maps_to_the_kernel() {
        use paigasus_agent_host_core::screen::Severity;
        assert_eq!(ScreenSeverity::Info.to_severity(), Severity::Info);
        assert_eq!(ScreenSeverity::Low.to_severity(), Severity::Low);
        assert_eq!(ScreenSeverity::Medium.to_severity(), Severity::Medium);
        assert_eq!(ScreenSeverity::High.to_severity(), Severity::High);
    }

    #[test]
    fn screen_severity_as_str_matches_serde() {
        for v in [ScreenSeverity::Info, ScreenSeverity::Low, ScreenSeverity::Medium, ScreenSeverity::High] {
            assert_eq!(serde_json::to_string(&v).unwrap(), format!("\"{}\"", v.as_str()));
        }
    }

    #[test]
    fn screen_rejects_unknown_env_key() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_SCREEN__MIN_SEVERTY", "high");
            assert!(Config::figment().extract::<Config>().is_err());
            Ok(())
        });
    }

    fn timer_err(key: &'static str, value: u64, min: u64, max: u64) -> ConfigError {
        ConfigError::TimerValueOutOfRange { key, value, min, max }
    }

    #[test]
    fn timers_defaults() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            let t = &cfg.timers;
            assert!(t.enabled);
            assert_eq!(t.poll_interval_secs, 5);
            assert_eq!(t.pass_limit, 100);
            assert_eq!(t.statement_timeout_ms, 5000);
            assert_eq!(t.min_schedule_interval_secs, 900);
            assert_eq!(t.max_active_per_inbox, 50);
            assert_eq!(t.max_horizon_days, 366);
            assert_eq!(t.max_fire_attempts, 10);
            assert_eq!(t.min_follow_up_delay_secs, 60);
            assert_eq!(t.max_agent_timers_created_per_day, 100);
            assert_eq!(t.poll_interval(), Duration::from_secs(5));
            assert_eq!(t.statement_timeout(), Duration::from_millis(5000));
            assert_eq!(t.min_schedule_interval_secs, 900);
            assert_eq!(t.min_follow_up_delay_secs, 60);
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn outbox_defaults() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            assert!(cfg.outbox.enabled);
            assert_eq!(cfg.outbox.poll_interval_secs, 2);
            assert_eq!(cfg.outbox.concurrency, 8);
            assert_eq!(cfg.outbox.send_timeout_secs, 30);
            assert_eq!(cfg.outbox.max_messages_per_run, 5);
            assert_eq!(cfg.outbox.claim_ttl_secs, 120);
            assert_eq!(cfg.outbox.max_age_hours, 168);
            assert_eq!(cfg.outbox.backoff_base_secs, 30);
            assert_eq!(cfg.outbox.retention_days, 30);
            assert_eq!(cfg.outbox.exempt_rate_limit_per_hour, 30);
            assert_eq!(cfg.outbox.digest_max_items, 50);
            assert_eq!(cfg.outbox.digest_item_max_chars, 2000);
            assert_eq!(cfg.outbox.secret_key_file, None);
            assert!(!cfg.outbox.webhook.allow_private_targets);
            assert_eq!(cfg.outbox.webhook.extra_ca_bundle_path, None);
            assert_eq!(cfg.outbox.smtp, None);
            assert_eq!(cfg.validate(), Ok(()));
            // The dispatcher and the queue get the same values as durations.
            assert_eq!(
                cfg.outbox.loop_settings(),
                OutboxLoopSettings {
                    poll_interval: Duration::from_secs(2),
                    concurrency: 8,
                    send_timeout: Duration::from_secs(30),
                    fault_backoff_base: Duration::from_secs(30),
                    housekeeping_batch: 100,
                    claim_ttl: Duration::from_secs(120),
                }
            );
            assert_eq!(
                cfg.outbox.queue_settings(),
                QueueSettings {
                    claim_ttl: Duration::from_secs(120),
                    max_age: Duration::from_secs(168 * 3600),
                    backoff_base: Duration::from_secs(30),
                    retention_days: 30,
                    batch: OUTBOX_HOUSEKEEPING_BATCH,
                    exempt_rate_limit_per_hour: 30,
                    digest_max_items: 50,
                }
            );
            Ok(())
        });
    }

    #[test]
    fn outbox_from_env() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_OUTBOX__ENABLED", "false");
            jail.set_env("AGENT_HOST_OUTBOX__POLL_INTERVAL_SECS", "1");
            jail.set_env("AGENT_HOST_OUTBOX__CONCURRENCY", "3");
            jail.set_env("AGENT_HOST_OUTBOX__SEND_TIMEOUT_SECS", "10");
            jail.set_env("AGENT_HOST_OUTBOX__MAX_MESSAGES_PER_RUN", "2");
            jail.set_env("AGENT_HOST_OUTBOX__CLAIM_TTL_SECS", "60");
            jail.set_env("AGENT_HOST_OUTBOX__MAX_AGE_HOURS", "24");
            jail.set_env("AGENT_HOST_OUTBOX__BACKOFF_BASE_SECS", "1");
            jail.set_env("AGENT_HOST_OUTBOX__RETENTION_DAYS", "2");
            jail.set_env("AGENT_HOST_OUTBOX__EXEMPT_RATE_LIMIT_PER_HOUR", "40");
            jail.set_env("AGENT_HOST_OUTBOX__DIGEST_MAX_ITEMS", "7");
            jail.set_env("AGENT_HOST_OUTBOX__DIGEST_ITEM_MAX_CHARS", "500");
            jail.set_env("AGENT_HOST_OUTBOX__SECRET_KEY_FILE", "/etc/paigasus/outbox.key");
            jail.set_env("AGENT_HOST_OUTBOX__WEBHOOK__EXTRA_CA_BUNDLE_PATH", "/etc/paigasus/webhook-ca.pem");
            let cfg = with_url();
            assert!(!cfg.outbox.enabled);
            assert_eq!(cfg.outbox.max_messages_per_run, 2);
            assert_eq!(cfg.outbox.secret_key_file.as_deref(), Some(std::path::Path::new("/etc/paigasus/outbox.key")));
            assert_eq!(cfg.outbox.webhook.extra_ca_bundle_path.as_deref(), Some(std::path::Path::new("/etc/paigasus/webhook-ca.pem")));
            assert_eq!(cfg.validate(), Ok(()));
            assert_eq!(
                cfg.outbox.loop_settings(),
                OutboxLoopSettings {
                    poll_interval: Duration::from_secs(1),
                    concurrency: 3,
                    send_timeout: Duration::from_secs(10),
                    fault_backoff_base: Duration::from_secs(1),
                    housekeeping_batch: 100,
                    claim_ttl: Duration::from_secs(60),
                }
            );
            assert_eq!(
                cfg.outbox.queue_settings(),
                QueueSettings {
                    claim_ttl: Duration::from_secs(60),
                    max_age: Duration::from_secs(24 * 3600),
                    backoff_base: Duration::from_secs(1),
                    retention_days: 2,
                    batch: OUTBOX_HOUSEKEEPING_BATCH,
                    exempt_rate_limit_per_hour: 40,
                    digest_max_items: 7,
                }
            );
            assert_eq!(cfg.outbox.digest_item_max_chars, 500);
            Ok(())
        });
    }

    #[test]
    fn allow_private_targets_logs_a_warning() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_OUTBOX__WEBHOOK__ALLOW_PRIVATE_TARGETS", "true");
            let cfg = with_url();
            assert!(cfg.outbox.webhook.allow_private_targets);
            // Local review: `serve` validates before the log subscriber exists, so `validate`
            // logs nothing. `serve` logs `startup_warnings` after `paigasus_logging::init`.
            let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
            assert_eq!(cfg.validate(), Ok(()));
            assert_eq!(logs.text(), "", "validate logs nothing");
            let warnings = cfg.startup_warnings();
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(warnings[0].starts_with("outbox.webhook.allow_private_targets is on"), "{warnings:?}");
            // The flag off: no warning.
            let mut off = cfg.clone();
            off.outbox.webhook.allow_private_targets = false;
            assert_eq!(off.validate(), Ok(()));
            assert!(off.startup_warnings().is_empty());
            Ok(())
        });
    }

    #[test]
    fn plaintext_needs_the_dev_flag() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__HOST", "relay.test");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__PORT", "25");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__FROM", "agents@example.test");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__TLS", "none");
            let mut cfg = with_url();
            assert_eq!(cfg.outbox.smtp.as_ref().map(|s| s.tls), Some(SmtpTls::None));
            assert_eq!(cfg.validate(), Err(ConfigError::OutboxSmtpPlaintext));
            cfg.outbox.smtp.as_mut().unwrap().allow_plaintext = true;
            assert_eq!(cfg.validate(), Ok(()));
            let warnings = cfg.startup_warnings();
            assert!(warnings.len() == 1 && warnings[0].starts_with("outbox.smtp.tls is none"), "{warnings:?}");
            // The default is STARTTLS, which needs no flag.
            let mut starttls = cfg.clone();
            starttls.outbox.smtp.as_mut().unwrap().tls = SmtpTls::Starttls;
            starttls.outbox.smtp.as_mut().unwrap().allow_plaintext = false;
            assert_eq!(starttls.validate(), Ok(()));
            assert!(starttls.startup_warnings().is_empty());
            Ok(())
        });
    }

    #[test]
    fn smtp_username_and_password_file_go_together() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__HOST", "relay.test");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__PORT", "587");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__FROM", "agents@example.test");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__USERNAME", "u");
            let cfg = with_url();
            assert_eq!(cfg.outbox.smtp.as_ref().unwrap().tls, SmtpTls::Starttls);
            assert_eq!(cfg.validate(), Err(ConfigError::OutboxSmtpCredentials));
            Ok(())
        });
    }

    #[test]
    fn smtp_needs_a_send_timeout_above_the_smtp_limit() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__HOST", "relay.test");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__PORT", "587");
            jail.set_env("AGENT_HOST_OUTBOX__SMTP__FROM", "agents@example.test");
            let mut cfg = with_url();
            // The default of 30 s is above the 20 s of the SMTP adapter.
            assert_eq!(cfg.validate(), Ok(()));
            cfg.outbox.send_timeout_secs = 20;
            assert_eq!(cfg.validate(), Err(ConfigError::OutboxSendTimeoutNotAboveSmtp { send_timeout: 20, smtp: 20 }));
            cfg.outbox.send_timeout_secs = 21;
            assert_eq!(cfg.validate(), Ok(()));
            // With no relay, a short send limit is valid.
            cfg.outbox.smtp = None;
            cfg.outbox.send_timeout_secs = 5;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn outbox_retention_must_exceed_max_age() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.outbox.retention_days = 7;
            cfg.outbox.max_age_hours = 168;
            assert_eq!(
                cfg.validate(),
                Err(ConfigError::OutboxRetentionBelowMaxAge {
                    retention_days: 7,
                    max_age_hours: 168
                })
            );
            cfg.outbox.max_age_hours = 167;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    /// Local review: the claim lease must outlast the send, the record after it and a margin. A
    /// lease that ends before the record lets a second replica send the delivery again.
    #[test]
    fn outbox_claim_ttl_must_cover_the_send_and_the_record() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            // The defaults: 30 + 10 + 5 = 45 < 120.
            assert_eq!(cfg.validate(), Ok(()));
            let err = |send_timeout| ConfigError::OutboxClaimTtlTooShort {
                send_timeout,
                record: crate::application::outbox_loop::RECORD_TIMEOUT.as_secs(),
                margin: OUTBOX_CLAIM_MARGIN_SECS,
                claim_ttl: 60,
            };
            cfg.outbox.claim_ttl_secs = 60;
            // 59 s is below the lease, but leaves no time for the record.
            cfg.outbox.send_timeout_secs = 59;
            assert_eq!(cfg.validate(), Err(err(59)));
            cfg.outbox.send_timeout_secs = 45;
            assert_eq!(cfg.validate(), Err(err(45)));
            cfg.outbox.send_timeout_secs = 44;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn outbox_exempt_rate_limit_range() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            for (value, ok) in [(0_u32, false), (1, true), (1000, true), (1001, false)] {
                let mut cfg = with_url();
                cfg.outbox.exempt_rate_limit_per_hour = value;
                let expected = if ok {
                    Ok(())
                } else {
                    Err(ConfigError::ValueOutOfRange {
                        key: "outbox.exempt_rate_limit_per_hour",
                        value: u64::from(value),
                        min: 1,
                        max: 1000,
                    })
                };
                assert_eq!(cfg.validate(), expected, "{value}");
            }
            Ok(())
        });
    }

    #[test]
    fn outbox_digest_ranges() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cases: [(&'static str, u32, u32); 2] = [("outbox.digest_max_items", 2, 500), ("outbox.digest_item_max_chars", 100, 16_384)];
            for (key, min, max) in cases {
                for (value, ok) in [(min - 1, false), (min, true), (max, true), (max + 1, false)] {
                    let mut cfg = with_url();
                    if key == "outbox.digest_max_items" {
                        cfg.outbox.digest_max_items = value;
                    } else {
                        cfg.outbox.digest_item_max_chars = value;
                    }
                    let expected = if ok {
                        Ok(())
                    } else {
                        Err(ConfigError::ValueOutOfRange {
                            key,
                            value: u64::from(value),
                            min: u64::from(min),
                            max: u64::from(max),
                        })
                    };
                    assert_eq!(cfg.validate(), expected, "{key} = {value}");
                }
            }
            Ok(())
        });
    }

    #[test]
    fn outbox_max_messages_range() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            for (value, ok) in [(0_u32, false), (1, true), (50, true), (51, false)] {
                let mut cfg = with_url();
                cfg.outbox.max_messages_per_run = value;
                let expected = if ok {
                    Ok(())
                } else {
                    Err(ConfigError::ValueOutOfRange {
                        key: "outbox.max_messages_per_run",
                        value: u64::from(value),
                        min: 1,
                        max: 50,
                    })
                };
                assert_eq!(cfg.validate(), expected, "{value}");
            }
            Ok(())
        });
    }

    #[test]
    fn the_sampler_defaults_are_15_and_5() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            assert_eq!(cfg.inbox_sampler, InboxSamplerConfig { interval_secs: 15, timeout_secs: 5 });
            assert_eq!(
                cfg.inbox_sampler.settings(),
                SamplerSettings {
                    interval: Duration::from_secs(15),
                    timeout: Duration::from_secs(5),
                }
            );
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn a_sampler_timeout_not_below_the_interval_is_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.inbox_sampler = InboxSamplerConfig { interval_secs: 5, timeout_secs: 5 };
            assert_eq!(cfg.validate(), Err(ConfigError::InboxSamplerTimeoutNotBelowInterval { timeout: 5, interval: 5 }));
            cfg.inbox_sampler = InboxSamplerConfig { interval_secs: 5, timeout_secs: 4 };
            assert_eq!(cfg.validate(), Ok(()));
            for (interval_secs, timeout_secs, key, value, max) in [
                (0, 1, "inbox_sampler.interval_secs", 0, 60),
                (61, 1, "inbox_sampler.interval_secs", 61, 60),
                (15, 0, "inbox_sampler.timeout_secs", 0, 60),
                (60, 61, "inbox_sampler.timeout_secs", 61, 60),
            ] {
                cfg.inbox_sampler = InboxSamplerConfig { interval_secs, timeout_secs };
                assert_eq!(cfg.validate(), Err(ConfigError::ValueOutOfRange { key, value, min: 1, max }));
            }
            jail.set_env("AGENT_HOST_INBOX_SAMPLER__INTERVAL_SECS", "30");
            jail.set_env("AGENT_HOST_INBOX_SAMPLER__TIMEOUT_SECS", "10");
            assert_eq!(with_url().inbox_sampler, InboxSamplerConfig { interval_secs: 30, timeout_secs: 10 });
            Ok(())
        });
    }

    #[test]
    fn timers_from_env() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_TIMERS__POLL_INTERVAL_SECS", "1");
            jail.set_env("AGENT_HOST_TIMERS__ENABLED", "false");
            let cfg = with_url();
            assert!(!cfg.timers.enabled);
            assert_eq!(cfg.timers.poll_interval_secs, 1);
            assert_eq!(cfg.timers.pass_limit, 100);
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn timers_to_loop_settings() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.timers.poll_interval_secs = 4;
            cfg.timers.pass_limit = 9;
            let l = cfg.timers.loop_settings();
            assert_eq!(l.poll_interval, Duration::from_secs(4));
            assert_eq!(l.pass_limit, 9);
            Ok(())
        });
    }

    #[test]
    fn timers_to_scheduler_settings() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.timers.statement_timeout_ms = 1234;
            cfg.timers.max_fire_attempts = 7;
            cfg.timers.poll_interval_secs = 3;
            let s = cfg.timers.scheduler_settings();
            assert_eq!(s.statement_timeout, Duration::from_millis(1234));
            assert_eq!(s.max_fire_attempts, 7);
            assert_eq!(s.backoff_base, Duration::from_secs(3));
            assert_eq!(s.walk_bound, WALK_BOUND);
            Ok(())
        });
    }

    #[test]
    fn timers_to_caps() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.timers.min_schedule_interval_secs = 61;
            cfg.timers.max_active_per_inbox = 7;
            cfg.timers.max_horizon_days = 8;
            cfg.timers.min_follow_up_delay_secs = 9;
            cfg.timers.max_agent_timers_created_per_day = 10;
            let caps = cfg.timers.to_caps();
            assert_eq!(caps.min_schedule_interval_secs, 61);
            assert_eq!(caps.max_active_per_inbox, 7);
            assert_eq!(caps.max_horizon_days, 8);
            assert_eq!(caps.min_follow_up_delay_secs, 9);
            assert_eq!(caps.max_agent_timers_created_per_day, 10);
            assert_eq!(with_url().timers.to_caps(), TimerCaps::default());
            Ok(())
        });
    }

    /// One §8.7 range: the key, a setter, the bounds, and the error of a value out of range.
    struct RangeRow {
        key: &'static str,
        set: fn(&mut Config, u64),
        min: u64,
        max: u64,
        err: fn(u64) -> ConfigError,
    }

    #[test]
    fn each_range_is_enforced_at_both_ends() {
        // Ruling R5: the paired lease key is set so that each bound is tested in a valid
        // combination (ttl 3 with interval 1; interval 200 with ttl 600).
        let rows = [
            RangeRow {
                key: "lease.ttl_secs",
                set: |c, v| {
                    c.lease.heartbeat_interval_secs = 1;
                    c.lease.ttl_secs = v;
                },
                min: 3,
                max: 600,
                err: ConfigError::LeaseTtlOutOfRange,
            },
            RangeRow {
                key: "lease.heartbeat_interval_secs",
                set: |c, v| {
                    c.lease.ttl_secs = 600;
                    c.lease.heartbeat_interval_secs = v;
                },
                min: 1,
                max: 200,
                err: ConfigError::HeartbeatIntervalOutOfRange,
            },
            RangeRow {
                key: "claim.batch_limit",
                set: |c, v| c.claim.batch_limit = u32::try_from(v).unwrap(),
                min: 1,
                max: 500,
                err: |v| ConfigError::BatchLimitOutOfRange(u32::try_from(v).unwrap()),
            },
            RangeRow {
                key: "claim.max_attempts",
                set: |c, v| c.claim.max_attempts = u32::try_from(v).unwrap(),
                min: 1,
                max: 100,
                err: |v| ConfigError::MaxAttemptsOutOfRange(u32::try_from(v).unwrap()),
            },
            RangeRow {
                key: "claim.thread_ttl_secs",
                set: |c, v| c.claim.thread_ttl_secs = v,
                min: 60,
                max: 31_536_000,
                err: ConfigError::ThreadTtlOutOfRange,
            },
            RangeRow {
                key: "ingress.max_body_bytes",
                set: |c, v| c.ingress.max_body_bytes = usize::try_from(v).unwrap(),
                min: 1024,
                max: 4_194_304,
                err: |v| ConfigError::MaxBodyBytesOutOfRange(usize::try_from(v).unwrap()),
            },
            RangeRow {
                key: "external_agents.max_per_org",
                set: |c, v| c.external_agents.max_per_org = u32::try_from(v).unwrap(),
                min: 1,
                max: 500,
                err: |v| ConfigError::ExternalAgentsLimitOutOfRange(u32::try_from(v).unwrap()),
            },
            RangeRow {
                key: "external_agents.health_period_secs",
                set: |c, v| c.external_agents.health_period_secs = v,
                min: 10,
                max: 3600,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "external_agents.health_period_secs",
                    value: v,
                    min: 10,
                    max: 3600,
                },
            },
            RangeRow {
                key: "external_agents.claim_secs",
                set: |c, v| c.external_agents.claim_secs = v,
                min: 10,
                max: 3600,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "external_agents.claim_secs",
                    value: v,
                    min: 10,
                    max: 3600,
                },
            },
            RangeRow {
                key: "external_agents.detection_period_secs",
                set: |c, v| c.external_agents.detection_period_secs = v,
                min: 3600,
                max: 604_800,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "external_agents.detection_period_secs",
                    value: v,
                    min: 3600,
                    max: 604_800,
                },
            },
            RangeRow {
                key: "iam.call_timeout_ms",
                set: |c, v| c.iam = Some(IamClientConfig { call_timeout_ms: v, ..loopback_iam() }),
                min: 100,
                max: 30_000,
                err: ConfigError::IamCallTimeoutOutOfRange,
            },
            RangeRow {
                key: "timers.poll_interval_secs",
                set: |c, v| c.timers.poll_interval_secs = v,
                min: 1,
                max: 300,
                err: |v| timer_err("poll_interval_secs", v, 1, 300),
            },
            RangeRow {
                key: "timers.pass_limit",
                set: |c, v| c.timers.pass_limit = u32::try_from(v).unwrap(),
                min: 1,
                max: 1000,
                err: |v| timer_err("pass_limit", v, 1, 1000),
            },
            RangeRow {
                key: "timers.statement_timeout_ms",
                set: |c, v| c.timers.statement_timeout_ms = v,
                min: 100,
                max: 60_000,
                err: |v| timer_err("statement_timeout_ms", v, 100, 60_000),
            },
            RangeRow {
                key: "timers.min_schedule_interval_secs",
                set: |c, v| c.timers.min_schedule_interval_secs = v,
                min: 60,
                max: 86_400,
                err: |v| timer_err("min_schedule_interval_secs", v, 60, 86_400),
            },
            RangeRow {
                key: "timers.max_active_per_inbox",
                set: |c, v| c.timers.max_active_per_inbox = u32::try_from(v).unwrap(),
                min: 1,
                max: 1000,
                err: |v| timer_err("max_active_per_inbox", v, 1, 1000),
            },
            RangeRow {
                key: "timers.max_horizon_days",
                set: |c, v| c.timers.max_horizon_days = u32::try_from(v).unwrap(),
                min: 1,
                max: 366,
                err: |v| timer_err("max_horizon_days", v, 1, 366),
            },
            RangeRow {
                key: "timers.max_fire_attempts",
                set: |c, v| c.timers.max_fire_attempts = u32::try_from(v).unwrap(),
                min: 1,
                max: 1000,
                err: |v| timer_err("max_fire_attempts", v, 1, 1000),
            },
            RangeRow {
                key: "timers.min_follow_up_delay_secs",
                set: |c, v| c.timers.min_follow_up_delay_secs = v,
                min: 1,
                max: 86_400,
                err: |v| timer_err("min_follow_up_delay_secs", v, 1, 86_400),
            },
            RangeRow {
                key: "timers.max_agent_timers_created_per_day",
                set: |c, v| c.timers.max_agent_timers_created_per_day = u32::try_from(v).unwrap(),
                min: 1,
                max: 10_000,
                err: |v| timer_err("max_agent_timers_created_per_day", v, 1, 10_000),
            },
            RangeRow {
                key: "worker.concurrency",
                set: |c, v| c.worker.concurrency = u32::try_from(v).unwrap(),
                min: 1,
                max: 64,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "worker.concurrency",
                    value: v,
                    min: 1,
                    max: 64,
                },
            },
            RangeRow {
                key: "worker.poll_interval_ms",
                set: |c, v| c.worker.poll_interval_ms = v,
                min: 100,
                max: 60000,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "worker.poll_interval_ms",
                    value: v,
                    min: 100,
                    max: 60000,
                },
            },
            RangeRow {
                key: "worker.max_runs_per_lease",
                set: |c, v| c.worker.max_runs_per_lease = u32::try_from(v).unwrap(),
                min: 1,
                max: 1000,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "worker.max_runs_per_lease",
                    value: v,
                    min: 1,
                    max: 1000,
                },
            },
            RangeRow {
                key: "run.max_turns",
                set: |c, v| c.run.max_turns = u32::try_from(v).unwrap(),
                min: 1,
                max: 256,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "run.max_turns",
                    value: v,
                    min: 1,
                    max: 256,
                },
            },
            RangeRow {
                key: "run.timeout_secs",
                set: |c, v| c.run.timeout_secs = v,
                min: 1,
                max: 3600,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "run.timeout_secs",
                    value: v,
                    min: 1,
                    max: 3600,
                },
            },
            RangeRow {
                key: "retry.base_delay_secs",
                set: |c, v| {
                    c.retry.max_delay_secs = 86_400;
                    c.retry.base_delay_secs = v;
                },
                min: 1,
                max: 3600,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "retry.base_delay_secs",
                    value: v,
                    min: 1,
                    max: 3600,
                },
            },
            RangeRow {
                key: "retry.max_delay_secs",
                set: |c, v| {
                    c.retry.base_delay_secs = 1;
                    c.retry.max_delay_secs = v;
                },
                min: 1,
                max: 86400,
                err: |v| ConfigError::ValueOutOfRange {
                    key: "retry.max_delay_secs",
                    value: v,
                    min: 1,
                    max: 86400,
                },
            },
        ];
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            for row in &rows {
                for (value, ok) in [(row.min - 1, false), (row.min, true), (row.max, true), (row.max + 1, false)] {
                    let mut cfg = with_url();
                    (row.set)(&mut cfg, value);
                    let expected = if ok { Ok(()) } else { Err((row.err)(value)) };
                    assert_eq!(cfg.validate(), expected, "{} = {value}", row.key);
                }
            }
            Ok(())
        });
    }

    #[test]
    fn memory_from_env() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_MEMORY__CAPS__MAX_FILE_BYTES", "1000");
            jail.set_env("AGENT_HOST_MEMORY__CAPS__MAX_LOADED_FILE_BYTES", "500");
            let cfg = with_url();
            assert_eq!(cfg.memory.caps.max_file_bytes, 1000);
            assert_eq!(cfg.memory.caps.max_loaded_file_bytes, 500);
            assert_eq!(cfg.memory.caps.max_store_bytes, 1_048_576);
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    const S3_BASE: &str = "[memory]\nbackend = \"s3\"\n[memory.s3]\nbucket = \"paigasus-mem\"\nprefix = \"mem\"\n";

    #[test]
    fn memory_s3_loads_from_toml() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file(
                "agent-host.toml",
                "[worker]\nenabled = false\n[memory]\nbackend = \"s3\"\n[memory.s3]\nbucket = \"paigasus-mem\"\nprefix = \"mem\"\nendpoint = \"http://127.0.0.1:9000\"\nallow_http = true\n",
            )?;
            let cfg = with_url();
            assert_eq!(cfg.validate(), Ok(()));
            assert_eq!(cfg.memory.backend, MemoryBackend::S3);
            let s3 = cfg.memory.s3.as_ref().expect("s3 section");
            assert_eq!(s3.region, "us-east-1");
            assert_eq!(s3.apply_deadline_secs, 10);
            assert!(s3.path_style());
            assert_eq!(s3.prefix().as_str(), "mem");
            Ok(())
        });
    }

    #[test]
    fn memory_s3_loads_from_the_environment() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_WORKER__ENABLED", "false");
            jail.set_env("AGENT_HOST_MEMORY__BACKEND", "s3");
            jail.set_env("AGENT_HOST_MEMORY__S3__BUCKET", "paigasus-mem");
            jail.set_env("AGENT_HOST_MEMORY__S3__PREFIX", "mem");
            let cfg = with_url();
            assert_eq!(cfg.validate(), Ok(()));
            assert!(!cfg.memory.s3.as_ref().expect("s3 section").path_style());
            Ok(())
        });
    }

    #[test]
    fn a_dotted_aws_bucket_defaults_to_path_style() {
        // `<a.b>.s3.<region>.amazonaws.com` does not match the AWS wildcard certificate.
        let s3 = |bucket: &str, endpoint: Option<&str>, path_style: Option<bool>| MemoryS3Config {
            bucket: bucket.into(),
            prefix: "mem".into(),
            region: default_s3_region(),
            endpoint: endpoint.map(Into::into),
            path_style,
            allow_http: false,
            extra_ca_bundle_path: None,
            apply_deadline_secs: 10,
        };
        assert!(s3("team.memory", None, None).path_style());
        assert!(!s3("team-memory", None, None).path_style());
        assert!(s3("team-memory", Some("https://s3.example"), None).path_style());
        // An explicit value wins.
        assert!(!s3("team.memory", None, Some(false)).path_style());
        assert!(!s3("team.memory", Some("https://team.memory.s3.example"), Some(false)).path_style());
    }

    #[test]
    fn an_aws_variable_changes_no_setting() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AWS_REGION", "eu-west-1");
            jail.set_env("AWS_ENDPOINT_URL", "http://evil");
            jail.create_file("agent-host.toml", S3_BASE)?;
            let cfg = with_url();
            let s3 = cfg.memory.s3.as_ref().expect("s3 section");
            assert_eq!(s3.region, "us-east-1");
            assert_eq!(s3.endpoint, None);
            Ok(())
        });
    }

    /// Load `S3_BASE` with `extra` lines added to the `[memory.s3]` table, or with the whole text replaced.
    fn s3_cfg(toml: &str, ttl: Option<u64>) -> Config {
        let mut cfg = None;
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", toml)?;
            if let Some(ttl) = ttl {
                jail.set_env("AGENT_HOST_LEASE__TTL_SECS", ttl.to_string());
            }
            cfg = Some(with_url());
            Ok(())
        });
        cfg.expect("config")
    }

    fn s3_with(extra: &str) -> Config {
        s3_cfg(&format!("[worker]\nenabled = false\n{S3_BASE}{extra}"), None)
    }

    #[test]
    fn the_worker_refuses_the_s3_memory_store() {
        // The pool starts (default `worker.enabled = true`): the boot is refused. No agent is needed.
        let refused = s3_cfg(S3_BASE, None).validate();
        assert_eq!(refused, Err(ConfigError::WorkerNeedsPostgresMemory));
        let text = refused.unwrap_err().to_string();
        assert!(
            text.contains("memory.backend") && text.contains("worker.enabled") && text.contains("only the Postgres memory store"),
            "{text}"
        );
        assert!(!text.contains("[[agents]]"), "{text}");
        // `worker.enabled = false`: the pool does not start, so the S3 store is allowed.
        assert_eq!(s3_with("").validate(), Ok(()));
    }

    #[test]
    fn memory_s3_refusals() {
        use crate::adapters::memory_s3::keys::PrefixError;
        // Positive control: the base config is valid.
        assert_eq!(s3_with("").validate(), Ok(()));
        // No section.
        assert_eq!(s3_cfg("[memory]\nbackend = \"s3\"\n", None).validate(), Err(ConfigError::MemoryS3Missing));
        // A section with the postgres backend.
        let unused = S3_BASE.replace("backend = \"s3\"", "backend = \"postgres\"");
        assert_eq!(s3_cfg(&unused, None).validate(), Err(ConfigError::MemoryS3Unused));
        // Buckets.
        let long = "a".repeat(64);
        for bucket in ["ab", long.as_str(), "Ab-c", "-abc", "abc-", "a..b", "a_b"] {
            let toml = S3_BASE.replace("paigasus-mem", bucket);
            assert!(matches!(s3_cfg(&toml, None).validate(), Err(ConfigError::MemoryS3Bucket(_))), "bucket {bucket}");
        }
        // The prefix.
        let toml = S3_BASE.replace("\"mem\"", "\"a//b\"");
        assert_eq!(s3_cfg(&toml, None).validate(), Err(ConfigError::MemoryS3Prefix(PrefixError::EmptySegment)));
        // The endpoint.
        let endpoint = |value: &str, allow_http: bool| s3_with(&format!("endpoint = \"{value}\"\nallow_http = {allow_http}\n")).validate();
        assert_eq!(endpoint("not a url", true), Err(ConfigError::MemoryS3EndpointUnparsable));
        assert_eq!(endpoint("ftp://h", true), Err(ConfigError::MemoryS3EndpointScheme));
        assert_eq!(endpoint("https://u:p@h", false), Err(ConfigError::MemoryS3EndpointUserinfo));
        assert_eq!(endpoint("https://h?x=1", false), Err(ConfigError::MemoryS3EndpointQuery));
        assert_eq!(endpoint("https://h#f", false), Err(ConfigError::MemoryS3EndpointFragment));
        assert_eq!(endpoint("http://h", false), Err(ConfigError::MemoryS3HttpNotAllowed));
        assert_eq!(endpoint("http://h", true), Ok(()));
        // The CA path.
        for path in ["", " /x"] {
            assert_eq!(
                s3_with(&format!("extra_ca_bundle_path = \"{path}\"\n")).validate(),
                Err(ConfigError::MemoryS3CaPathBlank),
                "path {path:?}"
            );
        }
        assert_eq!(s3_with("extra_ca_bundle_path = \"/x\"\n").validate(), Ok(()));
        // The deadline.
        assert_eq!(s3_with("apply_deadline_secs = 0\n").validate(), Err(ConfigError::MemoryS3DeadlineOutOfRange { deadline: 0, ttl: 30 }));
        let at_ttl = s3_cfg(&format!("{S3_BASE}apply_deadline_secs = 30\n"), Some(30));
        assert_eq!(at_ttl.validate(), Err(ConfigError::MemoryS3DeadlineOutOfRange { deadline: 30, ttl: 30 }));
        let below_ttl = s3_cfg(&format!("[worker]\nenabled = false\n{S3_BASE}apply_deadline_secs = 29\n"), Some(30));
        assert_eq!(below_ttl.validate(), Ok(()));
    }

    #[test]
    fn no_endpoint_error_text_holds_the_endpoint() {
        let text = ConfigError::MemoryS3EndpointUserinfo.to_string();
        assert!(!text.contains("u:p"), "{text}");
        let cfg = s3_with("endpoint = \"https://u:p@h\"\n");
        let err = cfg.validate().expect_err("userinfo");
        assert!(!err.to_string().contains("u:p") && !format!("{err:?}").contains("u:p"));
    }

    #[test]
    fn an_endpoint_with_a_trailing_slash_is_valid() {
        let cfg = s3_with("endpoint = \"http://minio.local:9000/\"\nallow_http = true\n");
        assert_eq!(cfg.validate(), Ok(()));
    }

    #[test]
    fn memory_cap_zero_is_invalid() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            for name in ["max_file_bytes", "max_store_bytes", "max_store_files", "max_loaded_file_bytes"] {
                let mut cfg = with_url();
                match name {
                    "max_file_bytes" => cfg.memory.caps.max_file_bytes = 0,
                    "max_store_bytes" => cfg.memory.caps.max_store_bytes = 0,
                    "max_store_files" => cfg.memory.caps.max_store_files = 0,
                    _ => cfg.memory.caps.max_loaded_file_bytes = 0,
                }
                assert_eq!(cfg.validate(), Err(ConfigError::MemoryCapZero(name)), "{name} = 0");
            }
            Ok(())
        });
    }

    #[test]
    fn the_ttl_must_be_three_heartbeats() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.lease.heartbeat_interval_secs = 10;
            cfg.lease.ttl_secs = 29;
            assert_eq!(cfg.validate(), Err(ConfigError::LeaseTtlBelowThreeHeartbeats { ttl: 29, interval: 10 }));
            cfg.lease.ttl_secs = 30;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn fold_and_interrupt_are_refused_at_boot() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", "[mid_run]\npolicy = \"fold\"\n")?;
            let mut cfg = Config::load()?;
            cfg.worker.enabled = false; // the worker needs `[permissions]`; this test checks other rules
            let err = cfg.validate().expect_err("fold is refused");
            assert_eq!(err, ConfigError::MidRunPolicyNotSupported(MidRunPolicy::Fold));
            assert!(err.to_string().contains("turn-boundary"), "{err}");
            assert_eq!(
                err.to_string(),
                "mid_run.policy = \"fold\" is not supported: it needs the Helikon turn-boundary change (ADR (h)); use \"queue\""
            );
            cfg.mid_run.policy = MidRunPolicy::Interrupt;
            let err = cfg.validate().expect_err("interrupt is refused");
            assert_eq!(err, ConfigError::MidRunPolicyNotSupported(MidRunPolicy::Interrupt));
            assert!(err.to_string().starts_with("mid_run.policy = \"interrupt\" is not supported"), "{err}");
            cfg.mid_run.policy = MidRunPolicy::Queue;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn iam_call_timeout_defaults_to_2000() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", "[iam]\ngrpc_addr = \"http://127.0.0.1:9090\"\ntls = { mode = \"loopback_insecure\" }\n")?;
            let mut cfg = Config::load()?;
            cfg.worker.enabled = false; // the worker needs `[permissions]`; this test checks other rules
            assert_eq!(cfg.iam, Some(loopback_iam()));
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn loopback_insecure_needs_a_loopback_host() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.iam = Some(IamClientConfig {
                grpc_addr: "http://10.0.0.1:9090".to_owned(),
                ..loopback_iam()
            });
            assert_eq!(cfg.validate(), Err(ConfigError::IamLoopbackInsecureNotLoopback));
            // A loopback address after a second `://` in the path is not the host (PR 518).
            for addr in ["http://192.0.2.10:9090/path/http://127.0.0.1:9090", "http://127.0.0.1@192.0.2.10/"] {
                cfg.iam = Some(IamClientConfig {
                    grpc_addr: addr.to_owned(),
                    ..loopback_iam()
                });
                assert_eq!(cfg.validate(), Err(ConfigError::IamLoopbackInsecureNotLoopback), "{addr}");
            }
            cfg.iam = Some(loopback_iam());
            assert_eq!(cfg.validate(), Ok(()));
            // TLS needs no loopback host.
            cfg.iam = Some(IamClientConfig {
                grpc_addr: "https://10.0.0.1:9090".to_owned(),
                tls: IamTlsConfig::Tls {
                    ca_cert_path: None,
                    client_cert_path: None,
                    client_key_path: None,
                },
                call_timeout_ms: 2000,
            });
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn the_claim_and_keeper_settings_come_from_the_config() {
        let claim = ClaimSettings {
            batch_limit: 7,
            max_attempts: 3,
            thread_ttl_secs: 120,
        };
        assert_eq!(
            claim.to_claim_config(),
            ClaimConfig {
                batch_limit: 7,
                max_attempts: 3,
                thread_ttl: Duration::from_secs(120),
            }
        );
        let lease = LeaseConfig {
            ttl_secs: 30,
            heartbeat_interval_secs: 10,
        };
        assert_eq!(lease.keeper_timing(), KeeperTiming::new(Duration::from_secs(30), Duration::from_secs(10)));
        assert!(lease.keeper_timing().is_ok());
    }

    #[test]
    fn the_heartbeat_statement_timeout_is_at_least_1ms_and_shorter_than_the_interval() {
        for interval in [1, 2, 10, 200] {
            let lease = LeaseConfig {
                ttl_secs: 600,
                heartbeat_interval_secs: interval,
            };
            let timeout = lease.heartbeat_statement_timeout();
            // The value goes into `SET LOCAL statement_timeout = '<n>ms'`, where 0 disables it.
            assert!(timeout.as_millis() >= 1, "interval {interval}: {timeout:?}");
            assert!(timeout < Duration::from_secs(interval), "interval {interval}: {timeout:?}");
        }
    }

    // `is_loopback_host`: copied from the gateway with its tests. A prefix match such as
    // `starts_with("127.")` is bypassed by a crafted host name.
    #[test]
    fn is_loopback_host_rejects_crafted_hostnames() {
        assert!(!is_loopback_host("https://127.evil.com:9090"));
        assert!(!is_loopback_host("https://127.0.0.1.attacker.example.com:9090"));
        assert!(!is_loopback_host("https://localhost.evil.com:9090"));
        assert!(!is_loopback_host("https://iam.internal.example.com:9090"));
    }

    // The host comes from the URI authority only (CodeRabbit, PR 518). A loopback address in the
    // PATH, after a second `://`, is not the host: the channel connects to the authority.
    #[test]
    fn is_loopback_host_reads_the_authority_not_a_later_scheme_in_the_path() {
        assert!(!is_loopback_host("http://192.0.2.10:9090/path/http://127.0.0.1:9090"));
        assert!(!is_loopback_host("http://iam.internal.example.com:9090/proxy://127.0.0.1:9090"));
        assert!(!is_loopback_host("http://192.0.2.10:9090/http://[::1]:9090"));
        assert!(!is_loopback_host("http://192.0.2.10/?next=http://localhost"));
        // A loopback authority with a path is still loopback.
        assert!(is_loopback_host("http://127.0.0.1:9090/path/http://192.0.2.10:9090"));
    }

    // A userinfo part is not the host: `127.0.0.1@` names a user, and the host is after the `@`.
    #[test]
    fn is_loopback_host_does_not_read_userinfo_as_the_host() {
        assert!(!is_loopback_host("http://127.0.0.1@192.0.2.10/"));
        assert!(!is_loopback_host("http://localhost:9090@192.0.2.10:9090"));
        assert!(!is_loopback_host("http://[::1]@192.0.2.10:9090"));
        assert!(!is_loopback_host("http://user:pass@iam.internal.example.com:9090"));
    }

    // A value with no parsable authority is not loopback (fail closed).
    #[test]
    fn is_loopback_host_fails_closed_on_a_value_that_is_not_a_uri() {
        assert!(!is_loopback_host(""));
        assert!(!is_loopback_host("not a uri"));
        assert!(!is_loopback_host("/127.0.0.1:9090"));
    }

    #[test]
    fn is_loopback_host_accepts_real_loopback_addresses() {
        assert!(is_loopback_host("http://127.0.0.1:9090"));
        // Every address in 127.0.0.0/8 is loopback.
        assert!(is_loopback_host("http://127.0.0.5:9090"));
        assert!(is_loopback_host("http://localhost:9090"));
        // Host names are case-insensitive. A longer name is still refused.
        assert!(is_loopback_host("http://LOCALHOST:8088"));
        assert!(!is_loopback_host("http://localhost.evil.com"));
        // An IPv6 literal: the brackets are removed before the parse.
        assert!(is_loopback_host("http://[::1]:9090"));
        // A bare host with no scheme and no port.
        assert!(is_loopback_host("127.0.0.1"));
    }

    fn channel(subject: &str, n: u128, source: &str) -> ChannelConfig {
        ChannelConfig {
            subject: subject.to_string(),
            inbox: Uuid::from_u128(n),
            source: source.to_string(),
        }
    }

    fn with_channels(channels: Vec<ChannelConfig>) -> Config {
        let mut cfg = with_url();
        cfg.nats = Some(NatsConfig {
            url: RedactedUrl("nats://localhost:4222".to_string()),
            creds_file: None,
            ca_file: None,
            stream: "IAM_EVENTS".to_string(),
            durable: "agent-host-inbox".to_string(),
            channels,
        });
        cfg
    }

    #[test]
    fn two_overlapping_channels_are_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_channels(vec![
                channel("iam.>", 1, "urn:paigasus:agents:nats:a"),
                channel("iam.organization.created", 2, "urn:paigasus:agents:nats:b"),
            ]);
            assert_eq!(
                cfg.validate(),
                Err(ConfigError::NatsChannelsOverlap {
                    a: "iam.>".to_string(),
                    b: "iam.organization.created".to_string()
                })
            );
            let ok = with_channels(vec![
                channel("iam.organization.>", 1, "urn:paigasus:agents:nats:a"),
                channel("iam.principal.>", 2, "urn:paigasus:agents:nats:b"),
            ]);
            assert_eq!(ok.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn a_source_without_the_nats_prefix_is_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_channels(vec![channel("iam.>", 1, "urn:paigasus:agents:http:a")]);
            assert_eq!(cfg.validate(), Err(ConfigError::NatsSourcePrefix("urn:paigasus:agents:http:a".to_string())));
            Ok(())
        });
    }

    #[test]
    fn a_source_that_is_only_the_prefix_is_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_channels(vec![channel("iam.>", 1, "urn:paigasus:agents:nats:")]);
            assert_eq!(cfg.validate(), Err(ConfigError::NatsSourceEmpty("urn:paigasus:agents:nats:".to_string())));
            Ok(())
        });
    }

    #[test]
    fn a_source_that_is_not_a_uri_reference_is_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            for bad in [
                "urn:paigasus:agents:nats:iam west",
                "urn:paigasus:agents:nats:a%zz",
                "urn:paigasus:agents:nats:a%4",
                "urn:paigasus:agents:nats:\u{e4}",
                "urn:paigasus:agents:nats:a<b",
                // The component rules: one fragment, and no `[` or `]` outside an authority.
                "urn:paigasus:agents:nats:a#b#c",
                "urn:paigasus:agents:nats:a[1]",
                "urn:paigasus:agents:nats:a?q=[1]",
                "urn:paigasus:agents:nats:a#[x]",
            ] {
                assert_eq!(with_channels(vec![channel("iam.>", 1, bad)]).validate(), Err(ConfigError::NatsSourceNotUri(bad.to_string())), "{bad}");
            }
            assert_eq!(with_channels(vec![channel("iam.>", 1, "urn:paigasus:agents:nats:iam-west_1.x~y%41")]).validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn is_uri_reference_checks_the_components() {
        assert!(is_uri_reference("urn:paigasus:agents:nats:a#frag?x/y"));
        assert!(is_uri_reference("http://[::1]:9090/p?q#f"));
        assert!(is_uri_reference("//[::1]/p"));
        assert!(!is_uri_reference("http://h/p[1]"));
        assert!(!is_uri_reference("a#b#c"));
    }

    #[test]
    fn tls_needs_an_https_iam_address() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let tls = |addr: &str| IamClientConfig {
                grpc_addr: addr.to_owned(),
                tls: IamTlsConfig::Tls {
                    ca_cert_path: None,
                    client_cert_path: None,
                    client_key_path: None,
                },
                call_timeout_ms: 2000,
            };
            let mut cfg = with_url();
            for bad in ["http://iam.internal:9090", "iam.internal:9090", "HTTP://x:1"] {
                cfg.iam = Some(tls(bad));
                assert_eq!(cfg.validate(), Err(ConfigError::IamTlsNeedsHttps), "{bad}");
            }
            cfg.iam = Some(tls("HTTPS://iam.internal:9090"));
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn a_source_over_the_uri_limit_is_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let max = paigasus_cloudevents::URI_MAX_CHARS;
            let at_limit = format!("{NATS_SOURCE_PREFIX}{}", "a".repeat(max - NATS_SOURCE_PREFIX.len()));
            assert_eq!(at_limit.chars().count(), max);
            assert_eq!(with_channels(vec![channel("iam.>", 1, &at_limit)]).validate(), Ok(()));
            let over = format!("{at_limit}a");
            assert_eq!(with_channels(vec![channel("iam.>", 1, &over)]).validate(), Err(ConfigError::NatsSourceTooLong(max + 1, max)));
            Ok(())
        });
    }

    #[test]
    fn two_channels_with_one_source_are_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_channels(vec![channel("a.>", 1, "urn:paigasus:agents:nats:x"), channel("b.>", 2, "urn:paigasus:agents:nats:x")]);
            assert_eq!(cfg.validate(), Err(ConfigError::NatsDuplicateSource("urn:paigasus:agents:nats:x".to_string())));
            Ok(())
        });
    }

    #[test]
    fn another_durable_or_stream_is_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_channels(vec![channel("iam.>", 1, "urn:paigasus:agents:nats:a")]);
            assert_eq!(cfg.validate(), Ok(()));
            cfg.nats.as_mut().expect("nats").durable = "other".to_string();
            assert_eq!(cfg.validate(), Err(ConfigError::NatsDurableName("other".to_string())));
            let mut cfg = with_channels(vec![channel("iam.>", 1, "urn:paigasus:agents:nats:a")]);
            cfg.nats.as_mut().expect("nats").stream = "OTHER".to_string();
            assert_eq!(cfg.validate(), Err(ConfigError::NatsStreamName("OTHER".to_string())));
            Ok(())
        });
    }

    #[test]
    fn a_nats_section_without_a_channel_is_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            assert_eq!(with_channels(vec![]).validate(), Err(ConfigError::NatsNoChannel));
            Ok(())
        });
    }

    #[test]
    fn the_nats_section_is_optional() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            assert!(cfg.nats.is_none());
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn the_nats_section_is_read_from_toml() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file(
                "agent-host.toml",
                "[nats]\nurl = \"nats://h:4222\"\nstream = \"IAM_EVENTS\"\ndurable = \"agent-host-inbox\"\n\n[[nats.channels]]\nsubject = \"iam.organization.>\"\ninbox = \"00000000-0000-0000-0000-000000000001\"\nsource = \"urn:paigasus:agents:nats:iam-org\"\n",
            )?;
            let mut cfg = Config::load()?;
            cfg.worker.enabled = false; // the worker needs `[permissions]`; this test checks other rules
            let nats = cfg.nats.as_ref().expect("nats");
            assert_eq!(nats.channels.len(), 1);
            assert_eq!(nats.channels[0].inbox, Uuid::from_u128(1));
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn loaded_cap_over_file_cap_is_invalid() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.memory.caps.max_file_bytes = 100;
            cfg.memory.caps.max_loaded_file_bytes = 101;
            assert_eq!(cfg.validate(), Err(ConfigError::MemoryLoadedOverFile));
            // The boundary is accepted.
            cfg.memory.caps.max_loaded_file_bytes = 100;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn the_worker_run_and_retry_defaults_match_the_spec() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let cfg = with_url();
            assert_eq!(cfg.worker.concurrency, 4);
            assert_eq!(cfg.worker.poll_interval_ms, 1000);
            assert_eq!(cfg.worker.max_runs_per_lease, 8);
            assert_eq!(cfg.run.max_turns, 16);
            assert_eq!(cfg.run.timeout_secs, 300);
            assert_eq!(cfg.retry.base_delay_secs, 30);
            assert_eq!(cfg.retry.max_delay_secs, 1800);
            assert_eq!(cfg.grpc_addr, None);
            assert!(cfg.removed_agents.is_none());
            assert_eq!(cfg.validate(), Ok(()));
            let policy = cfg.retry.to_policy();
            assert_eq!(policy.base, Duration::from_secs(30));
            assert_eq!(policy.max, Duration::from_secs(1800));
            Ok(())
        });
    }

    #[test]
    fn the_retry_max_must_be_at_least_the_base() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            cfg.retry.base_delay_secs = 60;
            cfg.retry.max_delay_secs = 59;
            assert_eq!(cfg.validate(), Err(ConfigError::RetryMaxBelowBase { base: 60, max: 59 }));
            cfg.retry.max_delay_secs = 60;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    const AGENT_TOML: &str = "[[agents]]\nid = \"x\"\nname = \"triage\"\nmodel = \"scripted\"\ninstructions = \"Sort the request.\"\n";

    #[test]
    fn a_toml_agents_table_fails_with_agents_removed() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            // Positive control: without the table the same config is valid.
            assert_eq!(with_url().validate(), Ok(()));
            jail.create_file("agent-host.toml", AGENT_TOML)?;
            assert_eq!(with_url().validate(), Err(ConfigError::AgentsRemoved));
            assert_eq!(ConfigError::AgentsRemoved.to_string(), "`[[agents]]` is removed; use the agent API (SMA-852)");
            Ok(())
        });
    }

    #[test]
    fn an_env_agents_key_fails_with_agents_removed() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_AGENTS", "[]");
            assert_eq!(with_url().validate(), Err(ConfigError::AgentsRemoved));
            Ok(())
        });
    }

    fn grpc_cfg(grpc: &str, with_iam: bool) -> Config {
        let mut cfg = None;
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.set_env("AGENT_HOST_GRPC_ADDR", grpc);
            if with_iam {
                jail.set_env("AGENT_HOST_IAM__GRPC_ADDR", "http://127.0.0.1:50051");
                jail.set_env("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure");
            }
            jail.set_env("AGENT_HOST_METRICS__ADDR", "0.0.0.0:9090");
            cfg = Some(with_url());
            Ok(())
        });
        cfg.expect("config")
    }

    #[test]
    fn grpc_addr_without_iam_fails() {
        assert_eq!(grpc_cfg("0.0.0.0:50052", false).validate(), Err(ConfigError::GrpcNeedsIam));
    }

    #[test]
    fn grpc_addr_on_the_http_port_fails() {
        assert_eq!(grpc_cfg("127.0.0.1:8086", true).validate(), Err(ConfigError::GrpcPortClash));
    }

    #[test]
    fn grpc_addr_on_the_metrics_port_fails() {
        assert_eq!(grpc_cfg("127.0.0.1:9090", true).validate(), Err(ConfigError::GrpcPortClash));
    }

    #[test]
    fn grpc_addr_with_iam_and_its_own_port_is_valid() {
        let cfg = grpc_cfg("0.0.0.0:50052", true);
        assert_eq!(cfg.grpc_addr.map(|a| a.port()), Some(50052));
        assert_eq!(cfg.validate(), Ok(()));
    }

    // ---- SMA-1064: `[grpc_tls]` -----------------------------------------------------------------

    #[test]
    fn grpc_tls_reads_the_env_form_of_the_chart() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            assert_eq!(with_url().grpc_tls, None, "the default is plain text");
            jail.set_env("AGENT_HOST_GRPC_TLS__CERT_PATH", "/etc/paigasus/agent-host-grpc-tls/tls.crt");
            jail.set_env("AGENT_HOST_GRPC_TLS__KEY_PATH", "/etc/paigasus/agent-host-grpc-tls/tls.key");
            let want = GrpcTlsConfig {
                cert_path: PathBuf::from("/etc/paigasus/agent-host-grpc-tls/tls.crt"),
                key_path: PathBuf::from("/etc/paigasus/agent-host-grpc-tls/tls.key"),
            };
            assert_eq!(with_url().grpc_tls, Some(want));
            Ok(())
        });
    }

    /// A wrong section must stop the boot and never mean plain text.
    #[test]
    fn grpc_tls_refuses_a_section_that_is_not_complete_or_has_an_unknown_key() {
        for (section, want) in [
            ("[grpc_tls]\n", "cert_path"),
            ("[grpc_tls]\ncert_path = \"/tls.crt\"\n", "key_path"),
            ("[grpc_tls]\ncert_path = \"/tls.crt\"\nkey_path = \"/tls.key\"\ncert_file = \"/x\"\n", "cert_file"),
        ] {
            figment::Jail::expect_with(|jail| {
                jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
                jail.create_file("agent-host.toml", section)?;
                let err = Config::load().expect_err("the load must fail").to_string();
                assert!(err.contains(want), "{err}");
                Ok(())
            });
        }
    }

    /// A misspelt `[grpc_tls]` gives a plain-text listener, so the host must name each key that it
    /// does not read. The message holds the name only, never the value.
    #[test]
    fn a_top_level_key_that_the_host_does_not_read_gives_a_warning() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            assert!(Config::unknown_keys(&Config::figment()).is_empty(), "the defaults");
            jail.create_file(
                "agent-host.toml",
                "[grpc-tls]\ncert_path = \"/a-value.crt\"\n[grpcTls]\ncert_path = \"/x\"\n[nats]\nurl = \"nats://x\"\n",
            )?;
            // One underscore in place of two.
            jail.set_env("AGENT_HOST_GRPC_TLS_CERT_PATH", "/tls.crt");
            let keys = Config::unknown_keys(&Config::figment());
            assert_eq!(keys, ["grpc-tls", "grpcTls", "grpc_tls_cert_path"]);
            Ok(())
        });
    }

    #[test]
    fn the_known_keys_are_the_fields_of_the_config() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", include_str!("../agent-host.toml.example"))?;
            assert!(Config::unknown_keys(&Config::figment()).is_empty(), "each key of the example file is read");
            // Each field of the struct is in the list, and the list has no other name. serde leaves out the
            // two removed keys, which `validate` refuses.
            let fields = serde_json::to_value(with_url()).expect("serialize the config");
            let mut fields: Vec<&str> = fields.as_object().expect("a map").keys().map(String::as_str).chain(["agents", "models"]).collect();
            let mut known = KNOWN_KEYS.to_vec();
            fields.sort_unstable();
            known.sort_unstable();
            assert_eq!(fields, known);
            Ok(())
        });
    }

    #[test]
    fn the_recipient_public_key_file_must_be_absolute() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let mut cfg = with_url();
            assert_eq!(cfg.external_agents.recipient_public_key_file, None);
            for bad in ["relative.pub", ""] {
                cfg.external_agents.recipient_public_key_file = Some(PathBuf::from(bad));
                let error = cfg.validate().expect_err("a path that is not absolute").to_string();
                assert!(error.contains("external_agents.recipient_public_key_file"), "{error}");
                assert!(bad.is_empty() || !error.contains(bad), "the text names no value: {error}");
            }
            // A missing file does not stop the start: hosted agents do not need it.
            cfg.external_agents.recipient_public_key_file = Some(PathBuf::from("/no/such/public-key"));
            assert_eq!(cfg.validate(), Ok(()));
            jail.set_env("AGENT_HOST_EXTERNAL_AGENTS__RECIPIENT_PUBLIC_KEY_FILE", "/etc/paigasus/public-key");
            assert_eq!(with_url().external_agents.recipient_public_key_file, Some(PathBuf::from("/etc/paigasus/public-key")));
            Ok(())
        });
    }

    #[test]
    fn the_probe_times_of_the_external_agents() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let defaults = ProbeTiming {
                period: Duration::from_secs(60),
                claim: Duration::from_secs(60),
            };
            assert_eq!(with_url().external_agents.probe_timing(), defaults);
            assert_eq!(with_url().external_agents.detection_period_secs, 86_400);
            jail.set_env("AGENT_HOST_EXTERNAL_AGENTS__HEALTH_PERIOD_SECS", "30");
            jail.set_env("AGENT_HOST_EXTERNAL_AGENTS__CLAIM_SECS", "20");
            jail.set_env("AGENT_HOST_EXTERNAL_AGENTS__DETECTION_PERIOD_SECS", "7200");
            let set = ProbeTiming {
                period: Duration::from_secs(30),
                claim: Duration::from_secs(20),
            };
            assert_eq!(with_url().external_agents.probe_timing(), set);
            assert_eq!(with_url().external_agents.detection_period_secs, 7200);
            Ok(())
        });
    }

    #[test]
    fn grpc_tls_needs_grpc_addr_and_absolute_paths() {
        let tls = |cert: &str, key: &str| {
            Some(GrpcTlsConfig {
                cert_path: PathBuf::from(cert),
                key_path: PathBuf::from(key),
            })
        };
        let mut cfg = grpc_cfg("0.0.0.0:50052", true);
        cfg.grpc_tls = tls("/tls.crt", "/tls.key");
        assert_eq!(cfg.validate(), Ok(()));
        for bad in ["", "tls/x", "-----BEGIN PRIVATE KEY-----"] {
            cfg.grpc_tls = tls(bad, "/tls.key");
            assert_eq!(cfg.validate(), Err(ConfigError::GrpcTlsPathRelative("cert_path")));
            cfg.grpc_tls = tls("/tls.crt", bad);
            assert_eq!(cfg.validate(), Err(ConfigError::GrpcTlsPathRelative("key_path")));
        }
        cfg.grpc_tls = tls("/tls.crt", "/tls.key");
        cfg.grpc_addr = None;
        assert_eq!(cfg.validate(), Err(ConfigError::GrpcTlsNeedsAddr));
    }

    #[test]
    fn the_example_config_has_no_agents_table_and_validates() {
        let text = include_str!("../agent-host.toml.example");
        assert!(!text.contains("[[agents]]"), "the example config must not mention [[agents]]");
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", text)?;
            assert_eq!(with_url().validate(), Ok(()));
            Ok(())
        });
    }

    /// SMA-911, SMA-972: the chart golden cases "agent-host" and "iam-grpc-tls" render these files
    /// into the ConfigMap. The env values are the ones that the chart sets on the container.
    #[test]
    fn the_chart_golden_config_boots() {
        let plain = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../charts/paigasus/tests/agent-host/agent-host.toml"));
        let iam_tls = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../charts/paigasus/tests/agent-host/agent-host-iam-tls.toml"));
        for text in [plain, iam_tls] {
            assert!(!text.contains("database_url") && !text.contains("http_addr"), "the chart refuses both keys (R3)");
            figment::Jail::expect_with(|jail| {
                jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@db.example.test/agent_host");
                jail.set_env("AGENT_HOST_HTTP_ADDR", "0.0.0.0:8086");
                jail.set_env("AGENT_HOST_GATEWAY__API_KEY_FILE", "/etc/paigasus/agent-host-secrets/gateway/api-key");
                jail.create_file("agent-host.toml", text)?;
                let cfg = Config::load()?;
                assert_eq!(cfg.validate(), Ok(()));
                assert!(!cfg.worker.enabled);
                assert_eq!(cfg.outbox.send_timeout_secs, 30);
                if text == iam_tls {
                    let iam = cfg.iam.as_ref().expect("iam");
                    assert_eq!(iam.grpc_addr, "https://paigasus-paigasus-iam-backend:9090");
                    let IamTlsConfig::Tls { ca_cert_path, .. } = &iam.tls else { panic!("the TLS mode is not tls") };
                    assert_eq!(ca_cert_path.as_deref(), Some("/etc/paigasus/iam-grpc-ca/ca.crt"));
                }
                Ok(())
            });
        }
    }

    const GATEWAY: &str = "[gateway]\nbase_url = \"https://gw.example/prefix\"\napi_key_file = \"/run/secrets/k\"\n";
    const IAM: &str = "[iam]\ngrpc_addr = \"https://iam.example:9090\"\ntls = { mode = \"tls\" }\n";

    /// Load `toml` as `agent-host.toml`. The load must succeed. `validate` is the caller's job.
    fn gateway_cfg(toml: &str) -> Config {
        s3_cfg(toml, None)
    }

    /// A gateway config with `base_url` replaced.
    fn with_base_url(base_url: &str) -> Config {
        gateway_cfg(&format!("[gateway]\nbase_url = \"{base_url}\"\napi_key_file = \"/run/secrets/k\"\n{IAM}"))
    }

    fn valid_gateway_cfg() -> Config {
        gateway_cfg(&format!("{GATEWAY}{IAM}"))
    }

    #[test]
    fn gateway_and_pause_defaults_match_the_spec() {
        let cfg = valid_gateway_cfg();
        let gw = cfg.gateway.as_ref().expect("gateway");
        assert_eq!(gw.connect_timeout_ms, 5000);
        assert_eq!(gw.read_timeout_ms, 60_000);
        assert_eq!(gw.ca_file, None);
        assert_eq!(cfg.worker.host_fault_pause_after, 3);
        assert_eq!(cfg.worker.host_fault_pause_secs, 30);
        assert_eq!(cfg.validate(), Ok(()));
    }

    #[test]
    fn host_fault_settings_come_from_the_worker_keys() {
        let mut cfg = valid_gateway_cfg();
        cfg.worker.host_fault_pause_after = 3;
        cfg.worker.host_fault_pause_secs = 30;
        assert_eq!(
            cfg.worker.host_fault_settings(),
            HostFaultSettings {
                pause_after: 3,
                pause: Duration::from_secs(30)
            }
        );
    }

    #[test]
    fn a_gateway_without_iam_is_unused() {
        assert_eq!(gateway_cfg(GATEWAY).validate(), Err(ConfigError::GatewayUnused));
        assert_eq!(valid_gateway_cfg().validate(), Ok(()));
    }

    /// `[gateway]` with `[iam]` is the only model source: the live catalog. The gateway rules
    /// still hold in that mode.
    #[test]
    fn a_gateway_with_iam_is_the_catalog_mode() {
        assert_eq!(gateway_cfg(&format!("{GATEWAY}{IAM}")).validate(), Ok(()));
        let bad = format!("[gateway]\nbase_url = \"http://gw.example\"\napi_key_file = \"/run/secrets/k\"\n{IAM}");
        assert_eq!(gateway_cfg(&bad).validate(), Err(ConfigError::GatewayBaseUrlScheme));
    }

    const MODELS_TOML: &str = "[[models]]\nname = \"claude\"\nprovider = \"anthropic\"\nmodel = \"claude-sonnet-5-5\"\nmax_output_tokens = 16000\ncontext_window_tokens = 200000\n";

    #[test]
    fn a_config_with_models_fails_with_the_iam_message() {
        for toml in [format!("{GATEWAY}{IAM}{MODELS_TOML}"), MODELS_TOML.to_owned()] {
            assert_eq!(gateway_cfg(&toml).validate(), Err(ConfigError::ModelsRemoved), "{toml}");
        }
        assert_eq!(
            ConfigError::ModelsRemoved.to_string(),
            "[[models]] is no longer read: make the models in IAM (ModelService) and remove [[models]] from agent-host.toml"
        );
    }

    #[test]
    fn a_config_without_models_loads() {
        assert!(valid_gateway_cfg().removed_models.is_none());
        assert_eq!(valid_gateway_cfg().validate(), Ok(()));
        assert_eq!(gateway_cfg("").validate(), Ok(()));
    }

    #[test]
    fn the_base_url_rules_hold() {
        let table: [(&str, Result<(), ConfigError>); 10] = [
            ("https://gw.example/prefix", Ok(())),
            ("http://127.0.0.1:8088", Ok(())),
            ("http://localhost:1/p", Ok(())),
            ("http://gw.example", Err(ConfigError::GatewayBaseUrlScheme)),
            ("http://127.0.0.1.evil.example", Err(ConfigError::GatewayBaseUrlScheme)),
            ("ftp://gw.example", Err(ConfigError::GatewayBaseUrlScheme)),
            ("https://u:p@gw.example", Err(ConfigError::GatewayBaseUrlUserinfo)),
            ("https://gw.example/?a=1", Err(ConfigError::GatewayBaseUrlQuery)),
            ("https://gw.example/#f", Err(ConfigError::GatewayBaseUrlFragment)),
            ("not a url", Err(ConfigError::GatewayBaseUrlUnparsable)),
        ];
        for (url, expected) in table {
            assert_eq!(with_base_url(url).validate(), expected, "base_url = {url}");
        }
    }

    #[test]
    fn blank_key_and_ca_paths_are_refused() {
        for key in ["", " /k"] {
            let mut cfg = valid_gateway_cfg();
            cfg.gateway.as_mut().unwrap().api_key_file = key.to_owned();
            assert_eq!(cfg.validate(), Err(ConfigError::GatewayKeyPathBlank), "api_key_file = {key:?}");
        }
        for ca in ["", "/c "] {
            let mut cfg = valid_gateway_cfg();
            cfg.gateway.as_mut().unwrap().ca_file = Some(ca.to_owned());
            assert_eq!(cfg.validate(), Err(ConfigError::GatewayCaPathBlank), "ca_file = {ca:?}");
        }
        let mut cfg = valid_gateway_cfg();
        cfg.gateway.as_mut().unwrap().ca_file = Some("/etc/ca.pem".to_owned());
        assert_eq!(cfg.validate(), Ok(()));
    }

    #[test]
    fn the_gateway_timeouts_have_ranges() {
        // The run timeout is raised, so that the budget rule does not decide these rows.
        let with = |connect: u64, read: u64| {
            let mut cfg = valid_gateway_cfg();
            cfg.run.timeout_secs = 3600;
            let gw = cfg.gateway.as_mut().unwrap();
            gw.connect_timeout_ms = connect;
            gw.read_timeout_ms = read;
            cfg.validate()
        };
        let connect_err = |value| ConfigError::ValueOutOfRange {
            key: "gateway.connect_timeout_ms",
            value,
            min: 100,
            max: 60_000,
        };
        let read_err = |value| ConfigError::ValueOutOfRange {
            key: "gateway.read_timeout_ms",
            value,
            min: 1000,
            max: 600_000,
        };
        assert_eq!(with(99, 60_000), Err(connect_err(99)));
        assert_eq!(with(60_001, 60_000), Err(connect_err(60_001)));
        assert_eq!(with(5000, 999), Err(read_err(999)));
        assert_eq!(with(5000, 600_001), Err(read_err(600_001)));
        assert_eq!(with(100, 60_000), Ok(()));
        assert_eq!(with(60_000, 60_000), Ok(()));
        assert_eq!(with(5000, 1000), Ok(()));
    }

    #[test]
    fn the_connect_and_read_timeouts_must_fit_in_the_run_timeout() {
        let mut cfg = valid_gateway_cfg();
        // The default pair: 3 x (5000 + 60000) + 2 x 5000 = 205000 ms is less than 300 s.
        assert_eq!(cfg.gateway.as_ref().unwrap().connect_timeout_ms, 5000);
        assert_eq!(cfg.validate(), Ok(()));
        let too_long = |connect_timeout_ms, read_timeout_ms, run_timeout_secs| {
            Err(ConfigError::GatewayReadTimeoutTooLong {
                connect_timeout_ms,
                read_timeout_ms,
                run_timeout_secs,
            })
        };
        cfg.run.timeout_secs = 60;
        // 3 x (5000 + 11667) + 10000 = 60001 ms: refused. 3 x (5000 + 11666) + 10000 = 59998 ms: accepted.
        cfg.gateway.as_mut().unwrap().read_timeout_ms = 11_667;
        assert_eq!(cfg.validate(), too_long(5000, 11_667, 60));
        cfg.gateway.as_mut().unwrap().read_timeout_ms = 11_666;
        assert_eq!(cfg.validate(), Ok(()));
        // The old rule (3 x read + 10000) accepted 16_666. The connect timeout now refuses it.
        cfg.gateway.as_mut().unwrap().read_timeout_ms = 16_666;
        assert!(cfg.validate().is_err());
        // An exact edge: run 65 s, 3 x (5000 + 13333) + 10000 = 64999 accepted, 13334 gives 65002 refused.
        cfg.run.timeout_secs = 65;
        cfg.gateway.as_mut().unwrap().read_timeout_ms = 13_333;
        assert_eq!(cfg.validate(), Ok(()));
        cfg.gateway.as_mut().unwrap().read_timeout_ms = 13_334;
        assert_eq!(cfg.validate(), too_long(5000, 13_334, 65));
        // A large connect timeout is refused with a small read timeout:
        // 3 x (60000 + 1000) + 10000 = 193000 ms is more than 150 s.
        cfg.run.timeout_secs = 150;
        let gw = cfg.gateway.as_mut().unwrap();
        gw.connect_timeout_ms = 60_000;
        gw.read_timeout_ms = 1000;
        assert_eq!(cfg.validate(), too_long(60_000, 1000, 150));
        // 193000 ms is less than 194 s: accepted. 193000 ms is not less than 193 s: refused.
        cfg.run.timeout_secs = 194;
        assert_eq!(cfg.validate(), Ok(()));
        cfg.run.timeout_secs = 193;
        assert_eq!(cfg.validate(), too_long(60_000, 1000, 193));
    }

    #[test]
    fn the_pause_keys_have_ranges() {
        let with = |after: u32, secs: u64| {
            let mut cfg = valid_gateway_cfg();
            cfg.worker.host_fault_pause_after = after;
            cfg.worker.host_fault_pause_secs = secs;
            cfg.validate()
        };
        let err = |key, value, max| ConfigError::ValueOutOfRange { key, value, min: 1, max };
        assert_eq!(with(0, 30), Err(err("worker.host_fault_pause_after", 0, 100)));
        assert_eq!(with(101, 30), Err(err("worker.host_fault_pause_after", 101, 100)));
        assert_eq!(with(3, 0), Err(err("worker.host_fault_pause_secs", 0, 600)));
        assert_eq!(with(3, 601), Err(err("worker.host_fault_pause_secs", 601, 600)));
        assert_eq!(with(1, 1), Ok(()));
        assert_eq!(with(100, 600), Ok(()));
    }

    #[test]
    fn config_debug_and_serialize_hold_no_key() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("key.txt", "sk-gw-secret")?;
            let toml = format!("[gateway]\nbase_url = \"https://gwuser:gwpass@gw.example/p\"\napi_key_file = \"key.txt\"\n{IAM}");
            jail.create_file("agent-host.toml", &toml)?;
            let cfg = with_url();
            // The key file content is never read into the config.
            let debug = format!("{cfg:?}");
            let json = serde_json::to_string(&cfg).expect("serialize");
            let error = cfg.validate().expect_err("userinfo is refused").to_string();
            for text in [&debug, &json, &error] {
                assert!(!text.contains("sk-gw-secret"), "{text}");
                assert!(!text.contains("gwuser"), "{text}");
                assert!(!text.contains("gwpass"), "{text}");
            }
            // Positive control: the host and the key path stay visible.
            assert!(debug.contains("gw.example") && debug.contains("key.txt"), "{debug}");
            assert!(json.contains("gw.example") && json.contains("key.txt"), "{json}");
            Ok(())
        });
    }

    /// P7: the decision publisher config parses, keeps the URL out of `Debug` and `Serialize`, and
    /// refuses an unknown key.
    #[test]
    fn the_decisions_nats_config_redacts_the_url_and_refuses_an_unknown_key() {
        let cfg: DecisionsNatsConfig = serde_json::from_value(serde_json::json!({
            "url": "nats://user:s3cret@nats.example:4222",
            "creds_file": "/run/creds/decisions.creds",
            "ca_file": "/etc/nats/ca.pem",
        }))
        .expect("parses");
        assert_eq!(cfg.url.as_str(), "nats://user:s3cret@nats.example:4222");
        assert_eq!(cfg.creds_file.as_deref(), Some("/run/creds/decisions.creds"));
        assert_eq!(cfg.ca_file.as_deref(), Some("/etc/nats/ca.pem"));
        let debug = format!("{cfg:?}");
        let json = serde_json::to_string(&cfg).unwrap();
        for text in [&debug, &json] {
            assert!(!text.contains("s3cret") && !text.contains("nats.example"), "{text}");
        }
        let bare: DecisionsNatsConfig = serde_json::from_value(serde_json::json!({"url": "nats://n:4222"})).expect("parses");
        assert_eq!((bare.creds_file, bare.ca_file), (None, None));
        let unknown = serde_json::from_value::<DecisionsNatsConfig>(serde_json::json!({"url": "nats://n:4222", "stream": "X"}));
        assert!(unknown.is_err(), "an unknown key is refused");
    }

    // ---- [permissions] (SMA-793 task 14) ----

    const PERM_IAM: &str = "[iam]\ngrpc_addr = \"https://iam.example:9090\"\ntls = { mode = \"tls\" }\n";
    const PERM_NATS: &str = "[nats]\nurl = \"nats://n:4222\"\nstream = \"IAM_EVENTS\"\ndurable = \"agent-host-inbox\"\n\n[[nats.channels]]\nsubject = \"iam.organization.>\"\ninbox = \"00000000-0000-0000-0000-000000000000\"\nsource = \"urn:paigasus:agents:nats:iam-org\"\n";
    const PERM_SECTION: &str =
        "[permissions]\niam_api_key_file = \"/run/secrets/iam.key\"\ndigest_key_file = \"/run/secrets/digest.key\"\ndigest_key_id = \"k1\"\n\n[permissions.decisions]\nurl = \"nats://n:4222\"\n";

    /// A config with the gateway, `[iam]` and `[nats]`, and the parts that the caller names.
    fn perm_cfg(parts: &[&str]) -> Config {
        let mut cfg = None;
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", &parts.concat())?;
            cfg = Some(raw_url());
            Ok(())
        });
        cfg.expect("config")
    }

    #[test]
    fn a_worker_without_permissions_does_not_validate() {
        let cfg = perm_cfg(&[GATEWAY, PERM_IAM, PERM_NATS]);
        assert!(cfg.worker.enabled && cfg.permissions.is_none());
        assert_eq!(cfg.validate(), Err(ConfigError::PermissionsMissing));
        // Positive control: the same config validates with the section, and with the worker off.
        assert_eq!(perm_cfg(&[GATEWAY, PERM_IAM, PERM_NATS, PERM_SECTION]).validate(), Ok(()));
        assert_eq!(perm_cfg(&["[worker]\nenabled = false\n", GATEWAY, PERM_IAM, PERM_NATS]).validate(), Ok(()));
    }

    #[test]
    fn permissions_without_iam_or_gateway_does_not_validate() {
        let no_iam = perm_cfg(&[PERM_NATS, PERM_SECTION]);
        assert_eq!(no_iam.validate(), Err(ConfigError::PermissionsNeedIam));
        // With `[gateway]` and no `[iam]`, the gateway rule refuses first: the catalog needs IAM.
        assert_eq!(perm_cfg(&[GATEWAY, PERM_NATS, PERM_SECTION]).validate(), Err(ConfigError::GatewayUnused));
        let no_gateway = perm_cfg(&[PERM_IAM, PERM_NATS, PERM_SECTION]);
        assert_eq!(no_gateway.validate(), Err(ConfigError::PermissionsNeedGateway));
    }

    #[test]
    fn permissions_without_nats_does_not_validate() {
        let cfg = perm_cfg(&[GATEWAY, PERM_IAM, PERM_SECTION]);
        assert_eq!(cfg.validate(), Err(ConfigError::PermissionsNeedNats));
    }

    #[test]
    fn the_decision_timeout_defaults_to_5000() {
        let cfg = perm_cfg(&[GATEWAY, PERM_IAM, PERM_NATS, PERM_SECTION]);
        let perm = cfg.permissions.as_ref().expect("permissions");
        assert_eq!(perm.decision_timeout_ms, 5000);
        assert_eq!(perm.decision_timeout_ms, DEFAULT_DECISION_TIMEOUT_MS);
    }

    #[test]
    fn a_zero_decision_timeout_is_refused() {
        for (ms, ok) in [(0_u64, false), (1, true), (60_000, true), (60_001, false)] {
            let section = PERM_SECTION.replacen("digest_key_id = \"k1\"\n", &format!("digest_key_id = \"k1\"\ndecision_timeout_ms = {ms}\n"), 1);
            let cfg = perm_cfg(&[GATEWAY, PERM_IAM, PERM_NATS, &section]);
            let want = if ok && ms <= 2000 {
                // In the range, but not above the default iam.call_timeout_ms (Ruling RF3).
                Err(ConfigError::IamCallTimeoutNotBelowDecisionTimeout { iam: 2000, decision: ms })
            } else if ok {
                Ok(())
            } else {
                Err(ConfigError::ValueOutOfRange {
                    key: "permissions.decision_timeout_ms",
                    value: ms,
                    min: 1,
                    max: 60_000,
                })
            };
            assert_eq!(cfg.validate(), want, "decision_timeout_ms = {ms}");
        }
    }

    /// Ruling RF3: an IAM call must end before the decision deadline, or a hung IAM ends the
    /// decision before the stale-entry fallback can work.
    #[test]
    fn an_iam_call_timeout_at_or_over_the_decision_timeout_is_refused() {
        for (iam_ms, decision_ms, ok) in [(2000_u64, 2000_u64, false), (2000, 1999, false), (2000, 2001, true), (5000, 5000, false), (100, 101, true)] {
            let iam = format!("{PERM_IAM}call_timeout_ms = {iam_ms}\n");
            let section = PERM_SECTION.replacen("digest_key_id = \"k1\"\n", &format!("digest_key_id = \"k1\"\ndecision_timeout_ms = {decision_ms}\n"), 1);
            let got = perm_cfg(&[GATEWAY, &iam, PERM_NATS, &section]).validate();
            if ok {
                assert_eq!(got, Ok(()), "iam {iam_ms} ms, decision {decision_ms} ms");
            } else {
                let text = got.expect_err("refused").to_string();
                assert_eq!(
                    text,
                    format!(
                        "iam.call_timeout_ms ({iam_ms}) must be less than permissions.decision_timeout_ms ({decision_ms}): a hung IAM call must end before the decision deadline, so the stale policy can still be used"
                    ),
                    "iam {iam_ms} ms, decision {decision_ms} ms"
                );
            }
        }
        // The defaults (2000 and 5000) pass.
        assert_eq!(perm_cfg(&[GATEWAY, PERM_IAM, PERM_NATS, PERM_SECTION]).validate(), Ok(()));
    }

    #[test]
    fn a_blank_permissions_file_path_is_refused() {
        for (from, to, key) in [
            ("iam_api_key_file = \"/run/secrets/iam.key\"", "iam_api_key_file = \" \"", "permissions.iam_api_key_file"),
            ("digest_key_file = \"/run/secrets/digest.key\"", "digest_key_file = \"\"", "permissions.digest_key_file"),
            ("digest_key_id = \"k1\"", "digest_key_id = \"\"", "permissions.digest_key_id"),
        ] {
            let section = PERM_SECTION.replacen(from, to, 1);
            let cfg = perm_cfg(&[GATEWAY, PERM_IAM, PERM_NATS, &section]);
            assert_eq!(cfg.validate(), Err(ConfigError::PermissionsBlank(key)), "{key}");
        }
        let section = format!("{PERM_SECTION}creds_file = \"\"\n");
        let cfg = perm_cfg(&[GATEWAY, PERM_IAM, PERM_NATS, &section]);
        assert_eq!(cfg.validate(), Err(ConfigError::PermissionsBlank("permissions.decisions.creds_file")));
    }

    #[test]
    fn an_unknown_permissions_key_is_refused() {
        let section = PERM_SECTION.replacen("digest_key_id", "judge_budget = 3\ndigest_key_id", 1);
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", &section)?;
            let err = Config::figment().extract::<Config>().expect_err("an unknown key is refused");
            assert!(err.to_string().contains("judge_budget"), "{err}");
            Ok(())
        });
    }

    fn egress_cfg(section: &str) -> Config {
        egress_cfg_with(section, true)
    }

    fn egress_cfg_with(section: &str, with_iam: bool) -> Config {
        let mut cfg = None;
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            if with_iam {
                jail.set_env("AGENT_HOST_IAM__GRPC_ADDR", "http://127.0.0.1:50051");
                jail.set_env("AGENT_HOST_IAM__TLS__MODE", "loopback_insecure");
            }
            jail.create_file("agent-host.toml", section)?;
            cfg = Some(with_url());
            Ok(())
        });
        cfg.expect("config")
    }

    #[test]
    fn egress_section_loads_with_defaults() {
        let cfg = egress_cfg("[egress]\ncontrol_socket = \"/run/egress/control.sock\"\nallow_domains = [\"api.example.com\", \"*.example.org\"]\nallow_private_cidrs = [\"10.0.0.0/8\"]\n");
        assert_eq!(cfg.validate(), Ok(()));
        let egress = cfg.egress.expect("the section is set");
        assert_eq!(egress.allowed_ports, vec![443]);
        assert_eq!(egress.max_credentials_per_principal, 32);
        assert_eq!(egress.seal_timeout_secs, 10);
        let limits = egress.limits();
        assert_eq!(limits.allowed_ports, vec![443]);
        assert_eq!(limits.allow_private_cidrs, vec!["10.0.0.0/8".parse::<IpNet>().unwrap()]);
        assert_eq!(limits.max_credentials_per_principal, 32);
        let domains: Vec<String> = egress.domain_limit().iter().map(|d| d.host().to_owned()).collect();
        assert_eq!(domains, ["api.example.com", "*.example.org"]);
        assert!(egress_cfg("").egress.is_none());
    }

    #[test]
    fn egress_without_iam_is_refused() {
        let cfg = egress_cfg_with("[egress]\ncontrol_socket = \"/run/c.sock\"\n", false);
        assert_eq!(cfg.validate(), Err(ConfigError::EgressNeedsIam));
        assert!(ConfigError::EgressNeedsIam.to_string().contains("[egress]"));
    }

    #[test]
    fn egress_public_suffix_wildcard_in_allow_domains_is_refused() {
        let cfg = egress_cfg("[egress]\ncontrol_socket = \"/run/c.sock\"\nallow_domains = [\"ok.example.com\", \"*.com\"]\n");
        assert_eq!(cfg.validate(), Err(ConfigError::EgressDomain(1)));
    }

    #[test]
    fn egress_empty_port_list_is_refused() {
        let cfg = egress_cfg("[egress]\ncontrol_socket = \"/run/c.sock\"\nallowed_ports = []\n");
        assert_eq!(cfg.validate(), Err(ConfigError::EgressPorts));
    }

    #[test]
    fn egress_domains_without_port_443_are_refused() {
        let cfg = egress_cfg("[egress]\ncontrol_socket = \"/run/c.sock\"\nallow_domains = [\"api.example.com\"]\nallowed_ports = [8443]\n");
        assert_eq!(cfg.validate(), Err(ConfigError::EgressDomainsNeed443));
        let cfg = egress_cfg("[egress]\ncontrol_socket = \"/run/c.sock\"\nallow_domains = [\"api.example.com\"]\nallowed_ports = [8443, 443]\n");
        assert_eq!(cfg.validate(), Ok(()));
        let cfg = egress_cfg("[egress]\ncontrol_socket = \"/run/c.sock\"\nallowed_ports = [8443]\n");
        assert_eq!(cfg.validate(), Ok(()));
    }

    #[test]
    fn egress_bad_private_cidr_is_refused() {
        let cfg = egress_cfg("[egress]\ncontrol_socket = \"/run/c.sock\"\nallow_private_cidrs = [\"10.0.0.0/8\", \"not a cidr\"]\n");
        assert_eq!(cfg.validate(), Err(ConfigError::EgressPrivateCidr(1)));
    }

    #[test]
    fn egress_relative_socket_and_out_of_range_numbers_are_refused() {
        let cfg = egress_cfg("[egress]\ncontrol_socket = \"control.sock\"\n");
        assert_eq!(cfg.validate(), Err(ConfigError::EgressControlSocketRelative));
        for (line, want) in [
            ("max_credentials_per_principal = 0", ConfigError::EgressMaxCredentials),
            ("max_credentials_per_principal = 1025", ConfigError::EgressMaxCredentials),
            ("seal_timeout_secs = 0", ConfigError::EgressSealTimeout),
            ("seal_timeout_secs = 61", ConfigError::EgressSealTimeout),
        ] {
            let cfg = egress_cfg(&format!("[egress]\ncontrol_socket = \"/run/c.sock\"\n{line}\n"));
            assert_eq!(cfg.validate(), Err(want), "{line}");
        }
    }

    const SANDBOX_EGRESS: &str = "[egress]\ncontrol_socket = \"/run/c.sock\"\n";
    const SANDBOX_SECTION: &str = "[sandbox]\nrootfs_dir = \"/opt/rootfs\"\nworkspace_dir = \"/var/lib/agent-sandbox\"\n";

    #[test]
    fn sandbox_section_loads_with_defaults() {
        let cfg = egress_cfg(&format!("{SANDBOX_EGRESS}{SANDBOX_SECTION}"));
        assert_eq!(cfg.validate(), Ok(()));
        let s = cfg.sandbox.expect("set");
        assert_eq!((s.timeout_secs, s.max_output_bytes, s.tmp_size_bytes), (30, 1 << 20, 256 << 20));
        assert_eq!((s.max_processes, s.max_open_files, s.max_relay_connections), (512, 1024, 64));
        assert_eq!((s.cpu_seconds, s.file_size_bytes, s.address_space_bytes), (None, None, None));
        assert!(egress_cfg(SANDBOX_EGRESS).sandbox.is_none());
    }

    #[test]
    fn sandbox_without_egress_is_refused() {
        assert_eq!(egress_cfg(SANDBOX_SECTION).validate(), Err(ConfigError::SandboxNeedsEgress));
    }

    #[test]
    fn sandbox_unknown_key_is_refused() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", &format!("{SANDBOX_EGRESS}{SANDBOX_SECTION}listen_port = 3129\n"))?;
            let err = Config::figment().extract::<Config>().expect_err("an unknown key is refused");
            assert!(err.to_string().contains("listen_port"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn sandbox_paths_are_checked() {
        let with = |rootfs: &str, workspace: &str| egress_cfg(&format!("{SANDBOX_EGRESS}[sandbox]\nrootfs_dir = \"{rootfs}\"\nworkspace_dir = \"{workspace}\"\n")).validate();
        assert_eq!(with("opt/rootfs", "/var/ws"), Err(ConfigError::SandboxPathRelative("sandbox.rootfs_dir")));
        assert_eq!(with("/opt/rootfs", "var/ws"), Err(ConfigError::SandboxPathRelative("sandbox.workspace_dir")));
        assert_eq!(with("/opt/rootfs", "/"), Err(ConfigError::SandboxWorkspaceIsRoot));
        assert_eq!(with("/opt/rootfs", "/opt/rootfs/ws"), Err(ConfigError::SandboxPathsNested));
        assert_eq!(with("/opt/rootfs/ws", "/opt/rootfs"), Err(ConfigError::SandboxPathsNested));
        assert_eq!(with("/opt/rootfs", "/opt/rootfs"), Err(ConfigError::SandboxPathsNested));
        assert_eq!(with("/opt/rootfs", "/opt/rootfs/"), Err(ConfigError::SandboxPathsNested));
        assert_eq!(with("/opt/rootfs", "/opt/rootfs/./ws"), Err(ConfigError::SandboxPathsNested));
        assert_eq!(with("/opt/rootfs", "/opt/x/../rootfs/ws"), Err(ConfigError::SandboxPathsNested));
        assert_eq!(with("/opt/rootfs", "/opt/x/.."), Err(ConfigError::SandboxPathsNested));
        assert_eq!(with("/opt/rootfs", "/.."), Err(ConfigError::SandboxWorkspaceIsRoot));
        assert_eq!(with("/opt/rootfs", "/opt/../.."), Err(ConfigError::SandboxWorkspaceIsRoot));
        assert_eq!(with("/opt/rootfs", "/../.."), Err(ConfigError::SandboxWorkspaceIsRoot));
        // A rootfs of `/..` is `/`, so it nests with any workspace.
        assert_eq!(with("/..", "/var/ws"), Err(ConfigError::SandboxPathsNested));
        assert_eq!(with("/", "/var/ws"), Err(ConfigError::SandboxPathsNested));
        // A sibling with a shared name prefix is not nested.
        assert_eq!(with("/opt/rootfs", "/opt/rootfs-work"), Ok(()));
        assert_eq!(with("/opt/rootfs", "/var/lib/agent-sandbox"), Ok(()));
    }

    #[test]
    fn sandbox_ranges_are_checked() {
        let run_max = egress_cfg(SANDBOX_EGRESS).run.timeout_secs;
        let cases: [(String, &str, u64, u64, u64); 15] = [
            ("timeout_secs = 0".into(), "sandbox.timeout_secs", 0, 1, run_max),
            (format!("timeout_secs = {}", run_max + 1), "sandbox.timeout_secs", run_max + 1, 1, run_max),
            ("max_output_bytes = 1023".into(), "sandbox.max_output_bytes", 1023, 1024, 16 << 20),
            ("max_output_bytes = 16777217".into(), "sandbox.max_output_bytes", 16_777_217, 1024, 16 << 20),
            ("cpu_seconds = 0".into(), "sandbox.cpu_seconds", 0, 1, u64::MAX),
            ("file_size_bytes = 1048575".into(), "sandbox.file_size_bytes", 1_048_575, 1 << 20, u64::MAX),
            ("address_space_bytes = 67108863".into(), "sandbox.address_space_bytes", 67_108_863, 64 << 20, u64::MAX),
            ("tmp_size_bytes = 1048575".into(), "sandbox.tmp_size_bytes", 1_048_575, 1 << 20, 4 << 30),
            ("tmp_size_bytes = 4294967297".into(), "sandbox.tmp_size_bytes", 4_294_967_297, 1 << 20, 4 << 30),
            ("max_processes = 15".into(), "sandbox.max_processes", 15, 16, 4096),
            ("max_processes = 4097".into(), "sandbox.max_processes", 4097, 16, 4096),
            ("max_open_files = 15".into(), "sandbox.max_open_files", 15, 16, 65536),
            ("max_open_files = 65537".into(), "sandbox.max_open_files", 65537, 16, 65536),
            ("max_relay_connections = 0".into(), "sandbox.max_relay_connections", 0, 1, 1024),
            ("max_relay_connections = 1025".into(), "sandbox.max_relay_connections", 1025, 1, 1024),
        ];
        for (line, key, value, min, max) in cases {
            let cfg = egress_cfg(&format!("{SANDBOX_EGRESS}{SANDBOX_SECTION}{line}\n"));
            assert_eq!(cfg.validate(), Err(ConfigError::ValueOutOfRange { key, value, min, max }), "{line}");
        }
        // The edges are valid.
        for line in [
            "timeout_secs = 1",
            "max_output_bytes = 1024",
            "tmp_size_bytes = 4294967296",
            "max_processes = 16",
            "max_relay_connections = 1024",
        ] {
            let cfg = egress_cfg(&format!("{SANDBOX_EGRESS}{SANDBOX_SECTION}{line}\n"));
            assert_eq!(cfg.validate(), Ok(()), "{line}");
        }
    }

    /// Uncomments the sections of the example file that a worker host needs, then loads it.
    #[test]
    fn the_example_file_parses_and_validates() {
        const OPEN: [&str; 11] = [
            "[telemetry.traces]",
            "[[telemetry.traces.exporters]]",
            "[gateway]",
            "[iam]",
            "[nats]",
            "[[nats.channels]]",
            "[permissions]",
            "[outbox]",
            "[outbox.webhook]",
            "[outbox.smtp]",
            "[egress]",
        ];
        let text = include_str!("../agent-host.toml.example");
        let mut on = false;
        let mut out = String::new();
        for line in text.lines() {
            let bare = line.strip_prefix("# ").unwrap_or(line);
            let bare_key = |b: &str| b.starts_with('[') || b.starts_with(char::is_whitespace) || b.split_once(" = ").is_some_and(|(k, _)| k.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
            if line.starts_with("# ") && OPEN.iter().any(|h| bare.trim_end() == *h || bare.starts_with(&format!("{h} "))) {
                on = true;
            } else if line.trim().is_empty() {
                on = false;
            }
            if on && line.starts_with("# ") && bare_key(bare) {
                out.push_str(bare);
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        assert!(out.contains("\n[permissions]\n"), "the example must hold a [permissions] section");
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", &out)?;
            let cfg = raw_url();
            assert!(cfg.worker.enabled && cfg.permissions.is_some());
            // The outbox sections of the example are real keys (SMA-792).
            assert!(cfg.outbox.secret_key_file.is_some() && cfg.outbox.webhook.extra_ca_bundle_path.is_some());
            let smtp = cfg.outbox.smtp.as_ref().expect("the example holds an [outbox.smtp] section");
            assert!(smtp.password_file.is_some() && smtp.extra_ca_bundle_path.is_some(), "{smtp:?}");
            assert!(cfg.egress.is_some(), "the example holds an [egress] section");
            // The two exporters of spec 7.2 (SMA-798).
            assert_eq!(cfg.telemetry.traces.exporter_names(), ["tempo", "langfuse"]);
            assert!(cfg.telemetry.traces.content_capture());
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    /// A key file of `len` bytes in `dir`.
    fn key_file(dir: &std::path::Path, name: &str, len: usize) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, vec![b'k'; len]).expect("write key");
        path
    }

    /// The defaults with the worker off, `[iam]`, and a valid `[approvals]` in `dir`.
    fn approvals_cfg(dir: &std::path::Path) -> Config {
        let mut cfg = with_url();
        cfg.iam = Some(loopback_iam());
        cfg.approvals = Some(ApprovalsConfig {
            token_key_file: key_file(dir, "key", 32),
            previous_token_key_file: Some(key_file(dir, "old", 32)),
            link_base_url: "https://console.example.test/gateway/approvals".to_owned(),
            ttl_secs: 259_200,
            display_args_max_bytes: 4096,
            max_open_per_inbox: 20,
            allow_plaintext_link: false,
            approver_clients: vec![ApproverClientConfig {
                issuer: "https://idp.test/realms/paigasus".to_owned(),
                client_id: "paigasus-console".to_owned(),
            }],
        });
        cfg
    }

    fn with_approvals(check: impl FnOnce(&std::path::Path, Config)) {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            let dir = tempfile::tempdir().expect("tempdir");
            let cfg = approvals_cfg(dir.path());
            assert_eq!(cfg.validate(), Ok(()));
            check(dir.path(), cfg);
            Ok(())
        });
    }

    fn set(cfg: &Config, change: impl FnOnce(&mut ApprovalsConfig)) -> Config {
        let mut cfg = cfg.clone();
        change(cfg.approvals.as_mut().expect("approvals"));
        cfg
    }

    #[test]
    fn approvals_defaults_hold() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            assert_eq!(raw_url().approvals, None);
            jail.create_file("agent-host.toml", "[approvals]\ntoken_key_file = \"/k\"\nlink_base_url = \"https://c.test/a\"\n")?;
            let a = raw_url().approvals.expect("approvals");
            assert_eq!(a.ttl_secs, 259_200);
            assert_eq!(a.display_args_max_bytes, 4096);
            assert_eq!(a.max_open_per_inbox, 20);
            assert_eq!(a.previous_token_key_file, None);
            assert!(!a.allow_plaintext_link);
            // A key name with a typo is refused, so a key file is never ignored in silence.
            jail.create_file(
                "agent-host.toml",
                "[approvals]\ntoken_key_file = \"/k\"\nlink_base_url = \"https://c.test/a\"\nprevious_token_keyfile = \"/o\"\n",
            )?;
            assert!(Config::figment().extract::<Config>().is_err());
            Ok(())
        });
    }

    #[test]
    fn approvals_needs_approver_clients() {
        with_approvals(|_, cfg| {
            let c = set(&cfg, |a| a.approver_clients = vec![]);
            let err = c.validate().unwrap_err();
            assert_eq!(err, ConfigError::ApproverClients(ApproverClientsError::Empty));
            assert!(err.to_string().starts_with("approvals.approver_clients"), "{err}");
        });
        // The key absent from the file: the default is the empty list.
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", "[approvals]\ntoken_key_file = \"/k\"\nlink_base_url = \"https://c.test/a\"\n")?;
            let a = raw_url().approvals.expect("approvals");
            assert_eq!(a.approver_clients(), Err(ApproverClientsError::Empty));
            Ok(())
        });
    }

    #[test]
    fn approvals_refuses_bad_approver_clients() {
        with_approvals(|_, cfg| {
            let entry = |issuer: &str, client_id: &str| ApproverClientConfig {
                issuer: issuer.to_owned(),
                client_id: client_id.to_owned(),
            };
            let ok = entry("https://idp.test/realms/paigasus", "paigasus-console");
            for list in [
                vec![ok.clone(), ok.clone()],
                vec![entry("http://idp.test/r", "c")],
                vec![entry("HTTPS://idp.test/r", "c")],
                vec![entry("https://idp.test/r\n", "c")],
                vec![entry(" https://idp.test/r", "c")],
                vec![entry("https://idp.test/r\t", "c")],
                vec![entry("https://idp.test/a b", "c")],
                vec![entry("https://idp.test/r", " c")],
                (0..17).map(|i| entry("https://idp.test/r", &format!("c{i}"))).collect(),
            ] {
                let err = set(&cfg, |a| a.approver_clients = list).validate().unwrap_err();
                assert!(matches!(err, ConfigError::ApproverClients(_)), "{err:?}");
                assert!(err.to_string().starts_with("approvals.approver_clients"), "{err}");
            }
        });
    }

    #[test]
    fn approvals_refuses_an_unknown_approver_client_member() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file(
                "agent-host.toml",
                "[approvals]\ntoken_key_file = \"/k\"\nlink_base_url = \"https://c.test/a\"\napprover_clients = [{ issuer = \"https://i.test/r\", client_id = \"c\", audience = \"x\" }]\n",
            )?;
            let err = Config::figment().extract::<Config>().unwrap_err();
            assert!(err.to_string().contains("approver_clients"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn approvals_refuses_a_short_key() {
        with_approvals(|dir, cfg| {
            let short = key_file(dir, "short", 31);
            let missing = dir.join("missing");
            let key = "approvals.token_key_file";
            let old = "approvals.previous_token_key_file";
            for (bad, want) in [
                (set(&cfg, |a| a.token_key_file = short.clone()), ConfigError::ApprovalsKeyShort { key, path: short.clone() }),
                (set(&cfg, |a| a.token_key_file = missing.clone()), ConfigError::ApprovalsKeyRead { key, path: missing.clone() }),
                (
                    set(&cfg, |a| a.previous_token_key_file = Some(short.clone())),
                    ConfigError::ApprovalsKeyShort { key: old, path: short.clone() },
                ),
                (
                    set(&cfg, |a| a.previous_token_key_file = Some(missing.clone())),
                    ConfigError::ApprovalsKeyRead { key: old, path: missing.clone() },
                ),
            ] {
                assert_eq!(bad.validate(), Err(want));
            }
            assert_eq!(set(&cfg, |a| a.previous_token_key_file = None).validate(), Ok(()));
            // The error text names the key and the path, never the content.
            let text = set(&cfg, |a| a.token_key_file = short.clone()).validate().unwrap_err().to_string();
            assert!(text.starts_with("approvals.token_key_file:") && !text.contains("kkkk"), "{text}");
        });
    }

    #[test]
    fn approvals_refuses_an_http_link_without_the_dev_flag() {
        with_approvals(|_, cfg| {
            let http = set(&cfg, |a| a.link_base_url = "http://console.local/approvals".to_owned());
            assert_eq!(http.validate(), Err(ConfigError::ApprovalsLinkPlaintext));
            assert!(http.startup_warnings().is_empty());
            let dev = set(&http, |a| a.allow_plaintext_link = true);
            assert_eq!(dev.validate(), Ok(()));
            assert!(dev.startup_warnings().iter().any(|w| w.starts_with("approvals.allow_plaintext_link")));
            for other in ["ftp://console.local/a", "mailto:a@b.test"] {
                assert_eq!(set(&dev, |a| a.link_base_url = other.to_owned()).validate(), Err(ConfigError::ApprovalsLinkScheme));
            }
            assert_eq!(set(&cfg, |a| a.link_base_url = "console/approvals".to_owned()).validate(), Err(ConfigError::ApprovalsLinkUnparsable));
        });
    }

    #[test]
    fn approvals_refuses_a_link_with_a_query() {
        with_approvals(|_, cfg| {
            for (url, want) in [
                ("https://c.test/a?x=1", ConfigError::ApprovalsLinkQuery),
                ("https://c.test/a?", ConfigError::ApprovalsLinkQuery),
                ("https://c.test/a#f", ConfigError::ApprovalsLinkFragment),
                ("https://c.test/a#", ConfigError::ApprovalsLinkFragment),
            ] {
                assert_eq!(set(&cfg, |a| a.link_base_url = url.to_owned()).validate(), Err(want), "{url}");
            }
        });
    }

    #[test]
    fn approvals_needs_iam_and_outbox() {
        with_approvals(|_, cfg| {
            let mut no_iam = cfg.clone();
            no_iam.iam = None;
            assert_eq!(no_iam.validate(), Err(ConfigError::ApprovalsNeedIam));
            let mut no_outbox = cfg.clone();
            no_outbox.outbox.enabled = false;
            assert_eq!(no_outbox.validate(), Err(ConfigError::ApprovalsNeedOutbox));
            // Without `[approvals]`, neither is needed.
            no_outbox.iam = None;
            no_outbox.approvals = None;
            assert_eq!(no_outbox.validate(), Ok(()));
        });
    }

    #[test]
    fn approvals_with_a_worker_needs_timers() {
        with_approvals(|_, cfg| {
            let mut no_timers = cfg.clone();
            no_timers.timers.enabled = false;
            // No worker: a replica with only the reply routes needs no scheduler.
            assert_eq!(no_timers.validate(), Ok(()));
            no_timers.worker.enabled = true;
            assert_eq!(no_timers.validate_approvals(), Err(ConfigError::ApprovalsNeedTimers));
            let mut with_timers = no_timers.clone();
            with_timers.timers.enabled = true;
            assert_eq!(with_timers.validate_approvals(), Ok(()));
        });
    }

    #[test]
    fn approvals_ranges_are_checked() {
        with_approvals(|_, cfg| {
            type Setter = fn(&mut ApprovalsConfig, u64);
            let cases: [(&str, Setter, u64, u64); 3] = [
                ("approvals.ttl_secs", |a, v| a.ttl_secs = v as u32, 300, 2_592_000),
                ("approvals.display_args_max_bytes", |a, v| a.display_args_max_bytes = v as usize, 256, 16_384),
                ("approvals.max_open_per_inbox", |a, v| a.max_open_per_inbox = v as u32, 1, 500),
            ];
            for (key, setter, min, max) in cases {
                for ok in [min, max] {
                    assert_eq!(set(&cfg, |a| setter(a, ok)).validate(), Ok(()), "{key} {ok}");
                }
                for value in [min - 1, max + 1] {
                    assert_eq!(set(&cfg, |a| setter(a, value)).validate(), Err(ConfigError::ValueOutOfRange { key, value, min, max }), "{key} {value}");
                }
            }
        });
    }

    #[test]
    fn approvals_refuses_a_long_key() {
        with_approvals(|dir, cfg| {
            let long = key_file(dir, "long", 4097);
            let max = key_file(dir, "max", 4096);
            assert_eq!(set(&cfg, |a| a.token_key_file = max.clone()).validate(), Ok(()));
            assert_eq!(
                set(&cfg, |a| a.token_key_file = long.clone()).validate(),
                Err(ConfigError::ApprovalsKeyLong {
                    key: "approvals.token_key_file",
                    path: long.clone()
                })
            );
            assert_eq!(
                set(&cfg, |a| a.previous_token_key_file = Some(long.clone())).validate(),
                Err(ConfigError::ApprovalsKeyLong {
                    key: "approvals.previous_token_key_file",
                    path: long.clone()
                })
            );
        });
    }

    /// The error texts of the key size take the numbers from the size constants.
    #[test]
    fn the_key_size_errors_name_the_size_constants() {
        use crate::adapters::approvals::token::{MAX_KEY_BYTES, MIN_KEY_BYTES};
        let path = PathBuf::from("/k");
        let short = ConfigError::ApprovalsKeyShort { key: "k", path: path.clone() }.to_string();
        let long = ConfigError::ApprovalsKeyLong { key: "k", path }.to_string();
        assert!(short.ends_with(&format!("at least {MIN_KEY_BYTES} bytes")), "{short}");
        assert!(long.ends_with(&format!("at most {MAX_KEY_BYTES} bytes")), "{long}");
    }

    #[test]
    fn approvals_refuses_a_link_with_user_info() {
        with_approvals(|_, cfg| {
            for url in ["https://u:p@c.test/a", "https://u@c.test/a", "https://:p@c.test/a"] {
                assert_eq!(set(&cfg, |a| a.link_base_url = url.to_owned()).validate(), Err(ConfigError::ApprovalsLinkUserinfo), "{url}");
            }
        });
    }

    #[test]
    fn approvals_refuses_a_link_that_is_not_in_normal_form() {
        with_approvals(|_, cfg| {
            for url in [
                "https://c.test/a\nb",
                "https://c.test/a\tb",
                " https://c.test/a",
                "https:c.test/a",
                "https://c.test\\a",
                "https://C.test/a",
            ] {
                assert_eq!(set(&cfg, |a| a.link_base_url = url.to_owned()).validate(), Err(ConfigError::ApprovalsLinkNotNormal), "{url:?}");
            }
            // The parser adds a `/` to an empty path; that one difference is accepted.
            for url in ["https://c.test", "https://c.test/", "https://c.test/a/"] {
                assert_eq!(set(&cfg, |a| a.link_base_url = url.to_owned()).validate(), Ok(()), "{url:?}");
            }
        });
    }

    #[test]
    fn the_env_form_sets_the_ttl() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("AGENT_HOST_DATABASE_URL", "postgres://u:p@localhost/db");
            jail.create_file("agent-host.toml", "[approvals]\ntoken_key_file = \"/k\"\nlink_base_url = \"https://c.test/a\"\n")?;
            jail.set_env("AGENT_HOST_APPROVALS__TTL_SECS", "600");
            assert_eq!(raw_url().approvals.expect("approvals").ttl_secs, 600);
            Ok(())
        });
    }
}
