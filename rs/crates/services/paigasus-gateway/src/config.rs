// SPDX-License-Identifier: Apache-2.0

//! Service configuration via figment: built-in defaults < `gateway.toml` < `GATEWAY_*` env.

use figment::providers::{Env, Format, Serialized, Toml};
use figment::{Figment, error::Error as FigmentError};
use paigasus_gateway_core::{OnUnavailable, TenantMode};
use paigasus_kernel::detect::Severity;
use paigasus_tls::listener::GrpcTlsConfig;
use sea_orm::sqlx::postgres::{PgConnectOptions, PgSslMode};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::net::SocketAddr;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use crate::application::decision_export::{DEFAULT_ROUTE_MAX_EVENTS, MAX_ROUTE_MAX_EVENTS};
use crate::application::decision_log::DigestKey;
use crate::application::detectors::pipeline::BUILT_IN_NAMES;
use crate::application::tool_policy::FINDING_KINDS;
use crate::domain::detectors::OrgScope;
use crate::domain::limits::{BudgetPeriod, LimitRules, MAX_REQUESTS_PER_MINUTE, MAX_TOKENS_PER_PERIOD, OrgOverride};
use crate::domain::parse_org_uuid;

/// M0 walking-skeleton config (see the module doc): one HTTP port, an IAM gRPC client
/// endpoint (G4 dials it), and the single OpenAI upstream (G6 calls out to it). A database only
/// with `[usage]` (SMA-1148). A gRPC server only with `[usage]` and `grpc_addr` (SMA-1158). It mirrors the figment
/// pattern of `paigasus-iam::config::IamConfig`, but is deliberately much smaller. Does NOT derive `PartialEq`: most sub-configs do not.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GatewayConfig {
    pub http_addr: SocketAddr,
    /// SMA-1158: the gRPC listener of `UsageService`. `None` (the default): the gateway writes the
    /// usage records and does not serve them. `GATEWAY_GRPC_ADDR`.
    #[serde(default, deserialize_with = "grpc_addr")]
    pub grpc_addr: Option<SocketAddr>,
    /// SMA-1158: TLS on `grpc_addr`. `None` (the default): plain text.
    #[serde(default, deserialize_with = "grpc_tls")]
    pub grpc_tls: Option<GrpcTlsConfig>,
    pub connect_timeout_secs: u64,
    pub first_byte_timeout_secs: u64,
    pub stream_idle_timeout_secs: u64,
    pub max_request_bytes: usize,
    /// The cap on one non-stream CHAT upstream answer, with tool interception on or off
    /// (SMA-759). Over it the gateway stops the read and answers 502 `upstream-response-too-large`.
    /// It does not cap `/v1/responses` or `/v1/messages`: those use `max_held_bytes` of their
    /// own table.
    pub max_response_bytes: usize,
    pub iam: IamClientConfig,
    pub upstream: UpstreamConfig,
    pub log_level: String,
    pub metrics: MetricsConfig,
    /// SMA-505: whether streamed (SSE) chat completions are served. `false` rejects a request
    /// carrying `stream: true` with `400` and `param: "stream"` — the OpenAI idiom for an
    /// unsupported request parameter — and withdraws the `gateway.chat.stream` capability.
    /// Non-streaming requests are unaffected. `400` rather than `501` because OpenAI-compatible
    /// SDKs commonly retry 5xx, which would turn a deliberate configuration choice into
    /// repeated load.
    pub stream_enabled: bool,
    /// SMA-677: the optional rate limit and token budget on `POST /v1/chat/completions`. `None`
    /// (no `[limits]` table, the default) means no limit at all and no Redis connection (A6, Q5).
    /// The `Defaults` layer has no `limits` entry on purpose.
    #[serde(default)]
    pub limits: Option<LimitsConfig>,
    /// SMA-700: the DPoP scheme on the protected routes. Off by default (D4). The chart does not
    /// deploy the gateway, so the operator sets `GATEWAY_DPOP__ENABLED`. Turn DPoP on in IAM first.
    #[serde(default)]
    pub dpop: GatewayDpopConfig,
    /// SMA-749: tool-call interception on `POST /v1/chat/completions`. Off by default (D26).
    #[serde(default)]
    pub tool_interception: ToolInterceptionConfig,
    /// SMA-769: the `POST /v1/responses` route. Off by default (D8).
    #[serde(default)]
    pub responses: ResponsesConfig,
    /// SMA-750: the `POST /v1/messages` route. Off by default (D3).
    #[serde(default)]
    pub messages: MessagesConfig,
    /// SMA-752: tool-call decisions from Cedar policies. Off by default (D8).
    #[serde(default)]
    pub tool_policy: ToolPolicyConfig,
    /// SMA-755: the tool decision log. Off by default (§ 5.12).
    #[serde(default)]
    pub decision_log: DecisionLogConfig,
    /// SMA-753: the tool-call history store. `None` (no `[tool_history]` table, the default)
    /// means no history and no Redis connection (D12). The `Defaults` layer has no entry on purpose.
    #[serde(default)]
    pub tool_history: Option<ToolHistoryConfig>,
    /// SMA-793: the screen route `POST /v1/agent-tool-calls/screen` of the agent host. The table
    /// is optional; every key has a default.
    #[serde(default)]
    pub agent_screen: AgentScreenConfig,
    /// SMA-756: the MCP proxy. Off by default (§ 5.12). The `Defaults` layer has no entry on purpose.
    #[serde(default)]
    pub mcp: McpConfig,
    /// SMA-986: the X25519 private keys that open the sealed model credentials of IAM. Required: the
    /// list must hold at least one absolute path. The gateway reads the files at boot.
    #[serde(default)]
    pub model_credentials: ModelCredentialsConfig,
    /// SMA-986: the model routes. The `Defaults` layer has no entry on purpose.
    #[serde(default)]
    pub models: ModelsConfig,
    /// SMA-986: the IAM event subscription. The `[iam_events.nats]` table replaces the deprecated
    /// `[tool_policy.nats]` table. Read it through [`GatewayConfig::iam_events_nats`].
    #[serde(default)]
    pub iam_events: IamEventsConfig,
    /// SMA-1063: the external agents. Off by default. The `Defaults` layer has no entry on purpose.
    #[serde(default)]
    pub agents: AgentsConfig,
    /// SMA-1122: the usage capture. Off by default. The `Defaults` layer has no entry on purpose.
    #[serde(default, deserialize_with = "table_only")]
    pub usage: UsageConfig,
}

/// `[usage]` (SMA-1122): the usage capture and, with `[usage.store]` (SMA-1148), the database that
/// takes the records.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsageConfig {
    /// `GATEWAY_USAGE__ENABLED`. `true` needs `[usage.store]`.
    #[serde(deserialize_with = "usage_enabled")]
    pub enabled: bool,
    /// Checked also with `enabled = false`, so that a fault shows before the switch.
    #[serde(deserialize_with = "optional_table_only")]
    pub store: Option<UsageStoreConfig>,
}

/// SMA-1148: reads a table and nothing else. The error of serde for another value holds the value,
/// and an operator can set the database URL at the key of a table. So this error is a fixed text.
fn table_only<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct TableOnly<T>(std::marker::PhantomData<T>);

    const NOT_A_TABLE: &str = "this key is a table, and it has another value";

    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for TableOnly<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a table")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }

        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<T, E> {
            Err(E::custom(NOT_A_TABLE))
        }

        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<T, E> {
            Err(E::custom(NOT_A_TABLE))
        }

        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<T, E> {
            Err(E::custom(NOT_A_TABLE))
        }

        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<T, E> {
            Err(E::custom(NOT_A_TABLE))
        }

        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<T, E> {
            Err(E::custom(NOT_A_TABLE))
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<T, A::Error> {
            Err(serde::de::Error::custom(NOT_A_TABLE))
        }
    }

    deserializer.deserialize_any(TableOnly(std::marker::PhantomData))
}

/// [`table_only`] for a table that can be absent.
fn optional_table_only<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    table_only(deserializer).map(Some)
}

/// Reads the value of one key of `[usage]` or `[usage.store]`. The error of serde for a wrong value holds
/// the value, and an operator can set the database URL at a wrong key. So the error is a fixed text.
fn fixed<'de, D, T>(deserializer: D, message: &'static str) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map_err(|_| serde::de::Error::custom(message))
}

/// SMA-1158: the error of serde for a wrong address can hold the value, and an operator can set a
/// secret at a wrong key. So the error is a fixed text.
fn grpc_addr<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<SocketAddr>, D::Error> {
    fixed(d, "grpc_addr must be an IP address and a port, for example 0.0.0.0:8089")
}

/// SMA-1158: as [`grpc_addr`], for the table `[grpc_tls]`.
fn grpc_tls<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<GrpcTlsConfig>, D::Error> {
    optional_table_only(d).map_err(|_| serde::de::Error::custom("grpc_tls must be a table with the texts cert_path and key_path, and with no other key"))
}

fn usage_enabled<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    fixed(d, "usage.enabled must be true or false")
}

fn store_kind<'de, D: serde::Deserializer<'de>>(d: D) -> Result<UsageStoreKind, D::Error> {
    fixed(d, "usage.store.kind must be \"postgres\"")
}

fn store_url<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<SecretString>, D::Error> {
    fixed(d, "usage.store.database_url must be a text")
}

fn record_months<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    fixed(d, "usage.store.record_retention_months must be a whole number")
}

fn rollup_months<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    fixed(d, "usage.store.rollup_retention_months must be a whole number")
}

fn lock_wait_secs<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    fixed(d, "usage.store.migration_lock_wait_secs must be a whole number")
}

/// The `kind` selects the backend. A new backend is a new variant.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum UsageStoreConfig {
    Postgres(PostgresUsageStoreConfig),
}

/// The values of `usage.store.kind`.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum UsageStoreKind {
    Postgres,
}

/// The keys of `[usage.store]`. A tagged enum of serde reads `kind` itself, and its error holds the value.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageStoreTable {
    #[serde(deserialize_with = "store_kind")]
    kind: UsageStoreKind,
    #[serde(default, deserialize_with = "store_url")]
    database_url: Option<SecretString>,
    #[serde(default = "default_record_retention_months", deserialize_with = "record_months")]
    record_retention_months: u32,
    #[serde(default = "default_rollup_retention_months", deserialize_with = "rollup_months")]
    rollup_retention_months: u32,
    #[serde(default = "default_usage_migration_lock_wait_secs", deserialize_with = "lock_wait_secs")]
    migration_lock_wait_secs: u64,
}

impl<'de> Deserialize<'de> for UsageStoreConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let table = UsageStoreTable::deserialize(deserializer)?;
        match table.kind {
            UsageStoreKind::Postgres => Ok(UsageStoreConfig::Postgres(PostgresUsageStoreConfig {
                database_url: table.database_url,
                record_retention_months: table.record_retention_months,
                rollup_retention_months: table.rollup_retention_months,
                migration_lock_wait_secs: table.migration_lock_wait_secs,
            })),
        }
    }
}

/// `[usage.store]` with `kind = "postgres"` (SMA-1148).
#[derive(Debug, Clone, Serialize)]
pub struct PostgresUsageStoreConfig {
    /// The URL holds credentials: skipped on `Serialize`, redacted on `Debug` (the `limits.redis_url`
    /// pattern). Set it through `GATEWAY_USAGE__STORE__DATABASE_URL`. An `Option`, so that a missing
    /// value gives a clear text.
    #[serde(skip_serializing)]
    pub database_url: Option<SecretString>,
    /// How many full months of records stay, besides the current month. `0` keeps each record.
    pub record_retention_months: u32,
    /// The same for the hourly sums and the losses.
    pub rollup_retention_months: u32,
    /// The longest wait for the migration lock in one attempt.
    pub migration_lock_wait_secs: u64,
}

fn default_record_retention_months() -> u32 {
    3
}

fn default_rollup_retention_months() -> u32 {
    25
}

fn default_usage_migration_lock_wait_secs() -> u64 {
    120
}

/// The longest retention that the configuration accepts: 100 years.
const MAX_RETENTION_MONTHS: u32 = 1200;

/// The URL parameters that sqlx 0.9.1 reads (`sqlx-postgres/src/options/parse.rs`), besides
/// `options[..]`. sqlx writes the name and the value of each other parameter to the log, so the
/// gateway refuses it before the parser sees it.
const POSTGRES_URL_PARAMETERS: [&str; 18] = [
    "sslmode",
    "ssl-mode",
    "sslrootcert",
    "ssl-root-cert",
    "ssl-ca",
    "sslcert",
    "ssl-cert",
    "sslkey",
    "ssl-key",
    "statement-cache-capacity",
    "host",
    "hostaddr",
    "port",
    "dbname",
    "user",
    "password",
    "application_name",
    "options",
];

/// The fixed text of a parameter that sqlx does not read.
const UNKNOWN_PARAMETER: &str = "usage.store.database_url has an unknown parameter (in a user or a password, write ? as %3F, # as %23 and / as %2F)";

/// The fixed text of a URL that is not usable. It never holds a part of the URL.
const NOT_A_POSTGRES_URL: &str = "usage.store.database_url is not a Postgres URL";

/// The fixed text of a URL whose parts moved: a `/` or a `#` in a password that is not escaped ends the host
/// there, and the client would dial the wrong host.
const MISPLACED_URL_CHARACTER: &str = "usage.store.database_url has a # or an @ where a URL has none (in a user or a password, write / as %2F, \
# as %23, @ as %40, : as %3A and ? as %3F)";

impl PostgresUsageStoreConfig {
    fn url(&self) -> Result<&str, String> {
        self.database_url
            .as_ref()
            .map(|u| u.expose_secret().trim())
            .filter(|u| !u.is_empty())
            .ok_or_else(|| "usage.store.database_url is required (set GATEWAY_USAGE__STORE__DATABASE_URL)".to_string())
    }

    /// The parsed URL.
    ///
    /// # Errors
    ///
    /// A fixed text that never holds a part of the URL. It names no unknown parameter: with a `?`
    /// in the password, the key of the "parameter" is a part of the password and the host.
    pub fn connect_options(&self) -> Result<PgConnectOptions, String> {
        let raw = self.url()?;
        let url = reqwest::Url::parse(raw).map_err(|_| NOT_A_POSTGRES_URL.to_string())?;
        if !matches!(url.scheme(), "postgres" | "postgresql") {
            return Err(NOT_A_POSTGRES_URL.to_string());
        }
        if url.fragment().is_some() || url.path().contains('@') {
            return Err(MISPLACED_URL_CHARACTER.to_string());
        }
        for (key, _) in url.query_pairs() {
            if !POSTGRES_URL_PARAMETERS.contains(&&*key) && !(key.starts_with("options[") && key.ends_with(']')) {
                return Err(UNKNOWN_PARAMETER.to_string());
            }
        }
        raw.parse().map_err(|_| NOT_A_POSTGRES_URL.to_string())
    }

    /// The host and the port that the client dials. `None` for a Unix socket, and for a URL that
    /// does not parse (`validate` refuses it).
    fn dialed(&self) -> Option<(String, u16)> {
        let options = self.connect_options().ok()?;
        if options.get_socket().is_some() || options.get_host().starts_with('/') {
            return None;
        }
        // sqlx dials `hostaddr` in place of the host, and it has no getter for it.
        let hostaddr = reqwest::Url::parse(self.url().ok()?)
            .ok()?
            .query_pairs()
            .filter(|(key, _)| key == "hostaddr")
            .map(|(_, value)| value.into_owned())
            .last()
            .or_else(|| std::env::var("PGHOSTADDR").ok().filter(|v| v.parse::<std::net::IpAddr>().is_ok()));
        let host = hostaddr.unwrap_or_else(|| options.get_host().to_owned());
        let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
        Some((host, options.get_port()))
    }

    /// The boot checks of the table. `Ok` holds the warnings.
    fn validate(&self) -> Result<Vec<String>, String> {
        let options = self.connect_options()?;
        if !(1..=3600).contains(&self.migration_lock_wait_secs) {
            return Err("usage.store.migration_lock_wait_secs must be between 1 and 3600".to_string());
        }
        let (records, rollup) = (self.record_retention_months, self.rollup_retention_months);
        for (key, months) in [("record_retention_months", records), ("rollup_retention_months", rollup)] {
            if months > MAX_RETENTION_MONTHS {
                return Err(format!("usage.store.{key} must be at most {MAX_RETENTION_MONTHS}"));
            }
        }
        if rollup != 0 && (records == 0 || rollup < records) {
            return Err("usage.store.rollup_retention_months must not be shorter than record_retention_months (0 keeps the data)".to_string());
        }
        let loopback = self
            .dialed()
            .is_none_or(|(host, _)| host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()));
        if !loopback && !matches!(options.get_ssl_mode(), PgSslMode::VerifyFull) {
            return Ok(vec![
                "usage.store.database_url names a server that is not on loopback, and sslmode is not verify-full: \
                 the connection is not safe against an attacker on the network"
                    .to_string(),
            ]);
        }
        Ok(Vec::new())
    }
}

impl UsageConfig {
    /// The address of the store, for the refused addresses of the outbound clients. `None` with
    /// usage off, and for a Unix socket.
    #[must_use]
    pub fn store_dependency(&self) -> Option<DependencyHost> {
        if !self.enabled {
            return None;
        }
        let UsageStoreConfig::Postgres(postgres) = self.store.as_ref()?;
        let (host, port) = postgres.dialed()?;
        Some(DependencyHost {
            host,
            port,
            origin: "usage.store.database_url".to_string(),
        })
    }
}

/// `[model_credentials]` (SMA-986): where the gateway finds its HPKE private keys.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ModelCredentialsConfig {
    /// Each file holds one raw 32-byte X25519 private key. A rotation adds the new key and keeps
    /// the old keys until `model-credentials reseal` sealed each credential to the new key.
    pub private_key_files: Vec<PathBuf>,
}

/// `[models]` (SMA-986): the settings of the model routes.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelsConfig {
    /// TOML only (figment's environment provider cannot express an array of tables). The private
    /// address ranges that one org may reach with a model `base_url`.
    pub private_target: Vec<PrivateTarget>,
}

/// `[iam_events]` (SMA-986): the NATS subscription for the events of IAM.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct IamEventsConfig {
    pub nats: Option<IamEventsNatsConfig>,
}

/// `[agent_screen]` (SMA-793 § 5.4): the settings of the screen route for agent tool calls.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentScreenConfig {
    /// The severity of each judge `detector_error` finding of a screen. The screen route sets it
    /// after the pipeline, in place of `[tool_policy.detectors.judge] failure_severity`. Default
    /// `medium`: under the default bundle, a failed judge does not deny by itself.
    pub judge_failure_severity: FailureSeverityConfig,
}

impl Default for AgentScreenConfig {
    fn default() -> Self {
        Self {
            judge_failure_severity: FailureSeverityConfig::Medium,
        }
    }
}

/// The IAM gRPC client endpoint G4 dials (`Introspect`/authorization calls). `tls` governs
/// how that channel is secured — see [`IamTlsConfig`]'s doc for the D8 rationale.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct IamClientConfig {
    pub grpc_addr: String,
    pub tls: IamTlsConfig,
    /// SMA-775: the file that holds the gateway service credential (an IAM API key with the
    /// `tool_policy_reader` role). The IAM policy source sends it on the two policy fetch calls and
    /// on no other call. The file is read again on every fetch, so a rotation needs no restart.
    /// Required when `tool_policy.source` is `kind = "iam"`.
    #[serde(default)]
    pub service_credential_file: Option<String>,
    /// `iam.call_timeout_ms`: the time limit of one authentication or authorization call, in
    /// milliseconds. Range 100 to 30000. One timer bounds the whole call: the wait for a
    /// connection, the response and the trailers. The audited check of the decision export gets
    /// 2 s more, for the audit write of IAM. The policy fetches use `tool_policy.load_timeout_ms`
    /// and take only the TCP connect limit and the TLS handshake limit from this key. One request
    /// can make more than one IAM call in sequence, so the total wait can be more than this limit.
    #[serde(default = "default_iam_call_timeout_ms")]
    pub call_timeout_ms: u64,
}

/// The default of `iam.call_timeout_ms`.
fn default_iam_call_timeout_ms() -> u64 {
    2000
}

/// The range of `iam.call_timeout_ms`, in milliseconds.
const IAM_CALL_TIMEOUT_MS_RANGE: std::ops::RangeInclusive<u64> = 100..=30_000;

/// D8: TLS is the default transport to `paigasus-iam`'s gRPC endpoint — the introspect call
/// carries raw caller-presented API keys, so the link must be encrypted unless an operator
/// EXPLICITLY opts into `loopback_insecure`, and even then only when `iam.grpc_addr` resolves
/// to a loopback host (checked in [`GatewayConfig::validate`] — `Deserialize` alone can't see
/// the sibling `grpc_addr` field to validate against). An enum (rather than a `bool` `enabled`
/// flag + always-present cert-path options) makes "insecure but cert paths configured" or
/// "secure but disabled" unrepresentable at the type level; G4 matches on this to build the
/// tonic channel.
///
/// The mode `tls` accepts only an `iam.grpc_addr` that starts with `https://`, loopback included
/// (SMA-1036). [`GatewayConfig::validate`] checks this too.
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

impl Default for IamClientConfig {
    fn default() -> Self {
        IamClientConfig {
            grpc_addr: "https://127.0.0.1:9090".to_string(),
            tls: IamTlsConfig::default(),
            service_credential_file: None,
            call_timeout_ms: default_iam_call_timeout_ms(),
        }
    }
}

impl Default for IamTlsConfig {
    fn default() -> Self {
        IamTlsConfig::Tls {
            ca_cert_path: None,
            client_cert_path: None,
            client_key_path: None,
        }
    }
}

/// Outbound upstream(s) the gateway calls on the caller's behalf. Only OpenAI today (G6 is
/// the first consumer) — a future upstream would add a sibling field here.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct UpstreamConfig {
    pub openai: OpenAiConfig,
    /// SMA-750: the Anthropic egress target of `POST /v1/messages`. Absent by default. The table
    /// is required when `[messages] enabled = true`.
    #[serde(default)]
    pub anthropic: Option<AnthropicConfig>,
}

fn default_anthropic_base_url() -> String {
    "https://api.anthropic.com".to_string()
}

fn default_anthropic_version() -> String {
    "2023-06-01".to_string()
}

const fn default_anthropic_non_stream_timeout_secs() -> u64 {
    600
}

/// The longest `messages.max_hold_secs` (24 hours).
const MAX_MESSAGES_HOLD_SECS: u64 = 86_400;

/// `[upstream.anthropic]` (SMA-750 D3): the Anthropic egress target. Every key has a default. A
/// misspelt key fails extraction. SMA-986: the table holds no key; vendor keys come from IAM.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AnthropicConfig {
    #[serde(default = "default_anthropic_base_url")]
    pub base_url: String,
    /// Extra trust anchors, as a path to a PEM bundle. This ADDS to the trust store. The rule is
    /// the same as `upstream.openai.extra_ca_bundle_path`.
    #[serde(default)]
    pub extra_ca_bundle_path: Option<String>,
    /// The `anthropic-version` value that the gateway sends when the caller sends none.
    #[serde(default = "default_anthropic_version")]
    pub default_version: String,
    /// The time limit of one non-stream upstream call, in seconds.
    #[serde(default = "default_anthropic_non_stream_timeout_secs")]
    pub non_stream_timeout_secs: u64,
}

/// `[messages]` (SMA-750 D3, D15). Off by default: with `enabled = false`, `/v1/messages` returns
/// 404, and the key is the rollback with no deploy. A misspelt key fails extraction.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct MessagesConfig {
    pub enabled: bool,
    /// The cap on one request body of the route.
    pub max_request_bytes: usize,
    /// One SSE record larger than this is a failure, never skipped.
    pub max_record_bytes: usize,
    /// The queued bytes of one stream. Also the cap on the non-stream upstream read of
    /// `/v1/messages`, `count_tokens` and `models`, with tool interception on or off (SMA-759).
    /// Over it the gateway answers 502 `upstream-response-too-large`.
    pub max_held_bytes: usize,
    /// The longest time that one tool call is held.
    pub max_hold_secs: u64,
}

impl Default for MessagesConfig {
    fn default() -> Self {
        MessagesConfig {
            enabled: false,
            max_request_bytes: 33_554_432,
            max_record_bytes: 8_388_608,
            max_held_bytes: 33_554_432,
            max_hold_secs: 600,
        }
    }
}

impl MessagesConfig {
    /// Every value is at least 1, one record must fit in the held bytes, and `max_hold_secs` is
    /// at most 86 400. Each message names the key. Checked even when off.
    pub fn validate(&self) -> Result<(), String> {
        for (key, v) in [
            ("messages.max_request_bytes", self.max_request_bytes as u64),
            ("messages.max_record_bytes", self.max_record_bytes as u64),
            ("messages.max_held_bytes", self.max_held_bytes as u64),
            ("messages.max_hold_secs", self.max_hold_secs),
        ] {
            if v == 0 {
                return Err(format!("{key} must be at least 1"));
            }
        }
        if self.max_record_bytes > self.max_held_bytes {
            return Err(format!(
                "messages.max_record_bytes ({}) must not exceed messages.max_held_bytes ({})",
                self.max_record_bytes, self.max_held_bytes
            ));
        }
        if self.max_hold_secs > MAX_MESSAGES_HOLD_SECS {
            return Err(format!("messages.max_hold_secs must be at most {MAX_MESSAGES_HOLD_SECS}; got {}", self.max_hold_secs));
        }
        Ok(())
    }
}

impl AnthropicConfig {
    fn validate(&self) -> Result<(), String> {
        // The client builds every URL as `base_url + route path`: it needs an absolute URL with a
        // scheme and a host. Without one, every request fails at run time.
        match reqwest::Url::parse(&self.base_url) {
            Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() && u.query().is_none() && u.fragment().is_none() => {}
            _ => {
                return Err(format!(
                    "upstream.anthropic.base_url must be an absolute http or https URL with a host and no query or fragment (for example https://api.anthropic.com); got {:?}",
                    self.base_url
                ));
            }
        }
        if axum::http::HeaderValue::from_str(&self.default_version).is_err() || self.default_version.trim().is_empty() {
            return Err(format!("upstream.anthropic.default_version is not a valid header value: {:?}", self.default_version));
        }
        if self.non_stream_timeout_secs == 0 {
            return Err("upstream.anthropic.non_stream_timeout_secs must be at least 1".to_string());
        }
        if let Some(path) = self.extra_ca_bundle_path.as_deref() {
            if path.trim().is_empty() {
                return Err("upstream.anthropic.extra_ca_bundle_path must not be empty (omit the key entirely to use the default trust store)".to_string());
            }
            if path != path.trim() {
                return Err(format!(
                    "upstream.anthropic.extra_ca_bundle_path has leading/trailing whitespace, which is never valid config: {path:?}"
                ));
            }
        }
        Ok(())
    }
}

/// The OpenAI egress target (G6 consumes this to build the outbound client). SMA-986: it holds
/// no key; vendor keys come from IAM, for each organization.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OpenAiConfig {
    pub base_url: String,
    /// Extra trust anchors for the outbound upstream calls, as a path to a PEM bundle.
    ///
    /// **This ADDS to the trust store, it does not replace it** — the client trusts the
    /// operating-system store (reqwest 0.13 uses `rustls-platform-verifier`; there is no
    /// compiled-in Mozilla floor, and on Linux an empty system store with no bundle is a client
    /// build error), AND every certificate here. The
    /// opposite of the sibling `iam.tls.ca_cert_path`, which PINS; hence the `extra_` prefix.
    /// For a self-hosted vLLM/LiteLLM upstream behind a corporate CA (SMA-558).
    ///
    /// **ROOTS ONLY** — every certificate here becomes an unconstrained trust anchor for every
    /// request this client makes, to any host it reaches. The anchors go onto the OpenAI egress
    /// client's own `reqwest::ClientBuilder`, NOT the whole process: the IAM `tonic` link builds
    /// its own TLS config and never consults them (SMA-570). Read once at boot; an unreadable,
    /// malformed or certificate-free bundle is a hard boot failure. Mirrors
    /// `paigasus-iam`'s `authn.extra_ca_bundle_path`.
    #[serde(default)]
    pub extra_ca_bundle_path: Option<String>,
}

/// `GET /metrics` (SMA-446 Unit 2): whether the Prometheus recorder is installed at all, and
/// where the route is served. `addr: None` (the default) merges `/metrics` onto `http_addr` (the
/// same port as the chat/health routes); `Some(addr)` serves it on its OWN listener instead — the
/// RECOMMENDED posture for a public gateway, so operational metrics never share a port with
/// public traffic. `enabled = false` skips installing the recorder entirely (no route, no global
/// `metrics`-facade recorder in this process). No `PartialEq`/`Eq` derive — mirrors the file's
/// existing sub-configs (`IamClientConfig` is the only one that derives them, for its own
/// equality-based tests).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetricsConfig {
    pub enabled: bool,
    pub addr: Option<SocketAddr>,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        MetricsConfig { enabled: true, addr: None }
    }
}

/// `[limits]` (SMA-677 § 4.1). An unset key means no limit on that dimension (D11). A misspelt
/// key fails extraction (`deny_unknown_fields`): a typo must not switch a budget off silently.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    /// D17: `memory` (one replica, the default) or `redis` (shared across replicas).
    pub backend: LimitsBackend,
    /// D17: required for `backend = "redis"`, rejected for `memory`. It can carry a password, so
    /// it is skipped on `Serialize`, and `SecretString` redacts it on `Debug` — the same pattern
    /// as the former `upstream.openai.api_key` (Q15). Set it through `GATEWAY_LIMITS__REDIS_URL`.
    #[serde(skip_serializing)]
    pub redis_url: Option<SecretString>,
    pub principal_requests_per_minute: Option<u64>,
    pub org_requests_per_minute: Option<u64>,
    pub tokens_per_period: Option<u64>,
    /// D6: `daily`, `weekly` (ISO week) or `monthly` (default), in UTC.
    pub budget_period: BudgetPeriod,
    /// D12: `[[limits.org]]`, TOML only (figment's environment provider cannot express an array
    /// of tables). With `backend = "redis"`, every replica must carry the same list.
    pub org: Vec<OrgLimitsConfig>,
}

/// One `[[limits.org]]` entry (D12).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OrgLimitsConfig {
    /// The org UUID in the 36-character form (the `domain::parse_org_uuid` rule).
    pub id: String,
    #[serde(default)]
    pub org_requests_per_minute: Option<u64>,
    #[serde(default)]
    pub tokens_per_period: Option<u64>,
    /// D11: no org rate and no budget; the principal rate still applies.
    #[serde(default)]
    pub exempt: bool,
}

/// D17: which limit store backs `[limits]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LimitsBackend {
    #[default]
    Memory,
    Redis,
}

/// D10: which store backs `[tool_history]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryBackend {
    #[default]
    Memory,
    Redis,
}

/// `[tool_history]` (SMA-753 § D10). A misspelt key fails extraction (`deny_unknown_fields`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolHistoryConfig {
    /// `memory` (one replica, the default) or `redis` (shared across replicas).
    pub backend: HistoryBackend,
    /// Required for `backend = "redis"`, rejected for `memory`. It can carry a password, so it is
    /// skipped on `Serialize` (the `limits.redis_url` pattern). Set it through `GATEWAY_TOOL_HISTORY__REDIS_URL`.
    #[serde(skip_serializing)]
    pub redis_url: Option<SecretString>,
    /// The time limit of one store call: `"<n>ms"` or `"<n>s"`. It must be shorter than
    /// `tool_interception.decide_timeout_secs`.
    pub deadline: String,
    /// The key of the field digests (SMA-753 P3), at least 32 bytes. With no key the history
    /// stores no string, bool or decimal value. Set it through `GATEWAY_TOOL_HISTORY__DIGEST_KEY`.
    #[serde(skip_serializing)]
    pub digest_key: Option<SecretString>,
    /// The key that the current key replaced. A literal in a policy gets a digest under both keys.
    /// It needs `digest_key`. Set it through `GATEWAY_TOOL_HISTORY__PREVIOUS_DIGEST_KEY`.
    #[serde(skip_serializing)]
    pub previous_digest_key: Option<SecretString>,
}

impl Default for ToolHistoryConfig {
    fn default() -> Self {
        ToolHistoryConfig {
            backend: HistoryBackend::default(),
            redis_url: None,
            deadline: "1s".to_string(),
            digest_key: None,
            previous_digest_key: None,
        }
    }
}

/// Parse `"<n>ms"` or `"<n>s"`, where n is a positive integer.
///
/// # Errors
/// A message that states the accepted form.
pub fn parse_deadline(s: &str) -> Result<Duration, String> {
    let bad = || format!("{s:?} is not a duration: use \"<n>ms\" or \"<n>s\" with n a positive integer");
    let (digits, to_duration): (&str, fn(u64) -> Duration) = if let Some(d) = s.strip_suffix("ms") {
        (d, Duration::from_millis)
    } else if let Some(d) = s.strip_suffix('s') {
        (d, Duration::from_secs)
    } else {
        return Err(bad());
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    match digits.parse::<u64>() {
        Ok(n) if n > 0 => Ok(to_duration(n)),
        _ => Err(bad()),
    }
}

impl ToolHistoryConfig {
    /// # Errors
    /// A message that names the key of the first invalid value.
    pub fn validate(&self, ti: &ToolInterceptionConfig) -> Result<(), String> {
        let deadline = parse_deadline(&self.deadline).map_err(|e| format!("tool_history.deadline: {e}"))?;
        if deadline >= Duration::from_secs(ti.decide_timeout_secs) {
            return Err(format!(
                "tool_history.deadline ({}) must be less than tool_interception.decide_timeout_secs ({})",
                self.deadline, ti.decide_timeout_secs
            ));
        }
        crate::adapters::history::HmacHistoryDigester::from_config(self)?;
        match self.backend {
            HistoryBackend::Redis if is_blank(&self.redis_url) => Err("tool_history.backend = \"redis\" requires tool_history.redis_url (set GATEWAY_TOOL_HISTORY__REDIS_URL)".to_string()),
            HistoryBackend::Memory if self.redis_url.is_some() => {
                Err("tool_history.redis_url is set but tool_history.backend is \"memory\": the history would not be shared; set tool_history.backend = \"redis\" or unset the URL".to_string())
            }
            _ => Ok(()),
        }
    }

    /// Only after `validate`. An invalid value reads as the default of one second.
    #[must_use]
    pub fn deadline(&self) -> Duration {
        parse_deadline(&self.deadline).unwrap_or(Duration::from_secs(1))
    }
}

/// `[dpop]` (SMA-700 § 4.10). With `enabled`, the gateway accepts `Authorization: DPoP <token>`
/// with one `DPoP` proof header, forwards the proof to IAM, and sends a `WWW-Authenticate: DPoP`
/// challenge on a 401. A misspelt key fails extraction.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct GatewayDpopConfig {
    pub enabled: bool,
}

/// `[tool_interception]` (SMA-749 D26). Off by default: with `enabled = false` the chat relay is
/// exactly the relay without interception (D27). A misspelt key fails extraction, so a typo can
/// never leave a security control silently off.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ToolInterceptionConfig {
    pub enabled: bool,
    /// D8: one SSE record larger than this is a failure, never skipped.
    pub max_record_bytes: usize,
    /// D13: the queued bytes of one stream, across every hold. For a non-stream chat body, it
    /// caps the body that interception checks. `max_response_bytes` caps the read itself
    /// (SMA-759).
    pub max_held_bytes: usize,
    /// D14: from a hold's first frame to its completion. The default equals the stream idle
    /// timeout: a file-writing call with 40 KB of arguments takes about 200 s.
    pub max_hold_secs: u64,
    /// D14: how long the decider may take for one hold.
    pub decide_timeout_secs: u64,
    /// D15: the keep-alive comment interval while a call is held.
    pub keepalive_secs: u64,
    /// D16: `block` (default) or `allow` (observe mode).
    pub on_failure: OnFailureConfig,
}

/// `[responses]` (SMA-769 D8, D15). Off by default: with `enabled = false`, `/v1/responses`
/// returns 404, and the key is the rollback with no deploy. A misspelt key fails extraction.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ResponsesConfig {
    pub enabled: bool,
    /// D15: the cap on one request body of the route.
    pub max_request_bytes: usize,
    /// D15: one SSE record larger than this is a failure, never skipped.
    pub max_record_bytes: usize,
    /// D15: the queued bytes of one stream. Also the cap on the non-stream upstream read of
    /// `/v1/responses`, with tool interception on or off (SMA-759). Over it the gateway answers
    /// 502 `upstream-response-too-large`.
    pub max_held_bytes: usize,
}

impl Default for ResponsesConfig {
    fn default() -> Self {
        ResponsesConfig {
            enabled: false,
            max_request_bytes: 16_777_216,
            max_record_bytes: 16_777_216,
            max_held_bytes: 33_554_432,
        }
    }
}

impl ResponsesConfig {
    /// Every value is at least 1, and one record must fit in the held bytes. Each message names
    /// the key. Checked even when off, so turning the route on later never meets a bad config.
    pub fn validate(&self) -> Result<(), String> {
        for (key, v) in [
            ("responses.max_request_bytes", self.max_request_bytes),
            ("responses.max_record_bytes", self.max_record_bytes),
            ("responses.max_held_bytes", self.max_held_bytes),
        ] {
            if v == 0 {
                return Err(format!("{key} must be at least 1"));
            }
        }
        if self.max_record_bytes > self.max_held_bytes {
            return Err(format!(
                "responses.max_record_bytes ({}) must not exceed responses.max_held_bytes ({})",
                self.max_record_bytes, self.max_held_bytes
            ));
        }
        Ok(())
    }
}

/// D16.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OnFailureConfig {
    #[default]
    Block,
    Allow,
}

impl Default for ToolInterceptionConfig {
    fn default() -> Self {
        let l = paigasus_gateway_core::Limits::defaults();
        ToolInterceptionConfig {
            enabled: false,
            max_record_bytes: l.max_record_bytes,
            max_held_bytes: l.max_held_bytes,
            max_hold_secs: l.max_hold.as_secs(),
            decide_timeout_secs: l.decide_timeout.as_secs(),
            keepalive_secs: l.keepalive.as_secs(),
            on_failure: OnFailureConfig::Block,
        }
    }
}

/// The upper bound of every `tool_interception.*_secs` value: one day.
const MAX_TOOL_INTERCEPTION_SECS: u64 = 86_400;

impl ToolInterceptionConfig {
    /// Every rule of spec 5.2. Each message names the key. Checked even when off, so turning it
    /// on later never meets a config that was always invalid.
    pub fn validate(&self) -> Result<(), String> {
        for (key, v) in [
            ("tool_interception.max_record_bytes", self.max_record_bytes as u64),
            ("tool_interception.max_held_bytes", self.max_held_bytes as u64),
            ("tool_interception.max_hold_secs", self.max_hold_secs),
            ("tool_interception.decide_timeout_secs", self.decide_timeout_secs),
            ("tool_interception.keepalive_secs", self.keepalive_secs),
        ] {
            if v == 0 {
                return Err(format!("{key} must be at least 1"));
            }
        }
        // `Instant + Duration` panics on overflow, and the interceptor adds each of these to a clock reading.
        for (key, v) in [
            ("tool_interception.max_hold_secs", self.max_hold_secs),
            ("tool_interception.decide_timeout_secs", self.decide_timeout_secs),
            ("tool_interception.keepalive_secs", self.keepalive_secs),
        ] {
            if v > MAX_TOOL_INTERCEPTION_SECS {
                return Err(format!("{key} must be at most {MAX_TOOL_INTERCEPTION_SECS} (one day); got {v}"));
            }
        }
        if self.max_record_bytes > self.max_held_bytes {
            return Err(format!(
                "tool_interception.max_record_bytes ({}) must not exceed tool_interception.max_held_bytes ({})",
                self.max_record_bytes, self.max_held_bytes
            ));
        }
        if self.keepalive_secs >= self.max_hold_secs {
            return Err(format!(
                "tool_interception.keepalive_secs ({}) must be less than tool_interception.max_hold_secs ({})",
                self.keepalive_secs, self.max_hold_secs
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn limits(&self) -> paigasus_gateway_core::Limits {
        paigasus_gateway_core::Limits {
            max_record_bytes: self.max_record_bytes,
            max_held_bytes: self.max_held_bytes,
            max_hold: std::time::Duration::from_secs(self.max_hold_secs),
            decide_timeout: std::time::Duration::from_secs(self.decide_timeout_secs),
            keepalive: std::time::Duration::from_secs(self.keepalive_secs),
            on_failure: match self.on_failure {
                OnFailureConfig::Block => paigasus_gateway_core::OnFailure::Block,
                OnFailureConfig::Allow => paigasus_gateway_core::OnFailure::Allow,
            },
        }
    }
}

/// D11/D23: `0` refuses every request (never what an operator means), and a value above the cap
/// would break the D23 arithmetic bound.
fn check_limit(name: &str, value: Option<u64>, cap: u64) -> Result<(), String> {
    match value {
        Some(0) => Err(format!("{name} must be at least 1 (unset it for no limit; 0 would refuse every request)")),
        Some(v) if v > cap => Err(format!("{name} must be at most {cap}; got {v}")),
        _ => Ok(()),
    }
}

impl LimitsConfig {
    /// Every `[limits]` rule of spec § 4.1. Each message names the key.
    pub fn validate(&self) -> Result<(), String> {
        check_limit("limits.principal_requests_per_minute", self.principal_requests_per_minute, MAX_REQUESTS_PER_MINUTE)?;
        check_limit("limits.org_requests_per_minute", self.org_requests_per_minute, MAX_REQUESTS_PER_MINUTE)?;
        check_limit("limits.tokens_per_period", self.tokens_per_period, MAX_TOKENS_PER_PERIOD)?;

        let mut seen = HashSet::new();
        for (i, entry) in self.org.iter().enumerate() {
            let Some(id) = parse_org_uuid(&entry.id) else {
                return Err(format!("limits.org[{i}].id must be one organization UUID in the 36-character form; got {:?}", entry.id));
            };
            if !seen.insert(id) {
                return Err(format!("limits.org[{i}].id {:?} names an org that an earlier [[limits.org]] entry already lists", entry.id));
            }
            check_limit(&format!("limits.org[{i}].org_requests_per_minute"), entry.org_requests_per_minute, MAX_REQUESTS_PER_MINUTE)?;
            check_limit(&format!("limits.org[{i}].tokens_per_period"), entry.tokens_per_period, MAX_TOKENS_PER_PERIOD)?;
            if entry.exempt && (entry.org_requests_per_minute.is_some() || entry.tokens_per_period.is_some()) {
                return Err(format!("limits.org[{i}] sets exempt = true together with a limit; an exempt org has no org rate and no budget"));
            }
        }

        let url_set = self.redis_url.as_ref().is_some_and(|url| !url.expose_secret().trim().is_empty());
        match self.backend {
            LimitsBackend::Redis if !url_set => Err("limits.backend = \"redis\" requires limits.redis_url (set GATEWAY_LIMITS__REDIS_URL)".to_string()),
            LimitsBackend::Memory if self.redis_url.is_some() => {
                Err("limits.redis_url is set but limits.backend is \"memory\": the counts would not be shared; set limits.backend = \"redis\" or unset the URL".to_string())
            }
            _ => Ok(()),
        }
    }

    /// The domain rules. Call after `validate`: an entry with a bad id is skipped, and a `0` value
    /// reads as "no limit" rather than panicking.
    pub fn rules(&self) -> LimitRules {
        LimitRules {
            principal_requests_per_minute: self.principal_requests_per_minute.and_then(NonZeroU64::new),
            org_requests_per_minute: self.org_requests_per_minute.and_then(NonZeroU64::new),
            tokens_per_period: self.tokens_per_period.and_then(NonZeroU64::new),
            budget_period: self.budget_period,
            overrides: self
                .org
                .iter()
                .filter_map(|entry| {
                    parse_org_uuid(&entry.id).map(|id| {
                        (
                            id,
                            OrgOverride {
                                org_requests_per_minute: entry.org_requests_per_minute.and_then(NonZeroU64::new),
                                tokens_per_period: entry.tokens_per_period.and_then(NonZeroU64::new),
                                exempt: entry.exempt,
                            },
                        )
                    })
                })
                .collect(),
        }
    }
}

// Only the fields that HAVE a default — every `GatewayConfig` field has one (unlike iam's
// `database_url`/`authn.issuers`, nothing here is a hard-required, default-less value).
#[derive(Serialize)]
struct Defaults {
    http_addr: SocketAddr,
    connect_timeout_secs: u64,
    first_byte_timeout_secs: u64,
    stream_idle_timeout_secs: u64,
    max_request_bytes: usize,
    max_response_bytes: usize,
    iam: IamClientConfig,
    upstream: UpstreamDefaults,
    log_level: String,
    metrics: MetricsConfig,
    stream_enabled: bool,
}

#[derive(Serialize, Default)]
struct UpstreamDefaults {
    openai: OpenAiDefaults,
}

// Mirrors `OpenAiConfig` minus `extra_ca_bundle_path` — the second such omission in this
// codebase (see iam's `AuthnDefaults`, the first): it is an `Option` carrying
// `#[serde(default)]`, which already resolves to `None` without a defaults-layer entry; adding
// one would serialize a null into the layer for no gain.
#[derive(Serialize)]
struct OpenAiDefaults {
    base_url: String,
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            http_addr: "0.0.0.0:8088".parse().expect("valid addr"),
            connect_timeout_secs: 10,
            first_byte_timeout_secs: 30,
            stream_idle_timeout_secs: 300,
            max_request_bytes: 1_048_576,   // 1 MiB
            max_response_bytes: 33_554_432, // 32 MiB
            iam: IamClientConfig::default(),
            upstream: UpstreamDefaults::default(),
            log_level: "info".to_string(),
            metrics: MetricsConfig::default(),
            stream_enabled: true,
        }
    }
}

impl Default for OpenAiDefaults {
    fn default() -> Self {
        OpenAiDefaults {
            base_url: "https://api.openai.com".to_string(),
        }
    }
}

/// True when `grpc_addr`'s host is a loopback address (`127.0.0.0/8`, `localhost`, or an IPv6
/// loopback such as `::1`).
///
/// The host comes from the URI authority, read with [`axum::http::Uri`]. A string split is not
/// safe: it reads a loopback address from the path (`http://192.0.2.10/x/http://127.0.0.1`) or
/// from the userinfo (`http://127.0.0.1@192.0.2.10/`), and the channel connects to neither. A
/// value that is not a URI is not loopback (fail closed).
///
/// The host is then classified by parsing it as a real IP and asking
/// [`Ipv4Addr::is_loopback`]/[`Ipv6Addr::is_loopback`] — NOT a string prefix match. A prefix
/// match like `host.starts_with("127.")` is trivially bypassable: `127.evil.com` and
/// `127.0.0.1.attacker.com` both pass it yet are DNS-resolvable to arbitrary addresses, which
/// would let an operator disable TLS on a link that then carries raw API keys off-loopback
/// (D8). `localhost` is matched by EXACT equality for the same reason (`localhost.evil.com`
/// must NOT match).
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

    host == "localhost" || host.parse::<Ipv4Addr>().map(|ip| ip.is_loopback()).unwrap_or(false) || host.parse::<Ipv6Addr>().map(|ip| ip.is_loopback()).unwrap_or(false)
}

/// The address rule of a gRPC link that carries a credential: the mode `loopback_insecure` needs a
/// loopback host, and the mode `tls` needs `https://`. `table` is the config table of the link, `peer` is
/// its service, and `secret` is what the link carries.
fn validate_grpc_link(table: &str, peer: &str, secret: &str, grpc_addr: &str, tls: &IamTlsConfig) -> Result<(), String> {
    match tls {
        IamTlsConfig::LoopbackInsecure if !is_loopback_host(grpc_addr) => Err(format!(
            "{table}.tls = \"loopback_insecure\" requires {table}.grpc_addr to be a loopback host (127.0.0.0/8, localhost, or ::1) — the link otherwise carries {secret} in the clear (D8)"
        )),
        // tonic takes the transport from the URI scheme. For `http` it ignores the TLS config
        // without an error, so the link is plain text (SMA-1036). `get` cannot panic on a short or
        // non-ASCII value.
        IamTlsConfig::Tls { .. } if !grpc_addr.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) => Err(format!(
            "{table}.tls mode = \"tls\" requires {table}.grpc_addr to start with https:// — an http:// link is plain text and carries {secret} in the clear (D8). Use an https:// address, or set {table}.tls mode = \"loopback_insecure\" when {peer} is on a loopback host"
        )),
        // No error shows the address, because an address can hold userinfo.
        _ => Ok(()),
    }
}

impl GatewayConfig {
    // `.split("__")` maps a DOUBLE-underscore in a `GATEWAY_*` env var to struct nesting:
    // `GATEWAY_LIMITS__REDIS_URL` -> `limits.redis_url` (mirrors
    // `paigasus-iam::config::IamConfig::figment`'s exact rationale/split choice).
    //
    // SMA-986: the two removed key settings are left out of the `Env` layer and the file layer, so
    // a deployment that still sets them loads (`[upstream.anthropic]` denies unknown fields).
    // `main` warns about them with [`removed_key_vars`] and [`removed_key_settings`].
    #[must_use]
    pub fn figment() -> Figment {
        Figment::from(Serialized::defaults(Defaults::default()))
            .merge(WithoutRemovedKeys(Toml::file(CONFIG_FILE)))
            .merge(Env::prefixed("GATEWAY_").split("__").ignore(&REMOVED_KEY_PATHS))
    }

    // `figment::Error` is a large enum (~208B); allow the size lint narrowly rather than
    // reshape the public signature the brief specifies (`main` calls this directly).
    #[allow(clippy::result_large_err)]
    pub fn load() -> Result<Self, FigmentError> {
        Self::figment().extract()
    }

    /// The detector scan budget when `tool_policy.detectors.max_scan_bytes` is unset: the largest
    /// request cap of the routes in use. `responses.max_request_bytes` always counts, so the
    /// default does not drop when `[responses]` is off. `messages.max_request_bytes` counts only
    /// when `[messages]` is on, and `mcp.max_request_bytes` only when `[mcp]` is on.
    #[must_use]
    pub fn default_detector_scan_bytes(&self) -> usize {
        let mut n = self.max_request_bytes.max(self.responses.max_request_bytes);
        if self.messages.enabled {
            n = n.max(self.messages.max_request_bytes);
        }
        if self.mcp.enabled {
            n = n.max(self.mcp.max_request_bytes);
        }
        n
    }

    /// Boot-time validation beyond what serde/figment structurally enforce: every
    /// `*_timeout_secs` is non-zero, `max_request_bytes` is non-zero, the OpenAI API key is
    /// non-empty (an empty key is a misconfiguration — reject at boot rather than fail every
    /// request at runtime), and — D8 — an `iam.tls = loopback_insecure` opt-out is only valid
    /// when `iam.grpc_addr` is a loopback host (the introspect link otherwise carries raw
    /// caller-presented API keys in the clear). The mode `tls` accepts only an `https://`
    /// `iam.grpc_addr`, loopback included (SMA-1036).
    pub fn validate(&self) -> Result<Vec<String>, String> {
        for (name, secs) in [
            ("connect_timeout_secs", self.connect_timeout_secs),
            ("first_byte_timeout_secs", self.first_byte_timeout_secs),
            ("stream_idle_timeout_secs", self.stream_idle_timeout_secs),
        ] {
            if secs == 0 {
                return Err(format!("{name} must be at least 1 (0 disables the corresponding timeout)"));
            }
        }

        if self.max_request_bytes == 0 {
            return Err("max_request_bytes must be at least 1".to_string());
        }

        if self.max_response_bytes == 0 {
            return Err("max_response_bytes must be at least 1".to_string());
        }

        // Empty and padded are the same operator mistake, and both would otherwise reach
        // `std::fs::read`. Mirrors iam's rule on `authn.extra_ca_bundle_path`.
        if let Some(path) = self.upstream.openai.extra_ca_bundle_path.as_deref() {
            if path.trim().is_empty() {
                return Err("upstream.openai.extra_ca_bundle_path must not be empty (omit the key entirely to use the default trust store)".to_string());
            }
            if path != path.trim() {
                return Err(format!("upstream.openai.extra_ca_bundle_path has leading/trailing whitespace, which is never valid config: {path:?}"));
            }
        }

        validate_grpc_link("iam", "IAM", "raw API keys", &self.iam.grpc_addr, &self.iam.tls)?;

        // A same-PORT check, not exact-address-equality: an unequal-but-same-port pair (e.g.
        // `0.0.0.0:8088` metrics vs `127.0.0.1:8088` http) passes exact equality yet both
        // listeners still try to claim the same port and fail at bind time with `AddrInUse`.
        if let Some(addr) = self.metrics.addr
            && addr.port() == self.http_addr.port()
        {
            return Err("metrics.addr must use a different port than http_addr".to_string());
        }
        let grpc_warnings = self.validate_grpc_listener()?;

        if let Some(limits) = &self.limits {
            limits.validate()?;
        }
        self.tool_interception.validate()?;
        self.responses.validate()?;
        self.messages.validate()?;
        if let Some(anthropic) = &self.upstream.anthropic {
            anthropic.validate()?;
        }
        self.tool_policy.validate(&self.tool_interception)?;
        // SMA-856: the provider table is validated even when the detectors are off.
        self.tool_policy
            .detectors
            .validate_webhooks(self.tool_policy.detectors.max_scan_bytes.unwrap_or(self.default_detector_scan_bytes()))?;
        if let Some(tool_history) = &self.tool_history {
            tool_history.validate(&self.tool_interception)?;
        }
        // SMA-857: the judge table is validated even when the detectors are off.
        let history_ms = self.tool_history.as_ref().map_or(0, |h| u64::try_from(h.deadline().as_millis()).unwrap_or(u64::MAX));
        self.tool_policy.detectors.validate_judge(self.tool_policy.enabled, &self.tool_interception, history_ms)?;
        self.decision_log.validate(&self.tool_policy)?;
        if !IAM_CALL_TIMEOUT_MS_RANGE.contains(&self.iam.call_timeout_ms) {
            return Err(format!("iam.call_timeout_ms must be between 100 and 30000 (got {})", self.iam.call_timeout_ms));
        }
        // SMA-986 (C16): the gateway always calls IAM with its service credential (the model routes and the
        // policy fetches), so the file is required at all times. A blank or padded path is refused.
        match self.iam.service_credential_file.as_deref() {
            None => return Err("iam.service_credential_file is required (the path of the file that holds the gateway service credential)".to_string()),
            Some(p) if p.trim().is_empty() => return Err("iam.service_credential_file must not be empty".to_string()),
            Some(p) if p != p.trim() => return Err("iam.service_credential_file has leading or trailing whitespace, which is never valid config".to_string()),
            Some(_) => {}
        }
        // SMA-986: the HPKE private keys. The files are read at boot, not here.
        if self.model_credentials.private_key_files.is_empty() {
            return Err("model_credentials.private_key_files must list at least one key file".to_string());
        }
        for path in &self.model_credentials.private_key_files {
            if !path.is_absolute() {
                return Err(format!("model_credentials.private_key_files: {} is not an absolute path", path.display()));
            }
        }
        validate_private_targets(&self.models.private_target, "models.private_target")?;
        let mut warnings = grpc_warnings;
        if let Some(nats) = &self.iam_events.nats {
            if self.tool_policy.nats.is_some() {
                return Err("[iam_events.nats] and [tool_policy.nats] are both set: remove the deprecated [tool_policy.nats] table".to_string());
            }
            validate_events_nats(nats, "iam_events.nats")?;
        } else if self.tool_policy.nats.is_some() {
            warnings.push("[tool_policy.nats] is deprecated; use [iam_events.nats]".to_string());
        }
        // SMA-756: the MCP table is validated even when it is off (a typo in a CIDR must not wait for the switch).
        self.mcp.validate(&self.tool_policy)?;
        self.agents.validate(self.iam.service_credential_file.as_deref())?;
        // SMA-1122: a capture that writes nowhere must not start.
        match &self.usage.store {
            Some(UsageStoreConfig::Postgres(postgres)) => warnings.extend(postgres.validate()?),
            None if self.usage.enabled => return Err("usage.enabled = true requires [usage.store]".to_string()),
            None => {}
        }
        Ok(warnings)
    }

    /// SMA-1158: the checks of `grpc_addr` and `[grpc_tls]`. `Ok` holds the warnings. No text holds
    /// a configuration value.
    fn validate_grpc_listener(&self) -> Result<Vec<String>, String> {
        let Some(addr) = self.grpc_addr else {
            if self.grpc_tls.is_some() {
                return Err("[grpc_tls] needs grpc_addr".to_string());
            }
            // Owner decision 2026-12-31: a gateway that already writes usage must start after an upgrade.
            return Ok(if self.usage.enabled {
                vec![
                    "usage is on, but grpc_addr is not set: the gateway writes usage records and serves no usage reads, \
                     and the console shows no usage pages"
                        .to_string(),
                ]
            } else {
                Vec::new()
            });
        };
        // A same-PORT check, as for `metrics.addr`. The port 0 asks the system for a free port.
        let taken = |other: SocketAddr| addr.port() != 0 && addr.port() == other.port();
        if taken(self.http_addr) {
            return Err("grpc_addr must use a different port than http_addr".to_string());
        }
        if self.metrics.addr.is_some_and(taken) {
            return Err("grpc_addr must use a different port than metrics.addr".to_string());
        }
        if let Some(tls) = &self.grpc_tls {
            for (key, path) in [("cert_path", &tls.cert_path), ("key_path", &tls.key_path)] {
                // Never print the value: an operator can put the key itself here.
                if !path.is_absolute() {
                    return Err(format!("grpc_tls.{key} must be an absolute path"));
                }
            }
        }
        if !self.usage.enabled {
            return Ok(vec!["grpc_addr is set, but usage is off: the gateway does not open the port".to_string()]);
        }
        if self.grpc_tls.is_none() && !addr.ip().is_loopback() {
            return Ok(vec![
                "grpc_addr is not a loopback address and [grpc_tls] is not set: the port carries access tokens in plain text".to_string(),
            ]);
        }
        Ok(Vec::new())
    }

    /// SMA-986: the IAM events subscription. `[iam_events.nats]`, else the deprecated `[tool_policy.nats]`.
    #[must_use]
    pub fn iam_events_nats(&self) -> Option<&IamEventsNatsConfig> {
        self.iam_events.nats.as_ref().or(self.tool_policy.nats.as_ref())
    }

    /// SMA-756 § 5.8, P-6: the `(host, port)` of every dependency of the gateway that the config names: IAM, every NATS
    /// and Redis URL, the OpenAI and Anthropic base URLs, and the `tool_policy.detectors.judge` base URL. Webhook
    /// detector URLs are tenant egress and stay out. The MCP client refuses the addresses that these hosts resolve to,
    /// also when a `[[mcp.private_target]]` covers them. The list is sorted and holds no duplicate. A host is lower
    /// case, and an IPv6 literal has no brackets.
    ///
    /// SMA-1063: `agents.host.grpc_addr` is not in the list. A host of this list that does not resolve stops the boot,
    /// and the agent host must not stop the model and MCP routes (spec SMA-1038 § 7.5). The MCP and model clients refuse
    /// its address through a `DenyList`, which resolves the name in the background (SMA-1040).
    ///
    /// I4: every value is one URL, NATS included, because a comma is legal in a path, a query and a password. The
    /// gateway gives one `&str` to `async_nats::connect`, and async-nats 0.53 reads that as one server address. An
    /// entry with no scheme is read as `host:port` or a bare host; a bare host gets the default port of its service.
    ///
    /// # Errors
    ///
    /// An entry that gives no host (or no port) fails the boot, the same way a host that does not resolve does: the
    /// MCP clients could not refuse its addresses. The error names the config key and the position of the entry
    /// only, never the entry text.
    pub fn dependency_hosts(&self) -> Result<Vec<DependencyHost>, String> {
        self.dependency_hosts_except(&[], "[mcp] enabled = true", "the MCP clients")
    }

    /// SMA-986: the dependency hosts that the model clients refuse. The same list as
    /// [`GatewayConfig::dependency_hosts`], less the LLM APIs that the gateway calls itself
    /// (`upstream.openai.base_url`, `upstream.anthropic.base_url` and
    /// `tool_policy.detectors.judge.base_url`): a model route of an org may use the same vendor.
    ///
    /// # Errors
    ///
    /// As [`GatewayConfig::dependency_hosts`].
    pub fn model_dependency_hosts(&self) -> Result<Vec<DependencyHost>, String> {
        self.dependency_hosts_except(&MODEL_EGRESS_KEYS, "the model routes", "the model clients")
    }

    /// SMA-1040: the dependency hosts that the agent client refuses. The same list as
    /// [`GatewayConfig::dependency_hosts`], and the agent host. The names resolve in the background, so a name that
    /// does not resolve stops no start.
    ///
    /// # Errors
    ///
    /// As [`GatewayConfig::dependency_hosts`].
    pub fn agent_dependency_hosts(&self) -> Result<Vec<DependencyHost>, String> {
        let mut hosts = self.dependency_hosts_except(&[], "[agents] enabled = true", "the agent client")?;
        hosts.extend(self.agents.host_dependency());
        Ok(hosts)
    }

    /// The dependency hosts less the entries of `skip`. `when` and `who` name the feature and the
    /// clients in the error text.
    fn dependency_hosts_except(&self, skip: &[&str], when: &str, who: &str) -> Result<Vec<DependencyHost>, String> {
        let mut urls: Vec<(&str, String, Option<u16>)> = vec![
            ("iam.grpc_addr", self.iam.grpc_addr.clone(), None),
            ("upstream.openai.base_url", self.upstream.openai.base_url.clone(), None),
        ];
        if let Some(anthropic) = &self.upstream.anthropic {
            urls.push(("upstream.anthropic.base_url", anthropic.base_url.clone(), None));
        }
        if let Some(judge) = &self.tool_policy.detectors.judge {
            urls.push(("tool_policy.detectors.judge.base_url", judge.base_url.clone(), None));
        }
        let redis = Some(6379);
        let nats = Some(4222);
        if let Some(limits) = &self.limits {
            urls.extend(limits.redis_url.iter().map(|u| ("limits.redis_url", u.expose_secret().to_string(), redis)));
        }
        if let Some(history) = &self.tool_history {
            urls.extend(history.redis_url.iter().map(|u| ("tool_history.redis_url", u.expose_secret().to_string(), redis)));
        }
        let events_key = if self.iam_events.nats.is_some() { "iam_events.nats.url" } else { "tool_policy.nats.url" };
        urls.extend(self.iam_events_nats().iter().map(|n| (events_key, n.url.expose_secret().to_string(), nats)));
        urls.extend(self.decision_log.redis_url.iter().map(|u| ("decision_log.redis_url", u.expose_secret().to_string(), redis)));
        urls.extend(self.decision_log.nats.iter().map(|n| ("decision_log.nats.url", n.url.expose_secret().to_string(), nats)));
        urls.extend(self.decision_log.export.iter().map(|e| ("decision_log.export.url", e.url.expose_secret().to_string(), nats)));
        urls.retain(|(key, _, _)| !skip.contains(key));
        let mut out: Vec<DependencyHost> = Vec::new();
        for (key, value, default_port) in &urls {
            // The value text never goes into an error or a log: a URL can hold a credential, and no redaction can
            // find a part of it.
            let origin = format!("{key} (entry 1 of 1)");
            let (host, port) = url_host_port(value, *default_port).ok_or_else(|| format!("{when}: the dependency address {origin} has no host; {who} must refuse its addresses"))?;
            out.push(DependencyHost { host, port, origin });
        }
        out.sort_by(|a, b| (&a.host, a.port).cmp(&(&b.host, b.port)));
        out.dedup_by(|a, b| a.host == b.host && a.port == b.port);
        Ok(out)
    }
}

/// The LLM APIs that [`GatewayConfig::model_dependency_hosts`] leaves out.
const MODEL_EGRESS_KEYS: [&str; 3] = ["upstream.openai.base_url", "upstream.anthropic.base_url", "tool_policy.detectors.judge.base_url"];

/// One dependency host of [`GatewayConfig::dependency_hosts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyHost {
    /// The host, in lower case, with no brackets.
    pub host: String,
    pub port: u16,
    /// The config key and the position of the entry, for example `tool_policy.nats.url (entry 1 of 1)`. An error
    /// names a dependency by this text only: the host can come from a part of a URL that holds a credential.
    pub origin: String,
}

/// The placeholder scheme of a dependency entry that has none.
const NO_SCHEME: &str = "dependency";

/// The host and port of one dependency entry. A scheme that `reqwest::Url` has no default port for (`redis`, `nats`,
/// `tls`) gets the port of that service. An entry with no scheme is `host:port` or a bare host, and a bare host gets
/// `default_port`. `None` when the entry gives no host or no port.
fn url_host_port(raw: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    let raw = raw.trim();
    let url = if raw.contains("://") {
        reqwest::Url::parse(raw).ok()?
    } else {
        reqwest::Url::parse(&format!("{NO_SCHEME}://{raw}")).ok()?
    };
    let host = url.host_str()?.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = url.port().or_else(|| match url.scheme() {
        "redis" | "rediss" => Some(6379),
        "nats" | "tls" | "ws" | "wss" => Some(4222),
        NO_SCHEME => default_port,
        _ => url.port_or_known_default(),
    })?;
    Some((host, port))
}

const fn default_mcp_max_request_bytes() -> usize {
    1_048_576
}
const fn default_mcp_connect_timeout_ms() -> u64 {
    5_000
}
const fn default_mcp_json_timeout_ms() -> u64 {
    60_000
}
const fn default_mcp_sse_idle_timeout_ms() -> u64 {
    60_000
}
const fn default_mcp_sse_max_stream_secs() -> u64 {
    3_600
}
const fn default_mcp_max_response_bytes() -> usize {
    4_194_304
}
const fn default_mcp_max_event_bytes() -> usize {
    4_194_304
}
const fn default_mcp_max_streams_per_org() -> u32 {
    100
}
const fn default_mcp_max_streams_per_principal() -> u32 {
    10
}
const fn default_mcp_export_max_pages() -> u32 {
    20
}
const fn default_mcp_export_max_bytes() -> usize {
    4_194_304
}
const fn default_mcp_list_ttl_max_ms() -> u64 {
    60_000
}
/// The highest value of `mcp.list_ttl_max_ms`: one day.
const MCP_LIST_TTL_CEILING_MS: u64 = 86_400_000;

/// `[mcp]` (SMA-756 § 5.12): the MCP proxy. Off by default: with `enabled = false` the gateway behaves as before. A
/// misspelt key fails extraction. `enabled = true` needs `[tool_policy] enabled = true` with `source = { kind = "iam" }`,
/// because the server registry comes from IAM.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    pub enabled: bool,
    /// The cap of one MCP request body.
    pub max_request_bytes: usize,
    /// The time limit to open the connection to an MCP server.
    pub connect_timeout_ms: u64,
    /// The total time limit of a JSON answer.
    pub json_timeout_ms: u64,
    /// The longest time between two events of an SSE answer.
    pub sse_idle_timeout_ms: u64,
    /// The longest time of one SSE stream.
    pub sse_max_stream_secs: u64,
    /// The cap of a JSON answer, applied while the gateway reads the body.
    pub max_response_bytes: usize,
    /// The cap of one SSE event.
    pub max_event_bytes: usize,
    pub max_streams_per_org: u32,
    pub max_streams_per_principal: u32,
    /// The page cap of the export route.
    pub export_max_pages: u32,
    /// The byte cap of the export route.
    pub export_max_bytes: usize,
    /// A PEM bundle that is ADDED to the platform trust store (it does not replace it). For in-cluster `https` MCP servers
    /// with a private CA. Absent: the platform trust store only.
    pub extra_ca_bundle_path: Option<String>,
    /// TOML only (figment's environment provider cannot express an array of tables).
    pub private_target: Vec<PrivateTarget>,
    /// MCP protocol version 2026-07-28 (SMA-934 D13). `false` gives every request of that version the phase 1 answer.
    pub modern_enabled: bool,
    /// The highest `ttlMs` of a `tools/list` and a `server/discover` answer. 0 to 86400000.
    pub list_ttl_max_ms: u64,
}

impl Default for McpConfig {
    fn default() -> Self {
        McpConfig {
            enabled: false,
            max_request_bytes: default_mcp_max_request_bytes(),
            connect_timeout_ms: default_mcp_connect_timeout_ms(),
            json_timeout_ms: default_mcp_json_timeout_ms(),
            sse_idle_timeout_ms: default_mcp_sse_idle_timeout_ms(),
            sse_max_stream_secs: default_mcp_sse_max_stream_secs(),
            max_response_bytes: default_mcp_max_response_bytes(),
            max_event_bytes: default_mcp_max_event_bytes(),
            max_streams_per_org: default_mcp_max_streams_per_org(),
            max_streams_per_principal: default_mcp_max_streams_per_principal(),
            export_max_pages: default_mcp_export_max_pages(),
            export_max_bytes: default_mcp_export_max_bytes(),
            extra_ca_bundle_path: None,
            private_target: Vec::new(),
            modern_enabled: true,
            list_ttl_max_ms: default_mcp_list_ttl_max_ms(),
        }
    }
}

/// `[[mcp.private_target]]` (§ 5.8): the private address ranges that one org may reach.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateTarget {
    /// The org UUID. Any letter case parses to the same value.
    #[serde(deserialize_with = "deserialize_org_uuid", serialize_with = "serialize_org_uuid")]
    pub org: Uuid,
    /// `address/prefix` blocks with no host bit set, for example `10.20.0.0/16`.
    pub cidrs: Vec<String>,
}

fn deserialize_org_uuid<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Uuid, D::Error> {
    let s = String::deserialize(d)?;
    parse_org_uuid(&s).ok_or_else(|| serde::de::Error::custom("private_target.org must be a UUID in the 36-character hyphenated form"))
}

fn serialize_org_uuid<S: serde::Serializer>(org: &Uuid, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&org.hyphenated().to_string())
}

/// The rules of a `private_target` list: an org appears once, and each CIDR parses. `key` is the table
/// name, for the message.
fn validate_private_targets(targets: &[PrivateTarget], key: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    for t in targets {
        if !seen.insert(t.org) {
            return Err(format!("{key}: org {} appears twice (list all its cidrs in one entry)", t.org));
        }
        if t.cidrs.is_empty() {
            return Err(format!("{key}[{}].cidrs must not be empty", t.org));
        }
        for c in &t.cidrs {
            if let Err(e) = c.parse::<paigasus_net_guard::Cidr>() {
                return Err(format!("{key}[{}].cidrs: {c:?} is not valid: {e}", t.org));
            }
        }
    }
    Ok(())
}

impl McpConfig {
    /// Every rule of § 5.12. The numeric and CIDR rules hold also when `enabled = false`. The IAM source rule waits for `enabled`.
    ///
    /// # Errors
    /// A message that names the key of the first invalid value.
    pub fn validate(&self, tp: &ToolPolicyConfig) -> Result<(), String> {
        for (key, v) in [
            ("mcp.max_request_bytes", self.max_request_bytes as u64),
            ("mcp.connect_timeout_ms", self.connect_timeout_ms),
            ("mcp.json_timeout_ms", self.json_timeout_ms),
            ("mcp.sse_idle_timeout_ms", self.sse_idle_timeout_ms),
            ("mcp.sse_max_stream_secs", self.sse_max_stream_secs),
            ("mcp.max_response_bytes", self.max_response_bytes as u64),
            ("mcp.max_event_bytes", self.max_event_bytes as u64),
            ("mcp.max_streams_per_org", u64::from(self.max_streams_per_org)),
            ("mcp.max_streams_per_principal", u64::from(self.max_streams_per_principal)),
            ("mcp.export_max_pages", u64::from(self.export_max_pages)),
            ("mcp.export_max_bytes", self.export_max_bytes as u64),
        ] {
            if v == 0 {
                return Err(format!("{key} must be at least 1"));
            }
        }
        if self.list_ttl_max_ms > MCP_LIST_TTL_CEILING_MS {
            return Err(format!("mcp.list_ttl_max_ms must be at most {MCP_LIST_TTL_CEILING_MS}"));
        }
        if let Some(path) = self.extra_ca_bundle_path.as_deref() {
            if path.trim().is_empty() {
                return Err("mcp.extra_ca_bundle_path must not be empty (omit the key to use the platform trust store only)".to_string());
            }
            if path != path.trim() {
                return Err(format!("mcp.extra_ca_bundle_path has leading/trailing whitespace, which is never valid config: {path:?}"));
            }
        }
        validate_private_targets(&self.private_target, "mcp.private_target")?;
        if self.enabled && !(tp.enabled && matches!(tp.source, Some(PolicySourceConfig::Iam {}))) {
            return Err("mcp.enabled = true requires tool_policy.enabled = true with tool_policy.source kind = \"iam\" (the MCP server registry comes from IAM)".to_string());
        }
        Ok(())
    }
}

/// The upper limit of `agents.sse_max_stream_secs`: 7 days.
const MAX_AGENT_STREAM_SECS: u64 = 604_800;
/// The upper limit of `agents.keepalive_secs`. Some clients and proxies close a connection that is silent for
/// 60 s, and `fetch` of Node.js does so after 300 s. The gateway sees a closed client at a write.
const MAX_AGENT_KEEPALIVE_SECS: u64 = 55;

/// `[agents]` (SMA-1063, ADR-0034): the external agents. Off by default. A misspelt key fails extraction.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentsConfig {
    /// With `false`, the gateway opens no connection to the agent host.
    pub enabled: bool,
    /// The agent host, which holds the registry. Required with `enabled = true`.
    pub host: Option<AgentHostConfig>,
    /// Host names, addresses and CIDR ranges that no agent URL can use. Put the real addresses of the
    /// platform services here.
    pub denied_targets: Vec<String>,
    /// A PEM bundle that is ADDED to the platform trust store, for `https` agents with a private CA.
    pub extra_ca_bundle_path: Option<String>,
    /// The key of the thread id binding: a file with exactly 32 raw bytes. Required with `enabled = true`.
    /// Each replica needs the same key.
    pub thread_key_file: Option<PathBuf>,
    /// TOML only. The private address ranges that the agent URLs of one org can use.
    pub private_target: Vec<PrivateTarget>,
    /// The cap of one run input. A larger body gives 400 `agent-input-refused`.
    pub max_request_bytes: usize,
    /// The time limit to open the connection to an agent.
    pub connect_timeout_ms: u64,
    /// The time limit from the start of the call to the answer headers of the agent.
    pub first_byte_timeout_ms: u64,
    /// The longest time with no event of the agent. A comment of the agent is not an event.
    pub sse_idle_timeout_ms: u64,
    /// The gateway sends an SSE comment to the client after this time with no other frame.
    pub keepalive_secs: u64,
    /// The longest time of one run, from the start of the call.
    pub sse_max_stream_secs: u64,
    /// The cap of one event of an agent.
    pub max_event_bytes: usize,
    /// The cap of open runs of one organization, in one replica.
    pub max_streams_per_org: u32,
    /// The cap of open runs of one principal, in one replica.
    pub max_streams_per_principal: u32,
    /// The audit record of each call (SMA-1044).
    pub call_log: AgentCallLogConfig,
    /// The health probe and the detection probe of the agents (SMA-1047, SMA-1052).
    pub probe: AgentProbeConfig,
}

impl Default for AgentsConfig {
    fn default() -> Self {
        AgentsConfig {
            enabled: false,
            host: None,
            denied_targets: Vec::new(),
            extra_ca_bundle_path: None,
            thread_key_file: None,
            private_target: Vec::new(),
            max_request_bytes: 4_194_304,
            connect_timeout_ms: 5_000,
            first_byte_timeout_ms: 30_000,
            sse_idle_timeout_ms: 600_000,
            keepalive_secs: 15,
            sse_max_stream_secs: 3_600,
            max_event_bytes: 4_194_304,
            max_streams_per_org: 100,
            max_streams_per_principal: 10,
            call_log: AgentCallLogConfig::default(),
            probe: AgentProbeConfig::default(),
        }
    }
}

/// `[agents.probe]`: the health probe (SMA-1047) and the detection probe (SMA-1052) of the external agents. A
/// misspelt key fails extraction.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentProbeConfig {
    /// `false` stops the two probes.
    pub enabled: bool,
    /// The most health probes that are open at the same time in one replica.
    pub max_parallel: u32,
    /// The time limit of one health probe.
    pub timeout_ms: u64,
    /// `false` stops only the detection probe.
    pub detection: bool,
}

impl Default for AgentProbeConfig {
    fn default() -> Self {
        AgentProbeConfig {
            enabled: true,
            max_parallel: 16,
            timeout_ms: 5_000,
            detection: true,
        }
    }
}

impl AgentProbeConfig {
    /// The rules hold also with `enabled = false`.
    fn validate(&self) -> Result<(), String> {
        if !(1..=64).contains(&self.max_parallel) {
            return Err(format!("agents.probe.max_parallel must be between 1 and 64 (got {})", self.max_parallel));
        }
        if !(500..=30_000).contains(&self.timeout_ms) {
            return Err(format!("agents.probe.timeout_ms must be between 500 and 30000 (got {})", self.timeout_ms));
        }
        Ok(())
    }
}

/// `[agents.call_log]` (SMA-1044): the transport of the call records. Off by default. It has its own
/// connection values and reads nothing from `[decision_log]`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentCallLogConfig {
    pub enabled: bool,
    /// The URL can hold credentials: skipped on `Serialize`, redacted on `Debug`.
    #[serde(skip_serializing)]
    pub redis_url: Option<SecretString>,
    pub key_prefix: String,
    /// The backlog limit in Redis.
    pub stream_max_len: u64,
    /// The queue in the process.
    pub queue_capacity: usize,
    pub nats: Option<AgentCallNatsConfig>,
}

impl Default for AgentCallLogConfig {
    fn default() -> Self {
        AgentCallLogConfig {
            enabled: false,
            redis_url: None,
            key_prefix: "paigasus:gateway".to_string(),
            stream_max_len: 100_000,
            queue_capacity: 4096,
            nats: None,
        }
    }
}

/// `[agents.call_log.nats]`: the publisher connection of the call records. It has the keys of `[decision_log.nats]`.
pub type AgentCallNatsConfig = DecisionLogNatsConfig;

impl AgentCallLogConfig {
    fn validate(&self, agents_enabled: bool) -> Result<(), String> {
        if self.key_prefix.trim().is_empty() {
            return Err("agents.call_log.key_prefix must not be empty".to_string());
        }
        if self.key_prefix != self.key_prefix.trim() {
            return Err("agents.call_log.key_prefix must not start or end with a space".to_string());
        }
        if self.stream_max_len == 0 {
            return Err("agents.call_log.stream_max_len must be at least 1".to_string());
        }
        if self.queue_capacity == 0 {
            return Err("agents.call_log.queue_capacity must be at least 1".to_string());
        }
        if self.redis_url.as_ref().is_some_and(|u| u.expose_secret().trim().is_empty()) {
            return Err("agents.call_log.redis_url must not be empty".to_string());
        }
        if let Some(nats) = &self.nats {
            validate_nats_table(&nats.url, &nats.creds_file, &nats.ca_file, "agents.call_log.nats", "")?;
        }
        if !self.enabled {
            return Ok(());
        }
        if !agents_enabled {
            return Err("agents.call_log.enabled = true requires agents.enabled = true".to_string());
        }
        if self.redis_url.is_none() {
            return Err("agents.call_log.redis_url is required when agents.call_log.enabled = true (set GATEWAY_AGENTS__CALL_LOG__REDIS_URL)".to_string());
        }
        if self.nats.is_none() {
            return Err("agents.call_log.nats is required when agents.call_log.enabled = true".to_string());
        }
        Ok(())
    }

    /// The Redis and the NATS of the call records, for the refused addresses of the outbound clients.
    /// Empty with the log off. They are not a part of [`GatewayConfig::dependency_hosts`]: a name of that
    /// list that does not resolve stops the start.
    ///
    /// # Errors
    /// A URL with no host. The error names the config key only.
    pub fn dependencies(&self) -> Result<Vec<DependencyHost>, String> {
        if !self.enabled {
            return Ok(Vec::new());
        }
        let redis = self.redis_url.as_ref().map(|u| ("agents.call_log.redis_url", u, 6379));
        let nats = self.nats.as_ref().map(|n| ("agents.call_log.nats.url", &n.url, 4222));
        redis
            .into_iter()
            .chain(nats)
            .map(|(key, url, default_port)| {
                let (host, port) = url_host_port(url.expose_secret(), Some(default_port))
                    .ok_or_else(|| format!("agents.call_log.enabled = true: the dependency address {key} has no host; the outbound clients must refuse its addresses"))?;
                Ok(DependencyHost { host, port, origin: key.to_owned() })
            })
            .collect()
    }
}

/// `[agents.host]`: the gRPC link to the agent host. Its keys and rules are those of `[iam]`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHostConfig {
    pub grpc_addr: String,
    #[serde(default)]
    pub tls: IamTlsConfig,
    /// The time limit of one call, in milliseconds. Range 100 to 30000. The default is the load timeout
    /// of the route cache, because one load needs two IAM calls and a database read in the agent host.
    #[serde(default = "default_agent_host_call_timeout_ms")]
    pub call_timeout_ms: u64,
    /// The file with the credential for this link: an IAM API key of a service account that holds only the
    /// role `agent_gateway`, at Root. It is not `iam.service_credential_file`: the agent host sees this
    /// key, and the IAM key of the gateway can read the policies and the model routes of each org. The
    /// file is read for each call, so a rotation needs no restart.
    pub service_credential_file: String,
}

fn default_agent_host_call_timeout_ms() -> u64 {
    3000
}

impl AgentHostConfig {
    /// The host and the port of `grpc_addr`, for the name lookup.
    #[must_use]
    pub fn host_port(&self) -> Option<(String, u16)> {
        url_host_port(&self.grpc_addr, None)
    }

    fn validate(&self, iam_credential_file: Option<&str>) -> Result<(), String> {
        validate_grpc_link("agents.host", "the agent host", "the service credential", &self.grpc_addr, &self.tls)?;
        // The error does not show the address. `Uri` is the parser of the channel.
        let has_userinfo = |u: &axum::http::Uri| u.authority().is_some_and(|a| a.as_str().contains('@'));
        if !self.grpc_addr.parse::<axum::http::Uri>().is_ok_and(|u| u.scheme().is_some() && !has_userinfo(&u)) || self.host_port().is_none() {
            return Err("agents.host.grpc_addr must be a URL with a host and with no user info, for example https://agent-host.example:9096".to_string());
        }
        if !IAM_CALL_TIMEOUT_MS_RANGE.contains(&self.call_timeout_ms) {
            return Err(format!("agents.host.call_timeout_ms must be between 100 and 30000 (got {})", self.call_timeout_ms));
        }
        let file = self.service_credential_file.as_str();
        if file.trim().is_empty() || file != file.trim() {
            return Err("agents.host.service_credential_file must not be empty and must have no leading or trailing whitespace".to_string());
        }
        if iam_credential_file == Some(file) {
            return Err("agents.host.service_credential_file must not be iam.service_credential_file: the agent host needs a credential of its own (role agent_gateway)".to_string());
        }
        Ok(())
    }
}

/// An entry of `agents.denied_targets`: a CIDR range, an address, or a host name with no scheme and no port.
fn is_denied_target(entry: &str) -> bool {
    if entry.contains('/') {
        return entry.parse::<paigasus_net_guard::Cidr>().is_ok();
    }
    entry.parse::<std::net::IpAddr>().is_ok()
        || (entry.len() <= 253
            && entry
                .trim_end_matches('.')
                .split('.')
                .all(|l| (1..=63).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')))
}

impl AgentsConfig {
    /// The agent host as a dependency, when `[agents.host]` names one.
    #[must_use]
    pub fn host_dependency(&self) -> Option<DependencyHost> {
        let (host, port) = self.host.as_ref()?.host_port()?;
        Some(DependencyHost {
            host,
            port,
            origin: "agents.host.grpc_addr".to_owned(),
        })
    }

    /// The rules of the values hold also with `enabled = false`. `host` and `thread_key_file` are required
    /// only with `enabled = true`. The files are read at the start, not here.
    ///
    /// # Errors
    /// A message that names the key of the first wrong value.
    pub fn validate(&self, iam_credential_file: Option<&str>) -> Result<(), String> {
        self.call_log.validate(self.enabled)?;
        self.probe.validate()?;
        if let Some(host) = &self.host {
            host.validate(iam_credential_file)?;
        } else if self.enabled {
            return Err("agents.enabled = true requires [agents.host]".to_string());
        }
        match &self.thread_key_file {
            None if self.enabled => return Err("agents.enabled = true requires agents.thread_key_file".to_string()),
            Some(path) if !path.is_absolute() => return Err(format!("agents.thread_key_file: {} is not an absolute path", path.display())),
            _ => {}
        }
        for (key, value) in [
            ("agents.max_request_bytes", self.max_request_bytes as u64),
            ("agents.connect_timeout_ms", self.connect_timeout_ms),
            ("agents.first_byte_timeout_ms", self.first_byte_timeout_ms),
            ("agents.sse_idle_timeout_ms", self.sse_idle_timeout_ms),
            ("agents.keepalive_secs", self.keepalive_secs),
            ("agents.sse_max_stream_secs", self.sse_max_stream_secs),
            ("agents.max_event_bytes", self.max_event_bytes as u64),
            ("agents.max_streams_per_org", u64::from(self.max_streams_per_org)),
            ("agents.max_streams_per_principal", u64::from(self.max_streams_per_principal)),
        ] {
            if value == 0 {
                return Err(format!("{key} must be greater than 0"));
            }
        }
        // The gateway adds the values to a clock, so each one needs an upper limit.
        for (key, value, max) in [
            ("agents.sse_max_stream_secs", self.sse_max_stream_secs, MAX_AGENT_STREAM_SECS),
            ("agents.sse_idle_timeout_ms", self.sse_idle_timeout_ms, MAX_AGENT_STREAM_SECS * 1000),
            ("agents.keepalive_secs", self.keepalive_secs, MAX_AGENT_KEEPALIVE_SECS),
        ] {
            if value > max {
                return Err(format!("{key} must be {max} at most"));
            }
        }
        if let Some(entry) = self.denied_targets.iter().find(|e| !is_denied_target(e)) {
            return Err(format!("agents.denied_targets: {entry:?} is not a CIDR range, an address or a host name"));
        }
        if self.extra_ca_bundle_path.as_deref().is_some_and(|p| p.trim().is_empty() || p != p.trim()) {
            return Err("agents.extra_ca_bundle_path must not be empty and must have no leading or trailing whitespace".to_string());
        }
        validate_private_targets(&self.private_target, "agents.private_target")
    }
}

/// `[tool_policy]` (SMA-752 § 6.4). Off by default: with `enabled = false` the gateway behaves as
/// before. `GatewayConfig.tool_policy` is not in the `Defaults` layer. A misspelt key fails
/// extraction, so a typo can never leave a security control silently off.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolPolicyConfig {
    pub enabled: bool,
    /// D8: the mode of an org that has no `[[tool_policy.org]]` entry.
    pub default_mode: TenantModeConfig,
    /// D9, D34: the global value. Required when `enabled`.
    pub on_policy_unavailable: Option<OnUnavailableConfig>,
    pub refresh_secs: u64,
    pub max_stale_secs: u64,
    pub idle_evict_secs: u64,
    /// D31: the time limit of one policy load. It must be shorter than `tool_interception.decide_timeout_secs`.
    pub load_timeout_ms: u64,
    pub source: Option<PolicySourceConfig>,
    pub nats: Option<ToolPolicyNatsConfig>,
    /// TOML only (figment's environment provider cannot express an array of tables).
    pub org: Vec<OrgToolPolicyConfig>,
    /// SMA-855 § 6.10: the tool-call detectors. The table is optional.
    pub detectors: DetectorsConfig,
}

impl Default for ToolPolicyConfig {
    fn default() -> Self {
        ToolPolicyConfig {
            enabled: false,
            default_mode: TenantModeConfig::Off,
            on_policy_unavailable: None,
            refresh_secs: 30,
            max_stale_secs: 300,
            idle_evict_secs: 3600,
            load_timeout_ms: 1000,
            source: None,
            nats: None,
            org: Vec::new(),
            detectors: DetectorsConfig::default(),
        }
    }
}

/// D35: the time that the pipeline deadline leaves for the work it does not cover (the built-in
/// run, the Cedar `decide` of each call, the kernel host pass and the scheduler delay). The value
/// is provisional. The builder sets it from a measured p99. This is the only place that holds it.
pub const DETECTOR_MARGIN_MS: u64 = 250;

/// The smallest `tool_policy.detectors.max_scan_bytes` (§ 6.10).
const MIN_DETECTOR_SCAN_BYTES: usize = 65_536;

/// `[tool_policy.detectors]` (SMA-855 § 6.10, D23). The table is optional. A misspelt key fails
/// extraction.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DetectorsConfig {
    /// `false` builds no pipeline and runs no screen. That is fail open for a policy that reads
    /// detector output, so it is a switch for an incident.
    pub enabled: bool,
    /// An upper bound for the built-in and webhook stages of one run. The judge has its own
    /// `judge.timeout_ms` (SMA-857 D6).
    pub timeout_ms: u64,
    /// The text that one run scans. `None` (the default) uses `GatewayConfig::default_detector_scan_bytes`:
    /// the largest request cap of any route, so a request at the default caps is scanned in full
    /// (S12). There is no upper bound (R10).
    pub max_scan_bytes: Option<usize>,
    /// SMA-856: the webhook providers, one `[[tool_policy.detectors.webhook]]` table each.
    #[serde(default)]
    pub webhook: Vec<WebhookConfig>,
    /// SMA-857: the judge model. `None` (no table) means no judge.
    #[serde(default)]
    pub judge: Option<JudgeConfig>,
}

impl Default for DetectorsConfig {
    fn default() -> Self {
        DetectorsConfig {
            enabled: true,
            timeout_ms: 500,
            max_scan_bytes: None,
            webhook: Vec::new(),
            judge: None,
        }
    }
}

/// The orgs of a webhook provider as the config spells them: `"*"` (a shared provider) or a list of
/// org UUIDs. `All` is valid only as `"*"`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum WebhookOrgs {
    All(String),
    List(Vec<String>),
}

/// The severity of the finding that a failed provider gives (D16). The variants are in rising order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureSeverityConfig {
    Info,
    Low,
    Medium,
    High,
}

impl From<FailureSeverityConfig> for Severity {
    fn from(s: FailureSeverityConfig) -> Self {
        match s {
            FailureSeverityConfig::Info => Severity::Info,
            FailureSeverityConfig::Low => Severity::Low,
            FailureSeverityConfig::Medium => Severity::Medium,
            FailureSeverityConfig::High => Severity::High,
        }
    }
}

fn default_webhook_timeout_ms() -> u64 {
    300
}
fn default_webhook_max_request_bytes() -> usize {
    1_048_576
}
fn default_webhook_max_in_flight() -> usize {
    64
}
fn default_failure_severity() -> FailureSeverityConfig {
    FailureSeverityConfig::High
}

/// One `[[tool_policy.detectors.webhook]]` provider (SMA-856 § 6.2). `Serialize` and `Debug` are
/// written by hand: they print the name, the URL host, the count of orgs and the limits. They never
/// print the URL path, a secret env name, a secret or the CA path (A4).
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookConfig {
    /// `[a-z0-9_]{1,64}`, unique, not reserved.
    pub name: String,
    /// `https`, no userinfo, no query. `http` only for a loopback host.
    pub url: String,
    pub orgs: WebhookOrgs,
    /// The env var that holds the secret (the exact bytes are the key). Not `GATEWAY_*`.
    pub secret_env: String,
    /// The env var that holds the previous secret, for a rotation.
    #[serde(default)]
    pub previous_secret_env: Option<String>,
    #[serde(default = "default_webhook_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_failure_severity")]
    pub failure_severity: FailureSeverityConfig,
    /// The finding kinds that the provider may return.
    pub kinds: Vec<String>,
    #[serde(default = "default_webhook_max_request_bytes")]
    pub max_request_bytes: usize,
    #[serde(default = "default_webhook_max_in_flight")]
    pub max_in_flight: usize,
    /// `true` sends no request; every call of an opted-in tenant gets a `retired` failure (D27).
    /// Keep the secret env var set until you remove the entry. A retired provider still needs its
    /// secret at boot (D20).
    #[serde(default)]
    pub retired: bool,
    /// This ADDS to the trust store, it does not replace it. The client trusts the operating-system
    /// store and every certificate here. Roots only. Read once at boot. An unreadable, malformed or
    /// empty bundle is a hard boot failure.
    #[serde(default)]
    pub extra_ca_bundle_path: Option<String>,
}

impl WebhookConfig {
    fn host(&self) -> String {
        reqwest::Url::parse(&self.url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
    }

    /// The orgs of the provider. Meaningful after `validate`.
    #[must_use]
    pub fn org_scope(&self) -> OrgScope {
        match &self.orgs {
            WebhookOrgs::All(_) => OrgScope::All,
            WebhookOrgs::List(list) => OrgScope::Only(list.iter().filter_map(|s| parse_org_uuid(s)).collect()),
        }
    }

    /// The parsed URL.
    ///
    /// # Panics
    /// Panics when the URL does not parse, which `validate` refuses.
    #[must_use]
    pub fn parsed_url(&self) -> reqwest::Url {
        reqwest::Url::parse(&self.url).expect("validate accepted the URL")
    }

    /// The declared kinds as a set.
    #[must_use]
    pub fn kind_set(&self) -> BTreeSet<String> {
        self.kinds.iter().cloned().collect()
    }
}

impl fmt::Debug for WebhookConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let orgs = match &self.orgs {
            WebhookOrgs::All(_) => "*".to_string(),
            WebhookOrgs::List(l) => l.len().to_string(),
        };
        f.debug_struct("WebhookConfig")
            .field("name", &self.name)
            .field("host", &self.host())
            .field("orgs", &orgs)
            .field("timeout_ms", &self.timeout_ms)
            .field("max_request_bytes", &self.max_request_bytes)
            .field("max_in_flight", &self.max_in_flight)
            .field("retired", &self.retired)
            .finish_non_exhaustive()
    }
}

impl Serialize for WebhookConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        #[derive(Serialize)]
        #[serde(untagged)]
        enum OrgsDump {
            All(&'static str),
            Count(usize),
        }
        let orgs = match &self.orgs {
            WebhookOrgs::All(_) => OrgsDump::All("*"),
            WebhookOrgs::List(l) => OrgsDump::Count(l.len()),
        };
        let mut st = serializer.serialize_struct("WebhookConfig", 7)?;
        st.serialize_field("name", &self.name)?;
        st.serialize_field("host", &self.host())?;
        st.serialize_field("orgs", &orgs)?;
        st.serialize_field("timeout_ms", &self.timeout_ms)?;
        st.serialize_field("max_request_bytes", &self.max_request_bytes)?;
        st.serialize_field("max_in_flight", &self.max_in_flight)?;
        st.serialize_field("retired", &self.retired)?;
        st.end()
    }
}

/// Who pays for the judge tokens (SMA-857 D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgeBilling {
    Tenant,
    Operator,
}

fn default_judge_timeout_ms() -> u64 {
    1250
}
fn default_judge_min_severity() -> FailureSeverityConfig {
    FailureSeverityConfig::Low
}
fn default_judge_max_severity() -> FailureSeverityConfig {
    FailureSeverityConfig::Medium
}
fn default_judge_billing() -> JudgeBilling {
    JudgeBilling::Tenant
}
/// The default of `[tool_policy.detectors.judge] max_message_bytes`.
pub const DEFAULT_JUDGE_MAX_MESSAGE_BYTES: usize = 16_384;

fn default_judge_max_message_bytes() -> usize {
    DEFAULT_JUDGE_MAX_MESSAGE_BYTES
}
fn default_judge_max_argument_bytes() -> usize {
    65_536
}
fn default_judge_max_output_tokens() -> u32 {
    512
}
fn default_judge_max_concurrency() -> usize {
    4
}
fn default_judge_max_in_flight() -> usize {
    64
}
fn default_judge_response_format() -> bool {
    true
}
fn default_judge_cache_entries() -> usize {
    10_000
}
fn default_judge_cache_ttl_secs() -> u64 {
    600
}

/// The smallest and the largest `judge.max_message_bytes`.
const MIN_JUDGE_MESSAGE_BYTES: usize = 8192;
const MAX_JUDGE_MESSAGE_BYTES: usize = 1_048_576;

/// The smallest and the largest `judge.max_argument_bytes`.
const MIN_JUDGE_ARGUMENT_BYTES: usize = 1024;
const MAX_JUDGE_ARGUMENT_BYTES: usize = 1_048_576;

/// `[tool_policy.detectors.judge]` (SMA-857 § 6.1). `Serialize` and `Debug` are written by hand:
/// they print the URL host, the model, the key env name, the limits and the count of always tools.
/// They never print a key, the URL path or the CA path (A4). The key itself is not in this
/// struct: `load_judge_key` reads it from the env var that `api_key_env` names.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgeConfig {
    /// An OpenAI-compatible base URL. `https`, or `http` for a loopback host.
    pub base_url: String,
    pub model: String,
    /// The env var that holds the API key. Not `GATEWAY_*`.
    pub api_key_env: String,
    #[serde(default = "default_judge_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_failure_severity")]
    pub failure_severity: FailureSeverityConfig,
    #[serde(default = "default_judge_min_severity")]
    pub min_severity: FailureSeverityConfig,
    #[serde(default = "default_judge_max_severity")]
    pub max_severity: FailureSeverityConfig,
    /// Exact, case-sensitive tool names that always go to the judge.
    #[serde(default)]
    pub always_tools: Vec<String>,
    #[serde(default = "default_judge_billing")]
    pub billing: JudgeBilling,
    #[serde(default = "default_judge_max_message_bytes")]
    pub max_message_bytes: usize,
    /// A call with larger arguments does not go to the model: it gets `detector_error` version
    /// `too_large` at the failure severity. The gateway never cuts the arguments.
    #[serde(default = "default_judge_max_argument_bytes")]
    pub max_argument_bytes: usize,
    #[serde(default = "default_judge_max_output_tokens")]
    pub max_output_tokens: u32,
    #[serde(default)]
    pub temperature: f64,
    /// Sent only when set.
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// `false` sends no schema, for an endpoint that refuses it.
    #[serde(default = "default_judge_response_format")]
    pub response_format: bool,
    #[serde(default = "default_judge_max_concurrency")]
    pub max_concurrency: usize,
    #[serde(default = "default_judge_max_in_flight")]
    pub max_in_flight: usize,
    #[serde(default)]
    pub use_env_proxy: bool,
    /// `0` turns the cache off.
    #[serde(default = "default_judge_cache_entries")]
    pub cache_entries: usize,
    #[serde(default = "default_judge_cache_ttl_secs")]
    pub cache_ttl_secs: u64,
    /// This ADDS to the trust store, it does not replace it. Roots only. Read once at boot.
    #[serde(default)]
    pub extra_ca_bundle_path: Option<String>,
}

impl JudgeConfig {
    fn host(&self) -> String {
        reqwest::Url::parse(&self.base_url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
    }

    /// The parsed base URL.
    ///
    /// # Panics
    /// Panics when the URL does not parse, which `validate` refuses.
    #[must_use]
    pub fn parsed_url(&self) -> reqwest::Url {
        reqwest::Url::parse(&self.base_url).expect("validate accepted the URL")
    }

    /// The always tools as a set.
    #[must_use]
    pub fn always_tool_set(&self) -> BTreeSet<String> {
        self.always_tools.iter().cloned().collect()
    }

    /// Every rule of the judge table except the time budget (that rule needs the other tables).
    fn validate(&self) -> Result<(), String> {
        const J: &str = "tool_policy.detectors.judge";
        match reqwest::Url::parse(&self.base_url) {
            Err(_) => return Err(format!("{J}.base_url must be an absolute URL")),
            Ok(u) => {
                let scheme_ok = u.scheme() == "https" || (u.scheme() == "http" && is_loopback_host(u.as_str()));
                if !scheme_ok || u.host_str().is_none() {
                    return Err(format!("{J}.base_url must use https (http is accepted only for a loopback host)"));
                }
                if !u.username().is_empty() || u.password().is_some() {
                    return Err(format!("{J}.base_url must not hold user information"));
                }
                if u.query().is_some() || u.fragment().is_some() {
                    return Err(format!("{J}.base_url must not hold a query or a fragment"));
                }
            }
        }
        if self.model.trim().is_empty() || self.model != self.model.trim() {
            return Err(format!("{J}.model must not be empty and must have no leading or trailing whitespace"));
        }
        if !is_secret_env_name(&self.api_key_env) {
            return Err(format!("{J}.api_key_env must match [A-Z][A-Z0-9_]{{0,127}} and must not start with GATEWAY_"));
        }
        if self.timeout_ms == 0 {
            return Err(format!("{J}.timeout_ms must be at least 1"));
        }
        if self.min_severity > self.max_severity {
            return Err(format!("{J}.min_severity must not be higher than {J}.max_severity"));
        }
        let mut seen = HashSet::new();
        for t in &self.always_tools {
            if !is_judge_tool_name(t) {
                return Err(format!("{J}.always_tools holds {t:?}, which does not match [A-Za-z0-9_.-]{{1,128}}"));
            }
            if !seen.insert(t.as_str()) {
                return Err(format!("{J}.always_tools holds {t:?} more than once"));
            }
        }
        if !(MIN_JUDGE_MESSAGE_BYTES..=MAX_JUDGE_MESSAGE_BYTES).contains(&self.max_message_bytes) {
            return Err(format!(
                "{J}.max_message_bytes must be from {MIN_JUDGE_MESSAGE_BYTES} to {MAX_JUDGE_MESSAGE_BYTES}; got {}",
                self.max_message_bytes
            ));
        }
        if !(MIN_JUDGE_ARGUMENT_BYTES..=MAX_JUDGE_ARGUMENT_BYTES).contains(&self.max_argument_bytes) {
            return Err(format!(
                "{J}.max_argument_bytes must be from {MIN_JUDGE_ARGUMENT_BYTES} to {MAX_JUDGE_ARGUMENT_BYTES}; got {}",
                self.max_argument_bytes
            ));
        }
        if self.max_output_tokens == 0 {
            return Err(format!("{J}.max_output_tokens must be at least 1"));
        }
        if !self.temperature.is_finite() || !(0.0..=2.0).contains(&self.temperature) {
            return Err(format!("{J}.temperature must be from 0 to 2; got {}", self.temperature));
        }
        if self.reasoning_effort.as_deref().is_some_and(|r| r.trim().is_empty() || r != r.trim()) {
            return Err(format!(
                "{J}.reasoning_effort must not be empty and must have no leading or trailing whitespace (omit the key to send none)"
            ));
        }
        if self.max_concurrency == 0 {
            return Err(format!("{J}.max_concurrency must be at least 1"));
        }
        if self.max_in_flight == 0 || self.max_in_flight > 1024 {
            return Err(format!("{J}.max_in_flight must be from 1 to 1024; got {}", self.max_in_flight));
        }
        if self.cache_ttl_secs == 0 {
            return Err(format!("{J}.cache_ttl_secs must be at least 1"));
        }
        if let Some(path) = self.extra_ca_bundle_path.as_deref() {
            if path.trim().is_empty() {
                return Err(format!("{J}.extra_ca_bundle_path must not be empty (omit the key to use the default trust store)"));
            }
            if path != path.trim() {
                return Err(format!("{J}.extra_ca_bundle_path has leading or trailing whitespace, which is never valid config"));
            }
        }
        Ok(())
    }
}

/// `[A-Za-z0-9_.-]{1,128}`: the tool-name rule of the tool catalog.
fn is_judge_tool_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

impl fmt::Debug for JudgeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JudgeConfig")
            .field("host", &self.host())
            .field("model", &self.model)
            .field("api_key_env", &self.api_key_env)
            .field("timeout_ms", &self.timeout_ms)
            .field("billing", &self.billing)
            .field("always_tools", &self.always_tools.len())
            .field("max_in_flight", &self.max_in_flight)
            .field("cache_entries", &self.cache_entries)
            .finish_non_exhaustive()
    }
}

impl Serialize for JudgeConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("JudgeConfig", 8)?;
        st.serialize_field("host", &self.host())?;
        st.serialize_field("model", &self.model)?;
        st.serialize_field("api_key_env", &self.api_key_env)?;
        st.serialize_field("timeout_ms", &self.timeout_ms)?;
        st.serialize_field("billing", &self.billing)?;
        st.serialize_field("always_tools", &self.always_tools.len())?;
        st.serialize_field("max_in_flight", &self.max_in_flight)?;
        st.serialize_field("cache_entries", &self.cache_entries)?;
        st.end()
    }
}

/// SMA-857: reads the judge key from the env var that `judge.api_key_env` names. `None` with no
/// judge table or with the detectors off (no read). An error names the key and the env var, and
/// never holds the value.
pub fn load_judge_key(config: &GatewayConfig, env: &dyn EnvReader) -> Result<Option<SecretString>, String> {
    let d = &config.tool_policy.detectors;
    let Some(judge) = d.judge.as_ref().filter(|_| d.enabled) else {
        return Ok(None);
    };
    let at = "tool_policy.detectors.judge.api_key_env";
    let var = judge.api_key_env.as_str();
    let Some(value) = env.var(var) else {
        return Err(format!("{at}: the environment variable {var} is not set (or is not valid UTF-8)"));
    };
    if value.trim().is_empty() {
        return Err(format!("{at}: the environment variable {var} is empty"));
    }
    if value != value.trim() {
        return Err(format!("{at}: the environment variable {var} has leading or trailing whitespace"));
    }
    Ok(Some(SecretString::from(value)))
}

/// The most providers (D18).
const MAX_WEBHOOK_PROVIDERS: usize = 8;
/// The shortest webhook secret in bytes (D20).
const MIN_WEBHOOK_SECRET_BYTES: usize = 32;

fn is_snake_ident(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// D20: `[A-Z][A-Z0-9_]{0,127}`, not starting with `GATEWAY_`.
fn is_secret_env_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_uppercase()) && s.len() <= 128 && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') && !s.starts_with("GATEWAY_")
}

impl DetectorsConfig {
    /// SMA-856 § 6.2: every rule of the provider table. Each message names the provider and the
    /// field. `max_scan_bytes` is the effective scan budget.
    pub fn validate_webhooks(&self, max_scan_bytes: usize) -> Result<(), String> {
        const P: &str = "tool_policy.detectors";
        if self.webhook.len() > MAX_WEBHOOK_PROVIDERS {
            return Err(format!("{P}.webhook has {} providers, at most {MAX_WEBHOOK_PROVIDERS} are allowed", self.webhook.len()));
        }
        let timeout_max = self.timeout_ms.saturating_sub(50);
        let mut names = HashSet::new();
        let mut urls = HashSet::new();
        for (i, w) in self.webhook.iter().enumerate() {
            if !is_snake_ident(&w.name, 64) {
                return Err(format!("{P}.webhook[{i}].name must match [a-z0-9_]{{1,64}}; got {:?}", w.name));
            }
            if BUILT_IN_NAMES.contains(&w.name.as_str()) || ["judge", "webhook", "other"].contains(&w.name.as_str()) {
                return Err(format!("{P}.webhook[{i}].name {:?} is a reserved detector name", w.name));
            }
            if !names.insert(w.name.as_str()) {
                return Err(format!("{P}.webhook[{i}].name {:?} is already used by an earlier provider", w.name));
            }
            let at = format!("{P}.webhook[{}]", w.name);
            match reqwest::Url::parse(&w.url) {
                Err(_) => return Err(format!("{at}.url must be an absolute URL")),
                Ok(u) => {
                    let scheme_ok = u.scheme() == "https" || (u.scheme() == "http" && is_loopback_host(u.as_str()));
                    if !scheme_ok || u.host_str().is_none() {
                        return Err(format!("{at}.url must use https (http is accepted only for a loopback host)"));
                    }
                    if !u.username().is_empty() || u.password().is_some() {
                        return Err(format!("{at}.url must not hold user information"));
                    }
                    if u.query().is_some() {
                        return Err(format!("{at}.url must not hold a query"));
                    }
                    if u.fragment().is_some() {
                        return Err(format!("{at}.url must not hold a fragment"));
                    }
                    if !urls.insert(u.as_str().to_owned()) {
                        return Err(format!("{at}.url is already used by an earlier provider"));
                    }
                }
            }
            match &w.orgs {
                WebhookOrgs::All(s) if s == "*" => {}
                WebhookOrgs::All(_) => return Err(format!("{at}.orgs must be \"*\" or a list of org UUIDs")),
                WebhookOrgs::List(l) if l.is_empty() => return Err(format!("{at}.orgs must not be empty")),
                WebhookOrgs::List(l) => {
                    if let Some(bad) = l.iter().find(|s| parse_org_uuid(s).is_none()) {
                        return Err(format!("{at}.orgs holds {bad:?}, which is not an org UUID in the 36-character form"));
                    }
                }
            }
            if !is_secret_env_name(&w.secret_env) {
                return Err(format!("{at}.secret_env must match [A-Z][A-Z0-9_]{{0,127}} and must not start with GATEWAY_"));
            }
            if w.previous_secret_env.as_deref().is_some_and(|n| !is_secret_env_name(n)) {
                return Err(format!("{at}.previous_secret_env must match [A-Z][A-Z0-9_]{{0,127}} and must not start with GATEWAY_"));
            }
            if w.timeout_ms == 0 || w.timeout_ms > timeout_max {
                return Err(format!("{at}.timeout_ms must be from 1 to {timeout_max} ({P}.timeout_ms minus 50); got {}", w.timeout_ms));
            }
            if w.kinds.is_empty() || w.kinds.len() > 16 {
                return Err(format!("{at}.kinds must hold 1 to 16 kinds; got {}", w.kinds.len()));
            }
            let mut seen = HashSet::new();
            for k in &w.kinds {
                if !is_snake_ident(k, 64) {
                    return Err(format!("{at}.kinds holds {k:?}, which does not match [a-z0-9_]{{1,64}}"));
                }
                if FINDING_KINDS.contains(&k.as_str()) {
                    return Err(format!("{at}.kinds holds {k:?}, which is a reserved finding kind"));
                }
                if !seen.insert(k.as_str()) {
                    return Err(format!("{at}.kinds holds {k:?} more than once"));
                }
            }
            if w.max_request_bytes == 0 || w.max_request_bytes > max_scan_bytes {
                return Err(format!("{at}.max_request_bytes must be from 1 to {max_scan_bytes} ({P}.max_scan_bytes); got {}", w.max_request_bytes));
            }
            if w.max_in_flight == 0 || w.max_in_flight > 1024 {
                return Err(format!("{at}.max_in_flight must be from 1 to 1024; got {}", w.max_in_flight));
            }
            if let Some(path) = w.extra_ca_bundle_path.as_deref() {
                if path.trim().is_empty() {
                    return Err(format!("{at}.extra_ca_bundle_path must not be empty (omit the key to use the default trust store)"));
                }
                if path != path.trim() {
                    return Err(format!("{at}.extra_ca_bundle_path has leading or trailing whitespace, which is never valid config"));
                }
            }
        }
        Ok(())
    }
}

/// The config paths of the removed vendor key variables (SMA-986), as the `Env` layer names them.
const REMOVED_KEY_PATHS: [&str; 2] = ["upstream.openai.api_key", "upstream.anthropic.api_key"];

/// The config file of the gateway.
const CONFIG_FILE: &str = "gateway.toml";

/// A provider with the removed key settings ([`REMOVED_KEY_PATHS`]) taken out of its data
/// (SMA-986). The value is dropped and never read.
struct WithoutRemovedKeys<P>(P);

impl<P: figment::Provider> figment::Provider for WithoutRemovedKeys<P> {
    fn metadata(&self) -> figment::Metadata {
        self.0.metadata()
    }

    fn data(&self) -> Result<figment::value::Map<figment::Profile, figment::value::Dict>, FigmentError> {
        let mut data = self.0.data()?;
        for dict in data.values_mut() {
            strip_removed_keys(dict);
        }
        Ok(data)
    }

    fn profile(&self) -> Option<figment::Profile> {
        self.0.profile()
    }
}

/// Remove the removed key settings from `dict`. Returns the path of each setting it removed.
fn strip_removed_keys(dict: &mut figment::value::Dict) -> Vec<&'static str> {
    let mut removed = Vec::new();
    if let Some(figment::value::Value::Dict(_, upstream)) = dict.get_mut("upstream") {
        for (table, path) in [("openai", REMOVED_KEY_PATHS[0]), ("anthropic", REMOVED_KEY_PATHS[1])] {
            if let Some(figment::value::Value::Dict(_, t)) = upstream.get_mut(table)
                && t.remove("api_key").is_some()
            {
                removed.push(path);
            }
        }
    }
    removed
}

/// The removed key settings that `gateway.toml` holds (SMA-986). The gateway ignores them and
/// `main` logs a warning for each. A file that cannot be read gives none (the load reports it).
#[must_use]
pub fn removed_key_settings() -> Vec<&'static str> {
    use figment::Provider;
    let Ok(data) = Toml::file(CONFIG_FILE).data() else {
        return Vec::new();
    };
    // A file that is not nested has one profile.
    data.into_values().flat_map(|mut dict| strip_removed_keys(&mut dict)).collect()
}

/// The removed vendor key variables (SMA-986). The gateway ignores them: vendor keys come from IAM.
pub const REMOVED_KEY_VARS: [&str; 2] = ["GATEWAY_UPSTREAM__OPENAI__API_KEY", "GATEWAY_UPSTREAM__ANTHROPIC__API_KEY"];

/// The removed vendor key variables that `env` sets. `main` logs a warning for each. The value is
/// never read into a log or an error.
pub fn removed_key_vars(env: &dyn EnvReader) -> Vec<&'static str> {
    REMOVED_KEY_VARS.into_iter().filter(|name| env.var(name).is_some()).collect()
}

/// Reads environment variables. Tests inject a map, so they need no `set_var`.
pub trait EnvReader {
    fn var(&self, name: &str) -> Option<String>;
}

/// The process environment.
pub struct ProcessEnv;

impl EnvReader for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

impl EnvReader for HashMap<String, String> {
    fn var(&self, name: &str) -> Option<String> {
        self.get(name).cloned()
    }
}

/// The secrets of one provider. `Debug` prints no value.
pub struct ProviderSecrets {
    pub current: SecretString,
    pub previous: Option<SecretString>,
}

impl fmt::Debug for ProviderSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderSecrets").field("previous", &self.previous.is_some()).finish_non_exhaustive()
    }
}

/// D20: reads and checks the secret of each provider. An error names the provider, the field and the
/// env var, and never holds the value.
pub fn load_webhook_secrets(config: &GatewayConfig, env: &dyn EnvReader) -> Result<BTreeMap<String, ProviderSecrets>, String> {
    let read = |provider: &str, field: &str, var: &str| -> Result<SecretString, String> {
        let at = format!("tool_policy.detectors.webhook[{provider}].{field}");
        let Some(value) = env.var(var) else {
            return Err(format!("{at}: the environment variable {var} is not set (or is not valid UTF-8)"));
        };
        if value.len() < MIN_WEBHOOK_SECRET_BYTES {
            return Err(format!("{at}: the environment variable {var} must hold at least {MIN_WEBHOOK_SECRET_BYTES} bytes"));
        }
        if value != value.trim() {
            return Err(format!("{at}: the environment variable {var} has leading or trailing whitespace"));
        }
        Ok(SecretString::from(value))
    };
    let mut out = BTreeMap::new();
    for w in &config.tool_policy.detectors.webhook {
        let current = read(&w.name, "secret_env", &w.secret_env)?;
        let previous = w.previous_secret_env.as_deref().map(|v| read(&w.name, "previous_secret_env", v)).transpose()?;
        out.insert(w.name.clone(), ProviderSecrets { current, previous });
    }
    Ok(out)
}

/// What the gateway reads at run time from `[tool_policy.detectors]` (built by
/// `ToolPolicyConfig::detector_settings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectorSettings {
    pub enabled: bool,
    pub timeout: Duration,
    pub max_scan_bytes: usize,
    /// `DETECTOR_MARGIN_MS` as a `Duration`.
    pub margin: Duration,
}

/// The tenant mode as the config spells it (D8). D33: there is no `floor_mode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantModeConfig {
    #[default]
    Off,
    LogOnly,
    Enforce,
}

/// `on_policy_unavailable` as the config spells it (D9, D34).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OnUnavailableConfig {
    Open,
    Closed,
}

/// Where the policy text comes from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum PolicySourceConfig {
    /// A directory of policy files.
    File { dir: String },
    /// SMA-775: the compiled sets and the tenant settings from paigasus-iam over gRPC. It needs
    /// `iam.service_credential_file`, and it refuses `[[tool_policy.org]]` entries (IAM holds the
    /// mode and the fail mode of each org).
    Iam {},
}

/// `[iam_events.nats]`: the subscription for the invalidation events of IAM. The deprecated
/// `[tool_policy.nats]` table has the same keys.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IamEventsNatsConfig {
    /// The URL can hold credentials, so it is skipped on `Serialize`, and `SecretString` redacts it on `Debug` (the `limits.redis_url` pattern).
    #[serde(skip_serializing)]
    pub url: SecretString,
    pub creds_file: Option<String>,
    pub ca_file: Option<String>,
}

/// The old name of [`IamEventsNatsConfig`], from the time that only the tool policy used the subscription.
pub type ToolPolicyNatsConfig = IamEventsNatsConfig;

/// The rules of one NATS subscription table. `key` is the table name, for the message.
fn validate_events_nats(nats: &IamEventsNatsConfig, key: &str) -> Result<(), String> {
    let hint = format!(" (omit the [{key}] table to run without invalidation events)");
    validate_nats_table(&nats.url, &nats.creds_file, &nats.ca_file, key, &hint)
}

/// The rules of one NATS connection table. `empty_url_hint` follows the message for an empty URL.
fn validate_nats_table(url: &SecretString, creds_file: &Option<String>, ca_file: &Option<String>, key: &str, empty_url_hint: &str) -> Result<(), String> {
    if url.expose_secret().trim().is_empty() {
        return Err(format!("{key}.url must not be empty{empty_url_hint}"));
    }
    for (field, v) in [("creds_file", creds_file), ("ca_file", ca_file)] {
        if v.as_deref().is_some_and(|p| p.trim().is_empty()) {
            return Err(format!("{key}.{field} must not be empty (omit the key to use none)"));
        }
    }
    // async-nats 0.53: `add_root_certificates` implies `require_tls(true)`, so a CA file
    // with a plain `nats://` url fails at every connect. Refuse it at boot.
    if ca_file.is_some() {
        let url = url.expose_secret().trim();
        let scheme_is_tls = url.split_once("://").is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("tls"));
        if !scheme_is_tls {
            return Err(format!(
                "{key}.ca_file requires a tls:// url — async-nats 0.53 makes a named CA file imply require_tls(true), so a plain nats:// broker would fail to connect; remove ca_file or use a tls:// url"
            ));
        }
    }
    Ok(())
}

/// `[decision_log]` (SMA-755 § 5.12). Off by default: with `enabled = false` the gateway only writes the tracing line.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DecisionLogConfig {
    pub enabled: bool,
    /// The URL can hold credentials: skipped on `Serialize`, redacted on `Debug` (the `limits.redis_url` pattern).
    #[serde(skip_serializing)]
    pub redis_url: Option<SecretString>,
    pub key_prefix: String,
    pub stream_max_len: u64,
    pub queue_capacity: usize,
    /// The HMAC key of the argument digest, at least 32 bytes. Never serialized.
    #[serde(skip_serializing)]
    pub digest_key: Option<SecretString>,
    pub digest_key_id: String,
    pub nats: Option<DecisionLogNatsConfig>,
    /// SMA-802: the read side for the tenant export route. Absent: the route is off. It does not need
    /// `enabled = true`, because it reads the stream through a NATS consumer and never writes.
    pub export: Option<DecisionExportConfig>,
}

impl Default for DecisionLogConfig {
    fn default() -> Self {
        DecisionLogConfig {
            enabled: false,
            redis_url: None,
            key_prefix: "paigasus:gateway".to_string(),
            stream_max_len: 100_000,
            queue_capacity: 4096,
            digest_key: None,
            digest_key_id: String::new(),
            nats: None,
            export: None,
        }
    }
}

/// `[decision_log.export]` (SMA-802 section 5.8): the connection and the limits of the tenant export route.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionExportConfig {
    /// The URL can hold credentials: skipped on `Serialize`, redacted on `Debug` (the `limits.redis_url` pattern).
    #[serde(skip_serializing)]
    pub url: SecretString,
    /// The `gateway-decision-exporter` creds.
    pub creds_file: String,
    /// A PEM bundle that REPLACES the system trust store (absent: the native system roots).
    pub ca_file: Option<String>,
    /// The cap of events for one export, 1 to `MAX_ROUTE_MAX_EVENTS` (64 000). The default is `DEFAULT_ROUTE_MAX_EVENTS` (64 000).
    #[serde(default = "default_export_max_events")]
    pub max_events: usize,
    /// The longest time range of one export, in days, 1 to 30.
    #[serde(default = "default_export_max_range_days")]
    pub max_range_days: u32,
    /// The number of exports that run at the same time, 1 to `MAX_EXPORT_CONCURRENT` (32).
    #[serde(default = "default_export_max_concurrent")]
    pub max_concurrent: usize,
    /// The time limit of one export, in seconds, 1 to `MAX_EXPORT_TIMEOUT_SECS` (3600).
    #[serde(default = "default_export_timeout_secs")]
    pub timeout_secs: u64,
}

/// The most exports that can run at the same time in one replica. Each export uses one NATS consumer,
/// and the `js-consumer` limit is 32 (`ops/nats/permissions.md`), so a larger value cannot fit. The
/// bound also keeps the value below `Semaphore::MAX_PERMITS`, which would panic.
const MAX_EXPORT_CONCURRENT: usize = 32;
/// The longest time limit of one export, in seconds. An unbounded value could overflow `Instant::now() + timeout`.
const MAX_EXPORT_TIMEOUT_SECS: u64 = 3600;

const fn default_export_max_events() -> usize {
    DEFAULT_ROUTE_MAX_EVENTS
}
const fn default_export_max_range_days() -> u32 {
    30
}
const fn default_export_max_concurrent() -> usize {
    2
}
const fn default_export_timeout_secs() -> u64 {
    60
}

impl DecisionExportConfig {
    fn validate(&self) -> Result<(), String> {
        if self.url.expose_secret().trim().is_empty() {
            return Err("decision_log.export.url must not be empty (omit the [decision_log.export] table to turn the export off)".to_string());
        }
        if self.creds_file.trim().is_empty() {
            return Err("decision_log.export.creds_file must not be empty".to_string());
        }
        if self.ca_file.as_deref().is_some_and(|p| p.trim().is_empty()) {
            return Err("decision_log.export.ca_file must not be empty (omit the key to use the system roots)".to_string());
        }
        // async-nats 0.53: `add_root_certificates` implies `require_tls(true)`, so a CA file with a plain
        // `nats://` url fails at every connect. Refuse it at boot, as `[tool_policy.nats]` does.
        if self.ca_file.is_some() {
            let url = self.url.expose_secret().trim();
            let scheme_is_tls = url.split_once("://").is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("tls"));
            if !scheme_is_tls {
                return Err("decision_log.export.ca_file requires a tls:// url — async-nats 0.53 makes a named CA file imply require_tls(true), so a plain nats:// broker would fail to connect; remove ca_file or use a tls:// url".to_string());
            }
        }
        if !(1..=MAX_ROUTE_MAX_EVENTS).contains(&self.max_events) {
            return Err(format!("decision_log.export.max_events must be from 1 to {MAX_ROUTE_MAX_EVENTS}, got {}", self.max_events));
        }
        if !(1..=30).contains(&self.max_range_days) {
            return Err(format!("decision_log.export.max_range_days must be from 1 to 30, got {}", self.max_range_days));
        }
        if !(1..=MAX_EXPORT_CONCURRENT).contains(&self.max_concurrent) {
            return Err(format!("decision_log.export.max_concurrent must be from 1 to {MAX_EXPORT_CONCURRENT}, got {}", self.max_concurrent));
        }
        if !(1..=MAX_EXPORT_TIMEOUT_SECS).contains(&self.timeout_secs) {
            return Err(format!("decision_log.export.timeout_secs must be from 1 to {MAX_EXPORT_TIMEOUT_SECS}, got {}", self.timeout_secs));
        }
        Ok(())
    }
}

/// `[decision_log.nats]` and `[agents.call_log.nats]`: the relay's publisher connection of a log lane. The key names match `[tool_policy.nats]` (P-21).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionLogNatsConfig {
    #[serde(skip_serializing)]
    pub url: SecretString,
    pub creds_file: Option<String>,
    /// A PEM bundle that REPLACES the system trust store: async-nats loads the native system roots only when no CA
    /// file is set. Absent: the native system roots. The export CLI flag `--ca` behaves the same way.
    pub ca_file: Option<String>,
}

fn is_blank(secret: &Option<SecretString>) -> bool {
    secret.as_ref().is_none_or(|s| s.expose_secret().trim().is_empty())
}

impl DecisionLogConfig {
    /// # Errors
    /// A message that names the key of the first invalid value.
    pub fn validate(&self, tp: &ToolPolicyConfig) -> Result<(), String> {
        if self.key_prefix.trim().is_empty() {
            return Err("decision_log.key_prefix must not be empty".to_string());
        }
        if self.key_prefix != self.key_prefix.trim() {
            return Err(format!("decision_log.key_prefix has leading/trailing whitespace, which is never valid config: {:?}", self.key_prefix));
        }
        if self.stream_max_len == 0 {
            return Err("decision_log.stream_max_len must be at least 1".to_string());
        }
        if self.queue_capacity == 0 {
            return Err("decision_log.queue_capacity must be at least 1".to_string());
        }
        if let Some(nats) = &self.nats {
            if nats.url.expose_secret().trim().is_empty() {
                return Err("decision_log.nats.url must not be empty (omit the [decision_log.nats] table to run without it)".to_string());
            }
            for (key, v) in [("decision_log.nats.creds_file", &nats.creds_file), ("decision_log.nats.ca_file", &nats.ca_file)] {
                if v.as_deref().is_some_and(|p| p.trim().is_empty()) {
                    return Err(format!("{key} must not be empty (omit the key to use none)"));
                }
            }
        }
        if let Some(export) = &self.export {
            export.validate()?;
        }
        if let Some(key) = &self.digest_key
            && let Err(e) = DigestKey::new(self.digest_key_id.clone(), SecretString::from(key.expose_secret().to_owned()))
        {
            return Err(format!("decision_log.digest_key: {e}"));
        }
        if !self.enabled {
            return Ok(());
        }
        if !tp.enabled {
            return Err("decision_log.enabled = true requires tool_policy.enabled = true: the log records tool-policy decisions".to_string());
        }
        if is_blank(&self.redis_url) {
            return Err("decision_log.redis_url is required when decision_log.enabled = true (set GATEWAY_DECISION_LOG__REDIS_URL)".to_string());
        }
        if is_blank(&self.digest_key) {
            return Err("decision_log.digest_key is required when decision_log.enabled = true (at least 32 bytes)".to_string());
        }
        if self.digest_key_id.trim().is_empty() {
            return Err("decision_log.digest_key_id is required when decision_log.enabled = true".to_string());
        }
        if self.nats.is_none() {
            return Err("decision_log.nats is required when decision_log.enabled = true: without it events wait in Redis until the backlog cap drops them".to_string());
        }
        Ok(())
    }

    /// The digest key, when a valid one is configured.
    #[must_use]
    pub fn digest_key(&self) -> Option<DigestKey> {
        let key = self.digest_key.as_ref()?;
        DigestKey::new(self.digest_key_id.clone(), SecretString::from(key.expose_secret().to_owned())).ok()
    }
}

/// One `[[tool_policy.org]]` entry (D7, D34).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OrgToolPolicyConfig {
    /// The org UUID in the 36-character form (the `domain::parse_org_uuid` rule).
    pub id: String,
    pub mode: TenantModeConfig,
    #[serde(default)]
    pub on_policy_unavailable: Option<OnUnavailableConfig>,
    /// SMA-856 D9: the webhook providers that this org opts in to. Used only when the policy source
    /// is not IAM (with IAM, the org settings in IAM hold the opt-in list).
    #[serde(default)]
    pub webhooks: Vec<String>,
    /// SMA-857 D5: `true` opts this org in to the judge. Used only when the policy source is not
    /// IAM (with IAM, the org settings in IAM hold the opt-in).
    #[serde(default)]
    pub judge: bool,
}

impl From<TenantModeConfig> for TenantMode {
    fn from(m: TenantModeConfig) -> Self {
        match m {
            TenantModeConfig::Off => TenantMode::Off,
            TenantModeConfig::LogOnly => TenantMode::LogOnly,
            TenantModeConfig::Enforce => TenantMode::Enforce,
        }
    }
}

impl From<OnUnavailableConfig> for OnUnavailable {
    fn from(o: OnUnavailableConfig) -> Self {
        match o {
            OnUnavailableConfig::Open => OnUnavailable::Open,
            OnUnavailableConfig::Closed => OnUnavailable::Closed,
        }
    }
}

/// The upper bound of every `tool_policy.*_secs` value: one day.
const MAX_TOOL_POLICY_SECS: u64 = 86_400;

impl ToolPolicyConfig {
    /// Every rule of spec § 6.4. Each message names the key. All rules are checked even when
    /// `enabled = false`, except the three "required when enabled" rules and the D31 cross-table
    /// rule (`load_timeout_ms` against `tool_interception.decide_timeout_secs`).
    pub fn validate(&self, ti: &ToolInterceptionConfig) -> Result<(), String> {
        for (key, v) in [
            ("tool_policy.refresh_secs", self.refresh_secs),
            ("tool_policy.max_stale_secs", self.max_stale_secs),
            ("tool_policy.idle_evict_secs", self.idle_evict_secs),
        ] {
            if v == 0 {
                return Err(format!("{key} must be at least 1"));
            }
            if v > MAX_TOOL_POLICY_SECS {
                return Err(format!("{key} must be at most {MAX_TOOL_POLICY_SECS} (one day); got {v}"));
            }
        }
        if self.load_timeout_ms == 0 {
            return Err("tool_policy.load_timeout_ms must be at least 1".to_string());
        }
        if self.load_timeout_ms > MAX_TOOL_POLICY_SECS * 1000 {
            return Err(format!(
                "tool_policy.load_timeout_ms must be at most {} (one day); got {}",
                MAX_TOOL_POLICY_SECS * 1000,
                self.load_timeout_ms
            ));
        }
        if self.max_stale_secs < self.refresh_secs {
            return Err(format!(
                "tool_policy.max_stale_secs ({}) must not be less than tool_policy.refresh_secs ({})",
                self.max_stale_secs, self.refresh_secs
            ));
        }
        // D31: a load that can outlast the decider's time limit would turn a slow source into a decider timeout.
        // Checked only when enabled: a disabled table must not refuse a `[tool_interception]` that is valid alone.
        if self.enabled && self.load_timeout_ms >= ti.decide_timeout_secs.saturating_mul(1000) {
            return Err(format!(
                "tool_policy.load_timeout_ms ({}) must be less than tool_interception.decide_timeout_secs ({}) in milliseconds",
                self.load_timeout_ms, ti.decide_timeout_secs
            ));
        }
        self.detectors.validate(self.enabled, ti)?;
        let mut seen = HashSet::new();
        for (i, entry) in self.org.iter().enumerate() {
            let Some(id) = parse_org_uuid(&entry.id) else {
                return Err(format!("tool_policy.org[{i}].id must be one organization UUID in the 36-character form; got {:?}", entry.id));
            };
            if !seen.insert(id) {
                return Err(format!("tool_policy.org[{i}].id {:?} names an org that an earlier [[tool_policy.org]] entry already lists", entry.id));
            }
            if entry.judge && self.detectors.judge.is_none() {
                return Err(format!("tool_policy.org[{i}].judge = true needs a [tool_policy.detectors.judge] table"));
            }
            for name in &entry.webhooks {
                let Some(provider) = self.detectors.webhook.iter().find(|w| &w.name == name) else {
                    return Err(format!(
                        "tool_policy.org[{i}].webhooks names {name:?}, which is not a registered [[tool_policy.detectors.webhook]] provider"
                    ));
                };
                if !provider.org_scope().permits(id) {
                    return Err(format!("tool_policy.org[{i}].webhooks names {name:?}, but the orgs of webhook[{name}] do not hold org {:?}", entry.id));
                }
            }
        }
        // SMA-775: with the IAM source, IAM holds the mode and the fail mode of each org. An entry
        // here would look as if it applied, so it is refused.
        if matches!(self.source, Some(PolicySourceConfig::Iam {})) && !self.org.is_empty() {
            return Err("[[tool_policy.org]] entries are not allowed with tool_policy.source kind = \"iam\": IAM holds the mode and the fail mode of each org (remove the entries)".to_string());
        }
        if let Some(nats) = &self.nats {
            validate_events_nats(nats, "tool_policy.nats")?;
        }
        if self.enabled {
            if self.on_policy_unavailable.is_none() {
                return Err("tool_policy.on_policy_unavailable is required when tool_policy.enabled = true (\"open\" or \"closed\")".to_string());
            }
            if !ti.enabled {
                return Err("tool_policy.enabled = true requires tool_interception.enabled = true".to_string());
            }
            match &self.source {
                None => return Err("tool_policy.enabled = true requires tool_policy.source (for example kind = \"file\")".to_string()),
                Some(PolicySourceConfig::File { dir }) if dir.trim().is_empty() => return Err("tool_policy.source.dir must not be empty".to_string()),
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// SMA-856 D9: the opt-in list of each org in the TOML, sorted and unique. An org with an empty
    /// list has no entry. Meaningful only after `validate` returned `Ok`.
    #[must_use]
    pub fn org_webhooks(&self) -> HashMap<Uuid, Arc<[String]>> {
        let mut out = HashMap::new();
        for entry in &self.org {
            let Some(id) = parse_org_uuid(&entry.id) else { continue };
            let names: BTreeSet<&String> = entry.webhooks.iter().collect();
            if !names.is_empty() {
                out.insert(id, names.into_iter().cloned().collect::<Arc<[String]>>());
            }
        }
        out
    }

    /// SMA-857 D5: the orgs of the TOML that opted in to the judge. Meaningful only after `validate`.
    #[must_use]
    pub fn org_judge(&self) -> HashSet<Uuid> {
        self.org.iter().filter(|e| e.judge).filter_map(|e| parse_org_uuid(&e.id)).collect()
    }

    /// The runtime view of `[tool_policy.detectors]`. Meaningful only after `validate` returned `Ok`.
    #[must_use]
    pub fn detector_settings(&self, default_scan_bytes: usize) -> DetectorSettings {
        DetectorSettings {
            enabled: self.detectors.enabled,
            timeout: Duration::from_millis(self.detectors.timeout_ms),
            max_scan_bytes: self.detectors.max_scan_bytes.unwrap_or(default_scan_bytes),
            margin: Duration::from_millis(DETECTOR_MARGIN_MS),
        }
    }

    /// The runtime view: durations, the per-org map keyed by the parsed `Uuid`, and the defaults.
    /// The values are meaningful only after `validate` returned `Ok`.
    ///
    /// # Panics
    /// Panics on an org id that is not a valid UUID, which `validate` refuses. A silent drop would
    /// give that org the default mode, so the precondition is enforced loudly instead.
    #[must_use]
    pub fn settings(&self) -> ToolPolicySettings {
        ToolPolicySettings {
            enabled: self.enabled,
            default_mode: self.default_mode.into(),
            // When the key is unset, `validate` has already refused `enabled = true`. Closed is the fail-safe value.
            on_policy_unavailable: self.on_policy_unavailable.map_or(OnUnavailable::Closed, Into::into),
            refresh: Duration::from_secs(self.refresh_secs),
            max_stale: Duration::from_secs(self.max_stale_secs),
            idle_evict: Duration::from_secs(self.idle_evict_secs),
            load_timeout: Duration::from_millis(self.load_timeout_ms),
            orgs: self
                .org
                .iter()
                .map(|e| {
                    let id = parse_org_uuid(&e.id).expect("ToolPolicyConfig::settings needs a config that passed validate: tool_policy.org id is not a valid UUID");
                    (id, (e.mode.into(), e.on_policy_unavailable.map(OnUnavailable::from)))
                })
                .collect(),
            // Only the IAM source returns the tenant settings. The file source has none.
            settings_from_source: matches!(self.source, Some(PolicySourceConfig::Iam {})),
        }
    }
}

impl DetectorsConfig {
    /// SMA-857: the judge table rules, and the D6 time budget. `history_ms` is
    /// `tool_history.deadline` in ms, or 0 without `[tool_history]`. The budget holds only when
    /// `[tool_policy]` is enabled, as the D35 margin rule does.
    pub fn validate_judge(&self, tool_policy_enabled: bool, ti: &ToolInterceptionConfig, history_ms: u64) -> Result<(), String> {
        let Some(judge) = &self.judge else { return Ok(()) };
        judge.validate()?;
        let decide_ms = ti.decide_timeout_secs.saturating_mul(1000);
        let need = 2u64
            .saturating_mul(self.timeout_ms.saturating_add(judge.timeout_ms))
            .saturating_add(history_ms)
            .saturating_add(DETECTOR_MARGIN_MS);
        if tool_policy_enabled && need > decide_ms {
            return Err(format!(
                "2 x (tool_policy.detectors.timeout_ms ({}) + tool_policy.detectors.judge.timeout_ms ({})) + tool_history.deadline ({history_ms} ms, 0 without [tool_history]) + {DETECTOR_MARGIN_MS} ms margin = {need} ms must not exceed tool_interception.decide_timeout_secs ({}) in milliseconds",
                self.timeout_ms, judge.timeout_ms, ti.decide_timeout_secs
            ));
        }
        Ok(())
    }

    /// The rules of spec § 6.10. Each message names the key. The D35 margin rule holds only when
    /// `[tool_policy]` is enabled, so a disabled table never refuses a valid `[tool_interception]`.
    fn validate(&self, tool_policy_enabled: bool, ti: &ToolInterceptionConfig) -> Result<(), String> {
        if self.timeout_ms == 0 {
            return Err("tool_policy.detectors.timeout_ms must be at least 1".to_string());
        }
        if let Some(n) = self.max_scan_bytes
            && n < MIN_DETECTOR_SCAN_BYTES
        {
            return Err(format!("tool_policy.detectors.max_scan_bytes must be at least {MIN_DETECTOR_SCAN_BYTES}; got {n}"));
        }
        let decide_ms = ti.decide_timeout_secs.saturating_mul(1000);
        if tool_policy_enabled && self.timeout_ms.saturating_add(DETECTOR_MARGIN_MS) > decide_ms {
            return Err(format!(
                "tool_policy.detectors.timeout_ms ({}) plus the {DETECTOR_MARGIN_MS} ms margin must not exceed tool_interception.decide_timeout_secs ({}) in milliseconds",
                self.timeout_ms, ti.decide_timeout_secs
            ));
        }
        Ok(())
    }
}

/// What the gateway reads at run time from `[tool_policy]` (built once by `ToolPolicyConfig::settings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPolicySettings {
    pub enabled: bool,
    pub default_mode: TenantMode,
    /// The global `on_policy_unavailable` (D34).
    pub on_policy_unavailable: OnUnavailable,
    pub refresh: Duration,
    pub max_stale: Duration,
    pub idle_evict: Duration,
    pub load_timeout: Duration,
    /// Per org: the mode and the optional `on_policy_unavailable` override.
    pub orgs: HashMap<Uuid, (TenantMode, Option<OnUnavailable>)>,
    /// The source returns the tenant mode and fail mode (the IAM source). The request side then
    /// takes them from the cache, and `default_mode` and `orgs` do not apply to an org scope.
    pub settings_from_source: bool,
}

impl ToolPolicySettings {
    /// The tenant mode and the effective `on_policy_unavailable` of an org (D7, D34).
    #[must_use]
    pub fn tenant(&self, org: Uuid) -> (TenantMode, OnUnavailable) {
        match self.orgs.get(&org) {
            Some((mode, over)) => (*mode, over.unwrap_or(self.on_policy_unavailable)),
            None => (self.default_mode, self.on_policy_unavailable),
        }
    }
}

#[cfg(test)]
// `figment::Jail::expect_with` fixes its closure's `Err` type to `figment::Error`
// (~208B) — not something callers control, so the size lint is allowed here, scoped
// to this test module's Jail-based tests, rather than reshaped away.
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;

    /// A config that validates: the OpenAI key, the model key file and (SMA-986) the IAM service credential file.
    fn valid_toml() -> &'static str {
        r#"
            [upstream.openai]

            [model_credentials]
            private_key_files = ["/run/secrets/model-key-1"]

            [iam]
            service_credential_file = "/run/secrets/gateway-iam-key"
        "#
    }

    /// The same, with no `[iam]` table: the test adds its own.
    fn no_iam_toml() -> &'static str {
        r#"
            [upstream.openai]

            [model_credentials]
            private_key_files = ["/run/secrets/model-key-1"]
        "#
    }

    // --- `is_loopback_host` direct unit tests (D8 hardening) ---------------------------------
    // A prefix match like `starts_with("127.")` is trivially bypassable by a crafted,
    // DNS-resolvable hostname; these lock in the IP-parse-based classification.

    #[test]
    fn is_loopback_host_rejects_crafted_hostnames() {
        // `127.evil.com` / `127.0.0.1.attacker...` defeat a naive `starts_with("127.")`;
        // `localhost.evil.com` defeats a naive `starts_with("localhost")` — all are ordinary
        // DNS names resolvable to arbitrary addresses, so none is loopback.
        assert!(!is_loopback_host("https://127.evil.com:9090"));
        assert!(!is_loopback_host("https://127.0.0.1.attacker.example.com:9090"));
        assert!(!is_loopback_host("https://localhost.evil.com:9090"));
        assert!(!is_loopback_host("https://iam.internal.example.com:9090"));
    }

    // The host comes from the URI authority only. A loopback address in the PATH, after a
    // second `://`, is not the host: the channel connects to the authority.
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
        // Any address in 127.0.0.0/8 is loopback (that's what `Ipv4Addr::is_loopback` gives).
        assert!(is_loopback_host("http://127.0.0.5:9090"));
        assert!(is_loopback_host("http://localhost:9090"));
        // IPv6 loopback literal — bracket stripping must yield `::1` (not `[::1]`) so the
        // `Ipv6Addr` parse succeeds.
        assert!(is_loopback_host("http://[::1]:9090"));
        // A bare host with no scheme and no port still classifies correctly.
        assert!(is_loopback_host("127.0.0.1"));
    }

    // --- SMA-1158: `grpc_addr` and `[grpc_tls]` --------------------------------------------------

    /// The warnings or the refusal of [`valid_toml`] with `top` before its tables (a top-level key
    /// must come first) and `tables` after them.
    fn grpc_boot(top: &str, tables: &str) -> Result<Vec<String>, String> {
        tp_load(&format!("{top}\n{}\n{tables}", valid_toml()))?.validate()
    }

    const USAGE_ON: &str = "[usage]\nenabled = true\n[usage.store]\nkind = \"postgres\"\ndatabase_url = \"postgres://u:p@127.0.0.1/usage\"\n";
    const NO_ADDRESS: &str = "usage is on, but grpc_addr is not set: the gateway writes usage records and serves no usage reads, and the console shows no usage pages";
    const NO_USAGE: &str = "grpc_addr is set, but usage is off: the gateway does not open the port";
    const PLAIN_TEXT: &str = "grpc_addr is not a loopback address and [grpc_tls] is not set: the port carries access tokens in plain text";
    const TLS: &str = "[grpc_tls]\ncert_path = \"/tls.crt\"\nkey_path = \"/tls.key\"\n";

    fn grpc_warnings(warnings: &[String]) -> Vec<&str> {
        warnings.iter().map(String::as_str).filter(|w| w.contains("grpc_addr")).collect()
    }

    #[test]
    fn the_grpc_listener_has_no_default() {
        let cfg = tp_load(valid_toml()).expect("loads");
        assert!(cfg.grpc_addr.is_none() && cfg.grpc_tls.is_none());
        assert!(grpc_warnings(&cfg.validate().unwrap()).is_empty());
    }

    #[test]
    fn usage_without_a_grpc_address_is_a_warning() {
        assert_eq!(grpc_warnings(&grpc_boot("", USAGE_ON).expect("the gateway starts")), [NO_ADDRESS]);
    }

    #[test]
    fn a_grpc_address_with_usage_off_is_a_warning() {
        assert_eq!(grpc_warnings(&grpc_boot("grpc_addr = \"0.0.0.0:8089\"", "").expect("boots")), [NO_USAGE]);
    }

    #[test]
    fn plain_text_off_loopback_is_a_warning() {
        for (addr, tls, warns) in [
            ("0.0.0.0:8089", "", true),
            ("10.0.0.7:8089", "", true),
            ("127.0.0.1:8089", "", false),
            ("[::1]:8089", "", false),
            ("0.0.0.0:8089", TLS, false),
        ] {
            let warnings = grpc_boot(&format!("grpc_addr = \"{addr}\""), &format!("{USAGE_ON}{tls}")).expect(addr);
            assert_eq!(grpc_warnings(&warnings), if warns { vec![PLAIN_TEXT] } else { Vec::new() }, "{addr}");
        }
    }

    #[test]
    fn grpc_tls_needs_a_grpc_address() {
        for tables in [TLS.to_owned(), format!("{USAGE_ON}{TLS}")] {
            assert_eq!(grpc_boot("", &tables).unwrap_err(), "[grpc_tls] needs grpc_addr");
        }
    }

    #[test]
    fn the_grpc_port_is_not_another_port_of_the_gateway() {
        for (top, tables, want) in [
            ("grpc_addr = \"0.0.0.0:8088\"", "", Some("grpc_addr must use a different port than http_addr")),
            (
                "grpc_addr = \"127.0.0.1:9464\"",
                "[metrics]\naddr = \"0.0.0.0:9464\"\n",
                Some("grpc_addr must use a different port than metrics.addr"),
            ),
            ("http_addr = \"127.0.0.1:0\"\ngrpc_addr = \"127.0.0.1:0\"", "", None),
        ] {
            let got = grpc_boot(top, tables);
            match want {
                Some(want) => assert_eq!(got.unwrap_err(), want),
                None => assert!(got.is_ok(), "{top}: {got:?}"),
            }
        }
    }

    #[test]
    fn a_grpc_tls_path_must_be_absolute() {
        for (cert, key, bad) in [("tls.crt", "/tls.key", "cert_path"), ("", "/tls.key", "cert_path"), ("/tls.crt", "tls.key", "key_path")] {
            let tables = format!("[grpc_tls]\ncert_path = \"{cert}\"\nkey_path = \"{key}\"\n");
            let err = grpc_boot("grpc_addr = \"127.0.0.1:8089\"", &tables).unwrap_err();
            assert_eq!(err, format!("grpc_tls.{bad} must be an absolute path"));
        }
    }

    #[test]
    fn the_environment_sets_the_grpc_listener() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_GRPC_ADDR", "127.0.0.1:8089");
            jail.set_env("GATEWAY_GRPC_TLS__CERT_PATH", "/etc/paigasus/gateway-grpc-tls/tls.crt");
            jail.set_env("GATEWAY_GRPC_TLS__KEY_PATH", "/etc/paigasus/gateway-grpc-tls/tls.key");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert_eq!(cfg.grpc_addr, Some("127.0.0.1:8089".parse().unwrap()));
            let tls = cfg.grpc_tls.expect("a table");
            assert_eq!(tls.cert_path, std::path::Path::new("/etc/paigasus/gateway-grpc-tls/tls.crt"));
            assert_eq!(tls.key_path, std::path::Path::new("/etc/paigasus/gateway-grpc-tls/tls.key"));
            Ok(())
        });
    }

    /// SMA-1158: a wrong value at a key of the listener is an operator mistake, and the value can be a
    /// secret (the database URL, a key in PEM form). No load error, boot error, warning or log holds it.
    #[test]
    fn no_value_of_a_grpc_key_is_in_a_boot_text() {
        let url = format!("postgres://usage:{CANARY}@{CANARY_HOST}/usage");
        let (logs, _capture) = paigasus_logging::test_support::capture_logs();
        let env: [(&str, &str); 11] = [
            ("GATEWAY_GRPC_ADDR", &url),
            ("GATEWAY_GRPC_ADDR", "73313370000"),
            ("GATEWAY_GRPC_TLS", &url),
            ("GATEWAY_GRPC_TLS", "73313370000"),
            ("GATEWAY_GRPC_TLS__CERT_PATH", &url),
            ("GATEWAY_GRPC_TLS__KEY_PATH", &url),
            ("GATEWAY_GRPC_TLS__CERT_PATH", "73313370000"),
            ("GATEWAY_GRPC_TLS__KEY_PATH", "73313370000"),
            ("GATEWAY_GRPC_TLS__CERT_PATH", "[\"S3cretCanary\"]"),
            ("GATEWAY_GRPC_TLS__UNKNOWN", &url),
            ("GATEWAY_GRPC_TLS", "{cert_path=\"S3cretCanary\"}"),
        ];
        let toml = [
            format!("grpc_addr = \"{url}\""),
            "grpc_addr = 73313370000".to_owned(),
            format!("grpc_addr = [\"{url}\"]"),
            format!("grpc_tls = \"{url}\""),
            "grpc_tls = 73313370000".to_owned(),
            format!("[grpc_tls]\ncert_path = \"{url}\"\nkey_path = \"{url}\""),
            format!("[grpc_tls]\ncert_path = [\"{url}\"]\nkey_path = 73313370000"),
            format!("[grpc_tls]\ncert_path = \"/a\"\nkey_path = \"/b\"\nother = \"{url}\""),
        ];
        let cases = env
            .iter()
            .map(|(name, value)| (String::new(), Some((*name, (*value).to_owned()))))
            .chain(toml.iter().map(|t| (t.clone(), None)));
        let mut refused = 0;
        for (text, env) in cases {
            figment::Jail::expect_with(|jail| {
                let file = if text.starts_with('[') {
                    format!("{}\n{text}", valid_toml())
                } else {
                    format!("{text}\n{}", valid_toml())
                };
                jail.create_file("gateway.toml", &file)?;
                if let Some((name, value)) = &env {
                    jail.set_env(name, value);
                }
                let outcome = match GatewayConfig::load() {
                    Ok(cfg) => match cfg.validate() {
                        Ok(warnings) => warnings.join("\n"),
                        Err(err) => {
                            refused += 1;
                            err
                        }
                    },
                    Err(err) => {
                        refused += 1;
                        format!("{err} {err:?}")
                    }
                };
                for canary in ["S3cretCanary", CANARY_HOST, "73313370000"] {
                    assert!(!outcome.contains(canary), "{text} {env:?}: {outcome}");
                }
                Ok(())
            });
        }
        assert_eq!(refused, 19, "each case is a fault");
        assert!(!logs.text().contains("S3cretCanary") && !logs.text().contains(CANARY_HOST), "{}", logs.text());
    }

    #[test]
    fn defaults_land() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert_eq!(cfg.http_addr.to_string(), "0.0.0.0:8088");
            assert_eq!(cfg.connect_timeout_secs, 10);
            assert_eq!(cfg.first_byte_timeout_secs, 30);
            assert_eq!(cfg.stream_idle_timeout_secs, 300);
            assert_eq!(cfg.max_request_bytes, 1_048_576);
            assert_eq!(cfg.log_level, "info");
            assert_eq!(cfg.iam.grpc_addr, "https://127.0.0.1:9090");
            assert_eq!(
                cfg.iam.tls,
                IamTlsConfig::Tls {
                    ca_cert_path: None,
                    client_cert_path: None,
                    client_key_path: None
                }
            );
            assert_eq!(cfg.upstream.openai.base_url, "https://api.openai.com");
            assert!(cfg.stream_enabled, "stream_enabled must default to true");
            assert!(cfg.validate().is_ok(), "a valid config should pass validation");
            Ok(())
        });
    }

    /// SMA-986: a deployment that still sets the removed key variables loads and validates, and
    /// the warning list names each variable. `[upstream.anthropic]` denies unknown fields, so the
    /// Anthropic variable must not reach it.
    #[test]
    fn an_api_key_env_var_is_ignored_and_does_not_fail_the_load() {
        figment::Jail::expect_with(|jail| {
            jail.clear_env();
            jail.set_env("GATEWAY_UPSTREAM__OPENAI__API_KEY", "sk-x");
            jail.set_env("GATEWAY_IAM__SERVICE_CREDENTIAL_FILE", "/run/secrets/gateway-iam-key");
            jail.set_env("GATEWAY_MODEL_CREDENTIALS__PRIVATE_KEY_FILES", "[\"/run/secrets/model-key-1\"]");
            let cfg = GatewayConfig::load()?;
            assert!(cfg.validate().is_ok());
            assert_eq!(removed_key_vars(&ProcessEnv), vec!["GATEWAY_UPSTREAM__OPENAI__API_KEY"]);
            assert!(!serde_json::to_string(&cfg).expect("serializes").contains("sk-x"));

            jail.set_env("GATEWAY_UPSTREAM__ANTHROPIC__API_KEY", "sk-ant-x");
            jail.set_env("GATEWAY_MESSAGES__ENABLED", "true");
            let cfg = GatewayConfig::load()?;
            assert!(cfg.upstream.anthropic.is_none(), "the variable alone makes no [upstream.anthropic] table");
            assert!(cfg.validate().is_ok(), "messages on needs no [upstream.anthropic] table and no key");
            assert_eq!(removed_key_vars(&ProcessEnv), REMOVED_KEY_VARS.to_vec());
            Ok(())
        });
    }

    #[test]
    fn removed_key_vars_reads_the_injected_env_only() {
        let none: HashMap<String, String> = HashMap::new();
        assert!(removed_key_vars(&none).is_empty());
        let one: HashMap<String, String> = [("GATEWAY_UPSTREAM__ANTHROPIC__API_KEY".to_owned(), "k".to_owned())].into_iter().collect();
        assert_eq!(removed_key_vars(&one), vec!["GATEWAY_UPSTREAM__ANTHROPIC__API_KEY"]);
    }

    const STORE: &str = "[usage]\nenabled = true\n[usage.store]\nkind = \"postgres\"\n";

    #[test]
    fn usage_on_needs_a_store() {
        let cfg = tp_load(valid_toml()).expect("no [usage] table");
        assert!(!cfg.usage.enabled && cfg.usage.store.is_none());
        let cfg = tp_load(&format!("{}\n[usage]\nenabled = true\n", valid_toml())).unwrap();
        assert_eq!(cfg.validate().unwrap_err(), "usage.enabled = true requires [usage.store]");
    }

    #[test]
    fn the_store_has_the_defaults_of_the_design() {
        let cfg = tp_load(&format!("{}\n{STORE}database_url = \"postgres://u:p@127.0.0.1/usage\"\n", valid_toml())).unwrap();
        assert!(cfg.validate().unwrap().iter().all(|w| !w.contains("usage.store")));
        let Some(UsageStoreConfig::Postgres(pg)) = &cfg.usage.store else { panic!("a store") };
        assert_eq!((pg.record_retention_months, pg.rollup_retention_months, pg.migration_lock_wait_secs), (3, 25, 120));
        let host = cfg.usage.store_dependency().unwrap();
        assert_eq!((host.host.as_str(), host.port, host.origin.as_str()), ("127.0.0.1", 5432, "usage.store.database_url"));
    }

    #[test]
    fn the_refused_address_of_the_store_is_the_one_that_the_client_dials() {
        let host_of = |url: &str, enabled: bool| {
            let cfg = tp_load(&format!(
                "{}\n[usage]\nenabled = {enabled}\n[usage.store]\nkind = \"postgres\"\ndatabase_url = \"{url}\"\n",
                valid_toml()
            ))
            .unwrap();
            cfg.usage.store_dependency().map(|d| (d.host, d.port))
        };
        assert_eq!(host_of("postgres://u:p@DB.Example.test:6432/usage", true), Some(("db.example.test".to_owned(), 6432)));
        assert_eq!(host_of("postgres://u:p@[::1]/usage", true), Some(("::1".to_owned(), 5432)));
        assert_eq!(host_of("postgres://u:p@db.example.test/usage?hostaddr=10.0.0.9", true), Some(("10.0.0.9".to_owned(), 5432)));
        assert_eq!(host_of("postgres:///usage?host=/var/run/postgresql", true), None);
        assert_eq!(host_of("postgres://u:p@db.example.test/usage", false), None);
    }

    #[test]
    fn a_wrong_store_stops_the_boot_and_no_text_holds_the_secret() {
        let ok = "database_url = \"postgres://u:canary-pw@db.example.test/usage\"\n";
        for (lines, want) in [
            (String::new(), "GATEWAY_USAGE__STORE__DATABASE_URL"),
            ("database_url = \" \"\n".to_owned(), "GATEWAY_USAGE__STORE__DATABASE_URL"),
            ("database_url = \"mysql://u:canary-pw@db/usage\"\n".to_owned(), "usage.store.database_url is not a Postgres URL"),
            ("database_url = \"postgres://u:p@db/usage?pasword=canary-pw\"\n".to_owned(), "has an unknown parameter"),
            (
                "database_url = \"postgres://u:canary-pw@db:notaport/usage\"\n".to_owned(),
                "usage.store.database_url is not a Postgres URL",
            ),
            (format!("{ok}migration_lock_wait_secs = 0\n"), "migration_lock_wait_secs"),
            (format!("{ok}migration_lock_wait_secs = 3601\n"), "migration_lock_wait_secs"),
            (format!("{ok}rollup_retention_months = 1201\n"), "rollup_retention_months"),
            (format!("{ok}record_retention_months = 26\n"), "rollup_retention_months"),
            (format!("{ok}record_retention_months = 0\n"), "rollup_retention_months"),
        ] {
            let err = tp_load(&format!("{}\n{STORE}{lines}", valid_toml())).unwrap().validate().unwrap_err();
            assert!(err.contains(want) && !err.contains("canary-pw"), "{lines}: {err}");
        }
        for bad in ["[usage.store]\nkind = \"mysql\"\n", "[usage.store]\nkind = \"postgres\"\ndatabase = \"x\"\n"] {
            assert!(tp_load(&format!("{}\n{bad}", valid_toml())).is_err(), "{bad}");
        }
        let cfg = tp_load(&format!("{}\n{STORE}{ok}", valid_toml())).unwrap();
        for text in [format!("{cfg:?}"), serde_json::to_string(&cfg).unwrap()] {
            assert!(!text.contains("canary-pw") && !text.contains("db.example.test"), "{text}");
        }
    }

    /// A secret and a host that no boot text may hold.
    const CANARY: &str = "S3cretCanary";
    const CANARY_HOST: &str = "db-canary.example.test";

    /// SMA-1148: a password that is not escaped moves a part of the password and the host into another
    /// part of the URL. No error, warning, log line or dump holds a part of it.
    #[test]
    fn no_malformed_url_puts_a_part_of_the_url_into_a_boot_text() {
        let (logs, _capture) = paigasus_logging::test_support::capture_logs();
        let mut texts = Vec::new();
        for url in [
            "postgres://usage:?S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:12?S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:#S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:12#S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:/S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:pa@S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:pa S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:S3cretCanary@/usage",
            "postgres://usage:p@db-canary.example.test:S3cretCanary/usage",
            "postgres://usage:p@db-canary.example.test/usage?sslmode=S3cretCanary",
            "postgres://usage:p@db-canary.example.test/usage?port=S3cretCanary",
            "postgres://usage:p@db-canary.example.test/usage?statement-cache-capacity=S3cretCanary",
            "postgres://usage:p@db-canary.example.test/usage?S3cretCanary=1",
            "postgres://usage:p@db-canary.example.test/usage?sslmode=require&S3cretCanary",
        ] {
            let cfg = tp_load(&format!("{}\n{STORE}database_url = \"{url}\"\n", valid_toml())).unwrap();
            match cfg.validate() {
                Ok(warnings) => texts.extend(warnings),
                Err(err) => texts.push(err),
            }
            texts.push(format!("{cfg:?}"));
            texts.push(serde_json::to_string(&cfg).unwrap());
        }
        texts.push(logs.text());
        for text in texts {
            assert!(!text.contains(CANARY) && !text.contains(CANARY_HOST), "{text}");
        }
    }

    /// SMA-1148: a `/` or a `#` in a password makes a URL that parses, with the wrong host and with the rest
    /// of the password in the database name. The boot refuses it, with no part of the URL.
    #[test]
    fn a_url_with_an_unescaped_password_does_not_boot() {
        let boot = |url: &str| tp_load(&format!("{}\n{STORE}database_url = \"{url}\"\n", valid_toml())).unwrap().validate();
        for url in [
            "postgres://usage:#S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:12#S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:/S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:12/S3cretCanary@db-canary.example.test/usage",
            "postgres://usage:p@db-canary.example.test/usage#S3cretCanary",
            "postgres://usage:p@db-canary.example.test/S3cretCanary@usage",
        ] {
            let err = boot(url).expect_err(url);
            assert!(err.contains("usage.store.database_url") && err.contains("%2F") && err.contains("%23") && err.contains("%40"), "{err}");
            assert!(!err.contains(CANARY) && !err.contains(CANARY_HOST), "{err}");
        }
        for url in [
            "postgres://usage:a%2Fb%23c%40d%3Ae%3Ff@db.example.test/usage",
            "postgres://usage:p@db.example.test/usage?sslmode=verify-full&sslrootcert=/etc/pki/ca@1.pem",
            "postgres://usage:p@%2Fvar%2Frun%2Fpostgresql/usage",
            "postgres://usage:p@localhost/usage?host=/var/run/postgresql",
            "postgres:///usage?host=/var/run/postgresql&user=usage",
            "postgres://usage@server:p@db.example.test/usage",
            "postgres://db.example.test/usage?user=usage@server&password=p",
        ] {
            boot(url).expect(url);
        }
    }

    /// SMA-1148: the URL in place of the table is an operator mistake. The load error holds no part of it.
    #[test]
    fn a_url_in_place_of_the_store_table_is_not_in_the_load_error() {
        let url = format!("postgres://usage:{CANARY}@{CANARY_HOST}/usage");
        for (file, env) in [
            (String::new(), Some("GATEWAY_USAGE__STORE")),
            (String::new(), Some("GATEWAY_USAGE")),
            (format!("[usage]\nstore = \"{url}\"\n"), None),
        ] {
            figment::Jail::expect_with(|jail| {
                jail.create_file("gateway.toml", &format!("{}\n{file}", valid_toml()))?;
                if let Some(name) = env {
                    jail.set_env(name, &url);
                }
                let err = GatewayConfig::load().expect_err("not a table");
                let text = format!("{err} {err:?}");
                assert!(!text.contains(CANARY) && !text.contains(CANARY_HOST), "{text}");
                Ok(())
            });
        }
    }

    /// The table is checked also with usage off, so that a fault shows before the switch.
    #[test]
    fn a_store_is_checked_with_usage_off() {
        let cfg = tp_load(&format!("{}\n[usage.store]\nkind = \"postgres\"\n", valid_toml())).unwrap();
        assert!(cfg.validate().unwrap_err().contains("GATEWAY_USAGE__STORE__DATABASE_URL"));
    }

    #[test]
    fn a_remote_store_without_verify_full_gives_a_warning() {
        for (url, warns) in [
            ("postgres://u:p@db.example.test/usage", true),
            ("postgres://u:p@db.example.test/usage?sslmode=require", true),
            ("postgres://u:p@db.example.test/usage?sslmode=verify-full", false),
            ("postgres://u:p@localhost/usage", false),
            ("postgres://u:p@[::1]/usage", false),
            ("postgres:///usage?host=/var/run/postgresql", false),
        ] {
            let warnings = tp_load(&format!("{}\n{STORE}database_url = \"{url}\"\n", valid_toml())).unwrap().validate().unwrap();
            assert_eq!(warnings.iter().any(|w| w.contains("usage.store.database_url") && w.contains("verify-full")), warns, "{url}");
            assert!(warnings.iter().all(|w| !w.contains("db.example.test")), "{url}");
        }
    }

    #[test]
    fn the_environment_sets_the_store_url() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("{}\n{STORE}", valid_toml()))?;
            jail.set_env("GATEWAY_USAGE__STORE__DATABASE_URL", "postgres://u:p@127.0.0.1:6000/usage");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert_eq!(cfg.usage.store_dependency().map(|d| d.port), Some(6000));
            Ok(())
        });
    }

    #[test]
    fn the_environment_sets_usage_and_an_unknown_key_fails() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_USAGE__ENABLED", "true");
            assert!(GatewayConfig::figment().extract::<GatewayConfig>()?.usage.enabled);
            Ok(())
        });
        assert!(tp_load(&format!("{}\n[usage]\nenable = true\n", valid_toml())).is_err());
    }

    #[test]
    fn the_example_usage_table_is_off() {
        let example = include_str!("../gateway.toml.example");
        let start = example.find("\n[usage]\n").expect("the example holds the usage table");
        let block: String = example[start..].lines().take(3).collect::<Vec<_>>().join("\n");
        let cfg = tp_load(&format!("{}\n{block}\n", valid_toml())).expect("the table parses");
        assert!(!cfg.usage.enabled);
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn validate_rejects_a_zero_connect_timeout() {
        figment::Jail::expect_with(|jail| {
            // The override MUST precede `[upstream.openai]` — TOML keys after a table header
            // belong to that table, not the document root, so appending would silently land
            // inside `[upstream.openai]` instead of overriding the root-level field.
            jail.create_file("gateway.toml", &format!("connect_timeout_secs = 0\n{}", valid_toml()))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_err(), "expected connect_timeout_secs = 0 to fail validation");
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_a_zero_first_byte_timeout() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("first_byte_timeout_secs = 0\n{}", valid_toml()))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_err(), "expected first_byte_timeout_secs = 0 to fail validation");
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_a_zero_stream_idle_timeout() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("stream_idle_timeout_secs = 0\n{}", valid_toml()))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_err(), "expected stream_idle_timeout_secs = 0 to fail validation");
            Ok(())
        });
    }

    #[test]
    fn max_response_bytes_defaults_to_32_mib_and_reads_the_env() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert_eq!(cfg.max_response_bytes, 33_554_432);
            jail.set_env("GATEWAY_MAX_RESPONSE_BYTES", "5");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert_eq!(cfg.max_response_bytes, 5);
            assert!(cfg.validate().is_ok(), "a cap of 5 is valid");
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_zero_max_response_bytes() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("max_response_bytes = 0\n{}", valid_toml()))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            let err = cfg.validate().expect_err("expected max_response_bytes = 0 to fail validation");
            assert!(err.contains("max_response_bytes"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_zero_max_request_bytes() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("max_request_bytes = 0\n{}", valid_toml()))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_err(), "expected max_request_bytes = 0 to fail validation");
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_an_empty_ca_bundle_path() {
        // `GATEWAY_UPSTREAM__OPENAI__EXTRA_CA_BUNDLE_PATH=` deserializes to Some(""), not None,
        // which would otherwise reach `std::fs::read("")` and fail with a confusing empty path.
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "gateway.toml",
                r#"
                    [upstream.openai]
                    extra_ca_bundle_path = ""
                "#,
            )?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_err(), "an empty bundle path must be rejected");
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_a_padded_ca_bundle_path() {
        // Likelier than the empty case in practice: a heredoc'd Kubernetes secret or an env
        // override carries a trailing newline, and the resulting error would name a path that
        // reads as correct. Mirrors iam's rule on `authn.extra_ca_bundle_path`.
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "gateway.toml",
                r#"
                    [upstream.openai]
                    extra_ca_bundle_path = "/etc/paigasus/corp-ca.pem\n"
                "#,
            )?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            let err = cfg.validate().expect_err("a padded bundle path must be rejected");
            assert!(err.contains("whitespace"), "the message must name the defect: {err}");
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_loopback_insecure_with_a_non_loopback_grpc_addr() {
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "gateway.toml",
                r#"
                    [upstream.openai]

                    [iam]
                    grpc_addr = "https://iam.internal.example.com:9090"

                    [iam.tls]
                    mode = "loopback_insecure"
                "#,
            )?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_err(), "expected loopback_insecure with a non-loopback grpc_addr to fail validation");
            Ok(())
        });
    }

    #[test]
    fn validate_accepts_loopback_insecure_with_a_loopback_grpc_addr() {
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "gateway.toml",
                r#"
                    [upstream.openai]

                    [model_credentials]
                    private_key_files = ["/k1"]

                    [iam]
                    grpc_addr = "http://127.0.0.1:9090"
                    service_credential_file = "/k"

                    [iam.tls]
                    mode = "loopback_insecure"
                "#,
            )?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_ok(), "expected loopback_insecure with a loopback grpc_addr to pass validation");
            Ok(())
        });
    }

    #[test]
    fn validate_accepts_loopback_insecure_with_localhost() {
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "gateway.toml",
                r#"
                    [upstream.openai]

                    [model_credentials]
                    private_key_files = ["/k1"]

                    [iam]
                    grpc_addr = "http://localhost:9090"
                    service_credential_file = "/k"

                    [iam.tls]
                    mode = "loopback_insecure"
                "#,
            )?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_ok(), "expected loopback_insecure with localhost to pass validation");
            Ok(())
        });
    }

    // --- SMA-1063: `[agents]` -----------------------------------------------------------------

    /// The result of `validate` for a complete config with these `[agents]` tables. A config that does not
    /// load is an error too.
    fn agents(tables: &str) -> Result<AgentsConfig, String> {
        let mut result = Err(String::new());
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("{}\n{tables}", valid_toml()))?;
            result = GatewayConfig::figment()
                .extract::<GatewayConfig>()
                .map_err(|e| e.to_string())
                .and_then(|cfg| cfg.validate().map(|_| cfg.agents));
            Ok(())
        });
        result
    }

    const AGENTS_ON: &str = "[agents]\nenabled = true\nthread_key_file = \"/thread-key\"\n";

    fn agents_host(lines: &str) -> Result<AgentsConfig, String> {
        agents(&format!("{AGENTS_ON}[agents.host]\n{lines}"))
    }

    #[test]
    fn the_probe_settings_have_the_defaults_and_the_limits_of_the_spec() {
        let probe = agents("").expect("a config with no table").probe;
        assert_eq!((probe.enabled, probe.max_parallel, probe.timeout_ms, probe.detection), (true, 16, 5_000, true));
        for good in ["max_parallel = 1", "max_parallel = 64", "timeout_ms = 500", "timeout_ms = 30000", "enabled = false"] {
            agents(&format!("[agents.probe]\n{good}\n")).expect(good);
        }
        for (bad, key) in [
            ("max_parallel = 0", "agents.probe.max_parallel"),
            ("max_parallel = 65", "agents.probe.max_parallel"),
            ("timeout_ms = 499", "agents.probe.timeout_ms"),
            ("timeout_ms = 30001", "agents.probe.timeout_ms"),
            ("max_paralel = 4", "max_paralel"),
        ] {
            let err = agents(&format!("[agents.probe]\n{bad}\n")).expect_err(bad);
            assert!(err.contains(key), "{bad}: {err}");
        }
    }

    #[test]
    fn the_example_probe_block_parses() {
        let example = include_str!("../gateway.toml.example");
        let start = example.find("# [agents.probe]").expect("the example holds the probe block");
        let block: Vec<String> = example[start..]
            .lines()
            .take_while(|l| l.starts_with('#') && !l.trim_start_matches('#').trim().is_empty())
            .map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l).to_string())
            .collect();
        let probe = agents(&block.join("\n")).expect("the uncommented block parses").probe;
        assert_eq!((probe.enabled, probe.max_parallel, probe.timeout_ms, probe.detection), (true, 16, 5_000, true));
    }

    #[test]
    fn the_agents_are_off_by_default_and_a_complete_table_is_accepted() {
        assert!(!agents("").expect("a config with no table").enabled);
        let cfg = agents(
            "[agents]\nenabled = true\nthread_key_file = \"/thread-key\"\nextra_ca_bundle_path = \"/ca.pem\"\n\
             denied_targets = [\"iam.example.test\", \"10.0.0.7\", \"fd00::1\", \"10.1.0.0/16\"]\n\
             [agents.host]\ngrpc_addr = \"https://agent-host.example.test:9096\"\nservice_credential_file = \"/agent-key\"\n\
             [[agents.private_target]]\norg = \"0190a100-0000-7000-8000-0000000000a1\"\ncidrs = [\"10.20.0.0/16\"]\n",
        )
        .expect("a complete table");
        let host = cfg.host.expect("the host");
        assert_eq!(host.call_timeout_ms, 3000);
        assert!(matches!(host.tls, IamTlsConfig::Tls { .. }), "TLS is the default");
        assert_eq!(host.host_port(), Some(("agent-host.example.test".to_owned(), 9096)));
    }

    /// Spec SMA-1038 part 1, section 8.7.
    #[test]
    fn the_agent_limits_have_the_defaults_of_the_spec() {
        let cfg = agents("").expect("a config with no table");
        assert_eq!((cfg.max_request_bytes, cfg.max_event_bytes), (4_194_304, 4_194_304));
        assert_eq!((cfg.connect_timeout_ms, cfg.first_byte_timeout_ms, cfg.sse_idle_timeout_ms), (5_000, 30_000, 600_000));
        assert_eq!((cfg.keepalive_secs, cfg.sse_max_stream_secs), (15, 3_600));
        assert_eq!((cfg.max_streams_per_org, cfg.max_streams_per_principal), (100, 10));
    }

    #[test]
    fn the_agent_host_address_is_https_or_loopback() {
        let link = |addr: &str, tls: &str| agents_host(&format!("grpc_addr = \"{addr}\"\nservice_credential_file = \"/agent-key\"\n{tls}"));
        let insecure = "[agents.host.tls]\nmode = \"loopback_insecure\"\n";
        for addr in [
            "http://agent-host.example.test:9096",
            "http://user:s3cret@agent-host.example.test:9096",
            "http://127.0.0.1:9096",
            "agent-host:9096",
            "",
        ] {
            let err = link(addr, "").expect_err(addr);
            assert!(err.contains("agents.host.grpc_addr to start with https://"), "{addr}: {err}");
            assert!(!err.contains("s3cret"), "{err}");
        }
        for addr in ["http://agent-host.example.test:9096", "http://127.0.0.1.example.test:9096", "http://127.0.0.1@192.0.2.10:9096"] {
            let err = link(addr, insecure).expect_err(addr);
            assert!(err.contains("requires agents.host.grpc_addr to be a loopback host"), "{addr}: {err}");
        }
        for addr in ["https://user:s3cret@agent-host.example.test:9096", "https://", "https:///x"] {
            let err = link(addr, "").expect_err(addr);
            assert!(err.contains("agents.host.grpc_addr must be a URL"), "{addr}: {err}");
            assert!(!err.contains("s3cret"), "{err}");
        }
        for (addr, tls) in [("http://127.0.0.1:9096", insecure), ("http://[::1]:9096", insecure), ("HTTPS://agent-host.example.test", "")] {
            link(addr, tls).expect(addr);
        }
    }

    #[test]
    fn a_wrong_agents_value_names_its_key() {
        let host = "grpc_addr = \"https://h.example.test:9096\"\nservice_credential_file = ";
        for (result, key) in [
            (agents("[agents]\nenabled = true\n"), "[agents.host]"),
            (agents(&format!("[agents]\nenabled = true\n[agents.host]\n{host}\"/agent-key\"\n")), "agents.thread_key_file"),
            (agents("[agents]\nthread_key_file = \"key\"\n"), "agents.thread_key_file"),
            (agents("[agents]\nenable = true\n"), "enable"),
            (agents("[agents]\nmax_request_bytes = 0\n"), "agents.max_request_bytes"),
            (agents("[agents]\nconnect_timeout_ms = 0\n"), "agents.connect_timeout_ms"),
            (agents("[agents]\nfirst_byte_timeout_ms = 0\n"), "agents.first_byte_timeout_ms"),
            (agents("[agents]\nsse_max_stream_secs = 0\n"), "agents.sse_max_stream_secs"),
            (agents("[agents]\nmax_event_bytes = 0\n"), "agents.max_event_bytes"),
            (agents("[agents]\nsse_max_stream_secs = 604801\n"), "agents.sse_max_stream_secs"),
            (agents("[agents]\nsse_idle_timeout_ms = 0\n"), "agents.sse_idle_timeout_ms"),
            (agents("[agents]\nsse_idle_timeout_ms = 604800001\n"), "agents.sse_idle_timeout_ms"),
            (agents("[agents]\nkeepalive_secs = 0\n"), "agents.keepalive_secs"),
            (agents("[agents]\nkeepalive_secs = 56\n"), "agents.keepalive_secs"),
            (agents("[agents]\nmax_streams_per_org = 0\n"), "agents.max_streams_per_org"),
            (agents("[agents]\nmax_streams_per_principal = 0\n"), "agents.max_streams_per_principal"),
            (agents("[agents]\nextra_ca_bundle_path = \" \"\n"), "agents.extra_ca_bundle_path"),
            (
                agents("[[agents.private_target]]\norg = \"0190a100-0000-7000-8000-0000000000a1\"\ncidrs = [\"10.0.0.1/8\"]\n"),
                "agents.private_target",
            ),
            (agents_host(&format!("{host}\" \"\n")), "agents.host.service_credential_file"),
            (agents_host(&format!("{host}\"/agent-key\"\ncall_timeout_ms = 99\n")), "agents.host.call_timeout_ms"),
            (agents_host("grpc_addr = \"https://h.example.test:9096\"\n"), "service_credential_file"),
        ] {
            let err = result.expect_err(key);
            assert!(err.contains(key), "{key}: {err}");
        }
        for entry in ["", " iam", "10.0.0.1/8", "https://iam.example.test", "iam:9090", "a..b"] {
            let err = agents(&format!("[agents]\ndenied_targets = [\"{entry}\"]\n")).expect_err(entry);
            assert!(err.contains("agents.denied_targets"), "{entry}: {err}");
        }
    }

    #[test]
    fn the_agent_host_needs_a_credential_of_its_own() {
        let mut cfg = agents_host("grpc_addr = \"https://h.example.test:9096\"\nservice_credential_file = \"/agent-key\"\n").expect("a config");
        cfg.validate(Some("/iam-key")).expect("two files");
        cfg.enabled = false;
        let err = cfg.validate(Some("/agent-key")).expect_err("one file for two links");
        assert!(err.contains("agents.host.service_credential_file must not be iam.service_credential_file"), "{err}");
    }

    // --- SMA-1036: the mode `tls` needs an `https://` address ---------------------------------

    /// `validate` of a complete config with the given address and the given `[iam.tls]` lines.
    /// `None` leaves out the `[iam.tls]` table, so the default mode applies.
    fn validate_iam_addr(grpc_addr: &str, tls_table: Option<&str>) -> Result<Vec<String>, String> {
        let mut result = Ok(Vec::new());
        figment::Jail::expect_with(|jail| {
            let tls = tls_table.map(|lines| format!("[iam.tls]\n{lines}\n")).unwrap_or_default();
            let base = no_iam_toml();
            jail.create_file("gateway.toml", &format!("{base}\n[iam]\ngrpc_addr = \"{grpc_addr}\"\nservice_credential_file = \"/k\"\n{tls}"))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            result = cfg.validate();
            Ok(())
        });
        result
    }

    /// The `loopback_insecure` error names the same two keys, so assert the rule itself.
    const NEEDS_HTTPS: &str = "requires iam.grpc_addr to start with https://";

    #[test]
    fn validate_rejects_a_non_https_iam_address_in_tls_mode() {
        for addr in [
            "http://iam.internal:9090",
            "HTTP://iam.internal:9090",
            "iam.internal:9090",
            "",
            " https://iam.internal:9090",
            "http://127.0.0.1:9090",
            "http://localhost:9090",
            "http://[::1]:9090",
            "http",
            "https:/",
            // Byte 8 is inside an `é`, so a byte slice of the first 8 bytes panics.
            "aééééé",
        ] {
            for tls in [Some("mode = \"tls\""), Some("mode = \"tls\"\nca_cert_path = \"/ca.pem\""), None] {
                let err = validate_iam_addr(addr, tls).expect_err(addr);
                assert!(err.contains(NEEDS_HTTPS), "{addr:?} with {tls:?}: {err}");
            }
        }
    }

    #[test]
    fn validate_accepts_an_https_iam_address_in_tls_mode() {
        for addr in ["https://iam.internal:9090", "HTTPS://iam.internal:9090", "https://127.0.0.1:9090"] {
            for tls in [Some("mode = \"tls\""), None] {
                assert!(validate_iam_addr(addr, tls).is_ok(), "{addr:?} with {tls:?} must pass");
            }
        }
    }

    #[test]
    fn validate_rejects_a_non_https_iam_address_from_the_environment() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_IAM__GRPC_ADDR", "http://iam.internal:9090");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            let err = cfg.validate().expect_err("http:// from the environment");
            assert!(err.contains(NEEDS_HTTPS), "{err}");
            Ok(())
        });
    }

    #[test]
    fn the_https_error_does_not_show_the_address() {
        let err = validate_iam_addr("http://user:s3cret@iam.internal:9090", None).expect_err("http://");
        assert!(err.contains(NEEDS_HTTPS), "{err}");
        assert!(!err.contains("s3cret") && !err.contains("iam.internal"), "{err}");
    }

    #[test]
    fn metrics_addr_must_differ_from_http_addr() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let mut cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            cfg.metrics.enabled = true;
            cfg.metrics.addr = Some(cfg.http_addr); // exact collision
            assert!(cfg.validate().is_err(), "metrics.addr == http_addr is a config error");
            Ok(())
        });
    }

    #[test]
    fn metrics_addr_same_port_different_host_as_http_addr_is_rejected() {
        figment::Jail::expect_with(|jail| {
            // A wildcard-vs-loopback pair on the SAME port is NOT caught by exact-address
            // equality but both listeners still fail at bind with `AddrInUse` — validate() must
            // reject this too, not just an exact-address match.
            jail.create_file("gateway.toml", &format!("http_addr = \"127.0.0.1:8088\"\n{}", valid_toml()))?;
            let mut cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            cfg.metrics.enabled = true;
            cfg.metrics.addr = Some("0.0.0.0:8088".parse().expect("valid addr"));
            assert!(cfg.validate().is_err(), "metrics.addr and http_addr sharing a port on different hosts is a config error");
            Ok(())
        });
    }

    #[test]
    fn metrics_addr_distinct_port_from_http_addr_is_ok() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let mut cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            cfg.metrics.enabled = true;
            cfg.metrics.addr = Some("0.0.0.0:9999".parse().expect("valid addr"));
            assert!(cfg.validate().is_ok(), "metrics.addr on a distinct port from http_addr should validate");
            Ok(())
        });
    }

    #[test]
    fn no_api_key_field_is_in_the_serialized_output() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            let dumped = serde_json::to_string(&cfg).expect("serialize");
            assert!(!dumped.contains("\"api_key\""), "SMA-986: the config holds no vendor key: {dumped}");
            Ok(())
        });
    }

    use crate::domain::limits::{BudgetPeriod, OrgOverride};
    use std::num::NonZeroU64;

    const ORG_A: &str = "0190a100-0000-7000-8000-0000000000a1";

    fn limits_toml(body: &str) -> String {
        format!("{}\n[limits]\n{body}\n", valid_toml())
    }

    #[test]
    fn no_limits_table_means_no_limits() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.limits.is_none(), "A6/Q5: limits are off unless configured");
            assert!(cfg.validate().is_ok());
            Ok(())
        });
    }

    #[test]
    fn an_empty_limits_table_gives_only_empty_policies() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &limits_toml(""))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            let limits = cfg.limits.as_ref().expect("an empty [limits] table is Some");
            assert_eq!(limits.backend, LimitsBackend::Memory, "the backend defaults to memory");
            assert_eq!(limits.budget_period, BudgetPeriod::Monthly, "the period defaults to monthly");
            assert!(cfg.validate().is_ok());
            assert!(limits.rules().every_policy_is_empty());
            Ok(())
        });
    }

    #[test]
    fn a_full_limits_table_loads_and_converts_to_rules() {
        figment::Jail::expect_with(|jail| {
            let body = format!(
                "principal_requests_per_minute = 60\norg_requests_per_minute = 600\ntokens_per_period = 5000000\nbudget_period = \"weekly\"\n\n[[limits.org]]\nid = \"{ORG_A}\"\norg_requests_per_minute = 1200\ntokens_per_period = 20000000\n\n[[limits.org]]\nid = \"0190a100-0000-7000-8000-0000000000b2\"\nexempt = true\n"
            );
            jail.create_file("gateway.toml", &limits_toml(&body))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
            let rules = cfg.limits.as_ref().expect("the table is set").rules();
            assert_eq!(rules.principal_requests_per_minute, NonZeroU64::new(60));
            assert_eq!(rules.org_requests_per_minute, NonZeroU64::new(600));
            assert_eq!(rules.tokens_per_period, NonZeroU64::new(5_000_000));
            assert_eq!(rules.budget_period, BudgetPeriod::Weekly);
            let a = uuid::Uuid::try_parse(ORG_A).expect("a uuid");
            assert_eq!(
                rules.overrides[&a],
                OrgOverride {
                    org_requests_per_minute: NonZeroU64::new(1200),
                    tokens_per_period: NonZeroU64::new(20_000_000),
                    exempt: false
                }
            );
            let b = uuid::Uuid::try_parse("0190a100-0000-7000-8000-0000000000b2").expect("a uuid");
            assert!(rules.overrides[&b].exempt);
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_each_bad_limits_value_and_names_the_key() {
        let cases: &[(&str, &str)] = &[
            ("principal_requests_per_minute = 0", "limits.principal_requests_per_minute must be at least 1"),
            ("org_requests_per_minute = 0", "limits.org_requests_per_minute must be at least 1"),
            ("tokens_per_period = 0", "limits.tokens_per_period must be at least 1"),
            ("principal_requests_per_minute = 1000000001", "limits.principal_requests_per_minute must be at most 1000000000"),
            ("org_requests_per_minute = 1000000001", "limits.org_requests_per_minute must be at most 1000000000"),
            ("tokens_per_period = 1000000000001", "limits.tokens_per_period must be at most 1000000000000"),
            ("[[limits.org]]\nid = \"acme\"", "limits.org[0].id must be one organization UUID"),
            ("[[limits.org]]\nid = \"0190a1000000700080000000000000a1\"", "limits.org[0].id must be one organization UUID"),
            (
                "[[limits.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\n[[limits.org]]\nid = \"0190A100-0000-7000-8000-0000000000A1\"",
                "limits.org[1].id",
            ),
            (
                "[[limits.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\norg_requests_per_minute = 0",
                "limits.org[0].org_requests_per_minute must be at least 1",
            ),
            (
                "[[limits.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\ntokens_per_period = 1000000000001",
                "limits.org[0].tokens_per_period must be at most",
            ),
            (
                "[[limits.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\nexempt = true\ntokens_per_period = 5",
                "limits.org[0] sets exempt = true together with a limit",
            ),
            ("backend = \"redis\"", "limits.backend = \"redis\" requires limits.redis_url"),
            ("backend = \"redis\"\nredis_url = \"  \"", "limits.backend = \"redis\" requires limits.redis_url"),
            ("redis_url = \"redis://127.0.0.1:6379\"", "limits.redis_url is set but limits.backend is \"memory\""),
        ];
        for (body, want) in cases {
            figment::Jail::expect_with(|jail| {
                jail.create_file("gateway.toml", &limits_toml(body))?;
                let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
                let err = cfg.validate().expect_err(body);
                assert!(err.contains(want), "{body}: got {err}");
                Ok(())
            });
        }
    }

    #[test]
    fn an_unknown_budget_period_fails_extraction() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &limits_toml("budget_period = \"yearly\""))?;
            assert!(GatewayConfig::figment().extract::<GatewayConfig>().is_err());
            Ok(())
        });
    }

    /// Review Focus 1: a typo must fail the boot, not switch a budget off silently.
    #[test]
    fn a_misspelt_limits_key_fails_extraction() {
        for body in ["token_per_period = 5", "[[limits.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\nexmpt = true"] {
            figment::Jail::expect_with(|jail| {
                jail.create_file("gateway.toml", &limits_toml(body))?;
                let err = GatewayConfig::figment().extract::<GatewayConfig>().expect_err(body);
                assert!(err.to_string().contains("unknown field"), "{body}: {err}");
                Ok(())
            });
        }
    }

    /// Review Focus 2: the override id and the scope PRN may use different letter case.
    #[test]
    fn an_upper_case_override_id_applies_to_the_canonical_org() {
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "gateway.toml",
                &limits_toml("org_requests_per_minute = 10\n[[limits.org]]\nid = \"0190A100-0000-7000-8000-0000000000A1\"\norg_requests_per_minute = 99"),
            )?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_ok());
            let lower = uuid::Uuid::try_parse(ORG_A).expect("a uuid");
            assert_eq!(cfg.limits.as_ref().expect("set").rules().policy_for(Some(lower)).org_requests_per_minute, NonZeroU64::new(99));
            Ok(())
        });
    }

    #[test]
    fn every_limits_key_reads_from_the_environment() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_LIMITS__BACKEND", "redis");
            jail.set_env("GATEWAY_LIMITS__REDIS_URL", "redis://:hunter2@127.0.0.1:6379/2");
            jail.set_env("GATEWAY_LIMITS__PRINCIPAL_REQUESTS_PER_MINUTE", "60");
            jail.set_env("GATEWAY_LIMITS__ORG_REQUESTS_PER_MINUTE", "600");
            jail.set_env("GATEWAY_LIMITS__TOKENS_PER_PERIOD", "5000000");
            jail.set_env("GATEWAY_LIMITS__BUDGET_PERIOD", "daily");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
            let limits = cfg.limits.as_ref().expect("the env vars create the table");
            assert_eq!(limits.backend, LimitsBackend::Redis);
            assert_eq!(limits.redis_url.as_ref().map(|u| u.expose_secret().to_owned()), Some("redis://:hunter2@127.0.0.1:6379/2".to_owned()));
            assert_eq!(
                (limits.principal_requests_per_minute, limits.org_requests_per_minute, limits.tokens_per_period),
                (Some(60), Some(600), Some(5_000_000))
            );
            assert_eq!(limits.budget_period, BudgetPeriod::Daily);
            Ok(())
        });
    }

    fn th_toml(body: &str) -> String {
        format!("{}\n[tool_history]\n{body}\n", valid_toml())
    }

    #[test]
    fn parse_deadline_accepts_ms_and_s() {
        assert_eq!(parse_deadline("1s"), Ok(Duration::from_millis(1000)));
        assert_eq!(parse_deadline("250ms"), Ok(Duration::from_millis(250)));
    }

    #[test]
    fn parse_deadline_refuses_other_forms() {
        for s in ["", "0s", "0ms", "1.5s", "1m", " 1s", "-1s", "s", "ms", "1 s", "+1s"] {
            assert!(parse_deadline(s).is_err(), "{s:?} must be refused");
        }
    }

    #[test]
    fn no_tool_history_table_is_none() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.tool_history.is_none(), "D12: no table means no history");
            Ok(())
        });
    }

    #[test]
    fn the_default_deadline_is_one_second() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &th_toml(""))?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            let th = cfg.tool_history.as_ref().expect("an empty table is Some");
            assert_eq!(th.backend, HistoryBackend::Memory);
            assert_eq!(th.deadline, "1s");
            assert_eq!(th.deadline(), Duration::from_secs(1));
            assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
            Ok(())
        });
    }

    #[test]
    fn validate_rejects_each_bad_tool_history_value_and_names_the_key() {
        let cases = [
            ("deadline = \"\"", "tool_history.deadline"),
            ("deadline = \"0s\"", "tool_history.deadline"),
            ("deadline = \"1.5s\"", "tool_history.deadline"),
            ("deadline = \"1m\"", "tool_history.deadline"),
            (
                "deadline = \"5s\"\n[tool_interception]\ndecide_timeout_secs = 5",
                "tool_history.deadline (5s) must be less than tool_interception.decide_timeout_secs (5)",
            ),
            ("backend = \"redis\"", "tool_history.backend = \"redis\" requires tool_history.redis_url"),
            ("backend = \"redis\"\nredis_url = \"  \"", "tool_history.backend = \"redis\" requires tool_history.redis_url"),
            ("redis_url = \"redis://127.0.0.1:6379\"", "tool_history.redis_url is set but tool_history.backend is \"memory\""),
        ];
        for (body, want) in cases {
            figment::Jail::expect_with(|jail| {
                // A `[tool_interception]` table inside `body` must follow the `[tool_history]` keys.
                jail.create_file("gateway.toml", &th_toml(body))?;
                let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
                let err = cfg.validate().expect_err(body);
                assert!(err.contains(want), "{body}: got {err}");
                Ok(())
            });
        }
    }

    #[test]
    fn a_misspelt_tool_history_key_fails_extraction() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &th_toml("deadlin = \"1s\""))?;
            assert!(GatewayConfig::figment().extract::<GatewayConfig>().is_err());
            Ok(())
        });
    }

    #[test]
    fn the_redis_url_comes_from_the_environment() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_TOOL_HISTORY__BACKEND", "redis");
            jail.set_env("GATEWAY_TOOL_HISTORY__REDIS_URL", "redis://:hunter2@127.0.0.1:6379/3");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
            let th = cfg.tool_history.as_ref().expect("the env vars create the table");
            assert_eq!(th.backend, HistoryBackend::Redis);
            assert_eq!(th.redis_url.as_ref().map(|u| u.expose_secret().to_owned()), Some("redis://:hunter2@127.0.0.1:6379/3".to_owned()));
            Ok(())
        });
    }

    #[test]
    fn the_history_keys_come_from_the_environment() {
        const K1: &str = "0123456789abcdef0123456789abcdef-one";
        const K2: &str = "0123456789abcdef0123456789abcdef-two";
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_TOOL_HISTORY__DIGEST_KEY", K1);
            jail.set_env("GATEWAY_TOOL_HISTORY__PREVIOUS_DIGEST_KEY", K2);
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
            let th = cfg.tool_history.as_ref().expect("the env vars create the table");
            assert_eq!(th.digest_key.as_ref().map(|k| k.expose_secret().to_owned()), Some(K1.to_owned()));
            assert_eq!(th.previous_digest_key.as_ref().map(|k| k.expose_secret().to_owned()), Some(K2.to_owned()));
            let json = serde_json::to_string(th).expect("serializes");
            assert!(!json.contains(K1) && !json.contains(K2) && !json.contains("digest_key"), "{json}");
            Ok(())
        });
    }

    #[test]
    fn a_pr1_config_with_no_key_still_validates() {
        let ti = ToolInterceptionConfig::default();
        assert!(ToolHistoryConfig::default().validate(&ti).is_ok());
    }

    #[test]
    fn a_bad_history_key_names_its_config_key() {
        let ti = ToolInterceptionConfig::default();
        let short = ToolHistoryConfig {
            digest_key: Some(SecretString::from("short".to_owned())),
            ..ToolHistoryConfig::default()
        };
        assert!(short.validate(&ti).unwrap_err().starts_with("tool_history.digest_key: "));
        let orphan = ToolHistoryConfig {
            previous_digest_key: Some(SecretString::from("0123456789abcdef0123456789abcdef".to_owned())),
            ..ToolHistoryConfig::default()
        };
        assert!(orphan.validate(&ti).unwrap_err().starts_with("tool_history.previous_digest_key: "));
    }

    #[test]
    fn the_redis_url_is_not_serialized() {
        let th = ToolHistoryConfig {
            backend: HistoryBackend::Redis,
            redis_url: Some(SecretString::from("redis://:hunter2@h:6379".to_owned())),
            ..ToolHistoryConfig::default()
        };
        let json = serde_json::to_string(&th).expect("serializes");
        assert!(!json.contains("hunter2") && !json.contains("redis_url"), "{json}");
    }

    fn ti_toml(body: &str) -> String {
        format!("{}\n[tool_interception]\n{body}\n", valid_toml())
    }

    #[test]
    fn tool_interception_is_off_by_default_with_the_spec_limits() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let cfg = GatewayConfig::figment().extract::<GatewayConfig>()?;
            let ti = &cfg.tool_interception;
            assert!(!ti.enabled);
            assert_eq!(
                (ti.max_record_bytes, ti.max_held_bytes, ti.max_hold_secs, ti.decide_timeout_secs, ti.keepalive_secs),
                (1_048_576, 4_194_304, 300, 5, 10)
            );
            assert_eq!(ti.on_failure, OnFailureConfig::Block);
            assert_eq!(ti.limits(), paigasus_gateway_core::Limits::defaults());
            cfg.validate().map_err(figment::Error::from)?;
            Ok(())
        });
    }

    #[test]
    fn tool_interception_reads_the_table_and_the_environment() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &ti_toml("enabled = true\non_failure = \"allow\"\nmax_hold_secs = 120"))?;
            jail.set_env("GATEWAY_TOOL_INTERCEPTION__KEEPALIVE_SECS", "15");
            let cfg = GatewayConfig::figment().extract::<GatewayConfig>()?;
            assert!(cfg.tool_interception.enabled);
            assert_eq!(cfg.tool_interception.on_failure, OnFailureConfig::Allow);
            assert_eq!(cfg.tool_interception.limits().max_hold, std::time::Duration::from_secs(120));
            assert_eq!(cfg.tool_interception.limits().on_failure, paigasus_gateway_core::OnFailure::Allow);
            assert_eq!(cfg.tool_interception.keepalive_secs, 15);
            Ok(())
        });
    }

    #[test]
    fn a_misspelt_tool_interception_key_fails_extraction() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &ti_toml("enabeld = true"))?;
            let err = GatewayConfig::figment().extract::<GatewayConfig>().expect_err("a typo must not leave interception silently off");
            assert!(err.to_string().contains("unknown field"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn tool_interception_validation_names_each_key() {
        for (body, key) in [
            ("max_hold_secs = 86401", "tool_interception.max_hold_secs"),
            ("decide_timeout_secs = 86401", "tool_interception.decide_timeout_secs"),
            ("max_hold_secs = 86400\nkeepalive_secs = 86401", "tool_interception.keepalive_secs"),
            ("keepalive_secs = 9223372036854775807", "tool_interception.keepalive_secs"),
            ("max_record_bytes = 0", "tool_interception.max_record_bytes"),
            ("max_held_bytes = 0", "tool_interception.max_held_bytes"),
            ("max_hold_secs = 0", "tool_interception.max_hold_secs"),
            ("decide_timeout_secs = 0", "tool_interception.decide_timeout_secs"),
            ("keepalive_secs = 0", "tool_interception.keepalive_secs"),
            ("max_record_bytes = 10\nmax_held_bytes = 5", "tool_interception.max_record_bytes"),
            ("keepalive_secs = 300", "tool_interception.keepalive_secs"),
        ] {
            figment::Jail::expect_with(|jail| {
                jail.create_file("gateway.toml", &ti_toml(body))?;
                let cfg = GatewayConfig::figment().extract::<GatewayConfig>()?;
                let err = cfg.validate().expect_err(body);
                assert!(err.contains(key), "{body}: {err}");
                if body.contains("max_held_bytes = 5") {
                    assert!(err.contains("must not exceed"), "{body}: {err}");
                }
                Ok(())
            });
        }
    }

    fn responses_toml(body: &str) -> String {
        format!("{}\n[responses]\n{body}\n", valid_toml())
    }

    #[test]
    fn responses_defaults_match_the_spec() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let cfg = GatewayConfig::figment().extract::<GatewayConfig>()?;
            let r = &cfg.responses;
            assert!(!r.enabled);
            assert_eq!((r.max_request_bytes, r.max_record_bytes, r.max_held_bytes), (16_777_216, 16_777_216, 33_554_432));
            cfg.validate().map_err(figment::Error::from)?;
            Ok(())
        });
    }

    #[test]
    fn responses_keys_load_from_toml_and_env() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &responses_toml("enabled = true\nmax_record_bytes = 1024"))?;
            let cfg = GatewayConfig::figment().extract::<GatewayConfig>()?;
            assert!(cfg.responses.enabled);
            assert_eq!(cfg.responses.max_record_bytes, 1024);
            Ok(())
        });
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_RESPONSES__ENABLED", "true");
            jail.set_env("GATEWAY_RESPONSES__MAX_REQUEST_BYTES", "2048");
            let cfg = GatewayConfig::figment().extract::<GatewayConfig>()?;
            assert!(cfg.responses.enabled);
            assert_eq!(cfg.responses.max_request_bytes, 2048);
            Ok(())
        });
    }

    #[test]
    fn responses_validation_names_the_key() {
        for (body, key) in [
            ("max_request_bytes = 0", "responses.max_request_bytes"),
            ("max_record_bytes = 0", "responses.max_record_bytes"),
            ("max_held_bytes = 0", "responses.max_held_bytes"),
            ("max_record_bytes = 10\nmax_held_bytes = 5", "responses.max_record_bytes"),
        ] {
            figment::Jail::expect_with(|jail| {
                jail.create_file("gateway.toml", &responses_toml(body))?;
                let cfg = GatewayConfig::figment().extract::<GatewayConfig>()?;
                let err = cfg.validate().expect_err(body);
                assert!(err.contains(key), "{body}: {err}");
                Ok(())
            });
        }
    }

    #[test]
    fn an_unknown_responses_key_fails() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &responses_toml("enabeld = true"))?;
            let err = GatewayConfig::figment().extract::<GatewayConfig>().expect_err("a typo must not leave the route silently off");
            assert!(err.to_string().contains("unknown field"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn dpop_is_off_by_default_and_reads_from_the_environment() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(!cfg.dpop.enabled, "D4: off by default");
            jail.set_env("GATEWAY_DPOP__ENABLED", "true");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert!(cfg.dpop.enabled);
            assert!(cfg.validate().is_ok());
            Ok(())
        });
    }

    #[test]
    fn a_misspelt_dpop_key_fails_extraction() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("{}\n[dpop]\nenable = true\n", valid_toml()))?;
            assert!(GatewayConfig::figment().extract::<GatewayConfig>().is_err(), "a typo must not leave DPoP silently off");
            Ok(())
        });
    }

    /// D17: the Redis URL can carry a password, and `GatewayConfig` derives Debug and Serialize.
    #[test]
    fn the_redis_url_never_reaches_debug_or_serialize() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_LIMITS__BACKEND", "redis");
            jail.set_env("GATEWAY_LIMITS__REDIS_URL", "rediss://:hunter2@redis.internal:6380/2");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            let serialized = serde_json::to_string(&cfg).expect("the config serializes");
            assert!(!serialized.contains("hunter2") && !serialized.contains("redis.internal"), "{serialized}");
            let debug = format!("{cfg:?}");
            assert!(!debug.contains("hunter2") && !debug.contains("redis.internal"), "{debug}");
            Ok(())
        });
    }

    // --- SMA-752 `[tool_policy]` ---------------------------------------------------------------

    fn tp_toml(body: &str) -> String {
        format!("{}\n[tool_policy]\n{body}\n", valid_toml())
    }

    /// A valid enabled `[tool_policy]` body plus the `[tool_interception]` it needs.
    fn tp_enabled_toml(extra: &str) -> String {
        format!(
            "{}\n[tool_interception]\nenabled = true\n\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"file\", dir = \"/etc/policies\" }}\n{extra}\n",
            valid_toml()
        )
    }

    fn tp_load(toml: &str) -> Result<GatewayConfig, String> {
        let mut out = Err("unset".to_string());
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", toml)?;
            out = GatewayConfig::figment().extract::<GatewayConfig>().map_err(|e| e.to_string());
            Ok(())
        });
        out
    }

    #[test]
    fn tool_policy_is_off_by_default() {
        let cfg = tp_load(valid_toml()).expect("loads");
        let tp = &cfg.tool_policy;
        assert!(!tp.enabled);
        assert_eq!(tp.default_mode, TenantModeConfig::Off);
        assert_eq!((tp.refresh_secs, tp.max_stale_secs, tp.idle_evict_secs, tp.load_timeout_ms), (30, 300, 3600, 1000));
        assert!(tp.on_policy_unavailable.is_none() && tp.source.is_none() && tp.nats.is_none() && tp.org.is_empty());
        assert!(cfg.validate().is_ok());
        let s = tp.settings();
        assert_eq!(s.default_mode, TenantMode::Off);
        assert_eq!(
            (s.refresh, s.max_stale, s.idle_evict, s.load_timeout),
            (Duration::from_secs(30), Duration::from_secs(300), Duration::from_secs(3600), Duration::from_millis(1000))
        );
    }

    #[test]
    fn a_full_enabled_table_loads_and_validates() {
        let cfg = tp_load(&tp_enabled_toml(
            "default_mode = \"log_only\"\n[tool_policy.nats]\nurl = \"tls://x:4222\"\ncreds_file = \"/c\"\nca_file = \"/ca\"",
        ))
        .expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        assert_eq!(cfg.tool_policy.settings().default_mode, TenantMode::LogOnly);
        assert_eq!(cfg.tool_policy.source, Some(PolicySourceConfig::File { dir: "/etc/policies".to_string() }));
        let json = serde_json::to_string(&cfg.tool_policy).expect("serialises");
        assert!(!json.contains("x:4222"), "the NATS url must not be serialised");
    }

    #[test]
    fn a_ca_file_with_a_plaintext_nats_url_is_rejected() {
        let cfg = tp_load(&tp_enabled_toml("default_mode = \"log_only\"\n[tool_policy.nats]\nurl = \"nats://x:4222\"\nca_file = \"/ca\"")).expect("loads");
        let err = cfg.validate().expect_err("ca_file implies require_tls");
        assert!(err.contains("tool_policy.nats.ca_file requires a tls:// url"), "{err}");
    }

    #[test]
    fn a_plaintext_nats_url_without_a_ca_file_still_validates() {
        let cfg = tp_load(&tp_enabled_toml("default_mode = \"log_only\"\n[tool_policy.nats]\nurl = \"nats://x:4222\"")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
    }

    #[test]
    fn enabled_without_on_policy_unavailable_fails() {
        let toml = format!(
            "{}\n[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\nsource = {{ kind = \"file\", dir = \"/p\" }}\n",
            valid_toml()
        );
        let err = tp_load(&toml).expect("loads").validate().expect_err("D9");
        assert!(err.contains("tool_policy.on_policy_unavailable"), "{err}");
    }

    #[test]
    fn enabled_without_tool_interception_fails() {
        let toml = format!(
            "{}\n[tool_policy]\nenabled = true\non_policy_unavailable = \"open\"\nsource = {{ kind = \"file\", dir = \"/p\" }}\n",
            valid_toml()
        );
        let err = tp_load(&toml).expect("loads").validate().expect_err("needs interception");
        assert!(err.contains("tool_interception.enabled"), "{err}");
    }

    #[test]
    fn enabled_without_a_source_fails() {
        let toml = format!(
            "{}\n[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"open\"\n",
            valid_toml()
        );
        let err = tp_load(&toml).expect("loads").validate().expect_err("needs a source");
        assert!(err.contains("tool_policy.source"), "{err}");
    }

    #[test]
    fn the_required_when_enabled_rules_do_not_apply_when_off() {
        let cfg = tp_load(&tp_toml("default_mode = \"enforce\"")).expect("loads");
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn an_unknown_key_fails_extraction() {
        for body in [
            "defualt_mode = \"off\"".to_string(),
            "[[tool_policy.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\nmode = \"off\"\nmdoe = \"off\"".to_string(),
            "[tool_policy.nats]\nurl = \"nats://x\"\nurl2 = \"y\"".to_string(),
            "source = { kind = \"file\", dir = \"/p\", extra = 1 }".to_string(),
            "floor_mode = \"enforce\"".to_string(),
            "source = { kind = \"s3\", dir = \"/p\" }".to_string(),
        ] {
            assert!(tp_load(&tp_toml(&body)).is_err(), "must fail: {body}");
        }
    }

    // --- SMA-775 the IAM policy source ---------------------------------------------------------

    fn tp_iam_toml(iam: &str, extra: &str) -> String {
        format!(
            "{}\n[iam]\n{iam}\n[tool_interception]\nenabled = true\n\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"iam\" }}\n{extra}\n",
            no_iam_toml()
        )
    }

    #[test]
    fn iam_call_timeout_ms_defaults_to_2000_when_the_key_is_absent() {
        assert_eq!(IamClientConfig::default().call_timeout_ms, 2000);
        let cfg = tp_load(&tp_iam_toml("service_credential_file = \"/k\"", "")).expect("a config with no call_timeout_ms loads");
        assert_eq!(cfg.iam.call_timeout_ms, 2000);
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
    }

    #[test]
    fn iam_call_timeout_ms_range_is_100_to_30000() {
        for (value, ok) in [(99_u64, false), (100, true), (30_000, true), (30_001, false)] {
            let cfg = tp_load(&tp_iam_toml(&format!("service_credential_file = \"/k\"\ncall_timeout_ms = {value}"), "")).expect("loads");
            assert_eq!(cfg.iam.call_timeout_ms, value);
            match (ok, cfg.validate()) {
                (true, Ok(_)) => {}
                (false, Err(err)) => assert!(err.contains("iam.call_timeout_ms") && err.contains(&value.to_string()), "{err}"),
                (ok, other) => panic!("value {value}: expected ok = {ok}, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_iam_source_loads_validates_and_takes_the_settings_from_the_source() {
        let cfg = tp_load(&tp_iam_toml("service_credential_file = \"/run/secrets/gw-key\"", "")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        assert_eq!(cfg.tool_policy.source, Some(PolicySourceConfig::Iam {}));
        assert_eq!(cfg.iam.service_credential_file.as_deref(), Some("/run/secrets/gw-key"));
        assert!(cfg.tool_policy.settings().settings_from_source);
    }

    #[test]
    fn the_file_source_and_no_source_do_not_take_the_settings_from_the_source() {
        let cfg = tp_load(&tp_enabled_toml("")).expect("loads");
        assert!(!cfg.tool_policy.settings().settings_from_source);
        assert!(!tp_load(valid_toml()).expect("loads").tool_policy.settings().settings_from_source);
    }

    #[test]
    fn the_iam_source_needs_a_credential_file() {
        let err = tp_load(&tp_iam_toml("", "")).expect("loads").validate().expect_err("needs a file");
        assert!(err.contains("iam.service_credential_file"), "{err}");
        for bad in ["service_credential_file = \"  \"", "service_credential_file = \" /k\""] {
            let err = tp_load(&tp_iam_toml(bad, "")).expect("loads").validate().expect_err("bad path");
            assert!(err.contains("iam.service_credential_file"), "{err}");
        }
    }

    #[test]
    fn the_iam_source_refuses_org_entries() {
        let org = "[[tool_policy.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\nmode = \"enforce\"";
        let err = tp_load(&tp_iam_toml("service_credential_file = \"/k\"", org)).expect("loads").validate().expect_err("org entries");
        assert!(err.contains("tool_policy.org") && err.contains("iam"), "{err}");
    }

    #[test]
    fn the_iam_source_refuses_org_entries_also_when_disabled() {
        let org = "[[tool_policy.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\nmode = \"enforce\"";
        let toml = tp_iam_toml("service_credential_file = \"/k\"", org).replace("enabled = true\n\n[tool_policy]\nenabled = true", "enabled = true\n\n[tool_policy]\nenabled = false");
        assert!(toml.contains("enabled = false"));
        let err = tp_load(&toml).expect("loads").validate().expect_err("org entries");
        assert!(err.contains("tool_policy.org") && err.contains("iam"), "{err}");
    }

    #[test]
    fn a_blank_or_padded_credential_file_fails_also_when_disabled() {
        for bad in ["service_credential_file = \"  \"", "service_credential_file = \" /k\""] {
            let toml = format!("{}\n[iam]\n{bad}\n", no_iam_toml());
            let err = tp_load(&toml).expect("loads").validate().expect_err("bad path");
            assert!(err.contains("iam.service_credential_file"), "{err}");
        }
    }

    #[test]
    fn a_blank_source_dir_fails_when_enabled() {
        let toml = format!(
            "{}\n[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"open\"\nsource = {{ kind = \"file\", dir = \"  \" }}\n",
            valid_toml()
        );
        let err = tp_load(&toml).expect("loads").validate().expect_err("blank dir");
        assert!(err.contains("tool_policy.source.dir"), "{err}");
    }

    #[test]
    fn a_blank_nats_value_fails() {
        for (body, key) in [
            ("[tool_policy.nats]\nurl = \"  \"", "tool_policy.nats.url"),
            ("[tool_policy.nats]\nurl = \"nats://x\"\ncreds_file = \"\"", "tool_policy.nats.creds_file"),
            ("[tool_policy.nats]\nurl = \"nats://x\"\nca_file = \" \"", "tool_policy.nats.ca_file"),
        ] {
            let err = tp_load(&tp_toml(body)).expect("loads").validate().expect_err(body);
            assert!(err.contains(key), "{body}: {err}");
        }
    }

    #[test]
    fn the_nats_url_never_reaches_debug() {
        let cfg = tp_load(&tp_toml("[tool_policy.nats]\nurl = \"nats://user:hunter2@n:4222\"")).expect("loads");
        assert!(!format!("{cfg:?}").contains("hunter2"), "the NATS url must not appear in Debug output");
    }

    #[test]
    fn a_duplicate_org_fails() {
        let body = "[[tool_policy.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\nmode = \"off\"\n[[tool_policy.org]]\nid = \"0190a100-0000-7000-8000-0000000000a1\"\nmode = \"enforce\"";
        let err = tp_load(&tp_toml(body)).expect("loads").validate().expect_err("duplicate");
        assert!(err.contains("tool_policy.org[1].id"), "{err}");
    }

    #[test]
    fn a_bad_org_id_fails() {
        for id in ["acme", "0190a1000000700080000000000000a1"] {
            let body = format!("[[tool_policy.org]]\nid = \"{id}\"\nmode = \"off\"");
            let err = tp_load(&tp_toml(&body)).expect("loads").validate().expect_err("bad id");
            assert!(err.contains("tool_policy.org[0].id must be one organization UUID"), "{err}");
        }
    }

    /// Review Focus 5: the entry id and the scope PRN may use different letter case.
    #[test]
    fn an_upper_case_org_id_applies_to_the_canonical_org() {
        let body = "[[tool_policy.org]]\nid = \"0190A100-0000-7000-8000-0000000000A1\"\nmode = \"enforce\"";
        let cfg = tp_load(&tp_toml(body)).expect("loads");
        assert!(cfg.validate().is_ok());
        let lower = Uuid::try_parse(ORG_A).expect("a uuid");
        assert_eq!(cfg.tool_policy.settings().tenant(lower).0, TenantMode::Enforce);
        // A lower-case second entry for the same org is a duplicate.
        let dup = format!("{body}\n[[tool_policy.org]]\nid = \"{ORG_A}\"\nmode = \"off\"");
        let err = tp_load(&tp_toml(&dup)).expect("loads").validate().expect_err("case-only duplicate");
        assert!(err.contains("tool_policy.org[1].id"), "{err}");
    }

    #[test]
    fn a_per_org_override_wins() {
        let other = "0190a100-0000-7000-8000-0000000000b2";
        let body = format!(
            "default_mode = \"log_only\"\non_policy_unavailable = \"closed\"\n[[tool_policy.org]]\nid = \"{ORG_A}\"\nmode = \"enforce\"\non_policy_unavailable = \"open\"\n[[tool_policy.org]]\nid = \"{other}\"\nmode = \"off\""
        );
        let cfg = tp_load(&tp_toml(&body)).expect("loads");
        assert!(cfg.validate().is_ok());
        let s = cfg.tool_policy.settings();
        assert_eq!(s.tenant(Uuid::try_parse(ORG_A).expect("uuid")), (TenantMode::Enforce, OnUnavailable::Open));
        assert_eq!(
            s.tenant(Uuid::try_parse(other).expect("uuid")),
            (TenantMode::Off, OnUnavailable::Closed),
            "no override: the global value"
        );
        assert_eq!(
            s.tenant(Uuid::nil()),
            (TenantMode::LogOnly, OnUnavailable::Closed),
            "unlisted org: the default mode and the global value"
        );
    }

    #[test]
    fn load_timeout_must_be_shorter_than_decide_timeout() {
        let enabled = |decide: u64| {
            format!(
                "{}\n[tool_interception]\nenabled = true\ndecide_timeout_secs = {decide}\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"file\", dir = \"/p\" }}\nload_timeout_ms = 5000\n",
                valid_toml()
            )
        };
        let cfg = tp_load(&enabled(5)).expect("loads");
        let err = cfg.validate().expect_err("D31");
        assert!(err.contains("tool_policy.load_timeout_ms"), "{err}");
        let ok = tp_load(&enabled(6)).expect("loads");
        assert!(ok.validate().is_ok(), "{:?}", ok.validate());
    }

    #[test]
    fn a_disabled_table_does_not_constrain_decide_timeout() {
        // A config that is valid on main: decide_timeout_secs = 1 and no [tool_policy] table. The default
        // load_timeout_ms (1000) is not less than 1000 ms, but the cross-table rule holds only when enabled.
        let cfg = tp_load(&format!("{}\n[tool_interception]\ndecide_timeout_secs = 1\n", valid_toml())).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let cfg = tp_load(&format!("{}\n[tool_interception]\nenabled = true\ndecide_timeout_secs = 1\n", valid_toml())).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
    }

    #[test]
    fn bounds() {
        for (body, key) in [
            ("refresh_secs = 0", "tool_policy.refresh_secs must be at least 1"),
            ("max_stale_secs = 0", "tool_policy.max_stale_secs must be at least 1"),
            ("idle_evict_secs = 0", "tool_policy.idle_evict_secs must be at least 1"),
            ("load_timeout_ms = 0", "tool_policy.load_timeout_ms must be at least 1"),
            ("refresh_secs = 86401", "tool_policy.refresh_secs must be at most 86400"),
            ("max_stale_secs = 86401", "tool_policy.max_stale_secs must be at most 86400"),
            ("idle_evict_secs = 86401", "tool_policy.idle_evict_secs must be at most 86400"),
            ("load_timeout_ms = 86400001", "tool_policy.load_timeout_ms must be at most"),
            ("refresh_secs = 400", "tool_policy.max_stale_secs (300) must not be less than tool_policy.refresh_secs (400)"),
        ] {
            let err = tp_load(&tp_toml(body)).expect("loads").validate().expect_err(body);
            assert!(err.contains(key), "{body}: {err}");
        }
    }

    // --- SMA-855 `[tool_policy.detectors]` -------------------------------------------------------

    /// A TOML that enables tool policy with the given `decide_timeout_secs` and detector body.
    fn det_toml(decide: u64, body: &str) -> String {
        format!(
            "{}\n[tool_interception]\nenabled = true\ndecide_timeout_secs = {decide}\n\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"file\", dir = \"/p\" }}\n\n[tool_policy.detectors]\n{body}\n",
            valid_toml()
        )
    }

    #[test]
    fn detectors_defaults_pass() {
        let cfg = tp_load(&tp_enabled_toml("")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let s = cfg.tool_policy.detector_settings(cfg.default_detector_scan_bytes());
        assert!(s.enabled);
        assert_eq!(s.timeout, Duration::from_millis(500));
        assert_eq!(s.max_scan_bytes, 16_777_216);
        assert_eq!(s.margin, Duration::from_millis(DETECTOR_MARGIN_MS));
        // The default scan budget covers the largest request cap of any route (S12, R10).
        assert!(s.max_scan_bytes >= cfg.responses.max_request_bytes);
    }

    #[test]
    fn detectors_disabled_loads_and_validates() {
        let cfg = tp_load(&det_toml(5, "enabled = false")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        assert!(!cfg.tool_policy.detector_settings(cfg.default_detector_scan_bytes()).enabled);
    }

    #[test]
    fn timeout_equal_to_decide_timeout_fails() {
        let cfg = tp_load(&det_toml(2, "timeout_ms = 2000")).expect("loads");
        let err = cfg.validate().expect_err("D35");
        assert!(err.contains("tool_policy.detectors.timeout_ms"), "{err}");
        assert!(err.contains("tool_interception.decide_timeout_secs"), "{err}");
    }

    #[test]
    fn timeout_inside_the_margin_fails_and_at_the_margin_passes() {
        let decide_ms = 3_000_u64;
        let inside = decide_ms - DETECTOR_MARGIN_MS + 1;
        let cfg = tp_load(&det_toml(3, &format!("timeout_ms = {inside}"))).expect("loads");
        let err = cfg.validate().expect_err("inside the margin");
        assert!(err.contains("tool_policy.detectors.timeout_ms"), "{err}");
        let exact = decide_ms - DETECTOR_MARGIN_MS;
        let cfg = tp_load(&det_toml(3, &format!("timeout_ms = {exact}"))).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
    }

    #[test]
    fn the_margin_rule_holds_only_when_tool_policy_is_enabled() {
        let toml = format!("{}\n[tool_interception]\ndecide_timeout_secs = 1\n\n[tool_policy.detectors]\ntimeout_ms = 5000\n", valid_toml());
        let cfg = tp_load(&toml).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
    }

    #[test]
    fn an_unknown_detectors_key_fails() {
        let err = tp_load(&det_toml(5, "typo = 1")).expect_err("deny_unknown_fields");
        assert!(err.contains("typo"), "{err}");
    }

    #[test]
    fn small_scan_budget_and_zero_timeout_fail() {
        let cfg = tp_load(&det_toml(5, "max_scan_bytes = 65535")).expect("loads");
        let err = cfg.validate().expect_err("scan budget");
        assert!(err.contains("tool_policy.detectors.max_scan_bytes"), "{err}");
        let cfg = tp_load(&det_toml(5, "max_scan_bytes = 65536")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let cfg = tp_load(&det_toml(5, "timeout_ms = 0")).expect("loads");
        let err = cfg.validate().expect_err("zero timeout");
        assert!(err.contains("tool_policy.detectors.timeout_ms"), "{err}");
    }

    #[test]
    fn the_example_file_parses() {
        let example = include_str!("../gateway.toml.example");
        let start = example.find("# [tool_policy.detectors]").expect("the example holds the detectors block");
        let block: Vec<String> = example[start..]
            .lines()
            .take_while(|l| l.starts_with('#') && !l.trim_start_matches('#').trim().is_empty() || l.trim() == "#")
            .map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l).to_string())
            .collect();
        let cfg = tp_load(&format!("{}\n{}\n", valid_toml(), block.join("\n"))).expect("the uncommented block parses");
        let s = cfg.tool_policy.detector_settings(cfg.default_detector_scan_bytes());
        assert!(s.enabled);
        assert_eq!(s.timeout, Duration::from_millis(500));
        assert_eq!(s.max_scan_bytes, 16_777_216);
    }

    // --- SMA-856 `[[tool_policy.detectors.webhook]]` and the secret loader --------------------------

    const WH_ORG_A: &str = "6f1c0000-0000-4000-8000-000000000001";
    const WH_ORG_B: &str = "6f1c0000-0000-4000-8000-000000000002";

    /// `det_toml(5, "timeout_ms = 2000")` plus one valid webhook table. `fields` replaces a key (matched by its name).
    fn wh_toml(fields: &str) -> String {
        let mut lines: Vec<String> = vec![
            "name = \"acme_dlp\"".to_string(),
            "url = \"https://dlp.acme.example/v1/findings\"".to_string(),
            format!("orgs = [\"{WH_ORG_A}\"]"),
            "secret_env = \"ACME_DLP_WEBHOOK_SECRET\"".to_string(),
            "kinds = [\"pii_email\", \"pii_iban\"]".to_string(),
        ];
        for extra in fields.lines().filter(|l| !l.trim().is_empty()) {
            let key = extra.split('=').next().unwrap_or("").trim().to_owned();
            lines.retain(|l| l.split('=').next().unwrap_or("").trim() != key);
            lines.push(extra.to_owned());
        }
        format!("{}\n[[tool_policy.detectors.webhook]]\n{}\n", det_toml(5, "timeout_ms = 2000"), lines.join("\n"))
    }

    fn env_of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn a_valid_webhook_table_loads_with_its_defaults() {
        let cfg = tp_load(&wh_toml("")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let w = &cfg.tool_policy.detectors.webhook[0];
        assert_eq!((w.timeout_ms, w.max_request_bytes, w.max_in_flight, w.retired), (300, 1_048_576, 64, false));
        assert_eq!(Severity::from(w.failure_severity), Severity::High);
        assert_eq!(w.kind_set().len(), 2);
        assert_eq!(w.org_scope(), OrgScope::Only(BTreeSet::from([parse_org_uuid(WH_ORG_A).unwrap()])));
    }

    #[test]
    fn each_webhook_rule_fails_and_names_the_provider_and_the_field() {
        let cases: &[(&str, &str)] = &[
            ("name = \"Acme\"", "webhook[0].name"),
            ("name = \"kernel\"", "webhook[0].name"),
            ("name = \"webhook\"", "webhook[0].name"),
            ("name = \"judge\"", "webhook[0].name"),
            ("name = \"other\"", "webhook[0].name"),
            ("name = \"built_in\"", "webhook[0].name"),
            ("name = \"secret_in_args\"", "webhook[0].name"),
            ("url = \"http://dlp.acme.example/x\"", "webhook[acme_dlp].url"),
            ("url = \"https://u:p@dlp.acme.example/x\"", "webhook[acme_dlp].url"),
            ("url = \"https://dlp.acme.example/x?a=1\"", "webhook[acme_dlp].url"),
            ("url = \"https://dlp.acme.example/x#frag\"", "webhook[acme_dlp].url"),
            ("url = \"not a url\"", "webhook[acme_dlp].url"),
            ("orgs = []", "webhook[acme_dlp].orgs"),
            ("orgs = \"all\"", "webhook[acme_dlp].orgs"),
            ("orgs = [\"not-a-uuid\"]", "webhook[acme_dlp].orgs"),
            ("secret_env = \"GATEWAY_X_SECRET\"", "webhook[acme_dlp].secret_env"),
            ("secret_env = \"lower\"", "webhook[acme_dlp].secret_env"),
            ("previous_secret_env = \"1BAD\"", "webhook[acme_dlp].previous_secret_env"),
            ("timeout_ms = 0", "webhook[acme_dlp].timeout_ms"),
            ("timeout_ms = 1951", "webhook[acme_dlp].timeout_ms"),
            ("kinds = []", "webhook[acme_dlp].kinds"),
            ("kinds = [\"secret_in_args\"]", "webhook[acme_dlp].kinds"),
            ("kinds = [\"other\"]", "webhook[acme_dlp].kinds"),
            ("kinds = [\"judge_block\"]", "webhook[acme_dlp].kinds"),
            ("kinds = [\"a\", \"a\"]", "webhook[acme_dlp].kinds"),
            ("kinds = [\"Bad\"]", "webhook[acme_dlp].kinds"),
            ("max_request_bytes = 0", "webhook[acme_dlp].max_request_bytes"),
            ("max_request_bytes = 16777217", "webhook[acme_dlp].max_request_bytes"),
            ("max_in_flight = 0", "webhook[acme_dlp].max_in_flight"),
            ("max_in_flight = 1025", "webhook[acme_dlp].max_in_flight"),
            ("extra_ca_bundle_path = \"\"", "webhook[acme_dlp].extra_ca_bundle_path"),
            ("extra_ca_bundle_path = \" /x\"", "webhook[acme_dlp].extra_ca_bundle_path"),
        ];
        for (field, want) in cases {
            let err = tp_load(&wh_toml(field)).and_then(|c| c.validate()).expect_err(field);
            assert!(err.contains(want), "{field}: {err}");
        }
    }

    #[test]
    fn the_webhook_limits_hold_at_their_edges() {
        for field in [
            "timeout_ms = 1950",
            "timeout_ms = 1",
            "max_request_bytes = 16777216",
            "max_in_flight = 1024",
            "failure_severity = \"info\"",
            "retired = true",
            "extra_ca_bundle_path = \"/etc/ca.pem\"",
            "secret_env = \"A\"",
        ] {
            let cfg = tp_load(&wh_toml(field)).expect(field);
            assert!(cfg.validate().is_ok(), "{field}: {:?}", cfg.validate());
        }
        let sixteen: Vec<String> = (0..16).map(|i| format!("\"k{i}\"")).collect();
        let cfg = tp_load(&wh_toml(&format!("kinds = [{}]", sixteen.join(",")))).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
    }

    #[test]
    fn too_many_kinds_providers_names_and_urls_fail() {
        let seventeen: Vec<String> = (0..17).map(|i| format!("\"k{i}\"")).collect();
        let err = tp_load(&wh_toml(&format!("kinds = [{}]", seventeen.join(",")))).and_then(|c| c.validate()).expect_err("17 kinds");
        assert!(err.contains("webhook[acme_dlp].kinds"), "{err}");

        let table = |name: &str, url: &str| {
            format!(
                "\n[[tool_policy.detectors.webhook]]\nname = \"{name}\"\nurl = \"{url}\"\norgs = \"*\"\nsecret_env = \"S_{}\"\nkinds = [\"k_{name}\"]\n",
                name.to_uppercase()
            )
        };
        let base = det_toml(5, "timeout_ms = 2000");
        let nine: String = (0..9).map(|i| table(&format!("p{i}"), &format!("https://p{i}.example/x"))).collect();
        let err = tp_load(&format!("{base}{nine}")).and_then(|c| c.validate()).expect_err("9 providers");
        assert!(err.contains("at most 8"), "{err}");
        let eight: String = (0..8).map(|i| table(&format!("p{i}"), &format!("https://p{i}.example/x"))).collect();
        let cfg = tp_load(&format!("{base}{eight}")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());

        let dup_name = format!("{base}{}{}", table("p0", "https://a.example/x"), table("p0", "https://b.example/x"));
        let err = tp_load(&dup_name).and_then(|c| c.validate()).expect_err("duplicate name");
        assert!(err.contains("webhook[1].name") && err.contains("p0"), "{err}");
        let dup_url = format!("{base}{}{}", table("p0", "https://a.example/x"), table("p1", "https://a.example/x"));
        let err = tp_load(&dup_url).and_then(|c| c.validate()).expect_err("duplicate url");
        assert!(err.contains("webhook[p1].url"), "{err}");
    }

    #[test]
    fn http_is_accepted_only_for_a_loopback_host() {
        for url in ["http://127.0.0.1:9/x", "http://localhost:9/x"] {
            let cfg = tp_load(&wh_toml(&format!("url = \"{url}\""))).expect("loads");
            assert!(cfg.validate().is_ok(), "{url}: {:?}", cfg.validate());
        }
        let err = tp_load(&wh_toml("url = \"http://10.0.0.1/x\"")).and_then(|c| c.validate()).expect_err("non-loopback http");
        assert!(err.contains("webhook[acme_dlp].url"), "{err}");
    }

    #[test]
    fn orgs_star_is_a_shared_provider() {
        let cfg = tp_load(&wh_toml("orgs = \"*\"")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        assert_eq!(cfg.tool_policy.detectors.webhook[0].org_scope(), OrgScope::All);
    }

    #[test]
    fn the_webhook_table_is_validated_when_the_detectors_are_off() {
        let toml = wh_toml("name = \"Acme\"").replace("[tool_policy.detectors]\ntimeout_ms = 2000", "[tool_policy.detectors]\nenabled = false\ntimeout_ms = 2000");
        assert!(toml.contains("enabled = false"));
        let err = tp_load(&toml).and_then(|c| c.validate()).expect_err("still validated");
        assert!(err.contains("webhook[0].name"), "{err}");
    }

    #[test]
    fn the_timeout_bound_follows_the_detectors_timeout() {
        let with = |detectors_ms: u64, provider_ms: u64| {
            let toml = wh_toml(&format!("timeout_ms = {provider_ms}")).replace("timeout_ms = 2000", &format!("timeout_ms = {detectors_ms}"));
            tp_load(&toml).and_then(|c| c.validate())
        };
        assert!(with(500, 450).is_ok(), "{:?}", with(500, 450));
        let err = with(500, 451).expect_err("451 > 450");
        assert!(err.contains("webhook[acme_dlp].timeout_ms"), "{err}");
    }

    #[test]
    fn an_unknown_webhook_key_fails() {
        let err = tp_load(&wh_toml("typo = 1")).expect_err("deny_unknown_fields");
        assert!(err.contains("typo"), "{err}");
    }

    #[test]
    fn org_webhooks_must_name_a_registered_permitted_provider() {
        let org = |id: &str, webhooks: &str| format!("\n[[tool_policy.org]]\nid = \"{id}\"\nmode = \"enforce\"\nwebhooks = {webhooks}\n");
        let load = |fields: &str, org_entry: &str| tp_load(&format!("{}{org_entry}", wh_toml(fields)));
        let err = load("", &org(WH_ORG_A, "[\"nobody\"]")).and_then(|c| c.validate()).expect_err("unregistered");
        assert!(err.contains("tool_policy.org[0].webhooks"), "{err}");
        let err = load(&format!("orgs = [\"{WH_ORG_B}\"]"), &org(WH_ORG_A, "[\"acme_dlp\"]"))
            .and_then(|c| c.validate())
            .expect_err("not permitted");
        assert!(err.contains("tool_policy.org[0].webhooks"), "{err}");
        let cfg = load("", &org(WH_ORG_A, "[\"acme_dlp\"]")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let cfg = load("orgs = \"*\"", &org(WH_ORG_A, "[\"acme_dlp\"]")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let cfg = load("", &org(WH_ORG_A, "[\"acme_dlp\", \"acme_dlp\"]")).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let map = cfg.tool_policy.org_webhooks();
        assert_eq!(map.len(), 1);
        assert_eq!(&*map[&parse_org_uuid(WH_ORG_A).unwrap()], ["acme_dlp".to_string()]);
    }

    #[test]
    fn the_secret_loader_checks_each_secret() {
        let ok = "k".repeat(32);
        let cfg = tp_load(&wh_toml("previous_secret_env = \"ACME_DLP_WEBHOOK_SECRET_OLD\"")).unwrap();
        let got = load_webhook_secrets(&cfg, &env_of(&[("ACME_DLP_WEBHOOK_SECRET", &ok), ("ACME_DLP_WEBHOOK_SECRET_OLD", &ok)])).unwrap();
        assert_eq!(got["acme_dlp"].current.expose_secret(), ok);
        assert_eq!(got["acme_dlp"].previous.as_ref().map(|p| p.expose_secret().to_owned()), Some(ok.clone()));
        for (value, why) in [
            (None, "is not set"),
            (Some("k".repeat(31)), "at least 32 bytes"),
            (Some(format!("{ok}\n")), "whitespace"),
            (Some(format!(" {ok}")), "whitespace"),
        ] {
            let e = value.map_or_else(HashMap::new, |v| env_of(&[("ACME_DLP_WEBHOOK_SECRET", &v), ("ACME_DLP_WEBHOOK_SECRET_OLD", &ok)]));
            let err = load_webhook_secrets(&cfg, &e).expect_err(why);
            assert!(err.contains("webhook[acme_dlp].secret_env") && err.contains(why), "{err}");
            assert!(!err.contains(&ok), "the error holds no secret");
        }
        // A bad previous secret names `previous_secret_env`.
        let err = load_webhook_secrets(&cfg, &env_of(&[("ACME_DLP_WEBHOOK_SECRET", &ok)])).expect_err("missing previous");
        assert!(err.contains("webhook[acme_dlp].previous_secret_env") && err.contains("is not set"), "{err}");
        let short = "p".repeat(5);
        let err = load_webhook_secrets(&cfg, &env_of(&[("ACME_DLP_WEBHOOK_SECRET", &ok), ("ACME_DLP_WEBHOOK_SECRET_OLD", &short)])).expect_err("short previous");
        assert!(err.contains("previous_secret_env") && !err.contains(&short), "{err}");
    }

    #[test]
    fn the_secret_loader_gives_one_entry_per_provider_and_a_secret_has_no_debug_value() {
        let ok = "canary-secret-value-0123456789abcdefXYZ";
        let cfg = tp_load(&wh_toml("")).unwrap();
        let got = load_webhook_secrets(&cfg, &env_of(&[("ACME_DLP_WEBHOOK_SECRET", ok)])).unwrap();
        assert_eq!(got.keys().collect::<Vec<_>>(), ["acme_dlp"]);
        assert!(got["acme_dlp"].previous.is_none());
        let dbg = format!("{:?}", got["acme_dlp"]);
        assert!(!dbg.contains("canary") && !dbg.contains(ok), "{dbg}");
        let none = load_webhook_secrets(&tp_load(valid_toml()).unwrap(), &HashMap::new()).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn the_process_env_reader_reads_the_process_environment() {
        assert!(ProcessEnv.var("PAIGASUS_SMA856_SURELY_UNSET_VARIABLE").is_none());
        assert!(ProcessEnv.var("PATH").is_some());
    }

    #[test]
    fn the_readiness_dump_holds_no_secret_and_no_path() {
        let secret = "canary-secret-value-0123456789abcdefXYZ";
        let cfg = tp_load(&wh_toml("url = \"https://dlp.acme.example/v1/canary-path-77\"\nextra_ca_bundle_path = \"/etc/canary-ca.pem\"")).unwrap();
        assert!(cfg.validate().is_ok());
        let w = &cfg.tool_policy.detectors.webhook[0];
        assert_eq!(w.parsed_url().host_str(), Some("dlp.acme.example"));
        let json = serde_json::to_string(&cfg).unwrap();
        let dbg = format!("{cfg:?}");
        for text in [&json, &dbg] {
            assert!(text.contains("acme_dlp") && text.contains("dlp.acme.example"), "{text}");
            assert!(!text.contains("canary-path-77") && !text.contains("canary-ca.pem") && !text.contains(secret), "{text}");
            assert!(!text.contains("ACME_DLP_WEBHOOK_SECRET"), "the env var name is not dumped either: {text}");
        }
        assert!(json.contains("\"orgs\":1"), "{json}");
        let star = tp_load(&wh_toml("orgs = \"*\"")).unwrap();
        assert!(serde_json::to_string(&star).unwrap().contains("\"orgs\":\"*\""));
    }

    #[test]
    fn the_example_webhook_block_parses() {
        let example = include_str!("../gateway.toml.example");
        let start = example.find("# [[tool_policy.detectors.webhook]]").expect("the example holds the webhook block");
        let block: Vec<String> = example[start..]
            .lines()
            .take_while(|l| l.starts_with('#') && !l.trim_start_matches('#').trim().is_empty() || l.trim() == "#")
            .map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l).to_string())
            .collect();
        let cfg = tp_load(&format!("{}\n[tool_policy.detectors]\ntimeout_ms = 500\n\n{}\n", valid_toml(), block.join("\n"))).expect("the uncommented block parses");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let list = &cfg.tool_policy.detectors.webhook;
        assert_eq!(list.len(), 1);
        let w = &list[0];
        assert_eq!((w.name.as_str(), w.timeout_ms, w.max_in_flight, w.retired), ("acme_dlp", 300, 64, false));
        assert_eq!(Severity::from(w.failure_severity), Severity::High);
    }

    // --- SMA-857 `[tool_policy.detectors.judge]` --------------------------------------------------

    /// A valid enabled config with a judge table. `fields` replaces a key of the table or adds one.
    /// `tail` is appended after the table (more tables).
    fn judge_toml_with(fields: &str, tail: &str) -> String {
        let mut keys = String::new();
        for (k, v) in [("base_url", "\"https://router.huggingface.co/v1\""), ("model", "\"m:p\""), ("api_key_env", "\"JUDGE_API_KEY\"")] {
            if !fields.lines().any(|l| l.trim_start().starts_with(&format!("{k} "))) {
                keys.push_str(&format!("{k} = {v}\n"));
            }
        }
        format!(
            "{}\n[tool_interception]\nenabled = true\ndecide_timeout_secs = 5\n\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"file\", dir = \"/etc/policies\" }}\n\n[tool_policy.detectors]\ntimeout_ms = 500\n\n[tool_policy.detectors.judge]\n{keys}{fields}\n\n{tail}\n",
            valid_toml()
        )
    }

    fn judge_toml(fields: &str) -> String {
        judge_toml_with(fields, "")
    }

    const JUDGE_ORG_A: &str = "0190a100-0000-7000-8000-0000000000a1";

    #[test]
    fn each_judge_rule_fails_and_names_the_key() {
        let cases: &[(&str, &str)] = &[
            ("base_url = \"http://judge.example/v1\"", "judge.base_url"),
            ("base_url = \"not a url\"", "judge.base_url"),
            ("base_url = \"https://u:p@judge.example/v1\"", "judge.base_url"),
            ("api_key_env = \"GATEWAY_JUDGE_KEY\"", "judge.api_key_env"),
            ("api_key_env = \"lower\"", "judge.api_key_env"),
            ("model = \"\"", "judge.model"),
            ("timeout_ms = 0", "judge.timeout_ms"),
            ("timeout_ms = 1876", "judge.timeout_ms"),
            ("min_severity = \"high\"", "judge.min_severity"),
            ("always_tools = [\"\"]", "judge.always_tools"),
            ("always_tools = [\"bash\", \"bash\"]", "judge.always_tools"),
            ("max_message_bytes = 8191", "judge.max_message_bytes"),
            ("max_message_bytes = 1048577", "judge.max_message_bytes"),
            ("max_argument_bytes = 1023", "tool_policy.detectors.judge.max_argument_bytes"),
            ("max_argument_bytes = 1048577", "tool_policy.detectors.judge.max_argument_bytes"),
            ("max_argument_bytes = 0", "tool_policy.detectors.judge.max_argument_bytes"),
            ("max_output_tokens = 0", "judge.max_output_tokens"),
            ("temperature = -0.1", "judge.temperature"),
            ("temperature = 2.1", "judge.temperature"),
            ("max_concurrency = 0", "judge.max_concurrency"),
            ("max_in_flight = 0", "judge.max_in_flight"),
            ("max_in_flight = 1025", "judge.max_in_flight"),
            ("cache_ttl_secs = 0", "judge.cache_ttl_secs"),
            ("extra_ca_bundle_path = \"\"", "judge.extra_ca_bundle_path"),
            ("reasoning_effort = \"\"", "judge.reasoning_effort"),
        ];
        for (field, want) in cases {
            let err = tp_load(&judge_toml(field)).and_then(|c| c.validate()).expect_err(field);
            assert!(err.contains(want), "{field}: {err}");
        }
    }

    /// Ruling FR1: both ends of the `max_argument_bytes` range are accepted.
    #[test]
    fn the_argument_bound_accepts_both_ends_of_its_range() {
        for n in [1024, 1_048_576] {
            let cfg = tp_load(&judge_toml(&format!("max_argument_bytes = {n}"))).expect("loads");
            cfg.validate().unwrap_or_else(|e| panic!("{n}: {e}"));
            assert_eq!(cfg.tool_policy.detectors.judge.as_ref().expect("the table").max_argument_bytes, n);
        }
    }

    #[test]
    fn the_budget_rule_counts_both_stages_twice_and_the_history() {
        // No [tool_history]: 2 x (500 + J) + 250 <= 5000, so J = 1875 passes and J = 1876 fails.
        for (j, ok) in [(1875, true), (1876, false)] {
            let r = tp_load(&judge_toml(&format!("timeout_ms = {j}"))).and_then(|c| c.validate());
            assert_eq!(r.is_ok(), ok, "J = {j}: {r:?}");
        }
        // [tool_history] deadline = "1s": 2 x (500 + J) + 1000 + 250 <= 5000, so J = 1375 passes and J = 1376 fails.
        for (j, ok) in [(1375, true), (1376, false)] {
            let r = tp_load(&judge_toml_with(&format!("timeout_ms = {j}"), "[tool_history]\ndeadline = \"1s\"")).and_then(|c| c.validate());
            assert_eq!(r.is_ok(), ok, "J = {j} with history: {r:?}");
            if let Err(e) = r {
                for key in [
                    "tool_policy.detectors.timeout_ms",
                    "tool_policy.detectors.judge.timeout_ms",
                    "tool_history.deadline",
                    "tool_interception.decide_timeout_secs",
                ] {
                    assert!(e.contains(key), "{key} missing: {e}");
                }
            }
        }
        // The default timeout passes the rule.
        assert!(tp_load(&judge_toml("")).and_then(|c| c.validate()).is_ok());
    }

    #[test]
    fn the_defaults_are_the_spec_values() {
        let cfg = tp_load(&judge_toml("")).expect("loads");
        cfg.validate().expect("valid");
        let j = cfg.tool_policy.detectors.judge.as_ref().expect("the table");
        assert_eq!(
            (j.base_url.as_str(), j.model.as_str(), j.api_key_env.as_str()),
            ("https://router.huggingface.co/v1", "m:p", "JUDGE_API_KEY")
        );
        assert_eq!(j.timeout_ms, 1250);
        assert_eq!(
            (j.failure_severity, j.min_severity, j.max_severity),
            (FailureSeverityConfig::High, FailureSeverityConfig::Low, FailureSeverityConfig::Medium)
        );
        assert!(j.always_tools.is_empty());
        assert_eq!(j.billing, JudgeBilling::Tenant);
        assert_eq!((j.max_message_bytes, j.max_output_tokens), (16_384, 512));
        assert_eq!(j.max_argument_bytes, 65_536);
        assert!(j.temperature.abs() < f64::EPSILON);
        assert!(j.reasoning_effort.is_none());
        assert!(j.response_format && !j.use_env_proxy);
        assert_eq!((j.max_concurrency, j.max_in_flight, j.cache_entries, j.cache_ttl_secs), (4, 64, 10_000, 600));
        assert!(j.extra_ca_bundle_path.is_none());
        let none = tp_load(valid_toml()).expect("loads");
        assert!(none.tool_policy.detectors.judge.is_none());
    }

    #[test]
    fn http_is_accepted_only_for_a_loopback_judge() {
        for url in ["http://127.0.0.1:9/v1", "http://localhost:9/v1", "http://[::1]:9/v1"] {
            let r = tp_load(&judge_toml(&format!("base_url = \"{url}\""))).and_then(|c| c.validate());
            assert!(r.is_ok(), "{url}: {r:?}");
        }
        let r = tp_load(&judge_toml("base_url = \"http://10.0.0.1/v1\"")).and_then(|c| c.validate());
        assert!(r.expect_err("not loopback").contains("judge.base_url"));
    }

    #[test]
    fn an_unknown_judge_key_fails() {
        let err = tp_load(&judge_toml("typo = 1")).expect_err("deny_unknown_fields");
        assert!(err.contains("typo"), "{err}");
    }

    #[test]
    fn a_file_source_opt_in_needs_a_judge_table() {
        let org = |judge: &str| format!("[[tool_policy.org]]\nid = \"{JUDGE_ORG_A}\"\nmode = \"enforce\"\n{judge}\n");
        // No judge table: judge = true is an error that names the key.
        let no_table = tp_load(&format!(
            "{}\n[tool_interception]\nenabled = true\n\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"file\", dir = \"/etc/policies\" }}\n\n{}",
            valid_toml(),
            org("judge = true")
        ))
        .and_then(|c| c.validate());
        assert!(no_table.expect_err("needs the table").contains("tool_policy.org[0].judge"));
        // With the table.
        let cfg = tp_load(&judge_toml_with("", &org("judge = true"))).expect("loads");
        cfg.validate().expect("valid");
        let want: HashSet<Uuid> = [parse_org_uuid(JUDGE_ORG_A).unwrap()].into_iter().collect();
        assert_eq!(cfg.tool_policy.org_judge(), want);
        // judge = false (and the default) opt out.
        let off = tp_load(&judge_toml_with("", &org("judge = false"))).expect("loads");
        off.validate().expect("valid");
        assert!(off.tool_policy.org_judge().is_empty());
        let dflt = tp_load(&judge_toml_with("", &org(""))).expect("loads");
        assert!(dflt.tool_policy.org_judge().is_empty());
    }

    #[test]
    fn the_judge_key_loader() {
        let cfg = tp_load(&judge_toml("")).expect("loads");
        let env = |v: Option<&str>| -> HashMap<String, String> { v.map(|v| ("JUDGE_API_KEY".to_string(), v.to_string())).into_iter().collect() };
        let key = load_judge_key(&cfg, &env(Some("k"))).expect("ok").expect("a key");
        assert_eq!(key.expose_secret(), "k");
        let unset = load_judge_key(&cfg, &env(None)).expect_err("unset");
        assert!(unset.contains("judge.api_key_env") && unset.contains("is not set"), "{unset}");
        let empty = load_judge_key(&cfg, &env(Some(""))).expect_err("empty");
        assert!(empty.contains("is empty"), "{empty}");
        let padded = load_judge_key(&cfg, &env(Some(" secret-value-xyz "))).expect_err("padded");
        assert!(!padded.contains("secret-value-xyz"), "{padded}");
        // Detectors off: no read, no error, even with the variable unset.
        let off = tp_load(&judge_toml("").replace("[tool_policy.detectors]\n", "[tool_policy.detectors]\nenabled = false\n")).expect("loads");
        assert!(load_judge_key(&off, &env(None)).expect("ok").is_none());
        // No table: None.
        let none = tp_load(valid_toml()).expect("loads");
        assert!(load_judge_key(&none, &env(None)).expect("ok").is_none());
    }

    #[test]
    fn the_judge_dump_holds_no_key_no_path_and_no_ca_path() {
        let cfg = tp_load(&judge_toml("base_url = \"https://judge.example/v1/canary-path-88\"\nextra_ca_bundle_path = \"/etc/canary-ca.pem\"")).expect("loads");
        let json = serde_json::to_string(&cfg).expect("serialises");
        let dbg = format!("{cfg:?}");
        for text in [&json, &dbg] {
            assert!(text.contains("judge.example") && text.contains("JUDGE_API_KEY"), "{text}");
            assert!(!text.contains("canary-path-88") && !text.contains("canary-ca.pem"), "{text}");
        }
    }

    #[test]
    fn parsed_url_and_always_tool_set_read_the_validated_values() {
        let cfg = tp_load(&judge_toml("always_tools = [\"shell\", \"bash\"]")).expect("loads");
        cfg.validate().expect("valid");
        let j = cfg.tool_policy.detectors.judge.as_ref().unwrap();
        assert_eq!(j.parsed_url().host_str(), Some("router.huggingface.co"));
        assert_eq!(j.always_tool_set().into_iter().collect::<Vec<_>>(), vec!["bash".to_string(), "shell".to_string()]);
    }

    #[test]
    fn the_example_judge_block_parses() {
        let example = include_str!("../gateway.toml.example");
        let start = example.find("# [tool_policy.detectors.judge]").expect("the example holds the judge block");
        let block: Vec<String> = example[start..]
            .lines()
            .take_while(|l| l.starts_with('#') && !l.trim_start_matches('#').trim().is_empty() || l.trim() == "#")
            .map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l).to_string())
            .collect();
        let cfg = tp_load(&format!("{}\n[tool_policy.detectors]\ntimeout_ms = 500\n\n{}\n", valid_toml(), block.join("\n"))).expect("the uncommented block parses");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let j = cfg.tool_policy.detectors.judge.as_ref().expect("the table");
        assert_eq!((j.timeout_ms, j.billing), (1250, JudgeBilling::Tenant));
        assert_eq!(j.max_argument_bytes, 65_536, "the example holds the argument bound");
    }

    // --- SMA-750 `[upstream.anthropic]` and `[messages]` ----------------------------------------

    fn anthropic_toml(extra: &str) -> String {
        format!("{}\n[upstream.anthropic]\n{extra}\n", valid_toml())
    }

    #[test]
    fn anthropic_and_messages_defaults_match_the_spec() {
        let cfg = tp_load(&anthropic_toml("")).expect("loads");
        let a = cfg.upstream.anthropic.as_ref().expect("the table is present");
        assert_eq!(a.base_url, "https://api.anthropic.com");
        assert_eq!(a.default_version, "2023-06-01");
        assert_eq!(a.non_stream_timeout_secs, 600);
        assert!(a.extra_ca_bundle_path.is_none());
        assert_eq!(
            cfg.messages,
            MessagesConfig {
                enabled: false,
                max_request_bytes: 33_554_432,
                max_record_bytes: 8_388_608,
                max_held_bytes: 33_554_432,
                max_hold_secs: 600,
            }
        );
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let bare = tp_load(valid_toml()).expect("loads");
        assert!(bare.upstream.anthropic.is_none());
        assert!(bare.validate().is_ok());
    }

    /// SMA-986: the table holds no key. A key in `gateway.toml` is an unknown field, so the
    /// operator sees at boot that it has no effect.
    #[test]
    fn an_api_key_in_an_upstream_table_is_ignored_with_a_warning() {
        let toml = format!(
            "{}\n[upstream.anthropic]\napi_key = \"sk-ant-secret-body\"\n",
            valid_toml().replace("[upstream.openai]\n", "[upstream.openai]\napi_key = \"sk-secret-body\"\n")
        );
        assert!(toml.contains("sk-secret-body"), "the openai key is in the file");
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &toml)?;
            let cfg = GatewayConfig::load()?;
            assert!(cfg.validate().is_ok());
            assert!(cfg.upstream.anthropic.is_some(), "the rest of the table stays");
            assert!(!serde_json::to_string(&cfg).expect("serializes").contains("secret-body"));
            assert_eq!(removed_key_settings(), REMOVED_KEY_PATHS.to_vec());
            jail.create_file("gateway.toml", valid_toml())?;
            assert!(removed_key_settings().is_empty());
            Ok(())
        });
        // Another unknown key of the table still fails the load.
        let err = tp_load(&anthropic_toml("api_kee = \"x\"")).expect_err("an unknown field");
        assert!(err.contains("api_kee"), "{err}");
    }

    #[test]
    fn an_anthropic_base_url_must_be_absolute_with_a_host() {
        for bad in [
            "api.anthropic.com",
            "/v1",
            "",
            "https://",
            "ftp://api.anthropic.com",
            "http:",
            "https://proxy.internal/anthropic#gateway",
            "https://proxy.internal/anthropic?x=1",
            "https://proxy.internal/anthropic?",
            "https://proxy.internal/anthropic#",
        ] {
            let cfg = tp_load(&anthropic_toml(&format!("base_url = \"{bad}\""))).expect("loads");
            let err = cfg.validate().expect_err(bad);
            assert!(err.contains("upstream.anthropic.base_url"), "{bad}: {err}");
        }
        for good in ["https://api.anthropic.com", "http://127.0.0.1:8080", "https://proxy.internal/anthropic"] {
            let cfg = tp_load(&anthropic_toml(&format!("base_url = \"{good}\""))).expect("loads");
            cfg.validate().unwrap_or_else(|e| panic!("{good}: {e}"));
        }
    }

    #[test]
    fn an_invalid_default_version_fails() {
        let cfg = tp_load(&anthropic_toml("default_version = \"2023\\n06\"")).expect("loads");
        let err = cfg.validate().expect_err("bad header value");
        assert!(err.contains("upstream.anthropic.default_version"), "{err}");
    }

    #[test]
    fn messages_without_the_anthropic_upstream_uses_the_defaults() {
        // SMA-986: the table holds no key, so `[messages]` does not need it; the client uses the
        // defaults of `[upstream.anthropic]`.
        let cfg = tp_load(&format!("{}\n[messages]\nenabled = true\n", valid_toml())).expect("loads");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let ok = tp_load(&format!("{}\n[messages]\nenabled = true\n", anthropic_toml(""))).expect("loads");
        assert!(ok.validate().is_ok(), "{:?}", ok.validate());
    }

    #[test]
    fn messages_validation_names_the_key() {
        for (body, key) in [
            ("max_request_bytes = 0", "messages.max_request_bytes"),
            ("max_record_bytes = 0", "messages.max_record_bytes"),
            ("max_held_bytes = 0", "messages.max_held_bytes"),
            ("max_hold_secs = 0", "messages.max_hold_secs"),
            ("max_record_bytes = 9000000\nmax_held_bytes = 8000000", "messages.max_record_bytes"),
            ("max_hold_secs = 86401", "messages.max_hold_secs"),
        ] {
            let cfg = tp_load(&format!("{}\n[messages]\n{body}\n", anthropic_toml(""))).expect("loads");
            let err = cfg.validate().expect_err(body);
            assert!(err.contains(key), "{body}: {err}");
        }
        let ok = tp_load(&format!("{}\n[messages]\nmax_hold_secs = 86400\n", anthropic_toml(""))).expect("loads");
        assert!(ok.validate().is_ok());
        let cfg = tp_load(&anthropic_toml("non_stream_timeout_secs = 0")).expect("loads");
        let err = cfg.validate().expect_err("zero timeout");
        assert!(err.contains("upstream.anthropic.non_stream_timeout_secs"), "{err}");
    }

    #[test]
    fn the_anthropic_ca_path_follows_the_openai_rule() {
        for body in ["extra_ca_bundle_path = \"\"", "extra_ca_bundle_path = \"/etc/ca.pem\\n\""] {
            let cfg = tp_load(&anthropic_toml(body)).expect("loads");
            let err = cfg.validate().expect_err(body);
            assert!(err.contains("upstream.anthropic.extra_ca_bundle_path"), "{err}");
        }
        let cfg = tp_load(&anthropic_toml("extra_ca_bundle_path = \"/etc/ca.pem\"")).expect("loads");
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn an_unknown_messages_key_fails() {
        let err = tp_load(&format!("{}\n[messages]\nenabeld = true\n", anthropic_toml(""))).expect_err("typo");
        assert!(err.contains("enabeld"), "{err}");
        let err = tp_load(&anthropic_toml("bogus = 1")).expect_err("typo");
        assert!(err.contains("bogus"), "{err}");
    }

    #[test]
    fn the_detector_default_covers_every_route_cap() {
        let cfg = tp_load(&tp_enabled_toml("")).expect("loads");
        assert_eq!(cfg.default_detector_scan_bytes(), 16_777_216);
        assert_eq!(cfg.tool_policy.detector_settings(cfg.default_detector_scan_bytes()).max_scan_bytes, 16_777_216);
        let on = tp_load(&format!("{}\n[upstream.anthropic]\n[messages]\nenabled = true\n", tp_enabled_toml(""))).expect("loads");
        assert_eq!(on.default_detector_scan_bytes(), 33_554_432);
        assert_eq!(on.tool_policy.detector_settings(on.default_detector_scan_bytes()).max_scan_bytes, 33_554_432);
        // `[messages]` off does not count its cap, even with a larger value.
        let off = tp_load(&format!("{}\n[messages]\nmax_request_bytes = 67108864\n", tp_enabled_toml(""))).expect("loads");
        assert_eq!(off.default_detector_scan_bytes(), 16_777_216);
        // An explicit value wins.
        let explicit = tp_load(&format!(
            "{}\n[upstream.anthropic]\n[messages]\nenabled = true\n[tool_policy.detectors]\nmax_scan_bytes = 100000\n",
            tp_enabled_toml("")
        ))
        .expect("loads");
        assert_eq!(explicit.tool_policy.detector_settings(explicit.default_detector_scan_bytes()).max_scan_bytes, 100_000);
    }

    // --- SMA-755 `[decision_log]` ---------------------------------------------------------------

    const DL_KEY: &str = "0123456789abcdef0123456789abcdef";

    fn dl_full_body() -> String {
        format!(
            "enabled = true\nredis_url = \"redis://:hunter2@redis.internal:6379\"\ndigest_key = \"{DL_KEY}\"\ndigest_key_id = \"2026-11\"\n\n[decision_log.nats]\nurl = \"nats://:natspw@nats.internal:4222\"\n"
        )
    }

    fn dl_toml(body: &str) -> String {
        format!("{}\n[decision_log]\n{body}\n", tp_enabled_toml(""))
    }

    fn dl_validate(body: &str) -> Result<(), String> {
        tp_load(&dl_toml(body))?.validate().map(drop)
    }

    #[test]
    fn the_decision_log_is_off_by_default() {
        let cfg = tp_load(valid_toml()).expect("loads");
        assert!(!cfg.decision_log.enabled);
        assert_eq!(cfg.decision_log.key_prefix, "paigasus:gateway");
        assert_eq!(cfg.decision_log.stream_max_len, 100_000);
        assert_eq!(cfg.decision_log.queue_capacity, 4096);
        assert!(cfg.decision_log.digest_key().is_none());
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn enabled_without_the_tool_policy_is_refused() {
        let cfg = tp_load(&format!("{}\n[decision_log]\n{}", valid_toml(), dl_full_body())).expect("loads");
        let err = cfg.validate().unwrap_err();
        assert!(err.contains("decision_log.enabled") && err.contains("tool_policy"), "{err}");
    }

    #[test]
    fn enabled_needs_redis_url_digest_key_key_id_and_nats() {
        assert!(dl_validate(&dl_full_body()).is_ok());
        let nats = "[decision_log.nats]\nurl = \"nats://n:4222\"";
        let cases = [
            ("decision_log.redis_url", format!("enabled = true\ndigest_key = \"{DL_KEY}\"\ndigest_key_id = \"k\"\n{nats}")),
            ("decision_log.digest_key ", format!("enabled = true\nredis_url = \"redis://r:6379\"\ndigest_key_id = \"k\"\n{nats}")),
            (
                "decision_log.digest_key_id",
                format!("enabled = true\nredis_url = \"redis://r:6379\"\ndigest_key = \"{DL_KEY}\"\n{nats}"),
            ),
            (
                "decision_log.nats",
                format!("enabled = true\nredis_url = \"redis://r:6379\"\ndigest_key = \"{DL_KEY}\"\ndigest_key_id = \"k\""),
            ),
        ];
        for (key, body) in cases {
            let err = dl_validate(&body).unwrap_err();
            assert!(err.contains(key), "{key}: {err}");
        }
    }

    #[test]
    fn a_digest_key_under_32_bytes_is_refused() {
        let err = dl_validate(&dl_full_body().replace(DL_KEY, "short")).unwrap_err();
        assert!(err.contains("decision_log.digest_key"), "{err}");
        let cfg = tp_load(&dl_toml(&dl_full_body())).expect("loads");
        assert!(cfg.decision_log.digest_key().is_some());
    }

    #[test]
    fn zero_capacity_and_zero_max_len_are_refused() {
        let err = dl_validate("queue_capacity = 0").unwrap_err();
        assert!(err.contains("decision_log.queue_capacity"), "{err}");
        let err = dl_validate("stream_max_len = 0").unwrap_err();
        assert!(err.contains("decision_log.stream_max_len"), "{err}");
    }

    #[test]
    fn an_empty_or_padded_key_prefix_is_refused() {
        for v in ["", " ", " paigasus", "paigasus "] {
            let err = dl_validate(&format!("key_prefix = {v:?}")).unwrap_err();
            assert!(err.contains("decision_log.key_prefix"), "{v:?}: {err}");
        }
        assert!(dl_validate("key_prefix = \"tenant-a:gateway\"").is_ok());
    }

    #[test]
    fn a_misspelt_decision_log_key_fails_extraction() {
        assert!(tp_load(&dl_toml("stream_maxlen = 1")).is_err());
        assert!(tp_load(&dl_toml("[decision_log.nats]\nurl = \"nats://n:4222\"\ncredentials_file = \"x\"")).is_err());
    }

    #[test]
    fn the_decision_log_secrets_do_not_serialize_and_debug_is_redacted() {
        let cfg = tp_load(&dl_toml(&dl_full_body())).expect("loads");
        let serialized = serde_json::to_string(&cfg).expect("serializes");
        let debug = format!("{cfg:?}");
        for text in [&serialized, &debug] {
            for secret in ["hunter2", "redis.internal", DL_KEY, "natspw", "nats.internal"] {
                assert!(!text.contains(secret), "{secret} leaked: {text}");
            }
        }
    }

    // --- SMA-802 `[decision_log.export]` ---------------------------------------------------------

    const EXPORT_BODY: &str = "[decision_log.export]\nurl = \"nats://:exportpw@export.internal:4222\"\ncreds_file = \"/etc/x.creds\"\n";

    #[test]
    fn the_export_table_is_off_by_default() {
        assert!(DecisionLogConfig::default().export.is_none());
        assert!(tp_load(valid_toml()).expect("loads").decision_log.export.is_none());
    }

    #[test]
    fn the_export_table_has_the_documented_defaults() {
        let cfg = tp_load(&dl_toml(EXPORT_BODY)).expect("loads");
        let e = cfg.decision_log.export.expect("present");
        assert_eq!(e.max_events, DEFAULT_ROUTE_MAX_EVENTS);
        assert_eq!((e.max_range_days, e.max_concurrent, e.timeout_secs), (30, 2, 60));
        assert!(e.ca_file.is_none());
    }

    #[test]
    fn the_export_table_validates_each_limit() {
        let over = MAX_ROUTE_MAX_EVENTS + 1;
        let base = "url = \"nats://n:4222\"\ncreds_file = \"c\"";
        let rows: Vec<(String, &str)> = vec![
            ("url = \"\"\ncreds_file = \"c\"".to_string(), "decision_log.export.url"),
            ("url = \"nats://n:4222\"\ncreds_file = \"\"".to_string(), "decision_log.export.creds_file"),
            (format!("{base}\nca_file = \"\""), "decision_log.export.ca_file"),
            (format!("{base}\nmax_events = 0"), "decision_log.export.max_events"),
            (format!("{base}\nmax_events = {over}"), "decision_log.export.max_events"),
            (format!("{base}\nmax_range_days = 0"), "decision_log.export.max_range_days"),
            (format!("{base}\nmax_range_days = 31"), "decision_log.export.max_range_days"),
            (format!("{base}\nmax_concurrent = 0"), "decision_log.export.max_concurrent"),
            (format!("{base}\nmax_concurrent = 33"), "decision_log.export.max_concurrent"),
            (format!("{base}\nmax_concurrent = 9223372036854775807"), "decision_log.export.max_concurrent"),
            (format!("{base}\ntimeout_secs = 0"), "decision_log.export.timeout_secs"),
            (format!("{base}\ntimeout_secs = 3601"), "decision_log.export.timeout_secs"),
            (format!("{base}\ntimeout_secs = 9223372036854775807"), "decision_log.export.timeout_secs"),
        ];
        for (body, want) in rows {
            let err = dl_validate(&format!("[decision_log.export]\n{body}")).expect_err(&body);
            assert!(err.contains(want), "{body}: {err}");
        }
        let ok = format!("[decision_log.export]\n{base}\nmax_events = {MAX_ROUTE_MAX_EVENTS}\nmax_range_days = 30");
        assert!(dl_validate(&ok).is_ok());
        for limits in ["max_concurrent = 1\ntimeout_secs = 1", "max_concurrent = 32\ntimeout_secs = 3600"] {
            let ok = format!("[decision_log.export]\n{base}\n{limits}");
            assert!(dl_validate(&ok).is_ok(), "{limits}");
        }
    }

    // --- SMA-793: `[agent_screen]` -----------------------------------------------------------

    #[test]
    fn agent_screen_defaults_to_medium() {
        let cfg = tp_load(valid_toml()).expect("loads");
        assert_eq!(cfg.agent_screen.judge_failure_severity, FailureSeverityConfig::Medium);
        let set = tp_load(&format!("{}\n[agent_screen]\njudge_failure_severity = \"high\"\n", valid_toml())).expect("loads");
        assert_eq!(set.agent_screen.judge_failure_severity, FailureSeverityConfig::High);
        let empty = tp_load(&format!("{}\n[agent_screen]\n", valid_toml())).expect("an empty table loads");
        assert_eq!(empty.agent_screen.judge_failure_severity, FailureSeverityConfig::Medium);
    }

    #[test]
    fn an_unknown_agent_screen_key_is_refused() {
        let err = tp_load(&format!("{}\n[agent_screen]\njudge_failure_severty = \"high\"\n", valid_toml())).expect_err("a misspelt key fails");
        assert!(err.contains("judge_failure_severty"), "{err}");
        assert!(
            tp_load(&format!("{}\n[agent_screen]\njudge_failure_severity = \"severe\"\n", valid_toml())).is_err(),
            "an unknown severity fails"
        );
    }

    // --- SMA-756 `[mcp]` ----------------------------------------------------------------------------

    const MCP_ORG_A: &str = "6f1c0000-0000-4000-8000-00000000000a";
    const MCP_IAM_TP: &str = "[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = { kind = \"iam\" }\n";

    fn mcp_load(extra: &str) -> GatewayConfig {
        tp_load(&format!("{}\n{extra}\n", valid_toml())).expect("loads")
    }

    /// The default detector scan budget covers the MCP request cap when `[mcp]` is on, as it
    /// covers the `[messages]` cap. An explicit `max_scan_bytes` still wins.
    #[test]
    fn the_default_scan_budget_covers_the_mcp_request_cap_when_mcp_is_on() {
        let mut cfg = mcp_load("");
        let before = cfg.default_detector_scan_bytes();
        cfg.mcp.max_request_bytes = before * 2;
        assert_eq!(cfg.default_detector_scan_bytes(), before, "[mcp] off: its cap does not count");
        cfg.mcp.enabled = true;
        assert_eq!(cfg.default_detector_scan_bytes(), before * 2, "[mcp] on: its cap counts");
        cfg.tool_policy.detectors.max_scan_bytes = Some(65_536);
        assert_eq!(cfg.tool_policy.detector_settings(cfg.default_detector_scan_bytes()).max_scan_bytes, 65_536);
    }

    #[test]
    fn mcp_is_off_by_default() {
        let cfg = tp_load(valid_toml()).expect("loads");
        let m = &cfg.mcp;
        assert!(!m.enabled);
        assert_eq!((m.max_request_bytes, m.connect_timeout_ms, m.json_timeout_ms, m.sse_idle_timeout_ms), (1_048_576, 5000, 60_000, 60_000));
        assert_eq!((m.sse_max_stream_secs, m.max_response_bytes, m.max_event_bytes), (3600, 4_194_304, 4_194_304));
        assert_eq!((m.max_streams_per_org, m.max_streams_per_principal, m.export_max_pages, m.export_max_bytes), (100, 10, 20, 4_194_304));
        assert!(m.extra_ca_bundle_path.is_none() && m.private_target.is_empty());
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
    }

    #[test]
    fn mcp_reads_the_environment_form() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_MCP__ENABLED", "true");
            jail.set_env("GATEWAY_MCP__CONNECT_TIMEOUT_MS", "250");
            let cfg = GatewayConfig::figment().extract::<GatewayConfig>().expect("loads");
            assert!(cfg.mcp.enabled);
            assert_eq!(cfg.mcp.connect_timeout_ms, 250);
            Ok(())
        });
    }

    #[test]
    fn modern_is_on_by_default_with_a_60_s_ttl_limit() {
        let cfg = tp_load(valid_toml()).expect("loads");
        assert!(cfg.mcp.modern_enabled);
        assert_eq!(cfg.mcp.list_ttl_max_ms, 60_000);
    }

    #[test]
    fn list_ttl_max_ms_bounds() {
        for ok in [0_u64, 86_400_000] {
            let cfg = mcp_load(&format!("[mcp]\nlist_ttl_max_ms = {ok}"));
            assert_eq!(cfg.mcp.list_ttl_max_ms, ok);
            assert!(cfg.validate().is_ok(), "{ok}: {:?}", cfg.validate());
        }
        let err = mcp_load("[mcp]\nlist_ttl_max_ms = 86400001").validate().expect_err("86400001");
        assert!(err.contains("mcp.list_ttl_max_ms"), "{err}");
    }

    #[test]
    fn the_modern_keys_read_from_the_environment() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", valid_toml())?;
            jail.set_env("GATEWAY_MCP__MODERN_ENABLED", "false");
            jail.set_env("GATEWAY_MCP__LIST_TTL_MAX_MS", "250");
            let cfg = GatewayConfig::figment().extract::<GatewayConfig>().expect("loads");
            assert!(!cfg.mcp.modern_enabled);
            assert_eq!(cfg.mcp.list_ttl_max_ms, 250);
            Ok(())
        });
    }

    #[test]
    fn mcp_rejects_an_unknown_key() {
        let err = tp_load(&format!("{}\n[mcp]\ntypo = 1\n", valid_toml())).expect_err("deny_unknown_fields");
        assert!(err.contains("typo"), "{err}");
    }

    // --- SMA-986 Task 14: the BYOK keys ---------------------------------------------------------------

    #[test]
    fn the_service_credential_file_is_required_without_tool_policies() {
        // No `[iam]` table, the tool policy off (the default): the file is still required (C16).
        let err = tp_load(no_iam_toml()).expect("loads").validate().expect_err("needs a file");
        assert!(err.contains("iam.service_credential_file") && err.contains("required"), "{err}");
        assert!(tp_load(valid_toml()).expect("loads").validate().is_ok());
    }

    #[test]
    fn an_empty_private_key_list_is_refused() {
        let toml = r#"
            [upstream.openai]
            [iam]
            service_credential_file = "/k"
        "#;
        let err = tp_load(toml).expect("loads").validate().expect_err("no keys");
        assert!(err.contains("model_credentials.private_key_files"), "{err}");
        let listed_none = format!("{toml}\n[model_credentials]\nprivate_key_files = []\n");
        let err = tp_load(&listed_none).expect("loads").validate().expect_err("empty list");
        assert!(err.contains("model_credentials.private_key_files"), "{err}");
    }

    #[test]
    fn a_relative_key_path_is_refused() {
        let toml = valid_toml().replace("\"/run/secrets/model-key-1\"", "\"keys/model-key-1\"");
        let err = tp_load(&toml).expect("loads").validate().expect_err("relative path");
        assert!(err.contains("model_credentials.private_key_files") && err.contains("keys/model-key-1"), "{err}");
    }

    #[test]
    fn the_private_key_files_come_from_the_environment_as_a_list() {
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("{}\n", no_iam_toml().split("[model_credentials]").next().unwrap_or_default()))?;
            jail.set_env("GATEWAY_IAM__SERVICE_CREDENTIAL_FILE", "/k");
            jail.set_env("GATEWAY_MODEL_CREDENTIALS__PRIVATE_KEY_FILES", "[\"/keys/a\", \"/keys/b\"]");
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            assert_eq!(cfg.model_credentials.private_key_files, vec![PathBuf::from("/keys/a"), PathBuf::from("/keys/b")]);
            assert!(cfg.validate().is_ok());
            Ok(())
        });
    }

    const EVENTS_NATS: &str = "[iam_events.nats]\nurl = \"nats://new:4222\"\n";
    const DEPRECATED_NATS: &str = "[tool_policy.nats]\nurl = \"nats://old:4222\"\n";

    #[test]
    fn tool_policy_nats_alone_still_works_and_warns() {
        let cfg = tp_load(&format!("{}\n{DEPRECATED_NATS}", valid_toml())).expect("loads");
        let warnings = cfg.validate().expect("the deprecated table alone is valid");
        assert_eq!(warnings, vec!["[tool_policy.nats] is deprecated; use [iam_events.nats]".to_string()]);
        assert_eq!(cfg.iam_events_nats().expect("the old table is read").url.expose_secret(), "nats://old:4222");
    }

    #[test]
    fn iam_events_nats_alone_works_with_no_warning() {
        let cfg = tp_load(&format!("{}\n{EVENTS_NATS}", valid_toml())).expect("loads");
        assert!(cfg.validate().expect("valid").is_empty());
        assert_eq!(cfg.iam_events_nats().expect("the new table is read").url.expose_secret(), "nats://new:4222");
        // The new table gets the same rules as the old one, under its own name.
        let bad = tp_load(&format!("{}\n[iam_events.nats]\nurl = \"nats://x:4222\"\nca_file = \"/ca\"\n", valid_toml())).expect("loads");
        assert!(bad.validate().expect_err("ca_file needs tls").contains("iam_events.nats.ca_file requires a tls:// url"));
    }

    #[test]
    fn both_nats_blocks_are_refused() {
        let cfg = tp_load(&format!("{}\n{EVENTS_NATS}{DEPRECATED_NATS}", valid_toml())).expect("loads");
        let err = cfg.validate().expect_err("both tables");
        assert!(err.contains("[iam_events.nats]") && err.contains("[tool_policy.nats]"), "{err}");
    }

    #[test]
    fn a_duplicate_model_private_target_org_is_refused() {
        let toml = format!(
            "{}\n[[models.private_target]]\norg = \"{MCP_ORG_A}\"\ncidrs = [\"10.0.0.0/8\"]\n[[models.private_target]]\norg = \"{}\"\ncidrs = [\"10.1.0.0/16\"]\n",
            valid_toml(),
            MCP_ORG_A.to_uppercase()
        );
        let err = tp_load(&toml).expect("loads").validate().expect_err("same org twice");
        assert!(err.contains("models.private_target") && err.contains("appears twice"), "{err}");
    }

    #[test]
    fn a_bad_model_private_target_cidr_is_refused() {
        for bad in ["10.0.0.1/8", "10.0.0.0/33", "nonsense"] {
            let toml = format!("{}\n[[models.private_target]]\norg = \"{MCP_ORG_A}\"\ncidrs = [\"{bad}\"]\n", valid_toml());
            let err = tp_load(&toml).expect("loads").validate().expect_err(bad);
            assert!(err.contains("models.private_target") && err.contains(bad), "{bad}: {err}");
        }
        let good = format!("{}\n[[models.private_target]]\norg = \"{MCP_ORG_A}\"\ncidrs = [\"10.0.0.0/8\"]\n", valid_toml());
        assert!(tp_load(&good).expect("loads").validate().is_ok());
    }

    #[test]
    fn mcp_needs_tool_policy_from_iam() {
        // Tool policy off.
        let err = mcp_load("[mcp]\nenabled = true").validate().expect_err("tool_policy off");
        assert!(err.contains("mcp.enabled") && err.contains("tool_policy"), "{err}");
        // Tool policy on with a file source.
        let file = "[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = { kind = \"file\", dir = \"/p\" }\n[mcp]\nenabled = true";
        let err = mcp_load(file).validate().expect_err("file source");
        assert!(err.contains("mcp.enabled") && err.contains("iam"), "{err}");
        // Tool policy on with the IAM source.
        let ok = format!("[tool_interception]\nenabled = true\n{MCP_IAM_TP}[mcp]\nenabled = true");
        let cfg = mcp_load(&ok);
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
    }

    #[test]
    fn a_private_target_needs_valid_cidrs_and_a_unique_org() {
        let t = |body: &str| mcp_load(&format!("[[mcp.private_target]]\n{body}")).validate();
        assert!(t(&format!("org = \"{MCP_ORG_A}\"\ncidrs = [\"10.20.0.0/16\", \"::1/128\"]")).is_ok());
        for bad in ["10.20.0.0", "10.20.0.1/16", "10.20.0.0/33", "nonsense/8", "10.20.0.0/x"] {
            let err = t(&format!("org = \"{MCP_ORG_A}\"\ncidrs = [\"{bad}\"]")).expect_err(bad);
            assert!(err.contains("mcp.private_target") && err.contains(bad), "{bad}: {err}");
        }
        let err = t(&format!("org = \"{MCP_ORG_A}\"\ncidrs = []")).expect_err("empty");
        assert!(err.contains("cidrs must not be empty"), "{err}");
        let two = |a: &str, b: &str| {
            mcp_load(&format!(
                "[[mcp.private_target]]\norg = \"{a}\"\ncidrs = [\"10.0.0.0/8\"]\n[[mcp.private_target]]\norg = \"{b}\"\ncidrs = [\"10.1.0.0/16\"]"
            ))
            .validate()
        };
        let err = two(MCP_ORG_A, MCP_ORG_A).expect_err("duplicate");
        assert!(err.contains("appears twice"), "{err}");
        let err = two(MCP_ORG_A, &MCP_ORG_A.to_uppercase()).expect_err("upper-case duplicate");
        assert!(err.contains("appears twice"), "{err}");
        assert!(two(MCP_ORG_A, "6f1c0000-0000-4000-8000-00000000000b").is_ok());
        // A bad org UUID fails at extraction.
        assert!(tp_load(&format!("{}\n[[mcp.private_target]]\norg = \"nope\"\ncidrs = [\"10.0.0.0/8\"]\n", valid_toml())).is_err());
    }

    #[test]
    fn zero_caps_and_timeouts_are_refused() {
        for key in [
            "max_request_bytes",
            "connect_timeout_ms",
            "json_timeout_ms",
            "sse_idle_timeout_ms",
            "sse_max_stream_secs",
            "max_response_bytes",
            "max_event_bytes",
            "max_streams_per_org",
            "max_streams_per_principal",
            "export_max_pages",
            "export_max_bytes",
        ] {
            let err = mcp_load(&format!("[mcp]\n{key} = 0")).validate().expect_err(key);
            assert!(err.contains(&format!("mcp.{key}")), "{key}: {err}");
        }
    }

    #[test]
    fn a_blank_or_padded_extra_ca_bundle_path_is_refused() {
        for (v, want) in [("", "must not be empty"), ("  ", "must not be empty"), (" /ca.pem", "whitespace")] {
            let err = mcp_load(&format!("[mcp]\nextra_ca_bundle_path = \"{v}\"")).validate().expect_err(v);
            assert!(err.contains("mcp.extra_ca_bundle_path") && err.contains(want), "{v:?}: {err}");
        }
        assert!(mcp_load("[mcp]\nextra_ca_bundle_path = \"/ca.pem\"").validate().is_ok());
    }

    #[test]
    fn dependency_hosts_lists_iam_nats_redis_and_providers() {
        let toml = r#"
            [iam]
            grpc_addr = "https://IAM.internal:9090"
            service_credential_file = "/k"
            [model_credentials]
            private_key_files = ["/k1"]
            [upstream.anthropic]
            base_url = "https://api.anthropic.com"
            [limits]
            backend = "redis"
            redis_url = "redis://:pw@redis-a:6380/0"
            [tool_history]
            backend = "redis"
            redis_url = "redis://redis-a:6380"
            [tool_policy.nats]
            url = "nats://user:pw@nats-a:4222"
            [decision_log]
            redis_url = "redis://[::1]"
            [decision_log.nats]
            url = "tls://nats-b"
            [decision_log.export]
            url = "tls://nats-c:4333"
            creds_file = "/c"
            [tool_policy.detectors.judge]
            base_url = "https://Judge.example:8443/v1"
            model = "m"
            api_key_env = "JUDGE_API_KEY"
        "#;
        let cfg = tp_load(&format!("[upstream.openai]\n{toml}")).expect("loads");
        let want: Vec<(String, u16)> = [
            ("::1", 6379),
            ("api.anthropic.com", 443),
            ("api.openai.com", 443),
            ("iam.internal", 9090),
            ("judge.example", 8443),
            ("nats-a", 4222),
            ("nats-b", 4222),
            ("nats-c", 4333),
            ("redis-a", 6380),
        ]
        .iter()
        .map(|(h, p)| ((*h).to_string(), *p))
        .collect();
        assert_eq!(pairs(&cfg.dependency_hosts().expect("hosts")), want);
        // SMA-986: the model clients refuse the same hosts, less the three LLM APIs.
        let models: Vec<(String, u16)> = want
            .iter()
            .filter(|(h, _)| !matches!(h.as_str(), "api.anthropic.com" | "api.openai.com" | "judge.example"))
            .cloned()
            .collect();
        assert_eq!(pairs(&cfg.model_dependency_hosts().expect("hosts")), models);
        // The default config lists IAM and OpenAI only.
        let plain = tp_load(valid_toml()).expect("loads").dependency_hosts().expect("hosts");
        assert_eq!(pairs(&plain), vec![("127.0.0.1".to_string(), 9090), ("api.openai.com".to_string(), 443)]);
        assert_eq!(plain[0].origin, "iam.grpc_addr (entry 1 of 1)");
    }

    fn pairs(hosts: &[DependencyHost]) -> Vec<(String, u16)> {
        hosts.iter().map(|h| (h.host.clone(), h.port)).collect()
    }

    /// I4: a scheme-less `host:port` gives its host.
    #[test]
    fn dependency_hosts_reads_scheme_less_entries() {
        let toml = r#"
            [tool_policy.nats]
            url = "nats://user:pw@nats-a:4222"
            [decision_log.nats]
            url = "nats-c:4333"
            [decision_log]
            redis_url = "redis-a"
        "#;
        let cfg = tp_load(&format!("{}\n{toml}", valid_toml())).expect("loads");
        let hosts = pairs(&cfg.dependency_hosts().expect("hosts"));
        for want in [("nats-a", 4222), ("nats-c", 4333), ("redis-a", 6379)] {
            assert!(hosts.iter().any(|(h, p)| h == want.0 && *p == want.1), "{want:?} in {hosts:?}");
        }
    }

    /// I4: a comma in a NATS password does not split the URL. The host is `h`.
    #[test]
    fn a_comma_in_a_nats_password_does_not_split_it() {
        let toml = "[tool_policy.nats]\nurl = \"nats://user:abc,def@h\"\n";
        let cfg = tp_load(&format!("{}\n{toml}", valid_toml())).expect("loads");
        let hosts = pairs(&cfg.dependency_hosts().expect("a comma in a password does not stop the boot"));
        assert!(hosts.iter().any(|(h, p)| h == "h" && *p == 4222), "{hosts:?}");
    }

    /// I4: a comma in a path or a query does not split a URL.
    #[test]
    fn a_comma_in_a_url_path_does_not_split_it() {
        let toml = "[upstream.anthropic]\nbase_url = \"https://proxy.example/anthropic,tenant?a=1,2\"\n";
        let cfg = tp_load(&format!("{}\n{toml}", valid_toml())).expect("loads");
        let hosts = pairs(&cfg.dependency_hosts().expect("a comma in a path does not stop the boot"));
        assert!(hosts.iter().any(|(h, p)| h == "proxy.example" && *p == 443), "{hosts:?}");
    }

    /// I4: an entry that gives no host fails the build of the list. The error holds no credential.
    #[test]
    fn a_dependency_entry_without_a_host_fails() {
        for url in ["nats://user:secret-pw@", "redis://:secret-pw@", "nats://user:secret-pw@[bad"] {
            let toml = format!("[tool_policy.nats]\nurl = \"{url}\"\n");
            let cfg = tp_load(&format!("{}\n{toml}", valid_toml())).expect("loads");
            let err = cfg.dependency_hosts().expect_err(url);
            assert!(err.contains("tool_policy.nats.url"), "{err}");
            assert!(!err.contains("secret-pw"), "{err}");
        }
    }

    #[test]
    fn the_example_mcp_block_parses_and_validates() {
        let example = include_str!("../gateway.toml.example");
        let uncomment = |marker: &str| -> Vec<String> {
            let start = example.find(marker).unwrap_or_else(|| panic!("the example holds {marker}"));
            example[start..]
                .lines()
                .take_while(|l| l.starts_with('#') && !l.trim_start_matches('#').trim().is_empty() || l.trim() == "#")
                .map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l).to_string())
                .collect()
        };
        let block = [uncomment("# [mcp]"), uncomment("# [[mcp.private_target]]")].concat();
        let cfg = tp_load(&format!("{}\n{}\n", valid_toml(), block.join("\n"))).expect("the uncommented block parses");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        assert!(!cfg.mcp.enabled, "the example keeps MCP off");
        // The two values equal the defaults, so also require that the lines exist.
        for key in ["modern_enabled", "list_ttl_max_ms"] {
            assert!(block.iter().any(|l| l.starts_with(key)), "the example holds {key}");
        }
        assert!(cfg.mcp.modern_enabled);
        assert_eq!(cfg.mcp.list_ttl_max_ms, 60_000);
        assert_eq!(cfg.mcp.extra_ca_bundle_path.as_deref(), Some("/etc/paigasus/mcp-ca.pem"));
        assert_eq!(cfg.mcp.private_target.len(), 1);
        assert_eq!(cfg.mcp.private_target[0].cidrs.len(), 2);
    }

    #[test]
    fn the_example_grpc_listener_parses_and_validates() {
        let example = include_str!("../gateway.toml.example");
        let line = example.lines().find(|l| l.starts_with("# grpc_addr = \"0.0.0.0")).expect("the example holds grpc_addr");
        let start = 1 + example.find("\n# [grpc_tls]\n").expect("the example holds the grpc_tls block");
        let block: Vec<&str> = example[start..].lines().take_while(|l| l.starts_with('#')).map(|l| l.trim_start_matches("# ")).collect();
        let cfg = tp_load(&format!("{}\n{}\n{}\n", line.trim_start_matches("# "), valid_toml(), block.join("\n"))).expect("the uncommented lines parse");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        assert_eq!(cfg.grpc_addr.map(|a| a.port()), Some(8089));
        assert!(cfg.grpc_tls.is_some());
    }

    #[test]
    fn the_example_agent_screen_block_parses() {
        let example = include_str!("../gateway.toml.example");
        let start = example.find("# [agent_screen]").expect("the example holds the agent screen block");
        let block: Vec<String> = example[start..]
            .lines()
            .take_while(|l| l.starts_with('#') && !l.trim_start_matches('#').trim().is_empty())
            .map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l).to_string())
            .collect();
        let cfg = tp_load(&format!("{}\n{}\n", valid_toml(), block.join("\n"))).expect("the uncommented block parses");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        assert_eq!(cfg.agent_screen.judge_failure_severity, FailureSeverityConfig::Medium);
    }

    #[test]
    fn the_example_export_block_parses_and_validates() {
        let example = include_str!("../gateway.toml.example");
        let start = example.find("# [decision_log.export]").expect("the example holds the export block");
        let block: Vec<String> = example[start..]
            .lines()
            .take_while(|l| l.starts_with('#') && !l.trim_start_matches('#').trim().is_empty() || l.trim() == "#")
            .map(|l| l.strip_prefix("# ").or_else(|| l.strip_prefix('#')).unwrap_or(l).to_string())
            .collect();
        let cfg = tp_load(&format!("{}\n{}\n", valid_toml(), block.join("\n"))).expect("the uncommented block parses");
        assert!(cfg.validate().is_ok(), "{:?}", cfg.validate());
        let e = cfg.decision_log.export.expect("the table");
        assert_eq!((e.max_concurrent, e.timeout_secs), (2, 60));
    }

    #[test]
    fn an_export_ca_file_with_a_plaintext_nats_url_is_rejected() {
        let body = "[decision_log.export]\nurl = \"nats://n:4222\"\ncreds_file = \"c\"\nca_file = \"/ca\"";
        let err = dl_validate(body).expect_err("ca_file implies require_tls");
        assert!(err.contains("decision_log.export.ca_file requires a tls:// url"), "{err}");
        let tls = "[decision_log.export]\nurl = \"tls://n:4222\"\ncreds_file = \"c\"\nca_file = \"/ca\"";
        assert!(dl_validate(tls).is_ok());
        let plain = "[decision_log.export]\nurl = \"nats://n:4222\"\ncreds_file = \"c\"";
        assert!(dl_validate(plain).is_ok(), "a plaintext url without a ca_file stays valid");
    }

    #[test]
    fn the_export_table_works_with_the_decision_log_off() {
        let cfg = tp_load(&dl_toml(&format!("enabled = false\n{EXPORT_BODY}"))).expect("loads");
        assert!(!cfg.decision_log.enabled && cfg.decision_log.export.is_some());
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn a_misspelt_export_key_fails_extraction() {
        assert!(tp_load(&dl_toml(&format!("{EXPORT_BODY}credentials_file = \"x\""))).is_err());
        assert!(tp_load(&dl_toml("[decision_log.export]\ncreds_file = \"c\"")).is_err(), "url is required");
    }

    #[test]
    fn the_export_url_does_not_serialize_and_debug_is_redacted() {
        let cfg = tp_load(&dl_toml(EXPORT_BODY)).expect("loads");
        let serialized = serde_json::to_string(&cfg).expect("serializes");
        let debug = format!("{cfg:?}");
        for text in [&serialized, &debug] {
            for secret in ["exportpw", "export.internal"] {
                assert!(!text.contains(secret), "{secret} leaked: {text}");
            }
        }
        assert!(serialized.contains("/etc/x.creds"), "the non-secret keys still serialize");
    }

    #[test]
    fn an_env_override_reaches_the_export_table() {
        let mut got = 0;
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &dl_toml(EXPORT_BODY))?;
            jail.set_env("GATEWAY_DECISION_LOG__EXPORT__MAX_CONCURRENT", "3");
            let cfg = GatewayConfig::figment().extract::<GatewayConfig>().map_err(|e| e.to_string())?;
            got = cfg.decision_log.export.expect("present").max_concurrent;
            Ok(())
        });
        assert_eq!(got, 3);
    }
}

#[cfg(test)]
// `figment::Jail::expect_with` fixes the `Err` type of its closure to the large `figment::Error`.
#[allow(clippy::result_large_err)]
mod call_log_tests {
    use super::*;

    const SECRET: &str = "canary-secret";
    const REDIS: &str = "redis_url = \"redis://u:canary-secret@redis.example.test\"\n";
    const NATS: &str = "url = \"tls://u:canary-secret@nats.example.test\"\n";

    fn load(toml: &str) -> Result<GatewayConfig, String> {
        let mut out = Err("unset".to_string());
        figment::Jail::expect_with(|jail| {
            jail.clear_env();
            jail.create_file("gateway.toml", toml)?;
            out = GatewayConfig::figment().extract::<GatewayConfig>().map_err(|e| e.to_string());
            Ok(())
        });
        out
    }

    /// A config with `[agents]` and `[agents.call_log]`. `nats` is the `[agents.call_log.nats]` block.
    fn toml(agents: bool, enabled: bool, fields: &str, nats: Option<&str>) -> String {
        let nats = nats.map_or(String::new(), |n| format!("[agents.call_log.nats]\n{n}"));
        format!(
            "[upstream.openai]\n\
             [model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n\
             [iam]\nservice_credential_file = \"/run/secrets/gateway-iam-key\"\n\
             [agents]\nenabled = {agents}\nthread_key_file = \"/run/secrets/thread-key\"\n\
             [agents.host]\ngrpc_addr = \"https://agent-host.example.test:9096\"\nservice_credential_file = \"/run/secrets/agent-key\"\n\
             [agents.call_log]\nenabled = {enabled}\n{fields}{nats}"
        )
    }

    #[test]
    fn the_call_log_defaults() {
        let cfg = load("[upstream.openai]\n").expect("loads");
        let log = &cfg.agents.call_log;
        assert!(!log.enabled && log.redis_url.is_none() && log.nats.is_none());
        assert_eq!((log.key_prefix.as_str(), log.stream_max_len, log.queue_capacity), ("paigasus:gateway", 100_000, 4096));
        assert_eq!(log.dependencies(), Ok(Vec::new()));
    }

    #[test]
    fn each_bad_call_log_setting_is_an_error_that_names_the_key_and_no_value() {
        let with = |line: &str| format!("{REDIS}{line}\n");
        let nats = |line: &str| format!("{NATS}{line}\n");
        // These need `enabled = true`.
        let need_enabled = [
            (false, REDIS.to_owned(), Some(NATS.to_owned()), "agents.call_log.enabled"),
            (true, String::new(), Some(NATS.to_owned()), "agents.call_log.redis_url"),
            (true, REDIS.to_owned(), None, "agents.call_log.nats"),
        ];
        for (agents, fields, nats, key) in need_enabled {
            let text = toml(agents, true, &fields, nats.as_deref());
            let err = load(&text).expect("loads").validate().expect_err(key);
            assert!(err.contains(key) && !err.contains(SECRET), "{key}: {err}");
        }
        // These are value checks. They apply also with `enabled = false`.
        let values = [
            ("redis_url = \"  \"\n".to_owned(), NATS.to_owned(), "agents.call_log.redis_url"),
            (with("key_prefix = \"\""), NATS.to_owned(), "agents.call_log.key_prefix"),
            (with("key_prefix = \"  \""), NATS.to_owned(), "agents.call_log.key_prefix"),
            (with("key_prefix = \" canary-secret\""), NATS.to_owned(), "agents.call_log.key_prefix"),
            (with("key_prefix = \"canary-secret \""), NATS.to_owned(), "agents.call_log.key_prefix"),
            (with("stream_max_len = 0"), NATS.to_owned(), "agents.call_log.stream_max_len"),
            (with("queue_capacity = 0"), NATS.to_owned(), "agents.call_log.queue_capacity"),
            (REDIS.to_owned(), "url = \"\"\n".to_owned(), "agents.call_log.nats.url"),
            (REDIS.to_owned(), nats("creds_file = \"\""), "agents.call_log.nats.creds_file"),
            (REDIS.to_owned(), nats("ca_file = \" \""), "agents.call_log.nats.ca_file"),
            (
                REDIS.to_owned(),
                "url = \"nats://u:canary-secret@nats.example.test\"\nca_file = \"/ca.pem\"\n".to_owned(),
                "agents.call_log.nats.ca_file",
            ),
        ];
        for (fields, nats, key) in values {
            for enabled in [true, false] {
                let err = load(&toml(true, enabled, &fields, Some(&nats))).expect("loads").validate().expect_err(key);
                assert!(err.contains(key) && !err.contains(SECRET), "{key}, enabled = {enabled}: {err}");
            }
        }
    }

    #[test]
    fn an_unknown_key_in_the_call_log_is_an_error() {
        for (fields, nats) in [(format!("{REDIS}digest_key = \"x\"\n"), NATS.to_owned()), (REDIS.to_owned(), format!("{NATS}token_file = \"/t\"\n"))] {
            let err = load(&toml(true, true, &fields, Some(&nats))).expect_err("an unknown key");
            assert!(err.contains("unknown field"), "{err}");
        }
    }

    #[test]
    fn the_call_log_needs_no_tool_policy() {
        let cfg = load(&toml(true, true, REDIS, Some(NATS))).expect("loads");
        assert!(!cfg.tool_policy.enabled && !cfg.decision_log.enabled);
        cfg.validate().expect("valid");
    }

    #[test]
    fn a_call_log_url_with_no_host_names_only_the_key() {
        for (fields, nats, key) in [
            ("redis_url = \"redis://:canary-secret@\"\n", NATS, "agents.call_log.redis_url"),
            (REDIS, "url = \"tls://:canary-secret@\"\n", "agents.call_log.nats.url"),
        ] {
            let cfg = load(&toml(true, true, fields, Some(nats))).expect("loads");
            let err = cfg.agents.call_log.dependencies().expect_err(key);
            assert!(err.contains(key) && !err.contains(SECRET), "{err}");
        }
    }

    #[test]
    fn a_dump_of_the_config_has_no_call_log_url() {
        let cfg = load(&toml(true, true, REDIS, Some(NATS))).expect("loads");
        for text in [format!("{cfg:?}"), serde_json::to_string(&cfg).expect("serializes")] {
            for part in [SECRET, "redis.example.test", "nats.example.test"] {
                assert!(!text.contains(part), "{text}");
            }
        }
    }
}
