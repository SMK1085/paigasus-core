// SPDX-License-Identifier: Apache-2.0

//! Server-task supervision for the `paigasus-gateway` composition root.
//!
//! [`supervise`] runs a set of long-lived server tasks on a shared graceful-shutdown
//! [`watch`] channel: it waits for the first of a shutdown signal or any task ending,
//! then broadcasts graceful shutdown to the rest and drains them, surfacing the first
//! error. This turns a metrics-listener (or upkeep) failure — previously a detached
//! task that only logged before dying — into an error that propagates out of `main`
//! (SMA-463). Mirrors `paigasus-iam`'s composition-root supervision so both services
//! share one model.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use bytes::Bytes;
use metrics::counter;
use paigasus_gateway_core::{AllowAll, ToolCallDecider};
use paigasus_kernel::tool_policy::history::HistoryDigester;
use paigasus_observability::names;
use secrecy::SecretString;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::task::TaskTracker;

use crate::adapters::agent_call_log::{AGENT_CALLS, RedisAgentCallLog, TracingAgentCallLog, prime_agent_call_log_metrics};
use crate::adapters::agent_client::{AgentClients, GuardedFetcher, GuardedProber};
use crate::adapters::agent_host::{AgentHostAddress, GrpcAgentObservations, GrpcAgentRouteSource, LinkCredential, LookupRules, ThreadKey};
use crate::adapters::decision_log::jetstream;
use crate::adapters::decision_log::lane::{DECISIONS, Lane};
use crate::adapters::decision_log::{RedisDecisionLog, RedisSlot, RelaySettings, WriterSettings, connect_loop, prime_decision_log_metrics, run_relay, run_writer};
use crate::adapters::deny_list::{DenyList, DenyName, DenyRules};
use crate::adapters::detectors::{BuiltInDetector, NonceSource, OsNonce, WebhookDetector, prime_webhook_failure_metrics};
use crate::adapters::history::HmacHistoryDigester;
use crate::adapters::http::interception::ToolInterception;
use crate::adapters::iam::AgentAuthz;
use crate::adapters::iam::client::{build_channel, build_link_channel};
use crate::adapters::judge::{JudgeBuildError, OpenAiJudge};
use crate::adapters::mcp::McpClients;
use crate::adapters::model_source::iam::IamModelRouteSource;
use crate::adapters::nats::{PolicyEvents, RouteEvents};
use crate::adapters::policy_source::file::FilePolicySource;
use crate::adapters::policy_source::iam::IamPolicySource;
use crate::adapters::upstream::{ExtraCaError, build_extra_ca_client};
use crate::adapters::usage_store::{PgUsageReader, PgUsageWriter, StoreHealth, StoreTaskTimes, UsageRetention, UsageStoreTask};
use crate::application::agent_call::AgentCallRecorder;
use crate::application::agent_credential::{AgentCredentialOpener, prime_agent_credential_metrics};
use crate::application::agent_detection::{self, FrameworkProber};
use crate::application::agent_probe::{ProbeWorker, ProbeWorkerSettings, count_task_ended};
use crate::application::agent_reports::{CallReports, ReportQueue, ReportTimes, prime_agent_observation_metrics, report_queue, run_reports};
use crate::application::agent_routes::{AgentRouteCache, AgentRouteSettings, RouteEventTarget};
use crate::application::agent_run::{AgentProxy, AgentProxyParts, AgentRunSettings, prime_agent_run_metrics};
use crate::application::agent_screen::{AgentScreen, OptIns, ScreenSettings};
use crate::application::decision_log::DecisionRecorder;
use crate::application::detectors::DetectorPipeline;
use crate::application::detectors::judge::JudgeDetector;
use crate::application::detectors::judge_cache::JudgeCache;
use crate::application::detectors::pipeline::{JudgeSelect, JudgeStage};
use crate::application::detectors::{prime_judge_metrics, prime_judge_not_configured};
use crate::application::limits::Limits;
use crate::application::mcp::{McpPolicy, McpProxy, McpSettings, ModernSettings, StreamCounter, prime_mcp_metrics};
use crate::application::request_meter::UsageCapture;
use crate::application::tool_history::ToolHistory;
use crate::application::tool_policy::{CacheSettings, CedarDecider, FindingLabels, Invalidate, PolicyCache, RequestToolPolicy, prime_tool_policy_metrics};
use crate::application::usage_fanout::UsageTasks;
use crate::application::usage_fanout::{UsageFanout, UsageQueueSettings};
use crate::config::{
    AgentsConfig, DEFAULT_JUDGE_MAX_MESSAGE_BYTES, DependencyHost, EnvReader, GatewayConfig, IamTlsConfig, JudgeBilling, JudgeConfig, PolicySourceConfig, ProcessEnv, ProviderSecrets,
    ToolHistoryConfig, UsageStoreConfig, load_judge_key, load_webhook_secrets,
};
use crate::domain::agent_probe::{AgentObservations, AgentProber};
use crate::domain::decision_log::{Entropy, TracingDecisionLog};
use crate::domain::detectors::{WebhookEntry, WebhookRegistry};
use crate::domain::limits::{ChargeDropReason, Clock, SystemClock};
use crate::domain::tool_policy::PolicySource;
use crate::domain::usage::UsageBackend;
use crate::domain::usage_read::UsageReader;

/// SMA-986: the model route source over the IAM channel. The channel is lazy, so an IAM that is down at boot
/// does not stop the gateway. `GatewayConfig::validate` requires `iam.service_credential_file` at all times.
pub fn build_model_source(config: &GatewayConfig) -> anyhow::Result<Arc<IamModelRouteSource>> {
    let credential_file = config.iam.service_credential_file.clone().expect("GatewayConfig::validate requires iam.service_credential_file");
    Ok(Arc::new(IamModelRouteSource::new(build_channel(&config.iam)?, credential_file)))
}

/// SMA-986: the model route cache over the IAM source, with the default timings (30 s, 300 s, 3600 s). It does not
/// depend on `[tool_policy] enabled` (spec 5.5). `observer` is the secret resolver: it drops the opened keys of an
/// entry with the entry (ruling F7).
pub fn build_model_routes(
    source: Arc<dyn crate::domain::model_routes::ModelRouteSource>,
    observer: Arc<dyn crate::application::model_routes::ModelRouteObserver>,
) -> Arc<crate::application::model_routes::ModelRouteCache> {
    use crate::application::model_routes::{ModelRouteCache, ModelRouteSettings};
    ModelRouteCache::new(source, ModelRouteSettings::default(), Arc::new(SystemClock), observer)
}

/// SMA-1148: the usage capture and the task of its store.
pub struct UsageRuntime {
    /// Goes into the `AppState`.
    pub capture: Arc<UsageCapture>,
    /// For the drain of the shutdown.
    pub tasks: UsageTasks,
    /// The composition root spawns it: it waits for the database and migrates.
    pub store: UsageStoreTask,
    /// The read side of the store, for `UsageService` (SMA-1158). It has its own pool and opens no
    /// connection before the first read.
    pub reader: Arc<dyn UsageReader>,
}

/// The usage capture, when `[usage] enabled = true`. It opens no connection, so a database that is down does
/// not stop the boot. It starts the worker of the queue, so it needs a Tokio runtime.
///
/// # Errors
/// No `[usage.store]`, or a database URL that is not usable.
pub fn build_usage(config: &GatewayConfig, clock: Arc<dyn Clock>, entropy: Arc<dyn Entropy>, queue: UsageQueueSettings, times: StoreTaskTimes) -> anyhow::Result<Option<UsageRuntime>> {
    if !config.usage.enabled {
        return Ok(None);
    }
    let store = config.usage.store.as_ref().context("usage.enabled = true requires [usage.store]")?;
    let health = StoreHealth::new();
    // A new backend is a new arm.
    let (backend, task, reader): (Arc<dyn UsageBackend>, UsageStoreTask, Arc<dyn UsageReader>) = match store {
        UsageStoreConfig::Postgres(postgres) => {
            let options = postgres.connect_options().map_err(anyhow::Error::msg)?;
            let retention = UsageRetention {
                record_months: postgres.record_retention_months,
                rollup_months: postgres.rollup_retention_months,
            };
            let lock_wait = Duration::from_secs(postgres.migration_lock_wait_secs);
            tracing::info!(
                kind = "postgres",
                record_retention_months = retention.record_months,
                rollup_retention_months = retention.rollup_months,
                "usage is on (SMA-1148)"
            );
            let writer = PgUsageWriter::new(options.clone(), Arc::clone(&health));
            let reader = PgUsageReader::new(options.clone(), Arc::clone(&health));
            (Arc::new(writer), UsageStoreTask::new(options, retention, lock_wait, health, times), Arc::new(reader))
        }
    };
    let (sink, tasks) = UsageFanout::start(backend, queue);
    Ok(Some(UsageRuntime {
        capture: Arc::new(UsageCapture { sink, clock, entropy }),
        tasks,
        store: task,
        reader,
    }))
}

/// SMA-1063: what the composition root wires for the external agents.
pub struct AgentRuntime {
    /// The routes of the external agents of each org.
    pub routes: Arc<AgentRouteCache>,
    /// The addresses of the agent host. No agent URL can use one of them.
    pub host_address: Arc<AgentHostAddress>,
    /// The key of the thread id binding.
    pub thread_key: ThreadKey,
    /// Each address that no agent URL can use: the dependencies, the agent host and `denied_targets`.
    pub denied: Arc<DenyList>,
    /// The agent host only, for the MCP and model clients. They do not wait for it.
    pub host_denied: Arc<DenyList>,
    /// The clients of the external agents. The calls and the probes use the same ones, so their address rules
    /// are equal (SMA-1047).
    pub clients: Arc<AgentClients>,
    /// The probe claim and the observation report of the agent host.
    observations: Arc<dyn AgentObservations>,
    /// A private target exists and `denied_targets` is empty.
    warn_on_loopback: bool,
}

impl AgentRuntime {
    /// Look up the agent host in the background, and refresh the routes, until `shutdown` changes. It never
    /// ends before that, because the end of a server task stops the gateway.
    pub async fn run(&self, mut shutdown: watch::Receiver<()>) {
        let refresh = self.routes.run_refresh(shutdown.clone());
        let mut stop_deny = shutdown.clone();
        let resolve = async {
            tokio::select! {
                _ = shutdown.changed() => {}
                () = self.host_address.resolve(LookupRules::default()) => {}
            }
        };
        let deny = async {
            tokio::select! {
                _ = stop_deny.changed() => {}
                () = async { tokio::join!(self.denied.run(DenyRules::default()), self.host_denied.run(DenyRules::default()), self.check_loopback()); } => {}
            }
        };
        tokio::join!(refresh, resolve, deny);
    }

    /// Spec section 8.6: with a forwarder on loopback, the gateway does not know the real address of the
    /// platform service behind it. The names say it only after they resolved. The first look is after the
    /// names that the agent client waits for. A name with no wait gets a second look, so it warns too.
    async fn check_loopback(&self) {
        if !self.warn_on_loopback {
            return;
        }
        self.denied.wait_ready().await;
        if !self.denied.holds_loopback() {
            self.denied.wait_all().await;
        }
        if self.denied.holds_loopback() {
            tracing::warn!(
                "a dependency of the gateway is on loopback, [[agents.private_target]] is set and agents.denied_targets is empty: an agent URL can reach the real address of a platform service; put these addresses in agents.denied_targets"
            );
        }
    }

    /// The reports of the calls, and the tasks of the probes that are not started yet (SMA-1047, SMA-1052).
    /// Each probe kind has its own worker, so a detection probe takes no place of a health probe.
    /// With `[agents.probe] enabled = false`, only the report task exists, because calls make reports too.
    #[must_use]
    pub fn observer(&self, config: &AgentsConfig, times: ObserverTimes) -> (CallReports, AgentObserver) {
        prime_agent_observation_metrics();
        let (sender, queue) = report_queue();
        let worker = |prober: Arc<dyn AgentProber>, max_parallel: usize, probe_limit: Duration| {
            let settings = ProbeWorkerSettings {
                tick: times.tick,
                first_delay_max: times.first_delay_max,
                host_pause: times.report.host_pause,
                max_parallel,
                probe_limit,
            };
            ProbeWorker::new(Arc::clone(&self.observations), prober, sender.clone(), settings)
        };
        let mut workers = Vec::new();
        if config.probe.enabled {
            let limit = Duration::from_millis(config.probe.timeout_ms);
            let prober = Arc::new(GuardedProber {
                clients: Arc::clone(&self.clients),
                limit,
            });
            workers.push(("agent probe worker", worker(prober, config.probe.max_parallel as usize, limit)));
        }
        if config.probe.enabled && config.probe.detection {
            let fetcher = Arc::new(GuardedFetcher {
                clients: Arc::clone(&self.clients),
                limit: DETECTION_REQUEST_LIMIT,
            });
            let limit = DETECTION_REQUEST_LIMIT * agent_detection::PATHS.len() as u32;
            workers.push(("agent detection worker", worker(Arc::new(FrameworkProber::new(fetcher)), DETECTION_PARALLEL, limit)));
        }
        let observer = AgentObserver {
            workers,
            queue,
            source: Arc::clone(&self.observations),
            times: times.report,
        };
        (CallReports::new(sender, times.holdback), observer)
    }

    /// The agent routes of the HTTP surface, over the parts of this runtime.
    ///
    /// # Errors
    ///
    /// A client that does not build.
    pub fn proxy(
        &self,
        config: &GatewayConfig,
        authz: Arc<dyn AgentAuthz>,
        credentials: Arc<dyn AgentCredentialOpener>,
        calls: Arc<AgentCallRecorder>,
        reports: CallReports,
    ) -> anyhow::Result<Arc<AgentProxy>> {
        let agents = &config.agents;
        let thread_key = paigasus_gateway_core::agui::ThreadKey::from_bytes(self.thread_key.as_bytes())?;
        let settings = AgentRunSettings {
            max_request_bytes: agents.max_request_bytes,
            max_stream: Duration::from_secs(agents.sse_max_stream_secs),
            idle: Duration::from_millis(agents.sse_idle_timeout_ms),
            keepalive: Duration::from_secs(agents.keepalive_secs),
            max_streams_per_org: agents.max_streams_per_org,
            max_streams_per_principal: agents.max_streams_per_principal,
            max_event_bytes: agents.max_event_bytes,
        };
        prime_agent_run_metrics();
        prime_agent_credential_metrics();
        Ok(Arc::new(AgentProxy::new(AgentProxyParts {
            routes: Arc::clone(&self.routes),
            clients: Arc::clone(&self.clients),
            authz,
            credentials,
            thread_key,
            settings,
            calls,
            reports,
        })))
    }
}

/// The times of the probe and of the reports. They are constants in the first version.
#[derive(Debug, Clone, Copy)]
pub struct ObserverTimes {
    pub tick: Duration,
    pub first_delay_max: Duration,
    /// The times of the report task. Its `host_pause` is also the pause of the probe worker.
    pub report: ReportTimes,
    pub holdback: Duration,
}

impl Default for ObserverTimes {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(15),
            first_delay_max: Duration::from_secs(15),
            report: ReportTimes::default(),
            holdback: Duration::from_secs(60),
        }
    }
}

/// The time limit of one request of the detection probe (spec SMA-1038 section 10.3).
const DETECTION_REQUEST_LIMIT: Duration = Duration::from_secs(5);
/// The detection probes that are open at the same time in one replica. Each one sends its requests one after
/// the other, so this is also the number of their open requests.
const DETECTION_PARALLEL: usize = 4;

/// The probe workers and the report task before their start (SMA-1047).
pub struct AgentObserver {
    /// The name of each task and its worker. Empty with `[agents.probe] enabled = false`.
    workers: Vec<(&'static str, ProbeWorker)>,
    queue: ReportQueue,
    source: Arc<dyn AgentObservations>,
    times: ReportTimes,
}

impl AgentObserver {
    /// Start the tasks outside the server set: the end of one of them never stops the gateway. Each task
    /// ends at the shutdown signal, and it does not wait for an open probe or an open call.
    pub fn spawn(self, shutdown: &watch::Receiver<()>) {
        let reports = run_reports(self.queue, self.source, self.times, shutdown.clone());
        watch_task("agent observation report", tokio::spawn(reports), shutdown.clone());
        for (name, worker) in self.workers {
            watch_task(name, tokio::spawn(worker.run(shutdown.clone())), shutdown.clone());
        }
    }
}

/// Report the end of a task that ran outside the server set, when no shutdown asked for it. The line does
/// not hold the `JoinError`, because its text can hold the text of a panic.
fn watch_task(name: &'static str, task: JoinHandle<()>, shutdown: watch::Receiver<()>) {
    tokio::spawn(async move {
        let ended = task.await;
        // `Ok(false)`: no shutdown signal came.
        if matches!(shutdown.has_changed(), Ok(false)) {
            let is_panic = ended.is_err_and(|error| error.is_panic());
            count_task_ended();
            tracing::error!(task = name, is_panic, "a task of the external agents ended; the gateway goes on without it");
        }
    });
}

/// SMA-1063: the external agents, only with `[agents] enabled = true`. It checks the settings and the files.
/// It makes no call and no name lookup: the agent host needs the gateway for its own start, so the gateway
/// must not need the agent host (spec section 7.5).
///
/// # Errors
///
/// A credential file, a thread key file or a TLS file that cannot be used. The error names the config key and
/// holds no content of a file.
pub async fn build_agents(config: &GatewayConfig, lookup: Arc<dyn paigasus_net_guard::Lookup>) -> anyhow::Result<Option<AgentRuntime>> {
    let agents = &config.agents;
    if !agents.enabled {
        return Ok(None);
    }
    let host = agents.host.as_ref().ok_or_else(|| anyhow::anyhow!("agents.enabled = true requires [agents.host]"))?;
    let (name, port) = host.host_port().ok_or_else(|| anyhow::anyhow!("agents.host.grpc_addr has no host"))?;
    let key_file = agents
        .thread_key_file
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("agents.enabled = true requires agents.thread_key_file"))?;
    let thread_key = ThreadKey::load(key_file).map_err(|e| anyhow::anyhow!("agents.thread_key_file: {e}"))?;
    let credential = LinkCredential {
        file: (&host.service_credential_file).into(),
        iam_file: config.iam.service_credential_file.as_ref().map(Into::into),
    };
    credential.read().await.map_err(anyhow::Error::msg)?;
    // tonic takes a CA file with no certificate and then trusts nothing. So a trial build of a client checks
    // the two CA files: a file that cannot be read, that is malformed or that is empty stops the start.
    let host_ca = match &host.tls {
        IamTlsConfig::Tls { ca_cert_path, .. } => ca_cert_path.as_deref(),
        IamTlsConfig::LoopbackInsecure => None,
    };
    for (key, path) in [("agents.host.tls ca_cert_path", host_ca), ("agents.extra_ca_bundle_path", agents.extra_ca_bundle_path.as_deref())] {
        if path.is_some() {
            build_extra_ca_client(key, path, Duration::from_millis(host.call_timeout_ms), |b| b)?;
        }
    }
    let channel = build_link_channel("agents.host", &host.grpc_addr, &host.tls, host.call_timeout_ms).map_err(anyhow::Error::msg)?;
    let (denied, host_denied) = agent_deny_lists(config, &lookup)?;
    let clients = Arc::new(AgentClients::build(agents, Arc::clone(&denied), Arc::clone(&lookup))?);
    let host_address = Arc::new(AgentHostAddress::new(name, port, lookup));
    let call_timeout = Duration::from_millis(host.call_timeout_ms);
    let observations = GrpcAgentObservations::new(channel.clone(), credential.clone(), call_timeout, Arc::clone(&host_address));
    let source = GrpcAgentRouteSource::new(channel, credential, call_timeout, Arc::clone(&host_address));
    let routes = AgentRouteCache::new(Arc::new(source), AgentRouteSettings::default());
    tracing::info!("the external agents are on (SMA-1063)");
    Ok(Some(AgentRuntime {
        routes,
        host_address,
        thread_key,
        denied,
        host_denied,
        clients,
        observations: Arc::new(observations),
        warn_on_loopback: !agents.private_target.is_empty() && agents.denied_targets.is_empty(),
    }))
}

/// SMA-1148: the refused addresses of the model and MCP clients when no agent runtime exists: the address of the
/// usage store. `None` with usage off, with agents on (the lists of the agent runtime hold the store then), and
/// for a Unix socket. The name resolves in the background, so a name that does not resolve stops no start.
pub fn build_usage_deny_list(config: &GatewayConfig, lookup: Arc<dyn paigasus_net_guard::Lookup>) -> Option<Arc<DenyList>> {
    if config.agents.enabled {
        return None;
    }
    let store = config.usage.store_dependency()?;
    let name = DenyName {
        host: store.host,
        port: store.port,
        origin: store.origin,
        wait: true,
    };
    Some(Arc::new(DenyList::new(vec![name], Vec::new(), lookup)))
}

/// The refused addresses of the agent client, and those that the MCP and model clients add (spec section 8.6).
/// Both lists hold the usage store (SMA-1148). The agent client does not wait for the store name: the store is
/// optional, so its name must not stop agent calls. Until it resolved, [`DenyList::holds_back`] refuses a target
/// on the store port or with the store host name. The Redis and the NATS of the agent call records (SMA-1044)
/// follow the same rule.
fn agent_deny_lists(config: &GatewayConfig, lookup: &Arc<dyn paigasus_net_guard::Lookup>) -> anyhow::Result<(Arc<DenyList>, Arc<DenyList>)> {
    let name = |d: DependencyHost| DenyName {
        host: d.host,
        port: d.port,
        origin: d.origin,
        wait: true,
    };
    let call_log = config.agents.call_log.dependencies().map_err(anyhow::Error::msg)?;
    // The dependencies that stop no start and no agent call.
    let optional = || {
        let hosts = config.usage.store_dependency().into_iter().chain(call_log.iter().cloned());
        hosts.map(|d| DenyName { wait: false, ..name(d) })
    };
    let mut names: Vec<DenyName> = config.agent_dependency_hosts().map_err(anyhow::Error::msg)?.into_iter().map(name).collect();
    names.extend(optional());
    let mut nets = Vec::new();
    for (i, entry) in config.agents.denied_targets.iter().enumerate() {
        if entry.contains('/') {
            nets.push(entry.parse().map_err(|_| anyhow::anyhow!("agents.denied_targets: entry {} is not a CIDR range", i + 1))?);
        } else {
            names.push(DenyName {
                host: entry.clone(),
                port: 0,
                origin: format!("agents.denied_targets (entry {})", i + 1),
                wait: true,
            });
        }
    }
    let host: Vec<DenyName> = config.agents.host_dependency().map(name).into_iter().chain(optional()).collect();
    Ok((Arc::new(DenyList::new(names, nets, Arc::clone(lookup))), Arc::new(DenyList::new(host, Vec::new(), Arc::clone(lookup)))))
}

/// SMA-995: the longest wait of the vendor key test for the status of the vendor.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// SMA-995: the test of a stored vendor key, with the default limits. `source` is the IAM source
/// itself and never the route cache: a test reads the key as it is now, also a key that no model
/// uses. `secrets` and `clients` are those of the model routes.
#[must_use]
pub fn build_credential_test(
    iam: Arc<dyn crate::adapters::iam::Iam>,
    source: Arc<dyn crate::domain::model_routes::CredentialSource>,
    secrets: Arc<crate::application::model_routes::SealedResolver>,
    clients: Arc<crate::adapters::upstream_pool::ModelClients>,
) -> Arc<crate::application::credential_test::CredentialTest> {
    use crate::application::credential_test::{CredentialTest, TestLimits};
    let probe = Arc::new(crate::adapters::vendor_probe::ModelClientsProbe { clients, timeout: PROBE_TIMEOUT });
    Arc::new(CredentialTest::new(iam, source, secrets, probe, TestLimits::default()))
}

/// The log filter for `log_level`. The HTTP and TLS crates write the address or the name of a target at
/// `debug`, for example of an external agent, and the gateway never logs these. So they stay at `info`, unless
/// `log_level` names them itself. `RUST_LOG` replaces the complete filter.
#[must_use]
pub fn log_filter(log_level: &str) -> String {
    // The last directive for a target wins.
    format!("hyper_util=info,reqwest=info,rustls=info,{log_level}")
}

/// D16: how long shutdown waits for in-flight limit charges.
pub const CHARGE_DRAIN_BUDGET: Duration = Duration::from_secs(5);

/// SMA-755 § 5.6, P-18: how long shutdown waits for the writer and the relay of a log lane. The decision log and
/// the call records (SMA-1044) drain at the same time.
pub const LANE_DRAIN_BUDGET: Duration = Duration::from_secs(2);

/// SMA-1122: how long shutdown waits for the usage records that are still in the queue.
pub const USAGE_DRAIN_BUDGET: Duration = Duration::from_secs(5);

/// Supervise a set of server tasks on a shared graceful-shutdown watch.
///
/// Waits for the first of: `shutdown` resolving (an OS signal), or any task in
/// `servers` ending (cleanly, with an error, or by panic). Then broadcasts graceful
/// shutdown via `tx` and drains the remaining tasks, returning the first error
/// observed. A clean early task return is logged (warn) but is not an error.
///
/// # Invariants
/// - Every task in `servers` must observe shutdown through a [`watch::Receiver`] cloned
///   from the same channel as `tx` **before** this function is called, so `tx.send`
///   reaches it. Receivers cloned before the first send do not wake spuriously, so the
///   first `changed().await` correctly waits.
/// - `charges`: the Redis limit store's spawned charges (SMA-677 D16). After the servers drain,
///   they get at most [`CHARGE_DRAIN_BUDGET`]; the rest are counted as dropped.
/// - `history`: the settle, append and observe tasks of the tool history (SMA-753). They drain together with the
///   charges, for at most [`CHARGE_DRAIN_BUDGET`] in all. A settle that still runs is lost and logged. It leaves its
///   events `pending`, and `pending` events still count. An observe task can wait for a settle, so one slow MCP call
///   can count as two lost tasks. A lost observe task loses the observed result event.
/// - `lanes`: the tasks of the decision log and of the call records (SMA-1044). They run outside `servers`, and each
///   lane has a shutdown watch of its own (P-18). They drain last, after the servers and after the charges, because a
///   server that stops can still record a decision or a call. All lanes drain at the same time, for at most
///   [`LANE_DRAIN_BUDGET`]. They never end the gateway.
/// - `usage`: the worker of the usage queue (SMA-1122). It drains after the servers, together with the
///   charges, for at most [`USAGE_DRAIN_BUDGET`], because a stream that ends records its usage then.
/// - Callers must pass either a non-empty `servers` or a `shutdown` that resolves; an
///   empty set with a non-resolving `shutdown` would disable both `select!` arms and
///   wait forever. The gateway always spawns its main HTTP task, so it never hits this.
pub async fn supervise(
    mut servers: JoinSet<anyhow::Result<()>>,
    shutdown: impl Future<Output = ()>,
    tx: watch::Sender<()>,
    charges: Option<TaskTracker>,
    history: Option<TaskTracker>,
    lanes: Vec<LaneTasks>,
    usage: Option<UsageTasks>,
) -> anyhow::Result<()> {
    // Stop on the first of: shutdown signal, or a server task ending.
    let early_error: Option<anyhow::Error> = tokio::select! {
        () = shutdown => {
            tracing::info!("shutdown signal received");
            None
        }
        Some(joined) = servers.join_next() => {
            match joined {
                Ok(Ok(())) => {
                    tracing::warn!("a server task exited before shutdown was requested");
                    None
                }
                Ok(Err(e)) => {
                    tracing::error!(error = %e, "a server task failed");
                    Some(e)
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "a server task panicked");
                    Some(join_err.into())
                }
            }
        }
    };

    // Ask any still-running server to shut down gracefully.
    let _ = tx.send(());

    // Drain the remaining server task(s); surface the first error.
    let mut result = early_error.map_or(Ok(()), Err);
    while let Some(joined) = servers.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(e)) if result.is_ok() => result = Err(e),
            Ok(Err(_)) => {}
            Err(join_err) if result.is_ok() => result = Err(join_err.into()),
            Err(_) => {}
        }
    }
    // The charge, history and usage drains run together, so the worst case is one budget, not three.
    tokio::join!(
        async {
            if let Some(charges) = &charges {
                drain_charges(charges, CHARGE_DRAIN_BUDGET).await;
            }
        },
        async {
            if let Some(history) = &history {
                drain_history(history, CHARGE_DRAIN_BUDGET).await;
            }
        },
        async {
            if let Some(usage) = usage {
                usage.drain(USAGE_DRAIN_BUDGET).await;
            }
        }
    );
    futures::future::join_all(lanes.into_iter().map(|lane| lane.drain(LANE_DRAIN_BUDGET))).await;
    result
}

/// The three tasks of one log lane. They run outside the server `JoinSet` (P-18): a failure of
/// one of them never stops the gateway (spec § 5.6).
pub struct LaneTasks {
    lane: &'static Lane,
    shutdown: watch::Sender<()>,
    writer: JoinHandle<()>,
    relay: JoinHandle<()>,
    connector: JoinHandle<()>,
}

/// The time that [`LaneTasks::drain`] adds to the budget before it aborts a task.
pub const LANE_DRAIN_GRACE: Duration = Duration::from_millis(500);

impl LaneTasks {
    /// The tasks and the sender of their shutdown watch. Each task must hold a receiver of `shutdown`.
    #[must_use]
    pub fn new(lane: &'static Lane, shutdown: watch::Sender<()>, writer: JoinHandle<()>, relay: JoinHandle<()>, connector: JoinHandle<()>) -> Self {
        Self {
            lane,
            shutdown,
            writer,
            relay,
            connector,
        }
    }

    /// Send the shutdown signal, then wait for the three tasks. The writer and the relay drain for at most
    /// `budget` themselves. A task that is still running `budget` plus [`LANE_DRAIN_GRACE`] after the
    /// signal is aborted.
    pub async fn drain(self, budget: Duration) {
        let Self {
            lane,
            shutdown,
            writer,
            relay,
            connector,
        } = self;
        let _ = shutdown.send(());
        let grace = budget + LANE_DRAIN_GRACE;
        tokio::join!(
            wait_task(lane, "writer", writer, grace),
            wait_task(lane, "relay", relay, grace),
            wait_task(lane, "connector", connector, grace)
        );
    }
}

async fn wait_task(lane: &Lane, name: &'static str, mut handle: JoinHandle<()>, grace: Duration) {
    match tokio::time::timeout(grace, &mut handle).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::error!(task = name, error = %e, "{}-log task ended with a panic", lane.with_article),
        Err(_) => {
            tracing::warn!(task = name, "{}-log task did not stop in time and was aborted", lane.with_article);
            handle.abort();
        }
    }
}

/// Spawn the connect loop, the writer and the relay of `lane`, with a Redis slot and a shutdown watch of their own.
/// `consumer` is the consumer name of the relay: the instance id of the recorder.
fn spawn_lane(
    lane: &'static Lane,
    redis_url: SecretString,
    js: async_nats::jetstream::Context,
    violations: jetstream::Violations,
    queue: mpsc::Receiver<Bytes>,
    settings: WriterSettings,
    consumer: String,
) -> LaneTasks {
    let relay_settings = RelaySettings::new(settings.key.clone(), consumer);
    let slot = RedisSlot::new();
    let (shutdown, rx) = watch::channel(());
    let connector = tokio::spawn(connect_loop(lane, redis_url, slot.clone(), rx.clone()));
    let writer = tokio::spawn(run_writer(lane, queue, slot.clone(), settings, rx.clone(), LANE_DRAIN_BUDGET));
    let relay = tokio::spawn(run_relay(lane, slot, js, relay_settings, violations, rx, LANE_DRAIN_BUDGET));
    LaneTasks::new(lane, shutdown, writer, relay, connector)
}

/// What the composition root wires for the decision log.
pub struct DecisionLogRuntime {
    /// The one recorder (P-8). The same `Arc` goes to the decider, the request side and the report site.
    pub recorder: Arc<DecisionRecorder>,
    /// The writer, the relay and the connect loop. `None` with `[decision_log] enabled = false`.
    pub tasks: Option<LaneTasks>,
}

/// Build the decision log from a config that passed [`GatewayConfig::validate`]. With the log off, the
/// recorder writes the tracing line only. With the log on, it builds the Redis log, spawns the connect loop,
/// the writer and the relay, and primes the metrics. It never waits for Redis or NATS: the connect loop and
/// the NATS client connect in the background, so a broker that is down does not stop the boot (spec § 5.6).
///
/// # Errors
///
/// A `[decision_log]` config that skipped `validate` (no Redis URL or no `[decision_log.nats]`), or a NATS
/// creds file that cannot be read or parsed.
pub async fn build_decision_log(config: &GatewayConfig, clock: Arc<dyn Clock>, entropy: Arc<dyn Entropy>) -> anyhow::Result<DecisionLogRuntime> {
    let dl = &config.decision_log;
    if !dl.enabled {
        return Ok(DecisionLogRuntime {
            recorder: Arc::new(DecisionRecorder::new(Arc::new(TracingDecisionLog), clock, entropy, dl.digest_key())),
            tasks: None,
        });
    }
    let redis_url = dl.redis_url.clone().ok_or_else(|| anyhow::anyhow!("decision_log.enabled = true requires decision_log.redis_url"))?;
    let nats = dl.nats.as_ref().ok_or_else(|| anyhow::anyhow!("decision_log.enabled = true requires [decision_log.nats]"))?;
    let violations = jetstream::Violations::default();
    let js = jetstream::connect(&DECISIONS, nats, violations.clone()).await?;
    let (log, queue) = RedisDecisionLog::new(dl.queue_capacity);
    let recorder = Arc::new(DecisionRecorder::new(Arc::new(log), clock, entropy, dl.digest_key()));
    prime_decision_log_metrics();

    let settings = WriterSettings {
        key: format!("{}:decisions", dl.key_prefix),
        max_len: dl.stream_max_len,
    };
    let tasks = spawn_lane(&DECISIONS, redis_url, js, violations, queue, settings, recorder.instance_id().to_string());
    tracing::info!("the decision log is on (SMA-755): tool decisions go to a Redis stream and from there to JetStream");
    Ok(DecisionLogRuntime { recorder, tasks: Some(tasks) })
}

/// What the composition root wires for the call records (SMA-1044).
pub struct AgentCallRuntime {
    /// The one recorder of the process.
    pub recorder: Arc<AgentCallRecorder>,
    /// The writer, the relay and the connect loop. `None` with `[agents.call_log] enabled = false`.
    pub tasks: Option<LaneTasks>,
}

/// Build the call records from a config that passed [`GatewayConfig::validate`]. With the log off, each record
/// is one log line, and there is no connection and no task. With the log on, the lane has its own queue, tasks,
/// Redis handle and NATS connection, and it shares none of them with the decision log. It never waits for Redis
/// or NATS, as [`build_decision_log`].
///
/// # Errors
///
/// An `[agents.call_log]` config that skipped `validate` (no Redis URL or no `[agents.call_log.nats]`), or a NATS
/// creds file that cannot be read or parsed.
pub async fn build_agent_calls(config: &GatewayConfig, clock: Arc<dyn Clock>, entropy: Arc<dyn Entropy>) -> anyhow::Result<AgentCallRuntime> {
    let log_config = &config.agents.call_log;
    if !log_config.enabled {
        return Ok(AgentCallRuntime {
            recorder: Arc::new(AgentCallRecorder::new(Arc::new(TracingAgentCallLog), clock, entropy)),
            tasks: None,
        });
    }
    let redis_url = log_config
        .redis_url
        .clone()
        .ok_or_else(|| anyhow::anyhow!("agents.call_log.enabled = true requires agents.call_log.redis_url"))?;
    let nats = log_config
        .nats
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("agents.call_log.enabled = true requires [agents.call_log.nats]"))?;
    let violations = jetstream::Violations::default();
    let js = jetstream::connect(&AGENT_CALLS, nats, violations.clone()).await?;
    let (log, queue) = RedisAgentCallLog::new(log_config.queue_capacity);
    let recorder = Arc::new(AgentCallRecorder::new(Arc::new(log), clock, entropy));
    prime_agent_call_log_metrics();

    let settings = WriterSettings {
        key: format!("{}:agent_calls", log_config.key_prefix),
        max_len: log_config.stream_max_len,
    };
    let tasks = spawn_lane(&AGENT_CALLS, redis_url, js, violations, queue, settings, recorder.instance_id().to_string());
    tracing::info!("the agent call log is on (SMA-1044): call records go to a Redis stream and from there to JetStream");
    Ok(AgentCallRuntime { recorder, tasks: Some(tasks) })
}

/// D16: close the tracker and wait at most `budget`. Returns the number of charges still running
/// then. They are lost, and counted as `gateway_limit_charges_dropped_total{reason="shutdown"}`.
pub async fn drain_charges(charges: &TaskTracker, budget: Duration) -> usize {
    charges.close();
    if tokio::time::timeout(budget, charges.wait()).await.is_ok() {
        return 0;
    }
    let lost = charges.len();
    counter!(names::GATEWAY_LIMIT_CHARGES_DROPPED_TOTAL, "reason" => ChargeDropReason::Shutdown.as_label()).increment(u64::try_from(lost).unwrap_or(u64::MAX));
    tracing::warn!(lost, "shutdown: limit charges still running after the drain budget were dropped");
    lost
}

/// Close the history tracker and wait at most `budget`. Returns the number of tasks that were lost.
async fn drain_history(history: &TaskTracker, budget: Duration) -> usize {
    history.close();
    if tokio::time::timeout(budget, history.wait()).await.is_ok() {
        return 0;
    }
    let lost = history.len();
    tracing::warn!(
        lost,
        "shutdown: tool history tasks still running after the drain budget were lost (a lost settle leaves its events pending, and a lost observe task loses the observed result)"
    );
    lost
}

/// SMA-752 D19: what the composition root wires for the tool policy.
pub struct ToolPolicyRuntime {
    /// The cache (for its refresh task) and the request side. `None` with `[tool_policy] enabled = false`.
    pub policy: Option<(Arc<PolicyCache>, Arc<RequestToolPolicy>)>,
    /// The decider for tool interception. The Cedar decider only with the tool policy on: without
    /// the request side there is no snapshot, and the Cedar decider would block every call (fail
    /// closed). Otherwise `AllowAll`, as before SMA-752.
    pub decider: Arc<dyn ToolCallDecider>,
    /// The Cedar decider behind `decider` (the same allocation), `None` with the tool policy off. It lets a
    /// test check that the decider holds the one recorder (P-8).
    pub cedar: Option<Arc<CedarDecider>>,
    /// The one decision recorder (P-8). `None` with the tool policy off: nothing is recorded.
    pub recorder: Option<Arc<DecisionRecorder>>,
    /// The one detector pipeline (SMA-855 § 6.6.4). `None` with the tool policy off or with
    /// `[tool_policy.detectors] enabled = false`.
    pub detectors: Option<Arc<DetectorPipeline>>,
    /// The tool history (SMA-753). `None` with the tool policy off or without `[tool_history]`.
    pub history: Option<Arc<ToolHistory>>,
}

/// The tool interception of the composition root, only with `[tool_interception] enabled = true`.
/// It holds the decider and the recorder of `rt`, so the report site records through the recorder
/// of the decider and of the request side (P-8).
#[must_use]
pub fn tool_interception(config: &GatewayConfig, rt: &ToolPolicyRuntime) -> Option<Arc<ToolInterception>> {
    config.tool_interception.enabled.then(|| {
        tracing::info!("tool-call interception is on (SMA-749): tool calls in chat completions are held, checked and may be rewritten");
        crate::adapters::http::interception::prime_interception_metrics();
        // SMA-752: the Cedar decider only with the tool policy on (`build_tool_policy`).
        Arc::new(ToolInterception {
            limits: config.tool_interception.limits(),
            decider: Arc::clone(&rt.decider),
            recorder: rt.recorder.clone(),
            history: rt.history.clone(),
        })
    })
}

/// The screen of agent tool calls (SMA-793 § 5.4) over the pipeline and the cache of `rt`. With the
/// tool policy or the detectors off, every screen answers `detection = disabled`. The opt-ins of an
/// org come from the policy source when it holds the tenant settings, else from the TOML. The judge
/// tokens go to the budget of `limits`.
#[must_use]
pub fn build_agent_screen(config: &GatewayConfig, rt: &ToolPolicyRuntime, limits: Option<Arc<Limits>>) -> Arc<AgentScreen> {
    let tp = &config.tool_policy;
    let settings = tp.settings();
    let opt_ins = if settings.settings_from_source {
        OptIns::Source {
            on_unavailable: settings.on_policy_unavailable,
            load_timeout: settings.load_timeout,
        }
    } else {
        OptIns::Toml {
            webhooks: tp.org_webhooks(),
            judge: tp.org_judge(),
            modes: settings.orgs.iter().map(|(org, (mode, _))| (*org, *mode)).collect(),
            unavailable_overrides: settings.orgs.iter().filter_map(|(org, (_, over))| over.map(|o| (*org, o))).collect(),
            default_mode: settings.default_mode,
            on_unavailable: settings.on_policy_unavailable,
            load_timeout: settings.load_timeout,
        }
    };
    let screen = ScreenSettings {
        judge_failure_severity: config.agent_screen.judge_failure_severity.into(),
        judge_max_message_bytes: tp.detectors.judge.as_ref().map_or(DEFAULT_JUDGE_MAX_MESSAGE_BYTES, |j| j.max_message_bytes),
        timeout: Duration::from_millis(tp.detectors.timeout_ms),
        judge_billing: tp.detectors.judge.as_ref().map_or(JudgeBilling::Tenant, |j| j.billing),
    };
    let cache = rt.policy.as_ref().map(|(cache, _)| Arc::clone(cache));
    if limits.is_some() {
        // Prime at 0, so the first skip is a visible increase.
        metrics::counter!(paigasus_observability::names::GATEWAY_AGENT_SCREEN_JUDGE_BUDGET_SKIPS_TOTAL).increment(0);
    }
    Arc::new(AgentScreen::new(rt.detectors.clone(), cache, limits, opt_ins, screen))
}

/// Build the tool policy from a config that passed [`GatewayConfig::validate`]: `settings()` panics
/// on an org id that `validate` refuses. With `enabled`, `validate` has made sure that tool
/// interception is on, that `on_policy_unavailable` is set (D9) and that a source is set.
///
/// # Errors
///
/// `enabled = true` with no `[tool_policy.source]` (a config that skipped `validate`).
pub fn build_tool_policy(config: &GatewayConfig, recorder: Arc<DecisionRecorder>, history: Option<Arc<ToolHistory>>) -> anyhow::Result<ToolPolicyRuntime> {
    build_tool_policy_with_env(config, recorder, history, &ProcessEnv)
}

/// [`build_tool_policy`] with the environment as an input: the webhook secrets come from `env`, so a
/// test needs no `set_var` (SMA-856).
///
/// # Errors
///
/// As [`build_tool_policy`], and a webhook secret or CA bundle that is not usable. The error names
/// the provider, never a secret value or a URL path.
pub fn build_tool_policy_with_env(config: &GatewayConfig, recorder: Arc<DecisionRecorder>, history: Option<Arc<ToolHistory>>, env: &dyn EnvReader) -> anyhow::Result<ToolPolicyRuntime> {
    build_tool_policy_with_usage(config, recorder, history, env, None)
}

/// [`build_tool_policy_with_env`] with the usage capture: each request to the judge model then
/// gives one usage record (SMA-1173). `None`: usage is off, and the judge writes no record.
///
/// # Errors
///
/// As [`build_tool_policy_with_env`].
pub fn build_tool_policy_with_usage(
    config: &GatewayConfig,
    recorder: Arc<DecisionRecorder>,
    history: Option<Arc<ToolHistory>>,
    env: &dyn EnvReader,
    usage: Option<Arc<UsageCapture>>,
) -> anyhow::Result<ToolPolicyRuntime> {
    if !config.tool_policy.enabled {
        if history.is_some() {
            tracing::info!("[tool_history] is set, but the tool policy is off: the history is not used");
        }
        return Ok(ToolPolicyRuntime {
            policy: None,
            decider: Arc::new(AllowAll),
            cedar: None,
            recorder: None,
            detectors: None,
            history: None,
        });
    }
    let settings = config.tool_policy.settings();
    let (source, kind): (Arc<dyn PolicySource>, &str) = match &config.tool_policy.source {
        Some(PolicySourceConfig::File { dir }) => (Arc::new(FilePolicySource::new(dir)), "file"),
        // The channel is lazy: an IAM that is down at boot does not stop the gateway.
        Some(PolicySourceConfig::Iam {}) => {
            let credential_file = config
                .iam
                .service_credential_file
                .clone()
                .expect("GatewayConfig::validate requires iam.service_credential_file with tool_policy.source kind = \"iam\"");
            (Arc::new(IamPolicySource::new(build_channel(&config.iam)?, credential_file)), "iam")
        }
        None => anyhow::bail!("tool_policy.enabled = true requires tool_policy.source"),
    };
    // The history's digester when there is a history: one digester for the literals and the stored
    // values (spec P3), and one no-key warning at boot.
    let digester = match &history {
        Some(h) => h.digester(),
        None => history_digester(config.tool_history.as_ref())?,
    };
    let cache = PolicyCache::new(source, CacheSettings::from_settings(&settings), digester);
    if settings.settings_from_source {
        // The source holds the mode of each org, so `default_mode` applies to no org (final review M-2).
        tracing::info!(
            source = kind,
            "the tool policy is on (SMA-752): tool definitions, results and calls are checked against the Cedar policies; the mode of each org comes from the source"
        );
    } else {
        tracing::info!(
            source = kind,
            mode = settings.default_mode.as_str(),
            "the tool policy is on (SMA-752): tool definitions, results and calls are checked against the Cedar policies"
        );
    }
    // SMA-857: the judge counts only with the detectors on. `load_judge_key` reads nothing with
    // the detectors off or with no judge table.
    let judge = config.tool_policy.detectors.judge.as_ref().filter(|_| config.tool_policy.detectors.enabled);
    // The labels hold every kind that a configured webhook declares (SMA-856 D17), and the judge
    // triples when a judge is configured (SMA-857 D13). One value is shared by the priming, the
    // decider and the request side.
    let mut labels = FindingLabels::with_webhook_kinds(config.tool_policy.detectors.webhook.iter().flat_map(|w| w.kinds.iter().map(String::as_str)));
    if judge.is_some() {
        labels = labels.with_judge();
    }
    let labels = Arc::new(labels);
    prime_tool_policy_metrics(&labels);
    // With the detectors off no secret is read and no client is built.
    let (secrets, judge_key) = if config.tool_policy.detectors.enabled {
        (load_webhook_secrets(config, env).map_err(anyhow::Error::msg)?, load_judge_key(config, env).map_err(anyhow::Error::msg)?)
    } else {
        (BTreeMap::new(), None)
    };
    let detectors = build_detectors(config, secrets, judge_key, usage)?;
    // D18, ruling C11: with the detectors on, every judge series that can move is primed. With no
    // judge, only `not_configured` can move (an IAM opt-in, PD11).
    if detectors.is_some() {
        if judge.is_some() {
            prime_judge_metrics();
        } else {
            prime_judge_not_configured();
        }
    }
    if let Some(pipeline) = &detectors {
        cache.set_webhook_registry(Arc::clone(pipeline.registry()));
    }
    cache.set_judge_configured(judge.is_some());
    let mut cedar = CedarDecider::new(Arc::clone(&recorder)).with_finding_labels(Arc::clone(&labels));
    if let Some(pipeline) = &detectors {
        cedar = cedar.with_detectors(
            Arc::clone(pipeline),
            config.tool_interception.limits().decide_timeout,
            config.tool_policy.detector_settings(config.default_detector_scan_bytes()),
        );
    }
    let mut request_side = RequestToolPolicy::new(Arc::clone(&cache), settings, Arc::clone(&recorder))
        .with_detectors(detectors.clone(), config.tool_policy.detector_settings(config.default_detector_scan_bytes()))
        .with_finding_labels(labels)
        .with_org_webhooks(config.tool_policy.org_webhooks())
        .with_org_judge(config.tool_policy.org_judge())
        .with_judge_text(judge.map(|j| j.max_message_bytes));
    if let Some(h) = &history {
        cedar = cedar.with_history(Arc::clone(h));
        request_side = request_side.with_history(Arc::clone(h));
    }
    let cedar = Arc::new(cedar);
    Ok(ToolPolicyRuntime {
        policy: Some((cache, Arc::new(request_side))),
        decider: Arc::clone(&cedar) as Arc<dyn ToolCallDecider>,
        cedar: Some(cedar),
        recorder: Some(recorder),
        detectors,
        history,
    })
}

/// The history digester of the gateway (SMA-753 spec P3), built once from `[tool_history]`. With no
/// table there is no history, so no key is needed and nothing is logged. A table with no
/// `digest_key` logs one boot warning: a condition on a string, bool or decimal value then has a
/// missing slot (reason `no_key`).
///
/// # Errors
///
/// A key that `GatewayConfig::validate` refuses (a config that skipped `validate`).
pub fn history_digester(config: Option<&ToolHistoryConfig>) -> anyhow::Result<Arc<dyn HistoryDigester>> {
    let Some(config) = config else {
        return Ok(Arc::new(HmacHistoryDigester::keyless()));
    };
    if config.digest_key.is_none() {
        tracing::warn!("[tool_history] has no digest_key: conditions on string, bool or decimal values have no value (missing slot, reason no_key)");
    }
    Ok(Arc::new(HmacHistoryDigester::from_config(config).map_err(anyhow::Error::msg)?))
}

/// The one detector pipeline of the gateway (SMA-855 § 6.6.4): the built-in stage and one webhook
/// detector for each `[[tool_policy.detectors.webhook]]`, in config order, and the judge stage
/// when `[tool_policy.detectors.judge]` is set (SMA-857). With `[tool_policy.detectors] enabled =
/// false` there is none, and one info line says so at boot.
///
/// # Errors
///
/// A provider with no secret in `secrets`, or a CA bundle or client that does not build. The error
/// names the provider. A judge table with no `judge_key`, or a judge key or CA bundle that is not
/// usable: the error names `tool_policy.detectors.judge`, never the key or the path (A4).
fn build_detectors(
    config: &GatewayConfig,
    mut secrets: BTreeMap<String, ProviderSecrets>,
    judge_key: Option<SecretString>,
    usage: Option<Arc<UsageCapture>>,
) -> anyhow::Result<Option<Arc<DetectorPipeline>>> {
    let settings = config.tool_policy.detector_settings(config.default_detector_scan_bytes());
    if !settings.enabled {
        tracing::info!("tool-policy detectors are off: findings come only from the kernel");
        return Ok(None);
    }
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let nonce: Arc<dyn NonceSource> = Arc::new(OsNonce);
    let mut entries = Vec::with_capacity(config.tool_policy.detectors.webhook.len());
    for w in &config.tool_policy.detectors.webhook {
        let own = secrets
            .remove(&w.name)
            .ok_or_else(|| anyhow::anyhow!("tool_policy.detectors.webhook[{}]: no secret was loaded", w.name))?;
        let detector = WebhookDetector::from_config(w, own, Arc::clone(&clock), Arc::clone(&nonce)).map_err(|e| anyhow::Error::new(e).context("a webhook detector did not build"))?;
        entries.push(WebhookEntry {
            detector: Arc::new(detector),
            orgs: w.org_scope(),
            retired: w.retired,
        });
    }
    let names: Vec<&str> = config.tool_policy.detectors.webhook.iter().map(|w| w.name.as_str()).collect();
    prime_webhook_failure_metrics(&names);
    // A4: the count only. No URL, path or secret reaches the log.
    tracing::info!(webhooks = entries.len(), "tool-policy detectors are on: the built-in stage and the configured webhook providers");
    let judge = match &config.tool_policy.detectors.judge {
        Some(cfg) => {
            let key = judge_key.ok_or_else(|| anyhow::anyhow!("tool_policy.detectors.judge.api_key_env: no key was loaded"))?;
            Some(build_judge(cfg, key, clock, usage)?)
        }
        None => None,
    };
    Ok(Some(Arc::new(DetectorPipeline::new(
        Arc::new(BuiltInDetector::new(settings.max_scan_bytes)),
        WebhookRegistry::new(entries),
        judge,
        settings.timeout,
    ))))
}

/// The judge stage of `[tool_policy.detectors.judge]` (SMA-857): the adapter, the verdict cache,
/// the detector, its own budget (D6) and its selection (D4). The boot line names the model id and
/// the host only (A4).
fn build_judge(cfg: &JudgeConfig, key: SecretString, clock: Arc<dyn Clock>, usage: Option<Arc<UsageCapture>>) -> anyhow::Result<JudgeStage> {
    let model = OpenAiJudge::from_config(cfg, key).map_err(judge_build_error)?;
    let cache = JudgeCache::new(cfg.cache_entries, Duration::from_secs(cfg.cache_ttl_secs), clock);
    let detector = JudgeDetector::new(
        Arc::new(model),
        cache,
        cfg.billing,
        cfg.failure_severity.into(),
        cfg.max_concurrency,
        cfg.max_output_tokens,
        cfg.max_argument_bytes,
    )
    .with_usage(usage);
    let url = cfg.parsed_url();
    tracing::info!(
        model = cfg.model.as_str(),
        host = url.host_str().unwrap_or_default(),
        timeout_ms = cfg.timeout_ms,
        "the judge model is on (SMA-857): selected calls of opted-in tenants are sent to the judge"
    );
    Ok(JudgeStage {
        detector: Arc::new(detector),
        timeout: Duration::from_millis(cfg.timeout_ms),
        select: JudgeSelect {
            min: cfg.min_severity.into(),
            max: cfg.max_severity.into(),
            always_tools: cfg.always_tool_set(),
        },
    })
}

/// The boot error of a judge that does not build. A4: the text holds no key, no CA bundle path and
/// no `Display` of a `reqwest::Error`. The reason is only a class.
fn judge_build_error(e: JudgeBuildError) -> anyhow::Error {
    const J: &str = "tool_policy.detectors.judge";
    match e {
        JudgeBuildError::InvalidKey => anyhow::Error::new(e),
        JudgeBuildError::Client(ExtraCaError::CaBundle { source, .. }) => match source.downcast_ref::<std::io::Error>() {
            Some(io) => anyhow::anyhow!("{J}.extra_ca_bundle_path: the CA bundle cannot be read ({}; the path is not shown)", io.kind()),
            None => anyhow::anyhow!("{J}.extra_ca_bundle_path: the CA bundle is not a usable PEM bundle of root certificates (the path is not shown)"),
        },
        JudgeBuildError::Client(ExtraCaError::Build { .. }) => {
            anyhow::anyhow!("{J}: the HTTP client of the judge did not build (the platform trust store may contain no parseable certificates)")
        }
    }
}

/// SMA-752 § 6.3.5, SMA-986: the NATS invalidation subscription for `target`, only with an
/// `[iam_events.nats]` table (or the deprecated `[tool_policy.nats]`). It does not depend on
/// `[tool_policy] enabled`. Otherwise `None`: the refresh alone keeps the caches current.
///
/// With `routes`, also the subscription on the route change events on the same client (SMA-1175).
/// `routes` is the route cache, which exists only with `[agents] enabled = true`. The caller spawns
/// [`PolicyEvents::run`] and [`RouteEvents::run`] on the server `JoinSet`.
///
/// A broker that is down is not an error: the client connects in the background.
///
/// # Errors
///
/// [`crate::adapters::nats::NatsError`] (a creds file that cannot be read or parsed, or options
/// that the client refuses).
pub async fn build_iam_events(config: &GatewayConfig, target: Arc<dyn Invalidate>, routes: Option<Arc<dyn RouteEventTarget>>) -> anyhow::Result<(Option<PolicyEvents>, Option<RouteEvents>)> {
    let Some(nats) = config.iam_events_nats() else {
        return Ok((None, None));
    };
    let (policy, routes) = crate::adapters::nats::connect_iam_events(nats, target, routes).await?;
    Ok((Some(policy), routes))
}

/// SMA-756: the MCP proxy, only with `[mcp] enabled = true`. The addresses of the gateway's own
/// dependencies are resolved once here (plan decision P-6), and every MCP client refuses them.
///
/// # Errors
///
/// `[mcp] enabled = true` with no tool policy (boot validation refuses that first), a history key
/// that does not build, or an MCP client that does not build (an unreadable `[mcp]
/// extra_ca_bundle_path`).
pub async fn build_mcp(config: &GatewayConfig, rt: &ToolPolicyRuntime, denied: Option<Arc<DenyList>>) -> anyhow::Result<Option<Arc<McpProxy>>> {
    if !config.mcp.enabled {
        return Ok(None);
    }
    let (Some((cache, _)), Some(decider)) = (rt.policy.as_ref(), rt.cedar.as_ref()) else {
        anyhow::bail!("[mcp] enabled = true needs [tool_policy] enabled = true with source = {{ kind = \"iam\" }}");
    };
    // The session id of P-5 uses the current history key. With no `[tool_history]` there is no key,
    // and each request is its own session.
    let digester = match config.tool_history.as_ref() {
        Some(history) => HmacHistoryDigester::from_config(history).map_err(anyhow::Error::msg)?,
        None => HmacHistoryDigester::keyless(),
    };
    let tool_policy = config.tool_policy.settings();
    let policy = McpPolicy {
        decider: Arc::clone(decider),
        digester: Arc::new(digester),
        on_policy_unavailable: tool_policy.on_policy_unavailable,
        load_timeout: tool_policy.load_timeout,
        detection: config.tool_policy.detector_settings(config.default_detector_scan_bytes()).enabled,
    };
    let lookup: Arc<dyn paigasus_net_guard::Lookup> = Arc::new(paigasus_net_guard::SystemLookup);
    let deps = dependency_addresses(config, lookup.as_ref(), DependencyResolve::default()).await?;
    let clients = McpClients::build_with(&config.mcp, deps, denied, lookup)?;
    let settings = McpSettings {
        max_request_bytes: config.mcp.max_request_bytes,
        max_response_bytes: config.mcp.max_response_bytes,
        registry_timeout: tool_policy.load_timeout,
        sse_idle_timeout: Duration::from_millis(config.mcp.sse_idle_timeout_ms),
        sse_max_stream: Duration::from_secs(config.mcp.sse_max_stream_secs),
        max_event_bytes: config.mcp.max_event_bytes,
        export_max_pages: config.mcp.export_max_pages,
        export_max_bytes: config.mcp.export_max_bytes,
    };
    let streams = StreamCounter::new(config.mcp.max_streams_per_org, config.mcp.max_streams_per_principal);
    prime_mcp_metrics();
    tracing::info!("the MCP routes are on (SMA-756)");
    let modern = ModernSettings {
        enabled: config.mcp.modern_enabled,
        list_ttl_max_ms: config.mcp.list_ttl_max_ms,
    };
    Ok(Some(Arc::new(McpProxy::new(clients, Arc::clone(cache), streams, settings, policy).with_modern(modern))))
}

/// How [`resolve_dependencies`] waits for DNS at boot.
#[derive(Debug, Clone, Copy)]
struct DependencyResolve {
    /// The time limit of one lookup.
    timeout: Duration,
    /// The number of lookups of one host before the boot fails.
    attempts: u32,
    /// The wait before the second lookup; it doubles for each next one.
    backoff: Duration,
}

impl Default for DependencyResolve {
    fn default() -> Self {
        DependencyResolve {
            timeout: Duration::from_secs(5),
            attempts: 3,
            backoff: Duration::from_millis(500),
        }
    }
}

/// The addresses of the dependency hosts of `config` (P-6, § 5.8: the gateway always refuses its
/// own dependencies).
///
/// # Errors
///
/// An entry with no host, or a host that does not resolve, fails the boot. The error names the
/// config key and the position of the entry only, never the entry text or a host taken from it.
async fn dependency_addresses(config: &GatewayConfig, lookup: &dyn paigasus_net_guard::Lookup, rules: DependencyResolve) -> anyhow::Result<Vec<std::net::IpAddr>> {
    let hosts = config.dependency_hosts().map_err(anyhow::Error::msg)?;
    resolve_dependencies(&hosts, lookup, rules, MCP_DEPENDENCIES).await
}

/// SMA-986: the upstream model clients and their pool. The guarded clients refuse the addresses of
/// [`GatewayConfig::model_dependency_hosts`], resolved at boot as for the MCP clients, and those of
/// `denied` (the agent host).
///
/// # Errors
///
/// A dependency host that does not resolve, or a client that does not build (an unreadable extra CA
/// bundle).
pub async fn build_model_clients(config: &GatewayConfig, denied: Option<Arc<DenyList>>) -> anyhow::Result<crate::adapters::upstream_pool::ModelClients> {
    let lookup: Arc<dyn paigasus_net_guard::Lookup> = Arc::new(paigasus_net_guard::SystemLookup);
    let hosts = config.model_dependency_hosts().map_err(anyhow::Error::msg)?;
    let deps = resolve_dependencies(&hosts, lookup.as_ref(), DependencyResolve::default(), MODEL_DEPENDENCIES).await?;
    Ok(crate::adapters::upstream_pool::ModelClients::build_with(config, deps, denied, lookup)?)
}

/// Who refuses the dependency addresses: the feature and the clients, for the error text.
#[derive(Debug, Clone, Copy)]
struct DependencyUse {
    when: &'static str,
    who: &'static str,
    /// The subject of the warn line of a failed lookup.
    host: &'static str,
}

const MCP_DEPENDENCIES: DependencyUse = DependencyUse {
    when: "[mcp] enabled = true",
    who: "the MCP clients",
    host: "an MCP dependency host",
};

const MODEL_DEPENDENCIES: DependencyUse = DependencyUse {
    when: "the model routes",
    who: "the model clients",
    host: "a model dependency host",
};

/// The addresses of the dependency hosts. The hosts resolve concurrently; each lookup has its own
/// time limit, and a failed lookup is tried again after a short wait.
///
/// # Errors
///
/// A host that gives no address after every attempt fails the boot: without its address the MCP
/// clients could not refuse it. The error and the log name the config key and the position of the
/// entry only. A host can come from a part of a URL that holds a credential, so neither prints the
/// host or the port.
async fn resolve_dependencies(hosts: &[DependencyHost], lookup: &dyn paigasus_net_guard::Lookup, rules: DependencyResolve, usage: DependencyUse) -> anyhow::Result<Vec<std::net::IpAddr>> {
    let results = futures::future::join_all(hosts.iter().map(|h| resolve_one(h, lookup, rules, usage))).await;
    let mut out = Vec::new();
    for (host, result) in hosts.iter().zip(results) {
        match result {
            Ok(ips) => out.extend(ips),
            Err(detail) => anyhow::bail!(
                "{}: the dependency address {} does not resolve ({detail}); {} must refuse its addresses",
                usage.when,
                host.origin,
                usage.who
            ),
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// One host, with the time limit and the retries of `rules`. `Err` holds the last failure text.
async fn resolve_one(dep: &DependencyHost, lookup: &dyn paigasus_net_guard::Lookup, rules: DependencyResolve, usage: DependencyUse) -> Result<Vec<std::net::IpAddr>, String> {
    let mut wait = rules.backoff;
    let mut last = String::from("no attempt");
    for attempt in 1..=rules.attempts.max(1) {
        if attempt > 1 {
            tokio::time::sleep(wait).await;
            wait = wait.saturating_mul(2);
        }
        match tokio::time::timeout(rules.timeout, lookup.lookup(&dep.host, dep.port)).await {
            Ok(Ok(addrs)) if !addrs.is_empty() => return Ok(addrs.iter().map(std::net::SocketAddr::ip).collect()),
            Ok(Ok(_)) => last = "no address".to_owned(),
            Ok(Err(e)) => last = e.to_string(),
            Err(_) => last = "lookup timed out".to_owned(),
        }
        tracing::warn!(dependency = %dep.origin, attempt, "{} did not resolve: {last}", usage.host);
    }
    Err(last)
}

#[cfg(test)]
mod mcp_tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::{IpAddr, SocketAddr};
    use std::sync::Mutex;

    use metrics_util::debugging::DebuggingRecorder;

    use crate::domain::agent_probe::{ClaimedWork, ObservationReport, ProbeKind};
    use crate::domain::agent_routes::{AgentProtocol, AgentRoute, AgentSourceError, CredentialResult};
    use crate::test_support::{FakeObservations, counter};

    /// A lookup that fails the first `failures[host]` calls for a host, then answers `127.0.0.1`.
    /// A host with `u32::MAX` failures never resolves.
    struct Flaky {
        failures: HashMap<&'static str, u32>,
        calls: Mutex<HashMap<String, u32>>,
    }

    impl paigasus_net_guard::Lookup for Flaky {
        fn lookup(&self, host: &str, port: u16) -> futures::future::BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            let mut calls = self.calls.lock().unwrap();
            let n = calls.entry(host.to_owned()).or_insert(0);
            *n += 1;
            let fail = *n <= self.failures.get(host).copied().unwrap_or(0);
            Box::pin(async move {
                if fail {
                    Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no such test name"))
                } else {
                    Ok(vec![SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port)])
                }
            })
        }
    }

    fn fast() -> DependencyResolve {
        DependencyResolve {
            timeout: Duration::from_millis(200),
            attempts: 3,
            backoff: Duration::from_millis(1),
        }
    }

    /// Answers `10.0.0.1` for each name, and `10.9.9.9` for `db.example.test` while `store` is true.
    #[derive(Default)]
    struct StoreName {
        store: std::sync::atomic::AtomicBool,
    }

    impl paigasus_net_guard::Lookup for StoreName {
        fn lookup(&self, host: &str, port: u16) -> futures::future::BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            let ip = if host == "db.example.test" {
                self.store.load(std::sync::atomic::Ordering::SeqCst).then(|| IpAddr::from([10, 9, 9, 9]))
            } else {
                Some(IpAddr::from([10, 0, 0, 1]))
            };
            Box::pin(async move { ip.map(|ip| vec![SocketAddr::new(ip, port)]).ok_or_else(|| std::io::Error::other("no such name")) })
        }
    }

    fn store_config(usage: bool, agents: bool) -> GatewayConfig {
        let mut toml = format!("[usage]\nenabled = {usage}\n[usage.store]\nkind = \"postgres\"\ndatabase_url = \"postgres://u:p@db.example.test/usage\"\n");
        if agents {
            toml.push_str(
                "[agents]\nenabled = true\n[agents.host]\ngrpc_addr = \"https://agent-host.example.test:9096\"\n\
                 service_credential_file = \"/k\"\n[agents.host.tls]\nmode = \"tls\"\n",
            );
        }
        load(&toml)
    }

    #[tokio::test(start_paused = true)]
    async fn the_usage_store_is_a_refused_address_with_and_without_agents() {
        let store: IpAddr = IpAddr::from([10, 9, 9, 9]);
        let spawn = |list: &Arc<DenyList>| {
            let list = Arc::clone(list);
            tokio::spawn(async move { list.run(DenyRules::default()).await });
        };

        // Agents off: a list for the store alone.
        let lookup = Arc::new(StoreName::default());
        lookup.store.store(true, std::sync::atomic::Ordering::SeqCst);
        let cfg = store_config(true, false);
        let list = build_usage_deny_list(&cfg, lookup.clone()).expect("a list");
        spawn(&list);
        list.wait_ready().await;
        assert!(list.denies(store));
        assert!(cfg.model_dependency_hosts().unwrap().iter().all(|h| h.host != "db.example.test"));
        assert!(build_usage_deny_list(&store_config(false, false), lookup).is_none());

        // Agents on: both lists of the agent runtime hold the store, and there is no third list.
        let lookup = Arc::new(StoreName::default());
        let cfg = store_config(true, true);
        assert!(build_usage_deny_list(&cfg, lookup.clone()).is_none());
        assert!(cfg.model_dependency_hosts().unwrap().iter().all(|h| h.host != "db.example.test"));
        let dyn_lookup: Arc<dyn paigasus_net_guard::Lookup> = lookup.clone();
        let (denied, host_denied) = agent_deny_lists(&cfg, &dyn_lookup).expect("lists");
        spawn(&denied);
        spawn(&host_denied);
        tokio::time::sleep(Duration::from_secs(40)).await;
        // The agent client does not wait for the store name. It holds back what can be the store.
        assert!(denied.ready() && !denied.denies(store));
        assert!(denied.holds_back("db.example.test", 1) && denied.holds_back("elsewhere.example.test", 5432));
        assert!(!denied.holds_back("elsewhere.example.test", 443));
        lookup.store.store(true, std::sync::atomic::Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(60), denied.wait_all()).await.expect("resolved");
        tokio::time::sleep(Duration::from_secs(60)).await;
        // From now the address is refused, on each port, and the store port elsewhere is not.
        assert!(denied.denies(store) && host_denied.denies(store));
        assert!(!denied.holds_back("elsewhere.example.test", 5432) && !denied.holds_back("db.example.test", 1));
    }

    /// SMA-1148: the warning about a dependency on loopback does not wait for a store name that does not
    /// resolve.
    #[tokio::test]
    async fn the_loopback_warning_does_not_wait_for_the_store_name() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let dir = tempfile::TempDir::new().expect("dir");
        let (key, credential) = (dir.path().join("key"), dir.path().join("credential"));
        std::fs::write(&key, [7_u8; 32]).expect("key");
        std::fs::write(&credential, "pg_credential").expect("credential");
        let mut cfg = store_config(true, true);
        cfg.agents.thread_key_file = Some(key);
        cfg.agents.host.as_mut().expect("a host").service_credential_file = credential.display().to_string();
        cfg.agents.private_target = vec![crate::config::PrivateTarget {
            org: uuid::Uuid::from_u128(1),
            cidrs: vec!["10.20.0.0/16".to_owned()],
        }];
        // The IAM address of the test config is on loopback, and the store name never resolves.
        let agents = build_agents(&cfg, Arc::new(StoreName::default())).await.expect("builds").expect("agents");
        let resolve = async { tokio::join!(agents.denied.run(DenyRules::default()), agents.check_loopback()) };
        let _ = tokio::time::timeout(Duration::from_secs(2), resolve).await;
        assert!(logs.text().contains("an agent URL can reach the real address"), "{}", logs.text());
    }

    /// Answers `10.0.0.1` for each name. The two names of the call log answer only while `calls` is true.
    #[derive(Default)]
    struct CallLogNames {
        calls: std::sync::atomic::AtomicBool,
    }

    const CALL_REDIS: &str = "calls-redis.example.invalid";
    const CALL_NATS: &str = "calls-nats.example.invalid";

    impl paigasus_net_guard::Lookup for CallLogNames {
        fn lookup(&self, host: &str, port: u16) -> futures::future::BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            let on = self.calls.load(std::sync::atomic::Ordering::SeqCst);
            let ip = match host {
                CALL_REDIS => on.then(|| IpAddr::from([10, 9, 9, 7])),
                CALL_NATS => on.then(|| IpAddr::from([10, 9, 9, 8])),
                _ => Some(IpAddr::from([10, 0, 0, 1])),
            };
            Box::pin(async move { ip.map(|ip| vec![SocketAddr::new(ip, port)]).ok_or_else(|| std::io::Error::other("no such name")) })
        }
    }

    /// Agents on, usage off, and the call log with no port in its URLs.
    fn call_log_config(enabled: bool) -> GatewayConfig {
        load(&format!(
            "[agents]\nenabled = true\n[agents.host]\ngrpc_addr = \"https://agent-host.example.test:9096\"\n\
             service_credential_file = \"/k\"\n[agents.host.tls]\nmode = \"tls\"\n\
             [agents.call_log]\nenabled = {enabled}\nredis_url = \"redis://{CALL_REDIS}\"\n\
             [agents.call_log.nats]\nurl = \"tls://{CALL_NATS}\"\n"
        ))
    }

    fn lists(config: &GatewayConfig, lookup: &Arc<CallLogNames>) -> (Arc<DenyList>, Arc<DenyList>) {
        let dyn_lookup: Arc<dyn paigasus_net_guard::Lookup> = lookup.clone();
        let (denied, host_denied) = agent_deny_lists(config, &dyn_lookup).expect("lists");
        for list in [&denied, &host_denied] {
            let list = Arc::clone(list);
            tokio::spawn(async move { list.run(DenyRules::default()).await });
        }
        (denied, host_denied)
    }

    #[tokio::test]
    async fn a_call_log_name_that_does_not_resolve_does_not_stop_the_start() {
        let dir = tempfile::TempDir::new().expect("dir");
        let (key, credential) = (dir.path().join("key"), dir.path().join("credential"));
        std::fs::write(&key, [7_u8; 32]).expect("key");
        std::fs::write(&credential, "pg_credential").expect("credential");
        let mut cfg = call_log_config(true);
        cfg.agents.thread_key_file = Some(key);
        cfg.agents.host.as_mut().expect("a host").service_credential_file = credential.display().to_string();
        let lookup = Arc::new(CallLogNames::default());
        build_agents(&cfg, lookup.clone()).await.expect("builds").expect("agents");
        // The model clients use the system lookup. The `.invalid` names never resolve there.
        build_model_clients(&cfg, None).await.expect("the model clients");
        // The names that the MCP clients resolve at the start.
        dependency_addresses(&cfg, lookup.as_ref(), fast()).await.expect("the MCP clients");
    }

    #[tokio::test(start_paused = true)]
    async fn the_deny_lists_are_ready_while_a_call_log_name_does_not_resolve() {
        let (denied, host_denied) = lists(&call_log_config(true), &Arc::new(CallLogNames::default()));
        tokio::time::sleep(Duration::from_secs(40)).await;
        for list in [&denied, &host_denied] {
            assert!(list.ready());
            for (host, port) in [("elsewhere.example.test", 6379), ("elsewhere.example.test", 4222), (CALL_REDIS, 1), (CALL_NATS, 1)] {
                assert!(list.holds_back(host, port), "{host}:{port}");
            }
            assert!(!list.holds_back("elsewhere.example.test", 443));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_resolved_call_log_address_is_refused() {
        let lookup = Arc::new(CallLogNames::default());
        lookup.calls.store(true, std::sync::atomic::Ordering::SeqCst);
        let (denied, host_denied) = lists(&call_log_config(true), &lookup);
        tokio::time::timeout(Duration::from_secs(60), async { tokio::join!(denied.wait_all(), host_denied.wait_all()) })
            .await
            .expect("resolved");
        for list in [&denied, &host_denied] {
            assert!(list.denies(IpAddr::from([10, 9, 9, 7])) && list.denies(IpAddr::from([10, 9, 9, 8])));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_log_that_is_off_adds_no_refused_address() {
        let (denied, host_denied) = lists(&call_log_config(false), &Arc::new(CallLogNames::default()));
        tokio::time::sleep(Duration::from_secs(40)).await;
        for list in [&denied, &host_denied] {
            assert!(!list.holds_back(CALL_REDIS, 6379) && !list.holds_back(CALL_NATS, 4222));
        }
    }

    #[test]
    fn the_call_log_is_not_in_the_list_that_stops_the_start() {
        let cfg = call_log_config(true);
        for hosts in [cfg.dependency_hosts(), cfg.model_dependency_hosts(), cfg.agent_dependency_hosts()] {
            let hosts = hosts.expect("hosts");
            assert!(hosts.iter().all(|h| !h.origin.starts_with("agents.call_log")), "{hosts:?}");
        }
    }

    /// An agent host whose claim panics.
    struct PanicsInClaim;

    #[async_trait::async_trait]
    impl AgentObservations for PanicsInClaim {
        async fn claim(&self, kind: ProbeKind, _: u32) -> Result<ClaimedWork, AgentSourceError> {
            match kind {
                ProbeKind::Health => panic!("canary-panic-text"),
                ProbeKind::Detection => std::future::pending().await,
            }
        }

        async fn report(&self, _: &[ObservationReport]) -> Result<(), AgentSourceError> {
            Ok(())
        }
    }

    /// An agent runtime with resolved names and `observations` in place of the agent host.
    async fn observer_runtime(probe: bool, observations: Arc<dyn AgentObservations>) -> (AgentRuntime, GatewayConfig, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().expect("dir");
        let (key, credential) = (dir.path().join("key"), dir.path().join("credential"));
        std::fs::write(&key, [7_u8; 32]).expect("key");
        std::fs::write(&credential, "pg_credential").expect("credential");
        let mut cfg = load("[agents]\nenabled = true\n[agents.host]\ngrpc_addr = \"https://agent-host.example.test:9096\"\nservice_credential_file = \"/k\"\n[agents.host.tls]\nmode = \"tls\"\n");
        cfg.agents.thread_key_file = Some(key);
        cfg.agents.host.as_mut().expect("a host").service_credential_file = credential.display().to_string();
        cfg.agents.probe.enabled = probe;
        let mut agents = build_agents(&cfg, Arc::new(StoreName::default())).await.expect("builds").expect("agents");
        agents.observations = observations;
        let denied = Arc::clone(&agents.denied);
        tokio::spawn(async move { denied.run(DenyRules::default()).await });
        agents.denied.wait_ready().await;
        (agents, cfg, dir)
    }

    fn probe_times() -> ObserverTimes {
        ObserverTimes {
            tick: Duration::from_millis(50),
            first_delay_max: Duration::ZERO,
            ..ObserverTimes::default()
        }
    }

    #[test]
    fn the_production_times_of_the_probe_and_of_the_reports() {
        let ObserverTimes {
            tick,
            first_delay_max,
            report: ReportTimes { flush_after, host_pause },
            holdback,
        } = ObserverTimes::default();
        assert_eq!([tick, first_delay_max, host_pause, flush_after, holdback], [15, 15, 300, 1, 60].map(Duration::from_secs));
    }

    /// SMA-1047: a defect of an optional probe must not stop the model traffic.
    #[tokio::test]
    async fn a_panic_in_the_probe_worker_does_not_stop_the_gateway() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _recorder = metrics::set_default_local_recorder(&recorder);
        // One snapshot clears the counters, so this adds them up.
        let mut ended = 0;
        let mut task_ended = || {
            ended += counter(&snapshotter, names::GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL, &[("reason", "task_ended")]).unwrap_or(0);
            ended
        };
        let (agents, cfg, _dir) = observer_runtime(true, Arc::new(PanicsInClaim)).await;
        let (_reports, observer) = agents.observer(&cfg.agents, probe_times());
        let (tx, rx) = watch::channel(());
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let mut servers = JoinSet::new();
        let mut server = rx.clone();
        servers.spawn(async move {
            let _ = server.changed().await;
            Ok(())
        });
        observer.spawn(&rx);
        let shutdown = async {
            let _ = stopped.await;
        };
        let gateway = tokio::spawn(supervise(servers, shutdown, tx, None, None, Vec::new(), None));

        tokio::time::timeout(Duration::from_secs(20), async {
            while task_ended() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the end of the worker is counted");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!gateway.is_finished(), "the gateway still runs");
        let text = logs.text();
        assert_eq!(text.matches("a task of the external agents ended").count(), 1, "{text}");
        assert!(text.contains("agent probe worker") && !text.contains("canary-panic-text"), "{text}");

        stop.send(()).expect("the gateway listens");
        gateway.await.expect("no panic").expect("a clean end");
        // The report task ended because of the shutdown.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(task_ended(), 1);
    }

    /// SMA-1047 P14: calls make reports also with the probe off.
    #[tokio::test(start_paused = true)]
    async fn with_the_probe_off_only_the_report_task_runs() {
        let source = Arc::new(FakeObservations::default());
        let (agents, cfg, _dir) = observer_runtime(false, source.clone()).await;
        let (reports, observer) = agents.observer(&cfg.agents, ObserverTimes::default());
        let (_tx, rx) = watch::channel(());
        observer.spawn(&rx);
        let route = AgentRoute {
            agent_id: uuid::Uuid::from_u128(1),
            label: "bot".to_owned(),
            description: String::new(),
            url: "https://agent.example.test/run".to_owned(),
            protocol: AgentProtocol::AgUi,
            protocol_version: String::new(),
            generation: 1,
            entry_paths: Default::default(),
            allow_system_messages: false,
            sealed_credential: None,
            credential_result: CredentialResult::NotKnown,
        };
        reports.observe(uuid::Uuid::from_u128(1), &route, CredentialResult::Accepted);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(source.claims().is_empty());
        assert_eq!(source.reports().len(), 1);
    }

    fn build(config: &GatewayConfig) -> Option<UsageRuntime> {
        use crate::domain::decision_log::OsEntropy;
        build_usage(config, Arc::new(SystemClock), Arc::new(OsEntropy), UsageQueueSettings::default(), StoreTaskTimes::default()).expect("builds")
    }

    #[tokio::test]
    async fn usage_off_builds_nothing() {
        assert!(build(&store_config(false, false)).is_none());
    }

    /// A store that is down does not stop the boot, and the drain of the shutdown ends.
    #[tokio::test]
    async fn usage_on_builds_with_no_database() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr");
        let cfg = load(&format!(
            "[usage]\nenabled = true\n[usage.store]\nkind = \"postgres\"\ndatabase_url = \"postgres://u:p@{closed}/usage\"\n"
        ));
        let started = std::time::Instant::now();
        let runtime = build(&cfg).expect("usage is on");
        assert!(started.elapsed() < Duration::from_secs(1));
        tokio::time::timeout(Duration::from_secs(5), runtime.tasks.drain(Duration::from_millis(100)))
            .await
            .expect("the drain ends");
    }

    fn dep(host: &str, port: u16, origin: &str) -> DependencyHost {
        DependencyHost {
            host: host.to_owned(),
            port,
            origin: origin.to_owned(),
        }
    }

    fn hosts() -> Vec<DependencyHost> {
        vec![dep("iam.internal", 9090, "iam.grpc_addr (entry 1 of 1)"), dep("redis-a", 6379, "limits.redis_url (entry 1 of 1)")]
    }

    #[tokio::test]
    async fn a_host_that_resolves_on_the_second_attempt_boots() {
        let lookup = Flaky {
            failures: HashMap::from([("redis-a", 1)]),
            calls: Mutex::new(HashMap::new()),
        };
        let ips = resolve_dependencies(&hosts(), &lookup, fast(), MCP_DEPENDENCIES).await.expect("the boot goes on");
        assert_eq!(ips, vec![IpAddr::from([127, 0, 0, 1])]);
        assert_eq!(lookup.calls.lock().unwrap()["redis-a"], 2);
    }

    #[tokio::test]
    async fn a_host_that_never_resolves_fails_the_boot_and_is_named() {
        let lookup = Flaky {
            failures: HashMap::from([("redis-a", u32::MAX)]),
            calls: Mutex::new(HashMap::new()),
        };
        let err = resolve_dependencies(&hosts(), &lookup, fast(), MCP_DEPENDENCIES).await.expect_err("the boot fails");
        let text = err.to_string();
        assert!(text.contains("limits.redis_url (entry 1 of 1)"), "{text}");
        assert!(!text.contains("redis-a"), "the host is not printed: {text}");
        assert_eq!(lookup.calls.lock().unwrap()["redis-a"], 3, "three attempts");
    }

    // `figment::Jail::expect_with` fixes its closure's `Err` type to `figment::Error`.
    #[allow(clippy::result_large_err)]
    fn load(toml: &str) -> GatewayConfig {
        let mut out = None;
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", &format!("[upstream.openai]\napi_key = \"sk-test-key\"\n{toml}"))?;
            out = Some(GatewayConfig::figment().extract::<GatewayConfig>()?);
            Ok(())
        });
        out.expect("the config loads")
    }

    /// Final re-review: a comma in a password never splits a URL, NATS or Redis. No boot
    /// error prints a part of it: neither the "no host" error nor the DNS error.
    #[tokio::test]
    async fn a_dependency_boot_error_never_prints_a_part_of_a_password() {
        let cases = [
            ("[decision_log]\nredis_url = \"redis://:abc,def@redis-a:6379\"", "decision_log.redis_url (entry 1 of 1)", ["abc", "def"]),
            ("[tool_policy.nats]\nurl = \"nats://user:abc,def@h\"", "tool_policy.nats.url (entry 1 of 1)", ["abc", "def"]),
            // A Redis URL is one URL: `u:1234,x` is the userinfo and `h` is the host. The test lookup does not resolve `h`.
            ("[decision_log]\nredis_url = \"redis://u:1234,x@h\"", "decision_log.redis_url (entry 1 of 1)", ["1234", "x"]),
        ];
        for (toml, origin, secrets) in cases {
            let cfg = load(toml);
            let lookup = Flaky {
                failures: HashMap::from([("u", u32::MAX), ("h", u32::MAX), ("redis-a", u32::MAX)]),
                calls: Mutex::new(HashMap::new()),
            };
            let err = dependency_addresses(&cfg, &lookup, fast()).await.expect_err("the boot fails").to_string();
            assert!(err.contains(origin), "{toml}: {err}");
            for secret in secrets {
                assert!(!err.contains(secret), "{toml}: {secret} in {err}");
            }
        }
    }

    /// A lookup that never answers.
    struct Hangs;

    impl paigasus_net_guard::Lookup for Hangs {
        fn lookup(&self, _host: &str, _port: u16) -> futures::future::BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            Box::pin(futures::future::pending())
        }
    }

    #[tokio::test]
    async fn a_lookup_that_hangs_times_out_and_fails_the_boot() {
        let started = tokio::time::Instant::now();
        let err = resolve_dependencies(&hosts(), &Hangs, fast(), MCP_DEPENDENCIES).await.expect_err("the boot fails");
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(2), "the hosts resolve concurrently, each with its own limit");
    }

    #[tokio::test]
    async fn literals_resolve_through_the_system_lookup() {
        let hosts = vec![dep("127.0.0.1", 6379, "a"), dep("::1", 4222, "b")];
        let ips = resolve_dependencies(&hosts, &paigasus_net_guard::SystemLookup, fast(), MCP_DEPENDENCIES)
            .await
            .expect("literals resolve");
        assert_eq!(ips, vec!["127.0.0.1".parse::<IpAddr>().unwrap(), "::1".parse().unwrap()]);
    }
}

#[cfg(test)]
// `figment::Jail::expect_with` fixes its closure's `Err` type to `figment::Error` (the
// `config.rs` test module allows the size lint for the same reason).
#[allow(clippy::result_large_err)]
mod tool_policy_tests {
    use super::*;
    use paigasus_gateway_core::{BlockCode, Decision, DecisionContext, Format, parse_body, parse_request};

    const PRINCIPAL: &str = "prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-000000000004";
    const ORG_A_PRN: &str = "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1";
    const BASE: &str =
        "[upstream.openai]\napi_key = \"sk-test-key\"\n[iam]\nservice_credential_file = \"/run/secrets/gateway-iam-key\"\n[model_credentials]\nprivate_key_files = [\"/run/secrets/model-key-1\"]\n";

    /// A config read from `toml` alone, as `GatewayConfig::load` reads it. `validate` must pass
    /// when `validated` is true, as in `main`.
    fn config(toml: &str, validated: bool) -> GatewayConfig {
        let mut out = None;
        figment::Jail::expect_with(|jail| {
            jail.create_file("gateway.toml", toml)?;
            let cfg: GatewayConfig = GatewayConfig::figment().extract()?;
            if validated {
                cfg.validate().expect("the config validates");
            }
            out = Some(cfg);
            Ok(())
        });
        out.expect("a config")
    }

    /// The decision of `decider` for one `read_file` call, with no policy snapshot in the context.
    async fn decide_one(decider: &Arc<dyn ToolCallDecider>) -> Decision {
        let body = serde_json::json!({"object": "chat.completion", "choices": [{"index": 0, "message": {"role": "assistant", "tool_calls": [
            {"id": "c0", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}
        ]}, "finish_reason": "tool_calls"}]})
        .to_string();
        let calls = parse_body(Format::OpenAiChat, body.as_bytes(), 1 << 20).expect("body").calls;
        let turn = parse_request(Format::OpenAiChat, br#"{"model":"m","messages":[]}"#);
        let ctx = DecisionContext::new(PRINCIPAL, ORG_A_PRN, None);
        let out = decider.decide(Arc::new(ctx), Arc::new(turn), calls).await.expect("decide");
        assert_eq!(out.len(), 1);
        out[0].decision
    }

    /// SMA-752 D19, Task 16 ruling (b): with the tool policy off, nothing is built and the decider
    /// is `AllowAll`, as before SMA-752.
    #[tokio::test]
    async fn the_tool_policy_off_builds_nothing_and_allows_every_call() {
        let cfg = config(&format!("{BASE}[tool_interception]\nenabled = true\n"), true);
        let rt = build_tool_policy(&cfg, rec(), None).expect("builds");
        assert!(rt.policy.is_none());
        assert_eq!(decide_one(&rt.decider).await, Decision::Allow);
    }

    /// With the tool policy on and a file source, the cache and the request side exist, and the
    /// decider is the Cedar decider. Without the request's snapshot the Cedar decider fails closed,
    /// which `AllowAll` never does: a regression that leaves `AllowAll` on reds here.
    #[tokio::test]
    async fn the_tool_policy_on_builds_the_request_side_and_the_cedar_decider() {
        let cfg = config(
            &format!(
                "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n"
            ),
            true,
        );
        let rt = build_tool_policy(&cfg, rec(), None).expect("builds");
        assert!(rt.policy.is_some());
        assert_eq!(decide_one(&rt.decider).await, Decision::Block { code: BlockCode::PolicyUnavailable });
    }

    /// A config that skipped `validate` and has no source is an error, not a panic.
    #[test]
    fn the_tool_policy_on_without_a_source_is_an_error() {
        let cfg = config(&format!("{BASE}[tool_policy]\nenabled = true\non_policy_unavailable = \"open\"\n"), false);
        let err = build_tool_policy(&cfg, rec(), None).err().expect("an error");
        assert!(err.to_string().contains("tool_policy.source"), "{err}");
    }

    fn rec() -> Arc<DecisionRecorder> {
        Arc::new(DecisionRecorder::tracing())
    }

    fn enabled_config() -> GatewayConfig {
        config(
            &format!(
                "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n"
            ),
            true,
        )
    }

    /// P-8: one recorder serves the decider, the request side and the report site.
    #[tokio::test]
    async fn the_decider_the_request_side_and_the_report_site_share_one_recorder() {
        use crate::application::decision_log::DigestKey;
        use crate::domain::decision_log::{MemoryDecisionLog, OsEntropy};
        use crate::domain::limits::SystemClock;

        let key = DigestKey::new("k1".into(), "k".repeat(32).into()).expect("key");
        let recorder = Arc::new(DecisionRecorder::new(Arc::new(MemoryDecisionLog::new(true)), Arc::new(SystemClock), Arc::new(OsEntropy), Some(key)));
        let cfg = enabled_config();
        let rt = build_tool_policy(&cfg, Arc::clone(&recorder), None).expect("builds");
        let (_, request_side) = rt.policy.as_ref().expect("on");
        assert!(Arc::ptr_eq(request_side.recorder(), &recorder), "the request side");
        assert!(Arc::ptr_eq(rt.recorder.as_ref().expect("a recorder"), &recorder), "the runtime");
        let ti = tool_interception(&cfg, &rt).expect("interception is on");
        assert!(Arc::ptr_eq(ti.recorder.as_ref().expect("a recorder"), &recorder), "the report site");
        // The decider: a true identity check through the accessor of the Cedar decider.
        let cedar = rt.cedar.as_ref().expect("the Cedar decider");
        assert!(Arc::ptr_eq(cedar.recorder(), &recorder), "the decider");
        let cedar_as_dyn: Arc<dyn ToolCallDecider> = Arc::clone(cedar) as Arc<dyn ToolCallDecider>;
        assert!(std::ptr::addr_eq(Arc::as_ptr(&cedar_as_dyn), Arc::as_ptr(&rt.decider)), "the runtime decider is the Cedar decider");
    }

    /// SMA-855 § 6.6.4: with the detectors on (the default), one pipeline, and the Cedar decider
    /// holds that same pipeline.
    #[test]
    fn detectors_on_build_one_pipeline_for_the_decider() {
        let rt = build_tool_policy(&enabled_config(), rec(), None).expect("builds");
        let pipeline = rt.detectors.as_ref().expect("the detectors are on by default");
        let held = rt.cedar.as_ref().and_then(|c| c.pipeline()).expect("the decider holds the pipeline");
        assert!(Arc::ptr_eq(pipeline, held));
    }

    /// `[tool_policy.detectors] enabled = false`: no pipeline, and one info line at boot.
    #[test]
    fn detectors_off_builds_no_pipeline_and_logs_once() {
        let cfg = config(
            &format!(
                "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n[tool_policy.detectors]\nenabled = false\n"
            ),
            true,
        );
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let rt = build_tool_policy(&cfg, rec(), None).expect("builds");
        assert!(rt.detectors.is_none());
        assert!(rt.cedar.as_ref().expect("the Cedar decider").pipeline().is_none());
        let text = logs.text();
        assert_eq!(text.matches("tool-policy detectors are off: findings come only from the kernel").count(), 1, "{text}");
        // With the detectors on, the line does not appear.
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        build_tool_policy(&enabled_config(), rec(), None).expect("builds");
        assert!(!logs.text().contains("tool-policy detectors are off"));
    }

    /// With the tool policy off nothing is recorded: no recorder is kept.
    #[test]
    fn the_tool_policy_off_keeps_no_recorder() {
        let cfg = config(&format!("{BASE}[tool_interception]\nenabled = true\n"), true);
        let rt = build_tool_policy(&cfg, rec(), None).expect("builds");
        assert!(rt.recorder.is_none());
        assert!(tool_interception(&cfg, &rt).expect("on").recorder.is_none());
    }

    #[test]
    fn prime_tool_policy_metrics_primes_every_triple_at_zero() {
        let debugging = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = debugging.snapshotter();
        let _local = metrics::set_default_local_recorder(&debugging);
        build_tool_policy(&enabled_config(), rec(), None).expect("builds");
        let mut n = 0;
        for side in ["request", "response"] {
            for (kind, detector, severity) in FindingLabels::built_in().triples(side) {
                let labels = [("side", side), ("kind", kind), ("detector", detector), ("severity", severity)];
                let v = crate::test_support::counter(&snapshotter, names::GATEWAY_TOOL_POLICY_FINDINGS_TOTAL, &labels);
                assert_eq!(v, Some(0), "{side}/{kind}/{detector}/{severity} is primed at 0");
                n += 1;
            }
        }
        assert_eq!(n, 40);
        let series = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(k, ..)| k.key().name() == names::GATEWAY_TOOL_POLICY_FINDINGS_TOTAL)
            .count();
        assert_eq!(series, 40);
    }

    const WH_SECRET: &str = "paigasus-webhook-example-secret-0001";

    /// A config with the tool policy on and one webhook table for each of `names`, each with the
    /// kind `pii_email` and a secret env var `<NAME>_SECRET`.
    fn webhook_config(names: &[&str], detectors_on: bool) -> GatewayConfig {
        let mut toml = format!(
            "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n[tool_policy.detectors]\nenabled = {detectors_on}\ntimeout_ms = 1000\n"
        );
        for n in names {
            toml.push_str(&format!(
                "[[tool_policy.detectors.webhook]]\nname = \"{n}\"\nurl = \"https://dlp.example.com/v1/{n}\"\norgs = [\"0190a100-0000-7000-8000-0000000000a1\"]\nsecret_env = \"{}_SECRET\"\nkinds = [\"pii_email\"]\n",
                n.to_uppercase()
            ));
        }
        config(&toml, true)
    }

    fn env_with(names: &[&str]) -> std::collections::HashMap<String, String> {
        names.iter().map(|n| (format!("{}_SECRET", n.to_uppercase()), WH_SECRET.to_owned())).collect()
    }

    #[test]
    fn two_providers_give_a_pipeline_with_two_webhooks_in_config_order() {
        let cfg = webhook_config(&["zeta_dlp", "acme_dlp"], true);
        let rt = build_tool_policy_with_env(&cfg, rec(), None, &env_with(&["zeta_dlp", "acme_dlp"])).expect("builds");
        let pipeline = rt.detectors.expect("the pipeline");
        let names: Vec<&str> = pipeline.registry().iter().map(|e| e.detector.name()).collect();
        assert_eq!(names, ["zeta_dlp", "acme_dlp"]);
    }

    #[test]
    fn a_missing_webhook_secret_stops_the_boot() {
        let cfg = webhook_config(&["acme_dlp"], true);
        let err = build_tool_policy_with_env(&cfg, rec(), None, &std::collections::HashMap::new()).err().expect("a boot error");
        assert!(err.to_string().contains("webhook[acme_dlp].secret_env"), "{err}");
    }

    #[test]
    fn the_detectors_off_read_no_secret() {
        let cfg = webhook_config(&["acme_dlp"], false);
        let rt = build_tool_policy_with_env(&cfg, rec(), None, &std::collections::HashMap::new()).expect("builds without a secret");
        assert!(rt.detectors.is_none());
    }

    #[test]
    fn a_bad_ca_bundle_stops_the_boot_and_names_the_provider() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ca = dir.path().join("ca.pem");
        std::fs::write(&ca, "not a certificate").expect("write");
        let mut cfg = webhook_config(&["acme_dlp"], true);
        cfg.tool_policy.detectors.webhook[0].extra_ca_bundle_path = Some(ca.to_string_lossy().into_owned());
        let err = build_tool_policy_with_env(&cfg, rec(), None, &env_with(&["acme_dlp"])).err().expect("a boot error");
        let text = format!("{err:#}");
        assert!(text.contains("webhook[acme_dlp]"), "{text}");
        // The cause stays in the chain: the reason that the bundle is unusable.
        assert!(text.to_lowercase().contains("certificate"), "{text}");
    }

    #[test]
    fn the_runtime_primes_the_webhook_triples_and_failures() {
        let debugging = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = debugging.snapshotter();
        let _local = metrics::set_default_local_recorder(&debugging);
        let cfg = webhook_config(&["acme_dlp"], true);
        build_tool_policy_with_env(&cfg, rec(), None, &env_with(&["acme_dlp"])).expect("builds");
        let finding = [("side", "response"), ("kind", "pii_email"), ("detector", "webhook"), ("severity", "low")];
        assert_eq!(crate::test_support::counter(&snapshotter, names::GATEWAY_TOOL_POLICY_FINDINGS_TOTAL, &finding), Some(0));
        for reason in [
            "request_too_large",
            "overloaded",
            "transport",
            "timeout",
            "deadline",
            "status",
            "response_too_large",
            "signature",
            "malformed",
        ] {
            let labels = [("provider", "acme_dlp"), ("reason", reason)];
            assert_eq!(
                crate::test_support::counter(&snapshotter, names::GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL, &labels),
                Some(0),
                "{reason}"
            );
        }
    }

    #[test]
    fn the_runtime_builds_the_pipeline_with_one_registry_entry_and_the_request_side() {
        // The end-to-end tests in `tests/tool_policy.rs` prove that the registry reaches the cache
        // and that the labels reach the decider.
        let cfg = webhook_config(&["acme_dlp"], true);
        let rt = build_tool_policy_with_env(&cfg, rec(), None, &env_with(&["acme_dlp"])).expect("builds");
        assert_eq!(rt.detectors.expect("pipeline").registry().len(), 1);
        assert!(rt.policy.is_some() && rt.cedar.is_some());
    }

    // --- SMA-857: the judge model -------------------------------------------------------------

    const JUDGE_KEY: &str = "sk-judge-example-key-0001";
    const JUDGE_HOST: &str = "judge.example.com";
    const JUDGE_MODEL: &str = "acme/judge-small";

    /// A config with the tool policy on, the detectors on or off, and a judge table when `judge`.
    /// The D6 budget: 2 × (500 + 1250) + 250 = 3750 ms, inside 5 s.
    fn judge_config(detectors_on: bool, judge: bool, extra: &str) -> GatewayConfig {
        let table = if judge {
            format!("[tool_policy.detectors.judge]\nbase_url = \"https://{JUDGE_HOST}/v1\"\nmodel = \"{JUDGE_MODEL}\"\napi_key_env = \"JUDGE_API_KEY\"\n{extra}")
        } else {
            String::new()
        };
        config(
            &format!(
                "{BASE}[tool_interception]\nenabled = true\ndecide_timeout_secs = 5\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n[tool_policy.detectors]\nenabled = {detectors_on}\ntimeout_ms = 500\n{table}"
            ),
            true,
        )
    }

    fn judge_env(key: &str) -> std::collections::HashMap<String, String> {
        std::collections::HashMap::from([("JUDGE_API_KEY".to_owned(), key.to_owned())])
    }

    /// The counters of one snapshot: `(name, sorted labels)` to the value.
    type Counters = BTreeMap<(String, Vec<(String, String)>), u64>;

    /// Every counter of one snapshot by name and sorted labels. The snapshotter clears what it
    /// reads, so a test reads all its values from one snapshot.
    fn counters(snapshotter: &metrics_util::debugging::Snapshotter) -> Counters {
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| {
                let key = key.key();
                let mut labels: Vec<(String, String)> = key.labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect();
                labels.sort();
                match value {
                    metrics_util::debugging::DebugValue::Counter(n) => Some(((key.name().to_owned(), labels), n)),
                    _ => None,
                }
            })
            .collect()
    }

    fn series(name: &str, labels: &[(&str, &str)]) -> (String, Vec<(String, String)>) {
        let mut labels: Vec<(String, String)> = labels.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        labels.sort();
        (name.to_owned(), labels)
    }

    /// The `(kind, severity)` of each findings series of `side` with the detector label `judge`.
    fn judge_finding_series(snap: &Counters, side: &str) -> Vec<(String, String)> {
        let label = |l: &[(String, String)], key: &str| l.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or_default();
        snap.keys()
            .filter(|(n, l)| n == names::GATEWAY_TOOL_POLICY_FINDINGS_TOTAL && label(l, "side") == side && label(l, "detector") == "judge")
            .map(|(_, l)| (label(l, "kind"), label(l, "severity")))
            .collect()
    }

    #[test]
    fn a_judge_table_builds_the_judge_stage() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let rt = build_tool_policy_with_env(&judge_config(true, true, ""), rec(), None, &judge_env(JUDGE_KEY)).expect("builds");
        let pipeline = rt.detectors.expect("the pipeline");
        assert_eq!(pipeline.judge_budget(), Duration::from_millis(1250));
        assert!(pipeline.known_detector("judge"));
        // A4: the boot line names the model and the host, never the key.
        let text = logs.text();
        let line = text.lines().find(|l| l.contains("judge model is on")).unwrap_or_else(|| panic!("a boot line: {text}"));
        assert!(line.contains(JUDGE_MODEL) && line.contains(JUDGE_HOST), "{line}");
        assert!(!text.contains(JUDGE_KEY), "{text}");
    }

    /// C11: with the detectors on and no judge table, only the `not_configured` series is primed,
    /// because an IAM opt-in with no judge counts it (PD11).
    #[test]
    fn no_judge_table_builds_no_judge() {
        let debugging = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = debugging.snapshotter();
        let _local = metrics::set_default_local_recorder(&debugging);
        let rt = build_tool_policy_with_env(&judge_config(true, false, ""), rec(), None, &std::collections::HashMap::new()).expect("builds");
        let pipeline = rt.detectors.expect("the pipeline");
        assert_eq!(pipeline.judge_budget(), Duration::ZERO);
        assert!(!pipeline.known_detector("judge"));
        let snap = counters(&snapshotter);
        assert_eq!(snap.get(&series(names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, &[("outcome", "not_configured")])), Some(&0));
        let judge_calls: Vec<_> = snap.keys().filter(|(n, _)| n == names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL).collect();
        assert_eq!(judge_calls.len(), 1, "only not_configured: {judge_calls:?}");
        assert!(!snap.keys().any(|(n, _)| n == names::GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL), "no token series");
        // Only the built-in `(detector_error, judge, high)` triple, on each side (Task 10): no
        // `judge_block` and no lower `detector_error` triple without a judge.
        assert_eq!(judge_finding_series(&snap, "request"), [("detector_error".to_owned(), "high".to_owned())]);
        assert_eq!(judge_finding_series(&snap, "response"), [("detector_error".to_owned(), "high".to_owned())]);
    }

    #[test]
    fn a_missing_judge_key_stops_the_boot() {
        let err = build_tool_policy_with_env(&judge_config(true, true, ""), rec(), None, &std::collections::HashMap::new())
            .err()
            .expect("a boot error");
        assert!(err.to_string().contains("judge.api_key_env"), "{err}");
    }

    #[test]
    fn the_detectors_off_read_no_judge_key() {
        let debugging = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = debugging.snapshotter();
        let _local = metrics::set_default_local_recorder(&debugging);
        let rt = build_tool_policy_with_env(&judge_config(false, true, ""), rec(), None, &std::collections::HashMap::new()).expect("builds without a key");
        assert!(rt.detectors.is_none());
        let snap = counters(&snapshotter);
        assert!(
            !snap
                .keys()
                .any(|(n, _)| n == names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL || n == names::GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL),
            "the detectors off: no judge series"
        );
    }

    #[test]
    fn the_runtime_primes_the_judge_series() {
        let debugging = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = debugging.snapshotter();
        let _local = metrics::set_default_local_recorder(&debugging);
        build_tool_policy_with_env(&judge_config(true, true, ""), rec(), None, &judge_env(JUDGE_KEY)).expect("builds");
        let snap = counters(&snapshotter);
        for outcome in crate::domain::judge::JUDGE_OUTCOMES {
            assert_eq!(snap.get(&series(names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL, &[("outcome", outcome)])), Some(&0), "{outcome}");
        }
        assert_eq!(crate::domain::judge::JUDGE_OUTCOMES.len(), 15);
        for billing in ["tenant", "operator"] {
            assert_eq!(snap.get(&series(names::GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL, &[("billing", billing)])), Some(&0), "{billing}");
        }
        for (kind, severity) in [("judge_block", "high"), ("detector_error", "info"), ("detector_error", "low"), ("detector_error", "medium")] {
            let labels = [("side", "response"), ("kind", kind), ("detector", "judge"), ("severity", severity)];
            assert_eq!(snap.get(&series(names::GATEWAY_TOOL_POLICY_FINDINGS_TOTAL, &labels)), Some(&0), "{kind}/{severity}");
        }
        // The request side keeps only the built-in `(detector_error, judge, high)` triple: no
        // request-side `judge_block` series.
        assert_eq!(judge_finding_series(&snap, "request"), [("detector_error".to_owned(), "high".to_owned())]);
        assert_eq!(judge_finding_series(&snap, "response").len(), 5);
    }

    /// A4: a CA bundle that does not load stops the boot. The error names the judge table, never
    /// the path or the key.
    #[test]
    fn a_bad_judge_ca_bundle_stops_the_boot_without_the_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ca = dir.path().join("judge-ca-canary.pem");
        std::fs::write(&ca, "not a certificate").expect("write");
        let cfg = judge_config(true, true, &format!("extra_ca_bundle_path = {:?}\n", ca.to_string_lossy()));
        let err = build_tool_policy_with_env(&cfg, rec(), None, &judge_env(JUDGE_KEY)).err().expect("a boot error");
        let text = format!("{err:#}");
        assert!(text.contains("tool_policy.detectors.judge"), "{text}");
        assert!(!text.contains("judge-ca-canary"), "no path: {text}");
        assert!(!text.contains(JUDGE_KEY), "no key: {text}");
        // A missing file gives a reason too, still with no path.
        let missing = dir.path().join("missing-canary.pem");
        let cfg = judge_config(true, true, &format!("extra_ca_bundle_path = {:?}\n", missing.to_string_lossy()));
        let text = format!("{:#}", build_tool_policy_with_env(&cfg, rec(), None, &judge_env(JUDGE_KEY)).err().expect("a boot error"));
        assert!(text.contains("tool_policy.detectors.judge") && !text.contains("missing-canary"), "{text}");
    }

    /// A key that is not a valid header value stops the boot, and the error does not hold it.
    #[test]
    fn an_invalid_judge_key_stops_the_boot_without_the_key() {
        let key = "sk-judge\u{1}canary";
        let err = build_tool_policy_with_env(&judge_config(true, true, ""), rec(), None, &judge_env(key)).err().expect("a boot error");
        let text = format!("{err:#}");
        assert!(text.contains("tool_policy.detectors.judge"), "{text}");
        assert!(!text.contains("canary"), "{text}");
    }

    /// A tool policy config, on or off, with an optional `[tool_policy.nats]` table.
    fn tp_config(enabled: bool, nats: Option<&str>) -> GatewayConfig {
        let nats = nats.map(|url| format!("[tool_policy.nats]\nurl = \"{url}\"\n")).unwrap_or_default();
        config(
            &format!(
                "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = {enabled}\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n{nats}"
            ),
            true,
        )
    }

    /// A port that nothing listens on.
    fn closed_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port()
    }

    /// SMA-1175: the route subscription needs both the NATS table and a route cache, which exists only with
    /// `[agents] enabled = true`.
    #[tokio::test]
    async fn the_route_subscription_needs_a_nats_table_and_a_route_cache() {
        struct NoRoutes;
        impl RouteEventTarget for NoRoutes {
            fn notice(&self, _notice: &crate::application::agent_routes::RouteNotice) -> bool {
                false
            }
            fn request_pull(&self) {}
        }
        let url = format!("nats://127.0.0.1:{}", closed_port());
        let cache = Arc::new(crate::application::model_routes::FanOut(Vec::new())) as Arc<dyn Invalidate>;
        let target = || Some(Arc::new(NoRoutes) as Arc<dyn RouteEventTarget>);
        for (nats, routes, want) in [
            (None, target(), (false, false)),
            (Some(url.as_str()), None, (true, false)),
            (Some(url.as_str()), target(), (true, true)),
        ] {
            let (policy, route_events) = build_iam_events(&tp_config(false, nats), Arc::clone(&cache), routes).await.expect("no error");
            assert_eq!((policy.is_some(), route_events.is_some()), want, "nats table: {}", nats.is_some());
        }
    }

    /// SMA-752 § 6.3.5, Task 18: the subscription exists only with a `[tool_policy.nats]` or
    /// `[iam_events.nats]` table (SMA-986). A broker that is down is not a boot error.
    #[tokio::test]
    async fn the_nats_subscription_is_built_only_with_a_nats_table() {
        let url = format!("nats://127.0.0.1:{}", closed_port());
        let cache = build_tool_policy(&tp_config(true, None), rec(), None).expect("builds").policy.expect("on").0;

        assert!(
            build_iam_events(&tp_config(true, None), Arc::clone(&cache) as Arc<dyn Invalidate>, None)
                .await
                .expect("no error")
                .0
                .is_none(),
            "no nats table: refresh only"
        );
        let events_table = format!("[iam_events.nats]\nurl = \"{url}\"\n");
        let iam_events_cfg = config(
            &format!(
                "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n{events_table}"
            ),
            true,
        );
        let (events, _) = tokio::time::timeout(Duration::from_secs(5), build_iam_events(&iam_events_cfg, Arc::clone(&cache) as Arc<dyn Invalidate>, None))
            .await
            .expect("the broker is not waited for")
            .expect("a down broker is not an error");
        assert!(events.is_some(), "[iam_events.nats] builds the subscription too");
        let (events, _) = tokio::time::timeout(Duration::from_secs(5), build_iam_events(&tp_config(true, Some(&url)), Arc::clone(&cache) as Arc<dyn Invalidate>, None))
            .await
            .expect("the broker is not waited for")
            .expect("a down broker is not an error");
        assert!(events.is_some(), "on with a nats table: the subscription is built");
    }

    fn decision_log_config(enabled: bool) -> GatewayConfig {
        let dl = if enabled {
            format!(
                "[decision_log]\nenabled = true\nredis_url = \"redis://127.0.0.1:{}\"\ndigest_key = \"{}\"\ndigest_key_id = \"k1\"\n[decision_log.nats]\nurl = \"nats://127.0.0.1:{}\"\n",
                closed_port(),
                "k".repeat(32),
                closed_port()
            )
        } else {
            String::new()
        };
        config(
            &format!(
                "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n{dl}"
            ),
            true,
        )
    }

    fn clock_and_entropy() -> (Arc<dyn crate::domain::limits::Clock>, Arc<dyn crate::domain::decision_log::Entropy>) {
        (Arc::new(crate::domain::limits::SystemClock), Arc::new(crate::domain::decision_log::OsEntropy))
    }

    #[tokio::test]
    async fn the_decision_log_off_uses_the_tracing_log() {
        let (clock, entropy) = clock_and_entropy();
        let rt = build_decision_log(&decision_log_config(false), clock, entropy).await.expect("builds");
        assert!(!rt.recorder.log().wants_digest(), "the tracing log wants no digest");
        assert!(rt.tasks.is_none());
    }

    /// With the log on, the recorder holds the Redis log, and the decider, the request side and the
    /// `ToolInterception` hold that one recorder. Redis and NATS are unreachable: the build does not wait.
    #[tokio::test]
    async fn the_decision_log_on_shares_one_redis_log() {
        let (clock, entropy) = clock_and_entropy();
        let cfg = decision_log_config(true);
        let dl = tokio::time::timeout(Duration::from_secs(5), build_decision_log(&cfg, clock, entropy))
            .await
            .expect("neither Redis nor NATS is waited for")
            .expect("builds");
        assert!(dl.recorder.log().wants_digest(), "the Redis log wants the digest");
        let tasks = dl.tasks.expect("the three tasks");
        let recorder = dl.recorder;
        let rt = build_tool_policy(&cfg, Arc::clone(&recorder), None).expect("builds");
        let (_, request_side) = rt.policy.as_ref().expect("on");
        assert!(Arc::ptr_eq(request_side.recorder(), &recorder), "the request side");
        assert!(Arc::ptr_eq(rt.cedar.as_ref().expect("cedar").recorder(), &recorder), "the decider");
        let ti = tool_interception(&cfg, &rt).expect("interception is on");
        assert!(Arc::ptr_eq(ti.recorder.as_ref().expect("a recorder"), &recorder), "the report site");
        tasks.drain(Duration::from_millis(100)).await;
    }

    /// A creds file that does not exist is a boot error that names the path, not the URL.
    #[tokio::test]
    async fn a_missing_creds_file_is_a_boot_error_without_the_url() {
        let mut cfg = tp_config(true, Some("nats://user:hunter2@127.0.0.1:1"));
        cfg.tool_policy.nats.as_mut().expect("nats").creds_file = Some("/nonexistent/gw.creds".to_string());
        let cache = build_tool_policy(&cfg, rec(), None).expect("builds").policy.expect("on").0;
        let err = build_iam_events(&cfg, Arc::clone(&cache) as Arc<dyn Invalidate>, None).await.err().expect("an error");
        let text = format!("{err:#}");
        assert!(text.contains("/nonexistent/gw.creds"), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
    }

    /// A valid config with `[agents.call_log]`. `nats` is more lines of the `[agents.call_log.nats]` block.
    fn call_log_config(enabled: bool, redis_port: u16, nats_port: u16, nats: &str) -> GatewayConfig {
        config(
            &format!(
                "{BASE}[agents]\nenabled = true\nthread_key_file = \"/run/secrets/thread-key\"\n\
                 [agents.host]\ngrpc_addr = \"https://agent-host.example.test:9096\"\nservice_credential_file = \"/run/secrets/agent-key\"\n\
                 [agents.call_log]\nenabled = {enabled}\nredis_url = \"redis://127.0.0.1:{redis_port}\"\n\
                 [agents.call_log.nats]\nurl = \"nats://user:hunter2@127.0.0.1:{nats_port}\"\n{nats}"
            ),
            true,
        )
    }

    /// Make one record, and return the number of lines `agent call record` that it gives.
    fn call_record_lines(recorder: &Arc<AgentCallRecorder>) -> usize {
        use crate::application::agent_call::{AgentCallDraft, CallFacts};
        let (logs, _guard) = paigasus_logging::test_support::capture_json("info", None);
        drop(AgentCallDraft::start(
            recorder,
            CallFacts {
                org: None,
                org_confirmed: false,
                principal_prn: PRINCIPAL.to_owned(),
                scope_prn: ORG_A_PRN.to_owned(),
                credential: crate::domain::agent_call::CredentialType::ApiKey,
                api_key_id: None,
            },
        ));
        logs.text().lines().filter(|line| line.contains("\"agent call record\"")).count()
    }

    #[tokio::test]
    async fn the_call_log_off_makes_no_task() {
        let (clock, entropy) = clock_and_entropy();
        let rt = build_agent_calls(&config(BASE, true), clock, entropy).await.expect("builds");
        assert!(rt.tasks.is_none());
        assert_eq!(call_record_lines(&rt.recorder), 1);
    }

    /// The two cases use the same addresses, so the case `true` proves that the case `false` can fail.
    #[tokio::test]
    async fn the_call_log_connects_only_when_it_is_on() {
        for enabled in [true, false] {
            let redis = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let nats = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = |l: &tokio::net::TcpListener| l.local_addr().expect("addr").port();
            let (clock, entropy) = clock_and_entropy();
            let rt = build_agent_calls(&call_log_config(enabled, port(&redis), port(&nats), ""), clock, entropy).await.expect("builds");
            let wait = if enabled { Duration::from_secs(5) } else { Duration::from_millis(300) };
            let (r, n) = tokio::join!(tokio::time::timeout(wait, redis.accept()), tokio::time::timeout(wait, nats.accept()));
            assert_eq!((r.is_ok(), n.is_ok(), rt.tasks.is_some()), (enabled, enabled, enabled));
            if let Some(tasks) = rt.tasks {
                tasks.drain(Duration::from_millis(100)).await;
            }
        }
    }

    #[tokio::test]
    async fn a_broker_that_is_down_does_not_stop_the_start_of_the_call_log() {
        let (clock, entropy) = clock_and_entropy();
        let cfg = call_log_config(true, closed_port(), closed_port(), "");
        let rt = tokio::time::timeout(Duration::from_secs(5), build_agent_calls(&cfg, clock, entropy))
            .await
            .expect("neither Redis nor NATS is waited for")
            .expect("builds");
        assert_eq!(call_record_lines(&rt.recorder), 0, "the record goes to the lane, not to the log");
        rt.tasks.expect("the three tasks").drain(Duration::from_millis(100)).await;
    }

    #[tokio::test]
    async fn a_missing_creds_file_of_the_call_log_is_a_start_error() {
        let (clock, entropy) = clock_and_entropy();
        let cfg = call_log_config(true, closed_port(), closed_port(), "creds_file = \"/nonexistent/calls.creds\"\n");
        let err = build_agent_calls(&cfg, clock, entropy).await.err().expect("an error");
        let text = format!("{err:#} {err:?}");
        assert!(text.contains("agents.call_log.nats.creds_file /nonexistent/calls.creds"), "{text}");
        assert!(!text.contains("hunter2") && !text.contains("127.0.0.1"), "{text}");
    }

    /// SMA-753: one `ToolHistory` reaches the request side, the decider and the report site.
    #[tokio::test]
    async fn the_history_reaches_the_request_side_the_decider_and_the_report_site() {
        use crate::adapters::history::MemorySessionStore;
        use crate::domain::decision_log::OsEntropy;
        use crate::domain::limits::SystemClock;

        let history = Arc::new(ToolHistory::new(
            Arc::new(MemorySessionStore::new()),
            Arc::new(SystemClock),
            Arc::new(OsEntropy),
            Duration::from_secs(1),
            Arc::new(crate::adapters::history::HmacHistoryDigester::keyless()),
        ));
        let cfg = enabled_config();
        let rt = build_tool_policy(&cfg, rec(), Some(Arc::clone(&history))).expect("builds");
        let (_, request_side) = rt.policy.as_ref().expect("on");
        assert!(Arc::ptr_eq(request_side.history().expect("request side history"), &history), "the request side");
        assert!(Arc::ptr_eq(rt.cedar.as_ref().expect("cedar").history().expect("decider history"), &history), "the decider");
        let ti = tool_interception(&cfg, &rt).expect("interception is on");
        assert!(Arc::ptr_eq(ti.history.as_ref().expect("report site history"), &history), "the report site");
    }

    const NO_KEY_WARNING: &str = "[tool_history] has no digest_key: conditions on string, bool or decimal values have no value (missing slot, reason no_key)";

    /// SMA-753 spec P3: a `[tool_history]` table with no `digest_key` logs one boot warning. A
    /// table with a key, or no table, logs none.
    #[test]
    fn a_history_table_with_no_digest_key_warns_once_at_boot() {
        let with_table = |extra: &str| {
            config(
                &format!(
                    "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n[tool_history]\n{extra}"
                ),
                true,
            )
        };
        let warnings = |cfg: &GatewayConfig| {
            let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
            build_tool_policy(cfg, rec(), None).expect("builds");
            logs.text().matches(NO_KEY_WARNING).count()
        };
        assert_eq!(warnings(&with_table("")), 1, "no key: one warning");
        assert_eq!(warnings(&with_table("digest_key = \"0123456789abcdef0123456789abcdef-one\"\n")), 0, "a key: no warning");
        assert_eq!(warnings(&enabled_config()), 0, "no table: no history and no warning");
    }

    /// SMA-753 spec P3: the boot builds ONE digester (`history_digester`, one warning). The history
    /// keeps it, and `build_tool_policy` uses the history's digester: it builds no second one, so it
    /// logs no second warning.
    #[test]
    fn the_history_digester_is_built_once_and_reaches_the_policy() {
        use crate::adapters::history::MemorySessionStore;
        use crate::domain::decision_log::OsEntropy;
        use crate::domain::limits::SystemClock;

        let cfg = config(
            &format!(
                "{BASE}[tool_interception]\nenabled = true\n[tool_policy]\nenabled = true\non_policy_unavailable = \"closed\"\ndefault_mode = \"enforce\"\nsource = {{ kind = \"file\", dir = \"/nonexistent\" }}\n[tool_history]\n"
            ),
            true,
        );
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
        let digester = history_digester(cfg.tool_history.as_ref()).expect("a digester");
        let history = Arc::new(ToolHistory::new(
            Arc::new(MemorySessionStore::new()),
            Arc::new(SystemClock),
            Arc::new(OsEntropy),
            Duration::from_secs(1),
            Arc::clone(&digester),
        ));
        assert!(Arc::ptr_eq(&history.digester(), &digester), "the history keeps the one digester");
        build_tool_policy(&cfg, rec(), Some(history)).expect("builds");
        assert_eq!(logs.text().matches(NO_KEY_WARNING).count(), 1, "{}", logs.text());
    }

    /// With the tool policy off the history is not used.
    #[tokio::test]
    async fn the_tool_policy_off_does_not_use_the_history() {
        use crate::adapters::history::MemorySessionStore;
        use crate::domain::decision_log::OsEntropy;
        use crate::domain::limits::SystemClock;

        let history = Arc::new(ToolHistory::new(
            Arc::new(MemorySessionStore::new()),
            Arc::new(SystemClock),
            Arc::new(OsEntropy),
            Duration::from_secs(1),
            Arc::new(crate::adapters::history::HmacHistoryDigester::keyless()),
        ));
        let cfg = config(&format!("{BASE}[tool_interception]\nenabled = true\n"), true);
        let rt = build_tool_policy(&cfg, rec(), Some(history)).expect("builds");
        assert!(rt.history.is_none());
        assert!(tool_interception(&cfg, &rt).expect("on").history.is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{pending, ready};

    #[test]
    fn the_log_filter_hides_the_address_of_a_target() {
        for (level, shown) in [("debug", false), ("trace", false), ("debug,hyper_util=debug", true)] {
            let (logs, _guard) = paigasus_logging::test_support::capture_json(&log_filter(level), None);
            tracing::debug!(target: "hyper_util::client::legacy::connect::http", "connecting to canary-address");
            tracing::debug!("a line of the gateway");
            assert_eq!(logs.text().contains("canary-address"), shown, "{level}: {}", logs.text());
            assert!(logs.text().contains("a line of the gateway"), "{level}");
        }
    }

    /// I1 (SMA-821): with the production values, the relay's wait for an in-flight KV step after the shutdown
    /// signal fits inside the time that `LaneTasks::drain` gives the relay task. A wait of `kv_timeout`
    /// (5 s) would not fit, and drain would abort the relay while the step runs on.
    #[test]
    fn the_relay_step_wait_fits_inside_the_drain_time() {
        let s = RelaySettings::new("k".to_owned(), "c".to_owned());
        let wait = crate::adapters::decision_log::relay::step_shutdown_wait(&s, LANE_DRAIN_BUDGET);
        assert!(
            wait < LANE_DRAIN_BUDGET + LANE_DRAIN_GRACE,
            "the relay waits {wait:?} for a KV step, and drain aborts it after {:?}",
            LANE_DRAIN_BUDGET + LANE_DRAIN_GRACE
        );
        assert!(wait <= LANE_DRAIN_BUDGET, "the step wait is above the relay's own budget");
    }

    /// Spawn a task that returns `Ok(())` only once the shutdown broadcast fires.
    fn spawn_until_shutdown(servers: &mut JoinSet<anyhow::Result<()>>, mut rx: watch::Receiver<()>) {
        servers.spawn(async move {
            let _ = rx.changed().await;
            Ok(())
        });
    }

    #[tokio::test]
    async fn early_error_is_surfaced_and_triggers_shutdown() {
        let (tx, rx) = watch::channel(());
        let mut servers = JoinSet::new();
        // A peer that only ends when told to shut down — proves the broadcast reaches it.
        spawn_until_shutdown(&mut servers, rx.clone());
        // A task that fails immediately.
        servers.spawn(async { Err(anyhow::anyhow!("boom")) });

        // `shutdown` never fires; the only way out is the failing task.
        let result = supervise(servers, pending(), tx, None, None, Vec::new(), None).await;

        let err = result.expect_err("a failing task must surface as Err");
        assert_eq!(err.to_string(), "boom");
    }

    #[tokio::test]
    async fn clean_shutdown_drains_all_to_ok() {
        let (tx, rx) = watch::channel(());
        let mut servers = JoinSet::new();
        spawn_until_shutdown(&mut servers, rx.clone());
        spawn_until_shutdown(&mut servers, rx.clone());

        // `shutdown` is ready immediately → supervise broadcasts, both tasks drain Ok.
        let result = supervise(servers, ready(()), tx, None, None, Vec::new(), None).await;

        assert!(result.is_ok(), "clean shutdown must drain all tasks to Ok, got {result:?}");
    }

    #[tokio::test]
    async fn early_clean_return_warns_not_errors() {
        let (tx, rx) = watch::channel(());
        let mut servers = JoinSet::new();
        spawn_until_shutdown(&mut servers, rx.clone());
        // A task that returns Ok before any shutdown — the warn branch, not an error.
        servers.spawn(async { Ok(()) });

        let result = supervise(servers, pending(), tx, None, None, Vec::new(), None).await;

        assert!(result.is_ok(), "a clean early return is not an error, got {result:?}");
    }

    #[tokio::test]
    async fn error_surfaced_even_when_shutdown_wins_the_select() {
        let (tx, rx) = watch::channel(());
        let mut servers = JoinSet::new();
        spawn_until_shutdown(&mut servers, rx.clone());
        // A task that fails immediately, while shutdown is ALSO ready.
        servers.spawn(async { Err(anyhow::anyhow!("late boom")) });

        // Whichever `select!` arm wins, the drain must still surface the error.
        let result = supervise(servers, ready(()), tx, None, None, Vec::new(), None).await;

        let err = result.expect_err("the error must survive even when shutdown wins the select");
        assert_eq!(err.to_string(), "late boom");
    }

    use crate::test_support::counter;
    use metrics_util::debugging::DebuggingRecorder;
    use paigasus_observability::names;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use tokio_util::task::TaskTracker;

    #[test]
    fn the_drain_budget_is_five_seconds() {
        assert_eq!(CHARGE_DRAIN_BUDGET, Duration::from_secs(5));
    }

    /// D16: a charge still running after the budget is lost and counted as `reason="shutdown"`.
    #[tokio::test]
    async fn a_charge_still_running_after_the_budget_is_counted_as_dropped() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _local = metrics::set_default_local_recorder(&recorder);
        let charges = TaskTracker::new();
        charges.spawn(std::future::pending::<()>());
        assert_eq!(drain_charges(&charges, Duration::from_millis(50)).await, 1);
        assert_eq!(counter(&snapshotter, names::GATEWAY_LIMIT_CHARGES_DROPPED_TOTAL, &[("reason", "shutdown")]), Some(1));
    }

    /// P-18: the decision log drains after the servers. A server that records a decision during its own
    /// graceful stop is seen by the writer. A stand-in writer reads the queue after the signal.
    #[tokio::test]
    async fn supervise_drains_the_decision_log_after_the_servers() {
        use crate::adapters::decision_log::RedisDecisionLog;
        use crate::domain::decision_log::DecisionLog;
        use paigasus_gateway_core::decision_log::{RecordHeader, ReportedCall, build_response};
        use paigasus_gateway_core::{Basis, BlockCode, DecisionContext, ReportDecision, ReportEntry};
        use std::sync::atomic::AtomicUsize;

        let (log, mut queue) = RedisDecisionLog::new(8);
        let log = Arc::new(log);
        let seen = Arc::new(AtomicUsize::new(0));
        let (dl_tx, mut dl_rx) = watch::channel(());
        let writer_seen = Arc::clone(&seen);
        let writer = tokio::spawn(async move {
            let _ = dl_rx.changed().await;
            while let Ok(_event) = queue.try_recv() {
                writer_seen.fetch_add(1, Ordering::SeqCst);
            }
        });
        let idle = tokio::spawn(std::future::pending::<()>());
        let relay = tokio::spawn(async {});
        let tasks = LaneTasks::new(&DECISIONS, dl_tx, writer, relay, idle);

        let (tx, mut rx) = watch::channel(());
        let mut servers = JoinSet::new();
        let server_log = Arc::clone(&log);
        servers.spawn(async move {
            let _ = rx.changed().await;
            // A graceful stop that takes a moment and records one decision on the way.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let entry = ReportEntry {
                choice: 0,
                position: 0,
                name: "read_file".into(),
                decision: ReportDecision::Block,
                basis: Some(Basis::Decider),
                code: Some(BlockCode::Policy),
                enforced: Some(true),
                reason: None,
            };
            let ctx = DecisionContext::new("prn:pgs:iam:::user/u", "prn:pgs:iam:::organization/0190a100-0000-7000-8000-0000000000a1", None);
            let header = RecordHeader::new(uuid::Uuid::nil(), std::time::SystemTime::UNIX_EPOCH, uuid::Uuid::nil(), 1, None);
            server_log.record(build_response(header, &ctx, &ReportedCall::new(entry, None, None)));
            Ok(())
        });
        let result = supervise(servers, ready(()), tx, None, None, vec![tasks], None).await;
        assert!(result.is_ok());
        assert_eq!(seen.load(Ordering::SeqCst), 1, "the writer saw the decision that a server recorded while it stopped");
    }

    /// A lane with one task that ends only at the abort.
    fn stuck_lane(lane: &'static Lane) -> LaneTasks {
        let (shutdown, _) = watch::channel(());
        LaneTasks::new(lane, shutdown, tokio::spawn(pending()), tokio::spawn(async {}), tokio::spawn(async {}))
    }

    #[tokio::test(start_paused = true)]
    async fn the_two_lanes_drain_at_the_same_time() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
        let (tx, _rx) = watch::channel(());
        let started = tokio::time::Instant::now();
        let result = supervise(JoinSet::new(), ready(()), tx, None, None, vec![stuck_lane(&DECISIONS), stuck_lane(&AGENT_CALLS)], None).await;
        assert!(result.is_ok());
        let (took, one) = (started.elapsed(), LANE_DRAIN_BUDGET + LANE_DRAIN_GRACE);
        assert!(took >= one && took < one + Duration::from_millis(100), "{took:?}");
        let text = logs.text();
        for name in ["a decision-log task did not stop", "an agent-call-log task did not stop"] {
            assert_eq!(text.matches(name).count(), 1, "{name}: {text}");
        }
    }

    #[tokio::test]
    async fn supervise_drains_the_charges_after_the_servers() {
        let (tx, rx) = watch::channel(());
        let mut servers = JoinSet::new();
        spawn_until_shutdown(&mut servers, rx.clone());
        let charges = TaskTracker::new();
        let landed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&landed);
        charges.spawn(async move {
            tokio::task::yield_now().await;
            flag.store(true, Ordering::SeqCst);
        });
        let result = supervise(servers, ready(()), tx, Some(charges), None, Vec::new(), None).await;
        assert!(result.is_ok());
        assert!(landed.load(Ordering::SeqCst), "supervise waits for an in-flight charge");
    }

    /// Keeps the number of records that reached the backend.
    #[derive(Default)]
    struct CountingBackend(std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl crate::domain::usage::UsageBackend for CountingBackend {
        async fn write(&self, batch: &[Arc<crate::domain::usage::UsageRecord>]) -> Result<(), crate::domain::usage::UsageBackendError> {
            self.0.fetch_add(batch.len(), Ordering::SeqCst);
            Ok(())
        }

        async fn write_losses(&self, _batch: uuid::Uuid, _losses: &[crate::domain::usage::UsageLoss]) -> Result<(), crate::domain::usage::UsageBackendError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_record_of_the_last_request_is_written_before_the_end() {
        use crate::domain::usage::UsageSink as _;

        let (tx, mut rx) = watch::channel(());
        let backend = Arc::new(CountingBackend::default());
        let (fanout, tasks) = UsageFanout::start(backend.clone(), UsageQueueSettings::default());
        let mut servers = JoinSet::new();
        // A server that records while it stops, as a stream that ends during the shutdown does.
        servers.spawn(async move {
            let _ = rx.changed().await;
            fanout.record(crate::test_support::usage_record(uuid::Uuid::from_u128(1)));
            Ok(())
        });
        let result = supervise(servers, ready(()), tx, None, None, Vec::new(), Some(tasks)).await;
        assert!(result.is_ok());
        assert_eq!(backend.0.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn supervise_drains_the_history_tasks() {
        let (tx, rx) = watch::channel(());
        let mut servers = JoinSet::new();
        spawn_until_shutdown(&mut servers, rx.clone());
        let history = TaskTracker::new();
        let landed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&landed);
        history.spawn(async move {
            tokio::task::yield_now().await;
            flag.store(true, Ordering::SeqCst);
        });
        let result = supervise(servers, ready(()), tx, None, Some(history), Vec::new(), None).await;
        assert!(result.is_ok());
        assert!(landed.load(Ordering::SeqCst), "supervise waits for an in-flight history task");
    }

    #[tokio::test]
    async fn a_history_task_past_the_budget_is_lost_and_logged() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
        let history = TaskTracker::new();
        history.spawn(std::future::pending::<()>());
        assert_eq!(drain_history(&history, Duration::from_millis(50)).await, 1);
        assert!(logs.text().contains("tool history tasks still running"), "{}", logs.text());
    }
}
