// SPDX-License-Identifier: Apache-2.0

//! paigasus-agent-host composition root (spec §6.5). The boot order is:
//!
//! 1. load and validate the configuration, 2. build the trace export of `[telemetry.traces]` (no
//!    exporter means no trace layer) and start logging with its layer, 3. build the model registry (the
//!    test model and the gateway probe; the models come from the live catalog of IAM, SMA-986, and
//!    the agents live in the database, SMA-852), 4. install the metrics recorder,
//! 5. connect to the database (and, when the worker pool starts, the lease pool), 6. bind the HTTP
//!    listener (and the metrics and gRPC listeners), 7. serve the boot router, 8. start the Prometheus
//!    upkeep task, 9. migrate under the advisory lock, log an error for each active agent of another
//!    org than the gateway key (SMA-986) and warn about each active agent whose model this host does not serve, 10. when `[nats]` is set, check each
//!    channel inbox and the durable (spec §9.1), 11. install the application router in the boot
//!    slot, 12. start the NATS source, the scheduler loop (when `timers.enabled` is true), the
//!    outbox dispatcher (when `outbox.enabled` is true) and, when the pool starts, the worker
//!    pool and the inbox sampler, 13. wait for a shutdown signal and drain, 14. shut the trace
//!    export down. Steps 3 to 13 run in [`run`]. [`serve`] awaits step 14 on every result of
//!    [`run`]: a success, an error, and a shutdown signal during the boot (SMA-798 spec 7.2, R5).
//!
//! The binary connects to the database first and binds second, as `paigasus-iam` does. A replica
//! that migrates, or that waits for the lock, is then present and not ready, and not absent.

use std::sync::Arc;
use std::time::Duration;

use paigasus_agent_host::adapters::agent_credential::sealer_of;
use paigasus_agent_host::adapters::agents::PgAgentResolver;
use paigasus_agent_host::adapters::approvals::issuer::{HmacApprovalIssuer, SystemNonces};
use paigasus_agent_host::adapters::approvals::metrics::prime_approval_metrics;
use paigasus_agent_host::adapters::approvals::token::TokenKeys;
use paigasus_agent_host::adapters::boot::{BootSlot, boot_http_router};
use paigasus_agent_host::adapters::egress::{ControlClient, SidecarRunRegistrar, SidecarSealer};
use paigasus_agent_host::adapters::grpc::approval_service::mount_approval_service;
use paigasus_agent_host::adapters::grpc::credential_service::mount_credential_service;
use paigasus_agent_host::adapters::grpc::operator_service::mount_operator_service;
use paigasus_agent_host::adapters::grpc::tls::AgentGrpcTls;
use paigasus_agent_host::adapters::grpc::{AgentGrpcSlot, AgentRouteGrpcSlot, ApprovalGrpcSlot, CredentialGrpcSlot, DeliveryGrpcSlot, ExternalAgentGrpcSlot, OperatorGrpcSlot};
use paigasus_agent_host::adapters::helikon::capabilities::HelikonCapabilities;
use paigasus_agent_host::adapters::helikon::context_metrics::prime_context_metrics;
use paigasus_agent_host::adapters::helikon::gateway_model::{self, GatewayProbe};
use paigasus_agent_host::adapters::helikon::memory_tool::run_nonce;
use paigasus_agent_host::adapters::helikon::model_catalog::{MODEL_POLL_INTERVAL, ModelCatalog};
use paigasus_agent_host::adapters::helikon::model_registry::ModelRegistry;
use paigasus_agent_host::adapters::helikon::permissions::{ToolCallPolicy, prime_tool_decision_metrics};
use paigasus_agent_host::adapters::helikon::runner::HelikonAgentRunner;
use paigasus_agent_host::adapters::helikon::session::compacted_row;
use paigasus_agent_host::adapters::helikon::summarizer::HelikonSummarizer;
use paigasus_agent_host::adapters::http::service_info::Served;
use paigasus_agent_host::adapters::http::{AppState, Ingress, app_router};
use paigasus_agent_host::adapters::iam::{CallerCredential, Iam, IamClient};
use paigasus_agent_host::adapters::id::MintIds;
use paigasus_agent_host::adapters::memory_commit::MemoryCommit;
use paigasus_agent_host::adapters::nats::agent_policy_events::run_invalidation;
use paigasus_agent_host::adapters::nats::consumer::{NatsSource, bind_channels, connect_and_check};
use paigasus_agent_host::adapters::nats::route_events::{NatsRouteEvents, NoRouteEvents, prime_route_event_metrics};
use paigasus_agent_host::adapters::outbox::email::EmailChannel;
use paigasus_agent_host::adapters::outbox::secret_box::SecretBox;
use paigasus_agent_host::adapters::outbox::webhook::{WebhookChannel, WebhookSettings, read_extra_roots};
use paigasus_agent_host::adapters::permissions::observed::observed_decider;
use paigasus_agent_host::adapters::permissions::policy_source::CachedAgentPolicySource;
use paigasus_agent_host::adapters::permissions::principal_check::IamPrincipalCheck;
use paigasus_agent_host::adapters::permissions::probe::probe_permissions;
use paigasus_agent_host::adapters::permissions::recorder::NatsDecisionRecorder;
use paigasus_agent_host::adapters::permissions::screen_client::GatewayToolCallScreen;
use paigasus_agent_host::adapters::persistence::agent_registry::{PgAgentRegistry, warn_unknown_models};
use paigasus_agent_host::adapters::persistence::approval_store::PgApprovalStore;
use paigasus_agent_host::adapters::persistence::credential_store::PgCredentialStore;
use paigasus_agent_host::adapters::persistence::delivery_queue::PgDeliveryQueue;
use paigasus_agent_host::adapters::persistence::delivery_store::PgDeliveryStore;
use paigasus_agent_host::adapters::persistence::external_agents::PgExternalAgentRegistry;
use paigasus_agent_host::adapters::persistence::inbox_repository::PgInboxRepository;
use paigasus_agent_host::adapters::persistence::lease_store::prime_inbox_metrics;
use paigasus_agent_host::adapters::persistence::lease_store::{PgInboxSampler, PgLeaseStore};
use paigasus_agent_host::adapters::persistence::migration_lock::migrate_under_lock;
use paigasus_agent_host::adapters::persistence::operator_store::PgOperatorStore;
use paigasus_agent_host::adapters::persistence::operator_timer_store::PgOperatorTimerStore;
use paigasus_agent_host::adapters::persistence::pending_calls::PgApprovalFacts;
use paigasus_agent_host::adapters::persistence::run_commit::PgRunCommitter;
use paigasus_agent_host::adapters::persistence::run_commit::prime_lost_metrics;
use paigasus_agent_host::adapters::persistence::scheduler::PgScheduler;
use paigasus_agent_host::adapters::persistence::session_reader::PgSessionReader;
use paigasus_agent_host::adapters::persistence::timer_store::PgTimerStore;
use paigasus_agent_host::adapters::sandbox::backend::{NamespaceBackendFactory, SandboxLimits};
use paigasus_agent_host::adapters::sandbox::description::PgDescriptionSource;
use paigasus_agent_host::adapters::sandbox::fs::{WorkspaceRootLock, prepare_workspace_root};
use paigasus_agent_host::adapters::sandbox::probe::{DryRegistrar, ProbeVerdict, STEP_ROOTFS_CA_ROOTS, probe, record as record_probe};
use paigasus_agent_host::adapters::sandbox::{SandboxSettings, SidecarSandboxProvider};
use paigasus_agent_host::adapters::screen::event_screen;
use paigasus_agent_host::adapters::telemetry::{MetricsTraceObserver, prime_trace_metrics};
use paigasus_agent_host::application::agents::AgentAdmin;
use paigasus_agent_host::application::agents::model_admission::ModelAdmission;
use paigasus_agent_host::application::approvals::ApprovalDesk;
use paigasus_agent_host::application::credentials::CredentialAdmin;
use paigasus_agent_host::application::delivery::{DeliveryAdmin, DeliveryAdminSettings};
use paigasus_agent_host::application::external_agents::probes::prime_agent_observation_metrics;
use paigasus_agent_host::application::external_agents::{AgentRoutes, ExternalAgentAdmin};
use paigasus_agent_host::application::inbox_sampler::{InboxSampler, SamplerSettings, run_inbox_sampler};
use paigasus_agent_host::application::operator::{OperatorMemory, wire_access_rule};
use paigasus_agent_host::application::outbox_loop::{ChannelSet, Dispatcher, prime_outbox_metrics};
use paigasus_agent_host::application::sandbox::SandboxProvider;
use paigasus_agent_host::application::scheduler_loop::run_scheduler_loop;
use paigasus_agent_host::application::worker::compaction::prime_compaction_metrics;
use paigasus_agent_host::application::worker::pool::{PoolSettings, holder_prefix, run_worker_pool};
use paigasus_agent_host::application::worker::ports::{RunApprovals, RunLimits, TimerPorts};
use paigasus_agent_host::application::worker::run::{RunWorker, WorkerPorts, WorkerSettings};
use paigasus_agent_host::config::{Config, ScreenAdapter};
use paigasus_agent_host_core::fault::FaultPoint;
use paigasus_agent_host_core::ids::AgentId;
use paigasus_agent_host_core::outbox::{Channel, WebhookSecrets};
use paigasus_agent_host_core::ports::{InboxRepository, LeaseRepository, PrincipalCheck, RouteEventSink, Scheduler};
use paigasus_agent_host_core::registry::{GatewayModels, ServedModels};
use paigasus_agent_host_core::timer::{BundledTzResolver, TimerCaps};
use paigasus_net_guard::SystemLookup;
use paigasus_observability::names;
use paigasus_proto::paigasus::agents::v1::agent_route_service_server::AgentRouteServiceServer;
use paigasus_proto::paigasus::agents::v1::agent_service_server::AgentServiceServer;
use paigasus_proto::paigasus::agents::v1::delivery_settings_service_server::DeliverySettingsServiceServer;
use paigasus_proto::paigasus::agents::v1::external_agent_service_server::ExternalAgentServiceServer;
use sea_orm::{ConnectOptions, Database, DatabaseConnection};
use tokio::task::JoinSet;
use tokio_util::either::Either;

/// How long the drain waits for the server tasks after the shutdown broadcast. With the outbox
/// dispatcher on, the drain waits at least for its sends in flight ([`drain_timeout`]).
const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

/// The drain time: [`DRAIN_TIMEOUT`], or the shutdown bound of the dispatcher when that is longer.
/// Spec §5.5: the sends in flight end within `outbox.send_timeout_secs` and are recorded.
fn drain_timeout(dispatcher_bound: Option<Duration>) -> Duration {
    dispatcher_bound.map_or(DRAIN_TIMEOUT, |bound| DRAIN_TIMEOUT.max(bound))
}

/// The rules of the delivery settings API that come from the config. A host with no
/// `outbox.smtp` refuses an email channel write.
fn delivery_admin_settings(outbox: &paigasus_agent_host::config::OutboxConfig) -> DeliveryAdminSettings {
    DeliveryAdminSettings {
        allow_private_targets: outbox.webhook.allow_private_targets,
        email_enabled: outbox.smtp.is_some(),
    }
}

/// The longest TCP and TLS connect of one webhook send. `outbox.send_timeout_secs` bounds the
/// whole send, so a shorter send limit also bounds the connect.
const WEBHOOK_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The start warning of a worker pool with no outbox dispatcher (spec §5.15).
const NO_DISPATCHER_WARNING: &str =
    "outbox.enabled is false while the worker pool runs: send_message still queues messages, but this replica sends none; the backlog shows in agent_host_outbox_oldest_pending_age_seconds";

/// Dispatch before any runtime is built. `healthcheck` is what the image `HEALTHCHECK` runs: the
/// image has no shell, so the binary probes itself.
///
/// Exit codes: 0 healthy, 1 unhealthy, 2 usage error.
fn main() -> std::process::ExitCode {
    // This must run before any thread starts. It returns at once when the process is not a
    // sandbox init.
    paigasus_helikon::tools::run_sandbox_init_if_requested();
    // SAFETY: no other thread runs yet. The runtime starts later, in `serve`.
    unsafe { paigasus_agent_host::adapters::helikon::gateway_model::clear_unused_openai_env() };
    match paigasus_observability::health::dispatch(std::env::args().skip(1)) {
        Ok(paigasus_observability::health::Mode::Serve) => match serve() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Error: {error:?}");
                std::process::ExitCode::FAILURE
            }
        },
        Ok(paigasus_observability::health::Mode::Healthcheck { path }) => healthcheck(&path),
        Err(usage) => {
            eprintln!("{usage}");
            std::process::ExitCode::from(2)
        }
    }
}

/// Loads the configuration but does not validate it: the probe needs only `http_addr`. The error
/// text is never printed, because Docker keeps the last health outputs and a configuration error
/// can name values from the environment.
fn healthcheck(path: &str) -> std::process::ExitCode {
    let Ok(config) = Config::load() else {
        eprintln!("healthcheck: config load failed");
        return std::process::ExitCode::FAILURE;
    };
    match paigasus_observability::health::probe(config.http_addr, path, Duration::from_secs(2)) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) | Err(_) => std::process::ExitCode::FAILURE,
    }
}

/// The `service.name` and `service.version` of the exported spans.
const SERVICE: paigasus_telemetry::ServiceInfo = paigasus_telemetry::ServiceInfo {
    name: "paigasus-agent-host",
    version: env!("CARGO_PKG_VERSION"),
};

/// Load and check the config, build the trace export and start logging. Then run the service
/// and shut the trace export down on every result of [`run`] (spec 7.2, R5).
#[tokio::main]
async fn serve() -> anyhow::Result<()> {
    let config = Config::load()?;
    config.validate()?;
    let deadline = Duration::from_secs(config.telemetry.traces.shutdown_timeout_secs);
    let installed = paigasus_telemetry::init(&config.telemetry.traces, SERVICE, tokio::runtime::Handle::current(), Arc::new(MetricsTraceObserver))?;
    let (telemetry, layer) = match installed {
        Some(paigasus_telemetry::Installed { telemetry, layer }) => (Some(telemetry), Some(layer)),
        None => (None, None),
    };
    paigasus_logging::init_with_layer("paigasus-agent-host", &config.log_level, layer);
    tracing::info!(tls = %paigasus_tls::describe(), "the TLS provider");
    finish(run(config).await, async move {
        if let Some(telemetry) = telemetry {
            telemetry.shutdown(deadline).await;
        }
    })
    .await
}

/// Await `shutdown`, then return `result` unchanged. `serve` passes the shutdown of the trace
/// export, so that it runs on a success and on an error alike.
async fn finish(result: anyhow::Result<()>, shutdown: impl std::future::Future<Output = ()>) -> anyhow::Result<()> {
    shutdown.await;
    result
}

/// The service, from the model registry to the drain (steps 3 to 13 of the module doc). Every
/// return goes back to [`serve`], which then shuts the trace export down.
async fn run(config: Config) -> anyhow::Result<()> {
    // One value for the mount and for the capability report (SMA-799). `boot` gets the same value.
    let served = Served::from_config(&config);
    for warning in config.startup_warnings() {
        tracing::warn!("{warning}");
    }
    for key in Config::unknown_keys(&Config::figment()) {
        tracing::warn!(key, "unknown configuration key: the host does not read it");
    }

    // SMA-852: the agents live in the database. The pool starts whenever the worker is on, and it
    // takes the inboxes of the agents that exist, also those that are created later.
    let (models, gateway_probe) = model_registry(&config)?;
    let models = Arc::new(models);
    let pool_starts = config.worker.enabled;
    if !pool_starts {
        tracing::info!("worker.enabled is false; the worker pool is off");
    }
    warn_if_no_dispatcher(pool_starts, config.outbox.enabled);

    // The recorder exists only when metrics are on. Without it, `/metrics` is never mounted.
    let metrics_handle = config.metrics.enabled.then(|| paigasus_observability::init("paigasus-agent-host"));
    if metrics_handle.is_some() {
        describe_agent_host_metrics();
        prime_context_metrics();
        prime_lost_metrics();
        prime_inbox_metrics();
        prime_compaction_metrics();
        prime_tool_decision_metrics();
        prime_outbox_metrics();
        prime_approval_metrics();
        prime_agent_observation_metrics();
        prime_route_event_metrics();
        prime_trace_metrics(&config.telemetry.traces.exporter_names());
    }

    // SMA-1064: before the database, so a wrong certificate stops the boot at once, and after the
    // recorder, because the boot of the certificate sets a gauge and makes the counters.
    let grpc_tls = config.grpc_tls.clone().map(AgentGrpcTls::boot).transpose()?;

    // SMA-925 spec §5.7: the probe of the Bash tool sandbox. It runs whenever `[sandbox]` is set,
    // after the recorder exists and before the worker pool starts. The lock lives as long as `run`.
    let sandbox_boot = boot_sandbox(&config).await?;

    // Spec §6.1: the main pool has room for two connections per run plus the ingress, and the
    // lease store has its own pool, so a busy main pool cannot delay a heartbeat. The outbox
    // dispatcher records each send of a pass on its own connection (SMA-792). The inbox sampler
    // holds one more connection of this pool for the length of a read.
    let concurrency = config.worker.concurrency;
    let dispatcher_connections = if config.outbox.enabled { config.outbox.concurrency } else { 0 };
    let db = connect(config.database_url.as_str(), 2 * concurrency + 8 + 1 + dispatcher_connections).await?;
    let lease_db = if pool_starts { Some(connect(config.database_url.as_str(), concurrency + 1).await?) } else { None };

    // Bind here, before the migration, so a bind failure shows at once and the socket listens for
    // the whole migration window.
    let http_listener = tokio::net::TcpListener::bind(config.http_addr).await?;
    // The gRPC `AgentService` listener (SMA-852). It answers `UNAVAILABLE` until boot installs the admin.
    let grpc_listener = match config.grpc_addr {
        Some(addr) => Some((tokio::net::TcpListener::bind(addr).await?, addr)),
        None => None,
    };
    let metrics_listener = match config.metrics.addr {
        Some(addr) if metrics_handle.is_some() => Some((tokio::net::TcpListener::bind(addr).await?, addr)),
        _ => None,
    };

    // Register the signal listeners before any task serves a request. A SIGTERM that arrives
    // once `/healthz` answers must reach the drain path, not the default handler.
    let mut shutdown = std::pin::pin!(shutdown_signal()?);
    let mut interrupted = false;

    let (tx, rx) = tokio::sync::watch::channel(());
    let mut servers: JoinSet<anyhow::Result<()>> = JoinSet::new();

    // Same-port `/metrics`: only when metrics are on and no separate address is set.
    let http_metrics_router = match (&metrics_handle, config.metrics.addr) {
        (Some(handle), None) => Some(paigasus_observability::metrics_router(handle.clone())),
        _ => None,
    };
    let slot = BootSlot::new();
    {
        let mut rx = rx.clone();
        let app = boot_http_router(slot.clone(), http_metrics_router);
        servers.spawn(async move {
            axum::serve(http_listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.changed().await;
                })
                .await
                .map_err(anyhow::Error::from)
        });
    }
    let grpc_slot = AgentGrpcSlot::default();
    let delivery_slot = DeliveryGrpcSlot::default();
    let credential_slot = CredentialGrpcSlot::default();
    let approval_slot = ApprovalGrpcSlot::default();
    let operator_slot = OperatorGrpcSlot::default();
    let external_slot = ExternalAgentGrpcSlot::default();
    let route_slot = AgentRouteGrpcSlot::default();
    if let Some((listener, grpc_addr)) = grpc_listener {
        let mut rx = rx.clone();
        let service = AgentServiceServer::new(grpc_slot.clone());
        let delivery_service = DeliverySettingsServiceServer::new(delivery_slot.clone());
        let credential_service = mount_credential_service(config.egress.as_ref(), &credential_slot);
        let approval_service = mount_approval_service(served.approvals, &approval_slot);
        let operator_service = mount_operator_service(served, &operator_slot);
        let connections = match grpc_tls {
            Some(tls) => Either::Left(tls.incoming(listener, &rx, &mut servers)),
            None => Either::Right(tokio_stream::wrappers::TcpListenerStream::new(listener)),
        };
        let external_service = ExternalAgentServiceServer::new(external_slot.clone());
        let route_service = AgentRouteServiceServer::new(route_slot.clone());
        servers.spawn(async move {
            tracing::info!(%grpc_addr, grpc_tls = matches!(connections, Either::Left(_)), "paigasus-agent-host gRPC listener started");
            let router = tonic::transport::Server::builder()
                .layer(paigasus_observability::CorrelationLayer)
                .add_service(service)
                .add_service(delivery_service)
                .add_service(external_service)
                .add_service(route_service)
                .add_optional_service(credential_service)
                .add_optional_service(approval_service)
                .add_optional_service(operator_service);
            let stop = async move {
                let _ = rx.changed().await;
            };
            match connections {
                Either::Left(tls) => router.serve_with_incoming_shutdown(tls, stop).await,
                Either::Right(plain) => router.serve_with_incoming_shutdown(plain, stop).await,
            }
            .map_err(anyhow::Error::from)
        });
    }
    if let (Some((listener, metrics_addr)), Some(handle)) = (metrics_listener, metrics_handle.clone()) {
        let mut rx = rx.clone();
        let metrics_app = paigasus_observability::metrics_router(handle);
        servers.spawn(async move {
            tracing::info!(%metrics_addr, "paigasus-agent-host metrics listener started");
            axum::serve(listener, metrics_app)
                .with_graceful_shutdown(async move {
                    let _ = rx.changed().await;
                })
                .await
                .map_err(anyhow::Error::from)
        });
    }
    // `install_recorder` does not start the upkeep that drains histograms. Without this task the
    // memory grows for the life of the process. It starts before the migration because `/metrics`
    // is live from the bind.
    if let Some(handle) = metrics_handle {
        let mut rx = rx.clone();
        servers.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            loop {
                tokio::select! {
                    _ = interval.tick() => handle.run_upkeep(),
                    _ = rx.changed() => break,
                }
            }
            Ok(())
        });
    }
    tracing::info!(%config.http_addr, "paigasus-agent-host listener bound; migrating");

    // The probe is detached and is not in `servers`: an ended task there stops the process. The
    // boot does not fail on the probe.
    if let Some(probe) = gateway_probe {
        tokio::spawn(async move {
            let _ = probe.run().await;
        });
    }

    // One signal registration for the whole life of the process. A second registration can lose a
    // signal that arrives in the gap between the two.
    let outcome: anyhow::Result<BootTasks> = tokio::select! {
        r = boot(&db, lease_db, &config, served, &slot, (&grpc_slot, &delivery_slot, &credential_slot, &approval_slot, &operator_slot, &external_slot, &route_slot), models, sandbox_boot.as_ref().and_then(|b| b.roots.clone()), rx.clone()) => r,
        () = &mut shutdown => {
            tracing::info!("shutdown signal received during boot");
            interrupted = true;
            Ok(BootTasks::default())
        }
    };
    let BootTasks {
        nats,
        scheduler,
        dispatcher,
        workers,
        sampler,
        invalidation,
        catalog,
    } = match outcome {
        Ok(tasks) if !interrupted => tasks,
        Ok(_) => {
            let _ = tx.send(());
            drain(&mut servers, DRAIN_TIMEOUT).await;
            return Ok(());
        }
        Err(e) => {
            tracing::error!(error = %e, "boot failed after the listener was bound; draining");
            let _ = tx.send(());
            drain(&mut servers, DRAIN_TIMEOUT).await;
            return Err(e);
        }
    };
    if let Some(NatsTask { source, inboxes }) = nats {
        let rx = rx.clone();
        servers.spawn(async move { source.run(inboxes, rx).await });
        tracing::info!("the NATS source started");
    }
    if let Some(PolicyInvalidation { client, source }) = invalidation {
        let mut rx = rx.clone();
        // The loop drops the cache entry of an org on each `iam.agent_policy.set_published`
        // (spec §5.13). The shutdown watch cancels its token, and the task then waits until the
        // loop ends on that token.
        servers.spawn(async move {
            let shutdown = tokio_util::sync::CancellationToken::new();
            let invalidation = run_invalidation(client, source, shutdown.clone());
            tokio::pin!(invalidation);
            tokio::select! {
                () = &mut invalidation => {}
                _ = rx.changed() => {
                    shutdown.cancel();
                    invalidation.await;
                }
            }
            Ok(())
        });
        tracing::info!("the agent policy invalidation started");
    }
    if let Some(scheduler) = scheduler {
        let rx = rx.clone();
        let settings = config.timers.loop_settings();
        // The loop ends only on the shutdown watch. It reads the watch between rows and never
        // cuts a fire short.
        servers.spawn(async move { run_scheduler_loop(scheduler, settings, rx).await });
        tracing::info!("the scheduler loop started");
    }
    let drain_for = drain_timeout(dispatcher.as_ref().map(Dispatcher::shutdown_bound));
    if let Some(dispatcher) = dispatcher {
        let rx = rx.clone();
        // The loop ends on the shutdown watch. It makes no new claim after the signal, and each
        // send in flight ends within `outbox.send_timeout_secs` and is recorded. `drain` waits
        // that long (`drain_for`). A send that `drain` aborts anyway is never recorded: its claim
        // expires and the delivery goes out again.
        servers.spawn(async move { dispatcher.run(rx).await });
        tracing::info!(concurrency = config.outbox.concurrency, "the outbox dispatcher started");
    }
    if let Some(WorkerPoolTask {
        worker,
        leases,
        settings,
        holder_prefix,
    }) = workers
    {
        let rx = rx.clone();
        // The pool ends on the shutdown watch: it cancels its runs and releases their leases.
        // `drain` aborts it after `DRAIN_TIMEOUT`, and an aborted lease expires.
        servers.spawn(async move { run_worker_pool(worker, leases, settings, holder_prefix, rx).await });
        tracing::info!(concurrency = settings.concurrency, "the worker pool started");
    }
    if let Some((sampler, settings)) = sampler {
        let rx = rx.clone();
        // The sampler reads the inbox gauges with the worker pool, in a task of its own, so the
        // gauges stay fresh when every worker is busy (SMA-910 spec §5.3).
        servers.spawn(async move { run_inbox_sampler(sampler, settings, rx).await });
        tracing::info!(interval_secs = settings.interval.as_secs(), "the inbox sampler started");
    }

    if let Some(catalog) = catalog {
        let rx = rx.clone();
        // The poll ends on the shutdown watch. A failed read keeps the old list.
        servers.spawn(async move { catalog.run_poll(MODEL_POLL_INTERVAL, rx).await });
        tracing::info!(interval_secs = MODEL_POLL_INTERVAL.as_secs(), "the model catalog poll started");
    }

    tracing::info!(%config.http_addr, "paigasus-agent-host started");

    // Stop on the first of a shutdown signal or a server task that ends.
    let early_error: Option<anyhow::Error> = tokio::select! {
        () = &mut shutdown => {
            tracing::info!("shutdown signal received");
            None
        }
        Some(joined) = servers.join_next() => match joined {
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
    };
    let _ = tx.send(());
    drain(&mut servers, drain_for).await;
    early_error.map_or(Ok(()), Err)
}

/// The checked NATS source, and the repository it inserts into. `serve` spawns it.
struct NatsTask {
    source: NatsSource,
    inboxes: Arc<dyn InboxRepository>,
}

/// The invalidation loop of the agent policy cache, on the `[nats]` connection.
struct PolicyInvalidation {
    client: async_nats::Client,
    source: Arc<CachedAgentPolicySource>,
}

/// The tasks that `boot` builds and `serve` spawns after the application router is in place.
#[derive(Default)]
struct BootTasks {
    nats: Option<NatsTask>,
    scheduler: Option<Arc<dyn Scheduler>>,
    dispatcher: Option<Dispatcher>,
    workers: Option<WorkerPoolTask>,
    /// The inbox sampler and its settings. It starts with the worker pool.
    sampler: Option<(Arc<dyn InboxSampler>, SamplerSettings)>,
    invalidation: Option<PolicyInvalidation>,
    /// The live model catalog. `serve` starts its poll (SMA-986).
    catalog: Option<Arc<ModelCatalog>>,
}

/// The worker pool (spec §6.1): the run worker, the lease repository of the take, and the pool
/// settings. `serve` spawns `run_worker_pool` with them.
struct WorkerPoolTask {
    worker: Arc<RunWorker>,
    leases: Arc<dyn LeaseRepository>,
    settings: PoolSettings,
    holder_prefix: String,
}

/// A database pool of at most `max_connections` connections.
async fn connect(url: &str, max_connections: u32) -> Result<DatabaseConnection, sea_orm::DbErr> {
    let mut options = ConnectOptions::new(url);
    options.max_connections(max_connections);
    Database::connect(options).await
}

/// The model registry. It is empty at first: the live model catalog fills it from IAM (SMA-986).
/// The `test-model` feature adds the file-scripted `scripted` model. The probe is `None` without a
/// gateway.
fn model_registry(config: &Config) -> anyhow::Result<(ModelRegistry, Option<GatewayProbe>)> {
    #[cfg_attr(not(feature = "test-model"), allow(unused_mut, reason = "only the test model registers a fixed model"))]
    let mut models = ModelRegistry::default();
    let probe = match &config.gateway {
        Some(gateway) => Some(GatewayProbe::new(gateway)?),
        None => None,
    };
    #[cfg(feature = "test-model")]
    paigasus_agent_host::adapters::test_model::register(&mut models)?;
    Ok((models, probe))
}

/// The fault point of the run commit and the run worker. Only the `test-model` feature has one:
/// the file barrier of the SIGKILL test.
fn fault_point() -> Arc<dyn FaultPoint> {
    #[cfg(feature = "test-model")]
    if let Some(barrier) = paigasus_agent_host::adapters::test_model::FileBarrier::from_env() {
        tracing::warn!("the test barrier is on");
        return Arc::new(barrier);
    }
    Arc::new(paigasus_agent_host_core::fault::NoFaults)
}

/// The worker pool and the inbox sampler that starts with it.
type WorkerPoolTasks = (WorkerPoolTask, (Arc<dyn InboxSampler>, SamplerSettings));

/// Build the worker pool on the real adapters, and the inbox sampler of the same models. The
/// take, the heartbeat and the release use the lease pool. The claim, the run, the commit and the
/// sampler use the main pool.
#[allow(clippy::too_many_arguments, reason = "each port of the pool comes from its own boot step")]
fn worker_pool_task(
    db: &DatabaseConnection,
    lease_db: DatabaseConnection,
    config: &Config,
    models: Arc<ModelRegistry>,
    memory: MemoryCommit,
    policy: Arc<ToolCallPolicy>,
    principals: Arc<dyn PrincipalCheck>,
    approval_keys: Option<Arc<TokenKeys>>,
    sandbox: Option<Arc<dyn SandboxProvider>>,
    catalog: Option<Arc<ModelCatalog>>,
) -> anyhow::Result<WorkerPoolTasks> {
    let faults = fault_point();
    let caps = config.memory.caps.to_caps();
    let heartbeat_timeout = config.lease.heartbeat_statement_timeout();
    let resolver = PgAgentResolver::new(db.clone());
    // The store takes the inboxes of the active agents whose model this host serves. The sampler
    // reads the gauges of the same inboxes. Both read the registry at each use, so a model that the
    // live catalog adds is served at the next take (SMA-986).
    // With the catalog, only the agents of the host org are taken (SMA-986 C13).
    let served: Arc<dyn ServedModels> = match &catalog {
        Some(catalog) => catalog.serving(),
        None => Arc::clone(&models) as Arc<dyn ServedModels>,
    };
    let sampler_settings = config.inbox_sampler.settings();
    let sampler: Arc<dyn InboxSampler> = Arc::new(PgInboxSampler::new(db.clone(), Arc::clone(&served), sampler_settings.timeout));
    let leases = Arc::new(PgLeaseStore::new(lease_db, heartbeat_timeout).serving_models(served));
    let runner = HelikonAgentRunner::new(db.clone(), Arc::clone(&models), policy).with_content_capture(config.telemetry.traces.content_capture());
    let runner = match catalog {
        Some(catalog) => runner.with_catalog(catalog),
        None => runner,
    };
    let screen = event_screen(&config.screen)?;
    match config.screen.adapter {
        ScreenAdapter::InjectionMarkers => {
            tracing::info!(adapter = "injection_markers", min_severity = config.screen.min_severity.as_str(), "the event screen is on");
        }
        ScreenAdapter::AllowAll => tracing::warn!(adapter = "allow_all", "the event screen is off"),
    }
    // `[approvals]` turns on new deferrals (spec §6.3, C2). The committer gets the issuer from
    // the same section, so a run that defers can always commit.
    let approvals = config.approvals.as_ref().map(|a| RunApprovals {
        max_open_per_inbox: a.max_open_per_inbox,
        facts: Arc::new(PgApprovalFacts::new(db.clone())),
    });
    // One read of the timer caps: the committer and the timer tools of a run must use the same
    // value, else a change that the tool accepted fails the commit at every attempt (spec §4.2).
    // The timer tools of a run and the committer share one timer store.
    let timer_caps = config.timers.to_caps();
    let timer_store = Arc::new(PgTimerStore::new(db.clone(), Arc::new(BundledTzResolver::new())));
    let committer = Arc::new(run_committer(
        db,
        config,
        memory.clone(),
        caps,
        ((*timer_store).clone(), timer_caps),
        Arc::clone(&faults),
        approval_keys,
    ));
    let ports = WorkerPorts {
        approvals,
        leases: leases.clone(),
        claims: Arc::new(PgLeaseStore::new(db.clone(), heartbeat_timeout)),
        committer: committer.clone(),
        // The committer also runs the resolution step of a deferred thread (spec §6.11).
        resolutions: committer,
        sandbox,
        resolver: Arc::new(resolver),
        screen,
        runner: Arc::new(runner),
        memory: memory.store(),
        faults,
        nonce: run_nonce,
        sessions: Arc::new(PgSessionReader { db: db.clone() }),
        summarizer: Arc::new(HelikonSummarizer::new(db.clone(), Arc::clone(&models))),
        capabilities: Arc::new(HelikonCapabilities::new(models)),
        compacted_row,
        principals,
        ids: Arc::new(MintIds),
        timers: Some(TimerPorts {
            store: timer_store.clone(),
            tz: Arc::new(BundledTzResolver::new()),
            clocks: timer_store,
        }),
    };
    let settings = WorkerSettings {
        claim: config.claim.to_claim_config(),
        timing: config.lease.keeper_timing()?,
        limits: RunLimits {
            max_turns: config.run.max_turns,
            timeout: Duration::from_secs(config.run.timeout_secs),
        },
        retry: config.retry.to_policy(),
        max_runs_per_lease: config.worker.max_runs_per_lease,
        outbox_max_messages_per_run: config.outbox.max_messages_per_run,
        caps,
        timer_caps,
        host_fault: config.worker.host_fault_settings(),
    };
    let pool = WorkerPoolTask {
        worker: Arc::new(RunWorker::new(ports, settings)),
        leases,
        settings: PoolSettings {
            concurrency: config.worker.concurrency,
            poll_interval: Duration::from_millis(config.worker.poll_interval_ms),
            lease_ttl: Duration::from_secs(config.lease.ttl_secs),
        },
        holder_prefix: holder_prefix(),
    };
    Ok((pool, (sampler, sampler_settings)))
}

/// What the boot keeps of the sandbox: the workspace lock for the life of the process, and the
/// root certificates when the probe passed.
struct SandboxBoot {
    _lock: WorkspaceRootLock,
    roots: Option<Arc<[u8]>>,
}

/// SMA-925 spec §5.5 and §5.7. With `[sandbox]` set: lock and wipe the workspace root, read the
/// roots of the root file system, run the probe and record its result. A taken lock stops the boot.
/// A failed probe does not: every run then gets the refused Bash tool.
async fn boot_sandbox(config: &Config) -> anyhow::Result<Option<SandboxBoot>> {
    let Some(cfg) = &config.sandbox else {
        return Ok(None);
    };
    let (lock, wipe) = prepare_workspace_root(&cfg.workspace_dir)?;
    for name in &wipe.kept {
        tracing::warn!(entry = %name, "the sandbox workspace root holds an entry that is not a run directory; the startup wipe kept it");
    }
    if !wipe.removed.is_empty() {
        tracing::info!(removed = wipe.removed.len(), failed = wipe.failed.len(), "the startup wipe removed stale sandbox run directories");
    }
    let rootfs = cfg.rootfs_dir.clone();
    #[cfg(target_os = "linux")]
    let read = tokio::task::spawn_blocking(move || paigasus_agent_host::adapters::sandbox::fs::read_rootfs_roots(&rootfs)).await?;
    #[cfg(not(target_os = "linux"))]
    let read: std::io::Result<Vec<u8>> = {
        let _ = rootfs;
        Ok(Vec::new())
    };
    let verdict = match read {
        Ok(roots) => {
            let roots: Arc<[u8]> = roots.into();
            let verdict = probe(cfg, Arc::clone(&roots), Arc::new(DryRegistrar), Arc::new(NamespaceBackendFactory)).await;
            record_probe(&verdict);
            return Ok(Some(SandboxBoot {
                _lock: lock,
                roots: matches!(verdict, ProbeVerdict::Pass { .. }).then_some(roots),
            }));
        }
        Err(e) => ProbeVerdict::Fail {
            step: STEP_ROOTFS_CA_ROOTS.to_owned(),
            errno: e.raw_os_error(),
            detail: e.to_string(),
        },
    };
    record_probe(&verdict);
    Ok(Some(SandboxBoot { _lock: lock, roots: None }))
}

/// The sandbox provider of the worker. `None` with no `[sandbox]` and after a failed probe.
fn sandbox_provider(config: &Config, db: &DatabaseConnection, roots: Option<Arc<[u8]>>) -> Option<Arc<dyn SandboxProvider>> {
    let (cfg, egress, roots) = (config.sandbox.as_ref()?, config.egress.as_ref()?, roots?);
    let control_limit = Duration::from_secs(egress.seal_timeout_secs);
    let registrar = Arc::new(SidecarRunRegistrar::new(ControlClient::new(egress.control_socket.clone(), control_limit)));
    let description = Arc::new(PgDescriptionSource::new(db.clone(), egress.domain_limit(), egress.max_credentials_per_principal));
    let settings = SandboxSettings {
        workspace_dir: cfg.workspace_dir.clone(),
        rootfs_dir: cfg.rootfs_dir.clone(),
        limits: SandboxLimits::from_config(cfg),
        control_limit,
        extra_env: test_leak_env(),
    };
    Some(Arc::new(SidecarSandboxProvider::new(registrar, description, Arc::new(NamespaceBackendFactory), roots, settings)))
}

/// The one extra sandbox variable of the test model (SMA-925 spec §5.11, the positive control). A
/// build without `test-model` has none.
#[cfg(feature = "test-model")]
fn test_leak_env() -> Vec<(String, String)> {
    paigasus_agent_host::adapters::test_model::sandbox_leak_env().into_iter().collect()
}

#[cfg(not(feature = "test-model"))]
fn test_leak_env() -> Vec<(String, String)> {
    Vec::new()
}

/// The run committer of the worker. It always holds the timer store and the timer caps, so a run
/// with timer changes can commit them (step 5c). With `[approvals]` it holds the approval issuer,
/// so a deferred run can commit its approval requests. `keys` is the one boot read of the token
/// keys; boot sets it exactly when `[approvals]` is set.
fn run_committer(
    db: &DatabaseConnection,
    config: &Config,
    memory: MemoryCommit,
    caps: paigasus_agent_host_core::memory::MemoryCaps,
    (timers, timer_caps): (PgTimerStore, TimerCaps),
    faults: Arc<dyn FaultPoint>,
    keys: Option<Arc<TokenKeys>>,
) -> PgRunCommitter {
    let committer = PgRunCommitter::new(db.clone(), memory, caps, faults).with_timers(timers, timer_caps);
    let (Some(approvals), Some(keys)) = (&config.approvals, keys) else {
        return committer;
    };
    let issuer = HmacApprovalIssuer::new(keys, approvals.issuer_settings(), Arc::new(MintIds), Arc::new(SystemNonces));
    committer.with_approvals(Arc::new(issuer))
}

/// The tool-call policy of the worker (SMA-793 spec §5.6, §5.7) and its policy source. The
/// worker needs `[permissions]`, `[iam]` and `[gateway]` (`Config::validate`); a missing section
/// stops the boot, so no worker runs a tool with no permission check (A7).
async fn tool_call_policy(config: &Config, iam: Option<&Arc<dyn Iam>>) -> anyhow::Result<(Arc<ToolCallPolicy>, Arc<CachedAgentPolicySource>, Arc<dyn PrincipalCheck>)> {
    use anyhow::Context;
    let permissions = config.permissions.as_ref().context("the worker needs a [permissions] section")?;
    let iam = iam.context("the worker needs an [iam] section")?;
    let gateway = config.gateway.as_ref().context("the worker needs a [gateway] section")?;
    let iam_key = gateway_model::read_key(&permissions.iam_api_key_file).context("read permissions.iam_api_key_file")?;
    let credential = CallerCredential::ApiKey(iam_key.as_str().to_owned());
    let source = CachedAgentPolicySource::new(Arc::clone(iam), credential.clone(), Arc::new(std::time::Instant::now));
    // The same `agent_host` credential asks IAM about the inbox principal at each run start.
    let principals: Arc<dyn PrincipalCheck> = Arc::new(IamPrincipalCheck::new(Arc::clone(iam), credential.clone()));
    let gateway_key = gateway_model::read_key(&gateway.api_key_file)?;
    let screen = GatewayToolCallScreen::new(gateway_model::gateway_client(gateway)?, gateway.base_url.clone(), gateway_key.clone());
    let digest_key = gateway_model::read_key(&permissions.digest_key_file).context("read permissions.digest_key_file")?;
    let digest = paigasus_gateway_core::decision_log::DigestKey::new(permissions.digest_key_id.clone(), digest_key.as_str().to_owned().into())
        .map_err(|e| anyhow::anyhow!("permissions.digest_key_file: {e}"))?;
    let recorder = NatsDecisionRecorder::connect(&permissions.decisions, digest).await?;
    // The boot probe (spec §5.14): every dependency of the check, before the pool starts. A failed
    // step stops the boot. The log holds the principal and the org, never the key. The gateway key
    // must be of the org of the IAM key: the gateway screens with the settings of its key's org.
    let identity = probe_permissions(&**iam, &credential, gateway_key.as_str(), &screen, &recorder).await?;
    tracing::info!(principal = %identity.principal_prn, org = %identity.org, "the permission probe passed");
    let decider = observed_decider(Arc::clone(&source) as _, Arc::new(screen), Arc::new(recorder));
    let policy = ToolCallPolicy::new(Arc::new(decider), Duration::from_millis(permissions.decision_timeout_ms));
    Ok((Arc::new(policy), source, principals))
}

/// The outbox dispatcher (SMA-792 spec §5.5) with its channel adapters. The webhook channel is
/// always built. The email channel exists only when `outbox.smtp` is set: a replica with no relay
/// never claims an `email` delivery.
///
/// # Errors
///
/// When the webhook CA bundle or an SMTP file cannot be read, or a client does not build.
fn outbox_dispatcher(db: &DatabaseConnection, config: &Config, secrets: Option<Arc<dyn WebhookSecrets>>) -> anyhow::Result<Dispatcher> {
    let outbox = &config.outbox;
    let settings = outbox.loop_settings();
    let extra_roots = match &outbox.webhook.extra_ca_bundle_path {
        Some(path) => read_extra_roots(path)?,
        None => Vec::new(),
    };
    let item_max = usize::try_from(outbox.digest_item_max_chars)?;
    let webhook: Arc<dyn Channel> = Arc::new(WebhookChannel::new(WebhookSettings {
        connect_timeout: WEBHOOK_CONNECT_TIMEOUT.min(settings.send_timeout),
        total_timeout: settings.send_timeout,
        allow_private_targets: outbox.webhook.allow_private_targets,
        extra_roots,
        lookup: Arc::new(SystemLookup),
        digest_item_max_chars: item_max,
    })?);
    let email: Option<Arc<dyn Channel>> = match &outbox.smtp {
        Some(smtp) => Some(Arc::new(EmailChannel::new(smtp, item_max)?)),
        None => {
            tracing::info!("outbox.smtp is not set; this replica sends no email");
            None
        }
    };
    let queue = Arc::new(PgDeliveryQueue::new(db.clone(), outbox.queue_settings(), Arc::new(BundledTzResolver::new())));
    Ok(Dispatcher::new(queue, ChannelSet { webhook: Some(webhook), email }, secrets, settings))
}

/// Logs [`NO_DISPATCHER_WARNING`] once when the worker pool runs and the dispatcher does not
/// (spec §5.15). The messages are not lost: another replica, or a later start, sends them.
fn warn_if_no_dispatcher(pool_starts: bool, dispatcher_enabled: bool) {
    if pool_starts && !dispatcher_enabled {
        tracing::warn!("{NO_DISPATCHER_WARNING}");
    }
}

/// One error for each active agent of another org than the org of the gateway key (SMA-986 C13).
/// The `agent_host` grant is at one org, and the take serves one org, so a run of such an agent
/// does not start or fails closed at its first check. The boot goes on, and the log says why. The
/// read is advice, not a check: a failed read, or an org that is not known yet, logs a warning.
async fn log_agents_outside_host_org(registry: &PgAgentRegistry, catalog: &ModelCatalog) {
    let Some(host_org) = catalog.host_org() else {
        tracing::warn!("the org of the gateway key is not known yet; the agent orgs were not checked");
        return;
    };
    match registry.active_models().await {
        Ok(agents) => {
            for agent in agents_outside_org(&agents, host_org) {
                tracing::error!(agent = %agent.as_prn().canonical(), agent_org = %agent.org(), host_org = %host_org, "an active agent is in another org than the host key; its runs are denied");
            }
        }
        Err(e) => tracing::warn!(error = %e, "the check of the agent orgs against the host key failed"),
    }
}

/// The active agents whose org is not `org`.
fn agents_outside_org(agents: &[(AgentId, String)], org: uuid::Uuid) -> impl Iterator<Item = &AgentId> {
    agents.iter().map(|(id, _)| id).filter(move |id| id.org() != org)
}

/// Everything between the bind and ready: the migration, the NATS boot checks, the build of the
/// worker pool (when `lease_db` is set) and the install of the application router. It returns an
/// error and does not use `?` out of `serve`, so that `serve` always drains.
#[allow(clippy::too_many_arguments, reason = "boot takes each shared handle of `run` once; a bundle type would only rename them")]
async fn boot(
    db: &DatabaseConnection,
    lease_db: Option<DatabaseConnection>,
    config: &Config,
    served: Served,
    slot: &BootSlot,
    grpc_slots: (
        &AgentGrpcSlot,
        &DeliveryGrpcSlot,
        &CredentialGrpcSlot,
        &ApprovalGrpcSlot,
        &OperatorGrpcSlot,
        &ExternalAgentGrpcSlot,
        &AgentRouteGrpcSlot,
    ),
    models: Arc<ModelRegistry>,
    sandbox_roots: Option<Arc<[u8]>>,
    shutdown: tokio::sync::watch::Receiver<()>,
) -> anyhow::Result<BootTasks> {
    let migration = migrate_under_lock(db, config.migration.lock_wait()).await?;
    tracing::info!(
        waited = ?migration.waited,
        polls = migration.polls,
        migrations_applied = migration.migrations_applied,
        "database migrations complete"
    );
    let registry = PgAgentRegistry::new(db.clone());
    // One IAM link for the ingress, the agent API, the agent policy source and the model catalog.
    let iam: Option<Arc<dyn Iam>> = match &config.iam {
        Some(iam) => Some(Arc::new(IamClient::connect(iam)?)),
        None => None,
    };
    let catalog = model_catalog(config, iam.as_ref(), &models).await?;
    // SMA-986 C13: the host serves the agents of the org of its gateway key only. One error for
    // each active agent of another org. The boot goes on, also when the read fails.
    if let Some(catalog) = &catalog {
        log_agents_outside_host_org(&registry, catalog).await;
    }
    // SMA-852 spec §6.7: one warning for each active agent whose model this host does not serve.
    // The boot goes on, also when the read fails: the warning is advice, not a check.
    if let Err(e) = warn_unknown_models(&registry, &HelikonCapabilities::new(Arc::clone(&models))).await {
        tracing::warn!(error = %e, "the check of the agent models failed");
    }
    let inboxes: Arc<dyn InboxRepository> = Arc::new(PgInboxRepository::new(db.clone()));
    // Spec §9.1: after the migrations, each channel inbox must exist and the durable filters must
    // be the channel subjects. Each failure is a config error and stops the boot.
    let nats = match &config.nats {
        Some(nats) => {
            let channels = bind_channels(nats, &*inboxes).await?;
            let source = connect_and_check(nats, &channels).await?;
            Some(NatsTask {
                source,
                inboxes: Arc::clone(&inboxes),
            })
        }
        None => {
            tracing::info!("no [nats] section is set; the NATS source is off");
            None
        }
    };
    // SMA-792 spec §5.12: one secret box for the settings API and the dispatcher. With no key
    // file, a webhook write is refused and the dispatcher faults each webhook delivery with the
    // reason `secret`. No start-up database read is needed.
    let secrets: Option<Arc<dyn WebhookSecrets>> = match &config.outbox.secret_key_file {
        Some(path) => Some(Arc::new(SecretBox::from_key_file(path)?)),
        None => {
            tracing::warn!("outbox.secret_key_file is not set: webhook channels cannot be written, and their deliveries do not go out");
            None
        }
    };
    let (grpc_slot, delivery_slot, credential_slot, approval_slot, operator_slot, external_slot, route_slot) = grpc_slots;
    // One read of the approval token keys for the boot: the issuer of the worker and the reply
    // endpoint share it. `Config::validate` read the files before, only to check them.
    let approval_keys: Option<Arc<TokenKeys>> = match &config.approvals {
        Some(a) => Some(Arc::new(
            TokenKeys::from_files(&a.token_key_file, a.previous_token_key_file.as_deref()).map_err(|e| anyhow::anyhow!(e).context("read the approval token keys"))?,
        )),
        None => None,
    };
    let (ingress, agents, delivery, credentials) = match &iam {
        Some(iam) => {
            let iam = Arc::clone(iam);
            let iam_for_delivery = Arc::clone(&iam);
            let ingress = Arc::new(Ingress {
                iam: Arc::clone(&iam),
                max_body_bytes: config.ingress.max_body_bytes,
                capabilities: paigasus_agent_host::adapters::http::service_info::enabled(served),
            });
            // SMA-852: the agent API shares the IAM link with the ingress.
            let admin = AgentAdmin::new(
                Arc::new(PgAgentRegistry::new(db.clone())),
                Arc::new(HelikonCapabilities::new(Arc::clone(&models))),
                Arc::clone(&iam),
                Arc::new(MintIds),
                // SMA-851 D3: the API refuses a write that breaks the one-organization rule. With the
                // live catalog, the rule reads the catalog models at each write (SMA-986).
                match &catalog {
                    Some(catalog) => GatewayModels::from_served(Arc::clone(catalog) as Arc<dyn ServedModels>),
                    None => GatewayModels::default(),
                },
            );
            let admin = match &catalog {
                Some(catalog) => admin.with_catalog(Arc::clone(catalog) as Arc<dyn ModelAdmission>),
                None => admin,
            };
            // SMA-919: the egress domains of an agent must be inside `[egress].allow_domains`.
            // The credential API shares the IAM link and exists only with `[egress]`.
            let admin = match &config.egress {
                Some(egress) => admin.with_egress_limit(egress.domain_limit()),
                None => admin,
            };
            // SMA-925: a write that lists `Bash` needs the `[sandbox]` section. The config counts, not the probe.
            let admin = admin.with_sandbox(config.sandbox.is_some());
            let credentials = config.egress.as_ref().map(|egress| {
                Arc::new(CredentialAdmin::new(
                    Arc::clone(&iam),
                    Arc::new(PgCredentialStore::new(db.clone())),
                    Arc::new(SidecarSealer::new(egress.control_socket.clone(), Duration::from_secs(egress.seal_timeout_secs))),
                    egress.limits(),
                ))
            });
            let admin = Arc::new(admin);
            // SMA-792: the delivery settings API shares the IAM link too. A host with no secret key
            // file refuses a webhook write, and a host with no `outbox.smtp` refuses an email write.
            let delivery = Arc::new(DeliveryAdmin::new(
                Arc::new(PgDeliveryStore::new(db.clone())),
                Arc::clone(&iam_for_delivery),
                secrets.clone(),
                Arc::new(BundledTzResolver::new()),
                Arc::new(MintIds),
                delivery_admin_settings(&config.outbox),
            ));
            (Some(ingress), Some(admin), Some(delivery), credentials)
        }
        None => {
            tracing::info!("no [iam] section is set; the event ingress, the service-info route and the agent API are off");
            (None, None, None, None)
        }
    };
    // SMA-1039: the external agents need only `[iam]` and the database. A host with no worker and no
    // model serves them too.
    let external_agents = match &iam {
        Some(iam) => {
            let registry = Arc::new(PgExternalAgentRegistry::new(db.clone()));
            // SMA-1175: the hint of each change goes out on the `[nats]` connection.
            let events: Arc<dyn RouteEventSink> = match &nats {
                Some(task) => NatsRouteEvents::spawn(task.source.client(), shutdown),
                None => Arc::new(NoRouteEvents),
            };
            route_slot.install(Arc::new(AgentRoutes::new(
                registry.clone(),
                Arc::clone(iam),
                config.external_agents.probe_timing(),
                Duration::from_secs(config.external_agents.detection_period_secs),
                Arc::clone(&events),
            )))?;
            let admin = Arc::new(ExternalAgentAdmin::new(
                registry,
                Arc::clone(iam),
                Arc::new(MintIds),
                sealer_of(&config.external_agents),
                config.external_agents.max_per_org,
                events,
            ));
            external_slot.install(Arc::clone(&admin))?;
            Some(admin)
        }
        None => None,
    };
    let scheduler: Option<Arc<dyn Scheduler>> = if config.timers.enabled {
        let tz = Arc::new(BundledTzResolver::new());
        Some(Arc::new(PgScheduler::new(db.clone(), tz, config.timers.scheduler_settings())))
    } else {
        tracing::info!("timers.enabled is false; the scheduler loop is off");
        None
    };
    let dispatcher = if config.outbox.enabled {
        Some(outbox_dispatcher(db, config, secrets)?)
    } else {
        tracing::info!("outbox.enabled is false; the outbox dispatcher is off");
        None
    };
    // One commit mode for the process: `memory.backend` selects it, and the worker pool and the
    // application state share it. For `s3` the build runs the boot probe (SMA-829).
    let memory = MemoryCommit::build(&config.memory, db.clone(), utf8_env()).await?;
    // `serve` sets `lease_db` only when the pool starts: `worker.enabled` is true.
    let (workers, sampler, invalidation, principals) = match lease_db {
        Some(lease_db) => {
            let (policy, source, principals) = tool_call_policy(config, iam.as_ref()).await?;
            let sandbox = sandbox_provider(config, db, sandbox_roots);
            // `[permissions]` needs `[nats]` (`Config::validate`), so the source is there.
            let client = nats.as_ref().map(|task| task.source.client()).ok_or_else(|| anyhow::anyhow!("the worker needs a [nats] section"))?;
            let (workers, sampler) = worker_pool_task(
                db,
                lease_db,
                config,
                models,
                memory.clone(),
                policy,
                Arc::clone(&principals),
                approval_keys.clone(),
                sandbox,
                catalog.clone(),
            )?;
            (Some(workers), Some(sampler), Some(PolicyInvalidation { client, source }), Some(principals))
        }
        None => (None, None, None, None),
    };
    // The reply endpoint needs `[iam]` and `[approvals]` (spec 6.10). The desk and the operator API
    // share one principal check, the one of the worker, so both treat a service account alike.
    // It exists only with the worker pool, and without it every principal counts as a person.
    if iam.is_some() && principals.is_none() {
        tracing::info!("no worker pool runs; the operator API and the approval queue treat every principal as a person");
    }
    // One access rule for both: one cache of the principal kinds and one limit of lookups per host.
    let desk = match (&iam, &approval_keys, &config.approvals) {
        (Some(iam), Some(keys), Some(a)) => Some(ApprovalDesk::new(
            Arc::new(PgApprovalStore::new(db.clone())),
            Arc::clone(keys),
            Arc::clone(iam),
            a.approver_clients().map_err(|e| anyhow::anyhow!(e).context("approvals.approver_clients"))?,
        )),
        _ => None,
    };
    // The memory store and the caps are those of the worker pool.
    let operator_memory = OperatorMemory {
        store: memory.store(),
        caps: config.memory.caps.to_caps(),
    };
    let (approvals, operator) = match &iam {
        Some(iam) => {
            // The agent timers of the operator API use Postgres only, with the walk bound of the scheduler.
            let timers = PgOperatorTimerStore::new(db.clone(), Arc::new(BundledTzResolver::new()), config.timers.scheduler_settings().walk_bound);
            let (desk, admin) = wire_access_rule(iam, principals.clone(), desk, Arc::new(PgOperatorStore::new(db.clone())), operator_memory, Some(Arc::new(timers)));
            (desk, Some(admin))
        }
        None => (None, None),
    };
    if let Some(admin) = &agents {
        grpc_slot.install(Arc::clone(admin))?;
    }
    if let Some(admin) = &operator {
        operator_slot.install(Arc::clone(admin))?;
    }
    if let Some(admin) = &delivery {
        delivery_slot.install(Arc::clone(admin))?;
    }
    if let Some(admin) = &credentials {
        credential_slot.install(Arc::clone(admin))?;
    }
    if let Some(desk) = &approvals {
        approval_slot.install(Arc::clone(desk))?;
    }
    let state = AppState {
        db: db.clone(),
        inboxes,
        ingress,
        agents,
        external_agents,
        delivery,
        approvals,
        memory,
    };
    slot.install(app_router(state, None))?;
    Ok(BootTasks {
        nats,
        scheduler,
        dispatcher,
        workers,
        sampler,
        invalidation,
        catalog,
    })
}

/// The live model catalog (SMA-986 spec §5.6, C13): only with `[gateway]` and `[iam]`. The boot
/// reads the list once. A failure logs a warning, and the
/// host starts with an empty list; the poll that `run` starts retries.
async fn model_catalog(config: &Config, iam: Option<&Arc<dyn Iam>>, models: &Arc<ModelRegistry>) -> anyhow::Result<Option<Arc<ModelCatalog>>> {
    let (Some(gateway), Some(iam)) = (&config.gateway, iam) else {
        return Ok(None);
    };
    let catalog = Arc::new(ModelCatalog::new(Arc::clone(iam), Arc::clone(models), gateway)?);
    if let Err(error) = catalog.refresh_once().await {
        catalog.log_refresh_failure(&error, true);
    }
    Ok(Some(catalog))
}

/// The process environment as UTF-8 pairs. `std::env::vars()` panics on a non-UTF-8 value, so a pair
/// with a non-UTF-8 part is dropped.
fn utf8_env() -> impl Iterator<Item = (String, String)> {
    std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
}

/// Wait for the server tasks, at most `timeout`. A task that ignores the shutdown watch is
/// aborted. An unbounded drain would let a failed boot serve 503 for ever.
async fn drain(servers: &mut JoinSet<anyhow::Result<()>>, timeout: Duration) {
    let drained = tokio::time::timeout(timeout, async { while servers.join_next().await.is_some() {} }).await;
    if drained.is_err() {
        tracing::warn!(unreaped = servers.len(), "drain timed out with tasks not yet joined");
        servers.abort_all();
    }
}

/// Registers the SIGINT and SIGTERM listeners now and returns a future that resolves on the first
/// of them. The registration is eager: a signal that arrives before the first poll is kept.
fn shutdown_signal() -> anyhow::Result<impl std::future::Future<Output = ()>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        Ok(async move {
            tokio::select! {
                _ = interrupt.recv() => {},
                _ = terminate.recv() => {},
            }
        })
    }
    #[cfg(not(unix))]
    {
        Ok(async {
            let _ = tokio::signal::ctrl_c().await;
        })
    }
}

/// The help text of `AGENT_HOST_LEASE_LOST_TOTAL`. It names every `LeaseLostOperation`.
const LEASE_LOST_HELP: &str = "Inbox leases found lost, labeled by operation (heartbeat, claim, commit, screen_out, back_off, host_fault, release_after_shutdown, deadline, flush, compaction, close_thread or compaction_guard).";

/// Registers the `# HELP` and `# TYPE` text of the metric families of this service. The names
/// come from `names::`, so they cannot drift from `names::ALL`.
fn describe_agent_host_metrics() {
    use metrics::{describe_counter, describe_gauge, describe_histogram};

    describe_counter!(
        names::AGENT_HOST_HTTP_REQUESTS_TOTAL,
        "HTTP requests handled by the agent host HTTP router, labeled by route, method, and status_class."
    );
    describe_histogram!(names::AGENT_HOST_HTTP_REQUEST_DURATION_SECONDS, "Agent host HTTP request latency in seconds.");
    describe_gauge!(
        names::AGENT_HOST_SANDBOX_AVAILABLE,
        "1 when the Bash tool sandbox passed the boot probe, 0 when it failed. Exported only with [sandbox]."
    );
    // SMA-1064. `AgentGrpcTls::boot` makes these series, so only a host with `[grpc_tls]` has them.
    describe_gauge!(
        names::AGENT_HOST_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS,
        "The notAfter of the leaf certificate that new gRPC connections get, in Unix seconds. Per-replica."
    );
    describe_counter!(
        names::AGENT_HOST_GRPC_TLS_RELOAD_FAILURES_TOTAL,
        "Reload attempts of the gRPC certificate that kept the old certificate. A flat zero is the healthy state."
    );
    describe_counter!(
        names::AGENT_HOST_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL,
        "TLS handshakes on the gRPC listener that did not complete, labeled by reason (failed/timeout/evicted)."
    );
    describe_gauge!(names::AGENT_HOST_HTTP_INFLIGHT_REQUESTS, "Requests currently being handled on the agent host HTTP router.");
    describe_counter!(names::AGENT_HOST_INBOX_EVENTS_INSERTED_TOTAL, "Events stored as new inbox rows, labeled by channel.");
    describe_counter!(
        names::AGENT_HOST_INBOX_EVENTS_DUPLICATE_TOTAL,
        "Inbox inserts that found a stored row with the same key, labeled by channel."
    );
    describe_counter!(
        names::AGENT_HOST_INBOX_EVENTS_PAYLOAD_MISMATCH_TOTAL,
        "Duplicate inbox inserts whose type or data differ from the stored row, labeled by channel."
    );
    describe_counter!(names::AGENT_HOST_LEASE_LOST_TOTAL, LEASE_LOST_HELP);
    describe_counter!(
        names::AGENT_HOST_LEASE_TAKEOVERS_TOTAL,
        "Lease takes that found an expired lease that no release ended: a crash, a kill, a lost lease, a dropped lease or a re-take by the same holder. During a rolling deploy, each lease that an older binary released counts once."
    );
    describe_counter!(names::AGENT_HOST_CLAIMS_TOTAL, "Committed claims of inbox events. Each claim opens one run.");
    describe_counter!(
        names::AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL,
        "Inbox events moved to dead, labeled by reason (max_attempts: a claim moved the event after the last attempt; screened: the screen moved it)."
    );
    describe_gauge!(
        names::AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS,
        "The Unix time in seconds of the last inbox event that a claim moved to dead after the maximum attempts. A screened event does not set it."
    );
    describe_counter!(
        names::AGENT_HOST_NATS_MESSAGES_TERMINATED_TOTAL,
        "NATS messages ended with term because the body is not a valid CloudEvent."
    );
    describe_counter!(
        names::AGENT_HOST_NATS_MESSAGES_TENANCY_SKIPPED_TOTAL,
        "NATS messages acked and skipped because the event does not name the inbox org."
    );
    describe_counter!(
        names::AGENT_HOST_NATS_MESSAGES_UNMAPPED_TOTAL,
        "NATS messages on a subject that no channel maps. Each one is nacked with the maximum delay."
    );
    describe_counter!(
        names::AGENT_HOST_TIMER_FIRED_TOTAL,
        "Timer firings, labeled by kind (follow_up or schedule), origin (agent or system) and outcome (inserted, duplicate or agent_archived)."
    );
    describe_counter!(
        names::AGENT_HOST_TIMER_FIRE_ERRORS_TOTAL,
        "Timer rows that a scheduler pass could not fire, labeled by class (permanent or transient)."
    );
    describe_counter!(names::AGENT_HOST_TIMER_FAILED_TOTAL, "Timer rows set to failed, labeled by kind and origin.");
    describe_counter!(names::AGENT_HOST_TIMER_CANCEL_NOT_ACTIVE_TOTAL, "Buffered timer cancels that found the timer not live.");
    describe_counter!(
        names::AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL,
        "External agents that a route answer left out, because the row holds a word that this binary does not know, or the agent has a credential and the gateway does not accept one."
    );
    describe_counter!(
        names::AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL,
        "Report entries of the gateways about external agents, labeled by kind (health/credential) and result (applied/ignored)."
    );
    describe_gauge!(
        names::AGENT_HOST_AGENT_PROBE_LAG_SECONDS,
        "Age in seconds of the oldest due health probe at the last claim that returned an agent. Per-replica."
    );
    describe_histogram!(names::AGENT_HOST_SCHEDULER_PASS_DURATION_SECONDS, "Duration of one scheduler pass in seconds.");
    describe_gauge!(
        names::AGENT_HOST_SCHEDULER_LAG_SECONDS,
        "Age in seconds of the oldest due active timer after a scheduler pass. It is 0 when nothing is due."
    );
    describe_gauge!(
        names::AGENT_HOST_SCHEDULER_LAST_PASS_TIMESTAMP_SECONDS,
        "Unix time in seconds of the last scheduler pass that finished."
    );
    describe_gauge!(
        names::AGENT_HOST_SCHEDULER_LAST_SUCCESS_TIMESTAMP_SECONDS,
        "Unix time in seconds of the last scheduler pass whose lag read succeeded. A failed lag read does not move it. The series exists only when timers.enabled is true."
    );
    describe_histogram!(
        names::AGENT_HOST_TIMER_FIRE_LAG_SECONDS,
        "Seconds from the scheduled time of a timer to the fire that inserted its event, labeled by kind. The series exists only when timers.enabled is true."
    );
    describe_counter!(names::AGENT_HOST_TIMER_TOOL_CALLS_TOTAL, "Timer tool calls, labeled by tool and outcome (ok or refused).");
    // The worker run loop (SMA-790 spec §6.14).
    describe_counter!(
        names::AGENT_HOST_RUNS_TOTAL,
        "Runs that ended, labeled by class (completed, stopped, deferred, waiting, skipped, deterministic, transient, host_fault, screened, discarded or shutdown)."
    );
    describe_histogram!(
        names::AGENT_HOST_RUN_DURATION_SECONDS,
        "Duration of one run, from just before the claim to the end of the commit, in seconds."
    );
    // The trace export (SMA-798 spec 7.2, R10).
    describe_counter!(
        names::AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL,
        "Spans that a trace exporter dropped, labeled by exporter (a configured name) and reason (queue_full or shutdown)."
    );
    describe_counter!(names::AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL, "Failed trace exports, labeled by exporter (a configured name).");
    describe_counter!(names::AGENT_HOST_EVENTS_SCREENED_TOTAL, "Inbox events that the screen flagged.");
    describe_counter!(
        names::AGENT_HOST_OUTBOX_MESSAGES_TOTAL,
        "Outbox messages that a committed run wrote, by kind (message or approval_request)."
    );
    describe_counter!(names::AGENT_HOST_APPROVAL_REQUESTS_TOTAL, "Deferred tool calls that a run commit wrote as approval requests.");
    describe_counter!(
        names::AGENT_HOST_APPROVAL_REPLIES_TOTAL,
        "Replies to approval requests, labeled by result (recorded, repeated, closed, expired, forbidden or not_found)."
    );
    describe_counter!(
        names::AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL,
        "Approval rows that reached resolved, labeled by outcome (executed, denied, expired, superseded, outcome_unknown, refused or abandoned)."
    );
    describe_histogram!(names::AGENT_HOST_APPROVAL_WAIT_SECONDS, "Seconds from the creation of an approval request to the decision of a person.");
    describe_gauge!(names::AGENT_HOST_APPROVALS_OPEN, "Approval rows in the state open. The outbox housekeeping pass sets it.");
    describe_gauge!(
        names::AGENT_HOST_APPROVAL_OLDEST_OPEN_SECONDS,
        "Age in seconds of the oldest open approval row. It is 0 when none is open."
    );
    describe_counter!(
        names::AGENT_HOST_OUTBOX_UNDELIVERABLE_TOTAL,
        "Outbox messages written with no delivery, because the principal has no enabled channel."
    );
    describe_counter!(
        names::AGENT_HOST_OUTBOX_RECENT_SKIPPED_TOTAL,
        "Run commits that dropped the host line of recent.md, because a cap or a conflict refused it."
    );
    describe_counter!(
        names::AGENT_HOST_OUTBOX_DELIVERIES_TOTAL,
        "Outbox deliveries that reached a result, labeled by kind and result (sent, retry or dead)."
    );
    describe_counter!(names::AGENT_HOST_OUTBOX_CHANNEL_FAULTS_TOTAL, "Channel faults of outbox sends, labeled by kind and reason.");
    describe_counter!(
        names::AGENT_HOST_OUTBOX_DIGESTS_TOTAL,
        "Outbox digests (held messages of one lane in one send) that were sent, labeled by kind."
    );
    describe_gauge!(
        names::AGENT_HOST_OUTBOX_OLDEST_PENDING_AGE_SECONDS,
        "Age in seconds of the oldest not-final outbox delivery, labeled by kind. It is 0 when none is pending."
    );
    describe_gauge!(names::AGENT_HOST_OUTBOX_DEAD_DELIVERIES, "Outbox deliveries in the state dead.");
    describe_histogram!(
        names::AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS,
        "Seconds from the base time of an outbox delivery (the redrive time, or else the message creation time) to its recorded sent, labeled by kind. The value includes any planned delay that pacing or a digest adds later."
    );
    describe_gauge!(
        names::AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS,
        "The Unix time in seconds of the last outbox delivery that went to dead (a permanent result or an expiry)."
    );
    describe_counter!(
        names::AGENT_HOST_AGENT_ROUTE_EVENTS_TOTAL,
        "Route change events of external agent writes and of new credential results, labeled by result (published, dropped or off)."
    );
    describe_counter!(names::AGENT_HOST_RUN_REPORTS_TOTAL, "Committed full run commits, labeled by report (message or silent).");
    describe_counter!(names::AGENT_HOST_COMMIT_MEMORY_CONFLICTS_TOTAL, "Run commits that the memory store refused with a version conflict.");
    describe_counter!(
        names::AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL,
        "Run commits and compaction writes whose COMMIT statement failed, so the outcome is unknown."
    );
    describe_counter!(names::AGENT_HOST_WORKER_RESTARTS_TOTAL, "Restarts of a worker task of the pool.");
    describe_gauge!(
        names::AGENT_HOST_WORKER_HOST_FAULT_PAUSED,
        "1 while the worker pool pauses after host-wide host faults in a row, else 0."
    );
    describe_gauge!(
        names::AGENT_HOST_INBOX_LAG_SECONDS,
        "Age in seconds since the oldest due pending event became due (GREATEST(received_at, not_before)), for the agents that this host can take: active, with a served model. The inbox sampler reads it. It is 0 when nothing is due."
    );
    describe_gauge!(
        names::AGENT_HOST_INBOX_PENDING_EVENTS,
        "Pending events of the agents that this host can take, due or not, capped at 100001. An event that a run holds stays pending until the commit. The inbox sampler reads it."
    );
    describe_gauge!(
        names::AGENT_HOST_ARCHIVED_PENDING_EVENTS,
        "Pending events of the inboxes whose agent is archived. No worker takes these events. The inbox sampler reads it."
    );
    describe_gauge!(
        names::AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS,
        "Unix time in seconds of the last inbox sample that succeeded. A failed or timed-out sample does not move it."
    );
    describe_histogram!(names::AGENT_HOST_EVENT_ATTEMPTS, "The attempts of an inbox event when it goes to done or dead.");
    describe_counter!(
        names::AGENT_HOST_MEMORY_EDITS_TOTAL,
        "Memory file writes of the operator API that passed the access check, labeled by action (put or delete) and result."
    );
    describe_counter!(names::AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL, "Operator changes of agent timers, by action and result.");
    describe_counter!(
        names::AGENT_HOST_MEMORY_S3_SKIPPED_OBJECTS_TOTAL,
        "Objects under a memory scope that a read skipped or refused, labeled by reason. It counts events at each read, not distinct objects."
    );
    describe_counter!(
        names::AGENT_HOST_MEMORY_S3_PARTIAL_APPLIES_TOTAL,
        "S3 memory change sets that were partly applied. The store may hold part of the set."
    );
    describe_counter!(
        names::AGENT_HOST_INPUT_TOKENS_TOTAL,
        "Input tokens of agent model calls, labeled by kind (uncached, cache_read, cache_write) and phase (run, flush or summary). A failed run adds the usage of the model calls that reported usage."
    );
    describe_counter!(
        names::AGENT_HOST_OUTPUT_TOKENS_TOTAL,
        "Output tokens of agent model calls, labeled by phase (run, flush or summary). A failed run adds the usage of the model calls that reported usage."
    );
    describe_histogram!(
        names::AGENT_HOST_RUN_OVERHEAD_TOKENS,
        "The estimated fixed overhead of a run in tokens: the instructions, the tool definitions and the memory text of the run start."
    );
    describe_histogram!(
        names::AGENT_HOST_RUN_INPUT_TOKENS,
        "Input tokens of the run phase of one run, cache reads and writes included. Flush and summary tokens are not counted."
    );
    describe_histogram!(
        names::AGENT_HOST_RUN_OUTPUT_TOKENS,
        "Output tokens of the run phase of one run. Flush and summary tokens are not counted."
    );
    describe_counter!(
        names::AGENT_HOST_OVERHEAD_BUDGET_BREACHES_TOTAL,
        "Runs whose estimated fixed overhead is above the overhead budget of the agent."
    );
    describe_counter!(
        names::AGENT_HOST_COMPACTIONS_TOTAL,
        "Compactions of agent threads after a run, labeled by policy (summarize or rotate, the mode that ran) and outcome (done, failed, ineffective, context_exceeded or no_memory_tool)."
    );
    describe_counter!(
        names::AGENT_HOST_TOOL_DECISIONS_TOTAL,
        "Final decisions of agent tool calls, labeled by decision (allow, deny or defer) and tier (read_only, internal_write, external_write, destructive, or none for a tool that the agent does not have)."
    );
    describe_histogram!(
        names::AGENT_HOST_TOOL_DECISION_SECONDS,
        "The time of one tool-call decision in seconds, from the start of the check to the end of the record write."
    );
    describe_counter!(
        names::AGENT_HOST_TOOL_DECISION_RECORD_FAILURES_TOTAL,
        "Decision records that the agent host could not write. Each one gave a Deny."
    );
    describe_counter!(
        names::AGENT_HOST_MEMORY_REFUSALS_TOTAL,
        "Memory tool commands that the agent host refused, labeled by kind (conflict, cap, path, sealed, store)."
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_observability::names::LeaseLostOperation;

    /// The `[outbox]` defaults of the loader.
    fn default_outbox() -> paigasus_agent_host::config::OutboxConfig {
        Config::figment().extract_inner("outbox").expect("the outbox defaults")
    }

    /// Final review P8: the drain covers the send limit and the record of the dispatcher.
    #[test]
    fn the_drain_covers_the_sends_in_flight() {
        assert_eq!(drain_timeout(None), DRAIN_TIMEOUT);
        let mut outbox = default_outbox();
        outbox.send_timeout_secs = 30;
        let bound = outbox.loop_settings().shutdown_bound();
        assert!(bound >= Duration::from_secs(30) + paigasus_agent_host::application::outbox_loop::RECORD_TIMEOUT);
        assert_eq!(drain_timeout(Some(bound)), bound);
        assert!(drain_timeout(Some(bound)) > Duration::from_secs(30));
        // A short send limit keeps the floor.
        assert_eq!(drain_timeout(Some(Duration::from_secs(1))), DRAIN_TIMEOUT);
    }

    /// Final review P10: the delivery API accepts an email channel exactly when a relay is set.
    #[test]
    fn email_enabled_follows_outbox_smtp() {
        let mut outbox = default_outbox();
        outbox.smtp = None;
        assert!(!delivery_admin_settings(&outbox).email_enabled);
        outbox.smtp = Some(paigasus_agent_host::config::SmtpConfig {
            host: "relay.test".into(),
            port: 587,
            tls: paigasus_agent_host::config::SmtpTls::Starttls,
            username: None,
            password_file: None,
            from: "agents@example.test".into(),
            extra_ca_bundle_path: None,
            allow_plaintext: false,
        });
        assert!(delivery_admin_settings(&outbox).email_enabled);
        outbox.webhook.allow_private_targets = true;
        assert!(delivery_admin_settings(&outbox).allow_private_targets);
    }

    #[test]
    fn only_the_agents_of_other_orgs_are_listed() {
        let host = uuid::Uuid::from_u128(1);
        let agents = vec![
            (AgentId::new(host, uuid::Uuid::from_u128(10)), "m".to_owned()),
            (AgentId::new(uuid::Uuid::from_u128(2), uuid::Uuid::from_u128(11)), "m".to_owned()),
        ];
        let other: Vec<_> = agents_outside_org(&agents, host).map(AgentId::uuid).collect();
        assert_eq!(other, [uuid::Uuid::from_u128(11)]);
    }

    /// Spec §5.15: a worker pool with no dispatcher logs one warning at start. No other
    /// combination logs it.
    #[test]
    fn disabled_dispatcher_warns_once_at_start() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs_at(tracing::Level::WARN);
        warn_if_no_dispatcher(true, false);
        assert_eq!(logs.text().matches(NO_DISPATCHER_WARNING).count(), 1, "{}", logs.text());
        for (pool, dispatcher) in [(true, true), (false, false), (false, true)] {
            warn_if_no_dispatcher(pool, dispatcher);
        }
        assert_eq!(logs.text().matches(NO_DISPATCHER_WARNING).count(), 1, "{}", logs.text());
        assert_eq!(logs.text().lines().count(), 1, "one warning line: {}", logs.text());
    }

    /// R5: `finish` awaits the shutdown of the trace export on an error, and returns the error
    /// unchanged.
    #[tokio::test]
    async fn finish_awaits_the_shutdown_on_an_error() {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let result = finish(Err(anyhow::anyhow!("boot failed")), async move {
            tokio::task::yield_now().await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
        assert!(done.load(std::sync::atomic::Ordering::SeqCst), "the shutdown did not run");
        assert_eq!(result.expect_err("the error is kept").to_string(), "boot failed");
    }

    /// R5: `finish` awaits the shutdown of the trace export on a success too.
    #[tokio::test]
    async fn finish_awaits_the_shutdown_on_success() {
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let result = finish(Ok(()), async move {
            tokio::task::yield_now().await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
        assert!(done.load(std::sync::atomic::Ordering::SeqCst), "the shutdown did not run");
        assert!(result.is_ok());
    }

    /// `init` with one exporter builds its `reqwest` client with no provider install (ADR-0029).
    #[tokio::test]
    async fn init_with_one_exporter_does_not_panic() {
        let cfg = paigasus_telemetry::testing::traces_config(&[("tempo", &["agent_host.run"], false)]);
        let installed = paigasus_telemetry::init(&cfg, SERVICE, tokio::runtime::Handle::current(), Arc::new(MetricsTraceObserver))
            .expect("init")
            .expect("one exporter gives a pipeline");
        installed.telemetry.shutdown(Duration::from_secs(1)).await;
    }

    #[test]
    fn the_lease_lost_help_names_every_operation() {
        // The values sit between "(" and ")." and are split by ", " and " or ".
        let list = LEASE_LOST_HELP
            .split_once('(')
            .and_then(|(_, rest)| rest.split_once(")."))
            .map(|(list, _)| list)
            .expect("a value list in parentheses");
        let named: std::collections::BTreeSet<&str> = list.split(", ").flat_map(|part| part.split(" or ")).collect();
        let every: std::collections::BTreeSet<&str> = LeaseLostOperation::ALL.iter().map(|o| o.as_str()).collect();
        assert_eq!(named, every, "the help text and LeaseLostOperation::ALL name different values");
    }
}
