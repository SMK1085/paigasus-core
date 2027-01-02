// SPDX-License-Identifier: Apache-2.0

//! paigasus-gateway composition root: load + validate config, init logging, construct the IAM +
//! OpenAI clients, assemble the shared [`AppState`], serve `/healthz`+`/readyz` and the protected
//! `/v1/chat/completions` proxy on one HTTP port, and shut down gracefully on SIGINT/SIGTERM. The
//! gateway is simpler than `paigasus-iam`: one HTTP port. It has a database only with
//! `[usage] enabled = true`, and it boots and serves without that database (SMA-1148). With usage on
//! and `grpc_addr` set, it also serves the usage reads on a gRPC port (SMA-1158).

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use paigasus_gateway::adapters::deny_list::DenyRules;
use paigasus_gateway::adapters::grpc::server::spawn_usage_server;
use paigasus_gateway::adapters::grpc::tls::UsageGrpcTls;
use paigasus_gateway::adapters::grpc::usage::{UsageGrpc, prime_usage_read_metrics};
use paigasus_gateway::adapters::http::{AppState, MessagesSettings, ResponsesSettings, router};
use paigasus_gateway::adapters::iam::{IamClient, TenancyNodes};
use paigasus_gateway::adapters::limits::build_limits;
use paigasus_gateway::adapters::usage_store::StoreTaskTimes;
use paigasus_gateway::application::agent_credential::SealedAgentOpener;
use paigasus_gateway::application::agent_routes::RouteEventTarget;
use paigasus_gateway::application::model_routes::{FanOut, ModelRouteObserver, SealedResolver, SecretResolver};
use paigasus_gateway::application::tool_policy::Invalidate;
use paigasus_gateway::application::usage_fanout::UsageQueueSettings;
use paigasus_gateway::application::usage_read::limits::ReadLimits;
use paigasus_gateway::config::GatewayConfig;
use paigasus_gateway::domain::decision_log::OsEntropy;
use paigasus_gateway::domain::limits::SystemClock;
use paigasus_gateway::runtime;
use paigasus_gateway::service_info::Capabilities;
use paigasus_observability::names;
use tokio::task::JoinSet;

/// Dispatch before any runtime is built. `healthcheck` is what the image's `HEALTHCHECK` runs:
/// the images are shell-less, so the binary probes itself (SMA-500 D4).
///
/// Exit codes of `healthcheck`: 0 healthy, 1 unhealthy, 2 usage error. [`decisions`] and
/// [`model_credentials`] have their own exit codes.
fn main() -> std::process::ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("decisions") {
        return decisions(&argv[1..]);
    }
    if argv.first().map(String::as_str) == Some("model-credentials") {
        return model_credentials(&argv[1..]);
    }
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

/// `decisions export` (SMA-755 § 5.11): the operator export of the decision log. Exit codes: 0 done, 1 bad
/// arguments, 2 NATS or stream error, 3 an event of a wrong org, 4 more than `--max-events`.
///
/// `decisions relax-schema` (SMA-815): write a relaxed copy of a policy schema for dogwood replay. It reads no
/// stream. Exit codes: 0 done, 1 bad arguments or a schema error, 2 the write failed.
fn decisions(args: &[String]) -> std::process::ExitCode {
    use paigasus_gateway::application::decision_export::{Exit, USAGE};
    match args.first().map(String::as_str) {
        Some("export") => {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("error: no runtime: {e}");
                    return std::process::ExitCode::from(Exit::Nats.code());
                }
            };
            let exit = runtime.block_on(paigasus_gateway::adapters::decision_log::reader::run(args[1..].to_vec()));
            std::process::ExitCode::from(exit.code())
        }
        Some("relax-schema") => {
            let exit = paigasus_gateway::adapters::decision_log::replay_schema::run_relax_schema(args[1..].to_vec());
            std::process::ExitCode::from(exit.code())
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::ExitCode::from(Exit::BadArgs.code())
        }
    }
}

/// `model-credentials reseal` (SMA-994 § 5.5, SMA-1045 § 8.1, SMA-1178): seal the vendor keys and
/// the usage export secrets in IAM and the credentials of the external agents in the agent host to a
/// new gateway key. Exit codes: 0 the last list of each store was empty, or the operator said that
/// no agent host exists; 1 bad arguments or bad configuration; 2 the run over a store stopped early,
/// or nobody checked the agent host; 3 credentials remain. `--help` alone prints the usage with 0.
fn model_credentials(args: &[String]) -> std::process::ExitCode {
    use paigasus_gateway::application::model_reseal::{Exit, USAGE};
    // Only `--help` alone. Exit code 0 of a run means that no candidate remains, so `--help` with
    // other arguments stays an error.
    if args == ["--help"] || args == ["reseal", "--help"] {
        println!("{USAGE}");
        return std::process::ExitCode::SUCCESS;
    }
    let Some(("reseal", rest)) = args.split_first().map(|(name, rest)| (name.as_str(), rest)) else {
        eprintln!("{USAGE}");
        return std::process::ExitCode::from(Exit::BadArgs.code());
    };
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: no runtime: {e}");
            return std::process::ExitCode::from(Exit::BadArgs.code());
        }
    };
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let exit = runtime.block_on(paigasus_gateway::adapters::model_reseal::run(rest.to_vec(), tokio::io::stdin(), &mut out, &mut err));
    std::process::ExitCode::from(exit.code())
}

/// `load()` but deliberately NOT `validate()`: the probe needs only `http_addr`, and
/// `GatewayConfig::validate` rejects an empty OpenAI API key — which would fail the healthcheck
/// for a reason that has nothing to do with health.
///
/// The error text is never printed (see the IAM counterpart: `State.Health.Log` retains it).
fn healthcheck(path: &str) -> std::process::ExitCode {
    let Ok(config) = GatewayConfig::load() else {
        eprintln!("healthcheck: config load failed");
        return std::process::ExitCode::FAILURE;
    };
    match paigasus_observability::health::probe(config.http_addr, path, std::time::Duration::from_secs(2)) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) | Err(_) => std::process::ExitCode::FAILURE,
    }
}

#[tokio::main]
async fn serve() -> anyhow::Result<()> {
    let config = GatewayConfig::load()?;
    let warnings = config.validate().map_err(anyhow::Error::msg)?;
    paigasus_logging::init("paigasus-gateway", &runtime::log_filter(&config.log_level));
    for warning in &warnings {
        tracing::warn!("{warning}");
    }
    // SMA-986: the operator vendor key is gone. A deployment that still sets the variables boots,
    // with one warning for each. The value is never read into the log.
    for var in paigasus_gateway::config::removed_key_vars(&paigasus_gateway::config::ProcessEnv) {
        tracing::warn!(var, "the gateway ignores this variable; vendor keys come from IAM");
    }
    for setting in paigasus_gateway::config::removed_key_settings() {
        tracing::warn!(setting, "the gateway ignores this setting of gateway.toml; vendor keys come from IAM");
    }
    // SMA-986: the HPKE private keys of the model credentials. A key that does not load fails the boot.
    // The secret resolver and the opener of the agent credentials share the ring (SMA-1045).
    let model_keys = paigasus_model_seal::KeyRing::load(&config.model_credentials.private_key_files).map_err(|e| anyhow::anyhow!("model_credentials.private_key_files: {e}"))?;
    let model_keys = Arc::new(model_keys);
    tracing::info!(key_ids = ?model_keys.ids(), "model credential keys loaded");
    let secrets = Arc::new(SealedResolver::new(Arc::clone(&model_keys)));
    tracing::info!(tls = %paigasus_tls::describe(), "the TLS provider");

    // Metrics (SMA-446 Unit 2): install the global Prometheus recorder only when `[metrics]` is
    // enabled — `!enabled` means no recorder is installed AND `/metrics` is never mounted below
    // (a `None` handle short-circuits both wiring blocks). `config.validate()` already rejected
    // `metrics.addr == http_addr` above.
    let metrics_handle = config.metrics.enabled.then(|| paigasus_observability::init("paigasus-gateway"));
    // Register `# HELP`/`# TYPE` exposition text for every family this service emits (spec
    // §4.1) — only when a recorder was actually installed above; describing metrics nobody will
    // ever scrape is pointless, and `describe_*!` against no installed recorder is a silent
    // no-op anyway.
    if metrics_handle.is_some() {
        describe_gateway_metrics();
        paigasus_gateway::application::model_routes::prime_open_failure_metrics();
        paigasus_gateway::application::model_routes::prime_route_lookup_metrics();
        paigasus_gateway::application::credential_test::prime_credential_test_metrics();
    }

    // SMA-677 D17 "Order": after `paigasus_observability::init`, so `prime_metrics` and the Redis
    // breaker's constructor reach the installed recorder. Eager: with `backend = "redis"`, a Redis
    // that is down fails the boot here (Q14).
    let limits = build_limits(config.limits.as_ref()).await?;
    // SMA-753: the tool history, also after `init` (the metrics) and eager for Redis (spec D10, D11).
    // ONE digester: the history keeps it, and `build_tool_policy` gives the history's digester to the
    // policy cache (spec P3), so the no-key warning is logged once.
    let history_config = paigasus_gateway::adapters::history::history_config_in_use(config.tool_policy.enabled, config.tool_history.as_ref());
    let history = paigasus_gateway::adapters::history::build_tool_history(history_config, Arc::new(SystemClock), Arc::new(OsEntropy), runtime::history_digester(history_config)?).await?;

    // Outbound clients. IAM connects lazily (a dead IAM does not block startup). SMA-986: the upstream
    // model clients hold no key; each request brings one. Their guarded clients refuse the addresses
    // of the gateway's own dependencies, which resolve here.
    let iam = IamClient::connect(&config.iam).await?;
    // SMA-1063: the external agents. The agent host can be down or have no name yet. SMA-1040: the model and
    // MCP clients refuse its address when the name resolves.
    let agents = runtime::build_agents(&config, Arc::new(paigasus_net_guard::SystemLookup)).await?;
    // SMA-1148: the usage capture, after the metrics. It opens no connection.
    let usage = runtime::build_usage(&config, Arc::new(SystemClock), Arc::new(OsEntropy), UsageQueueSettings::default(), StoreTaskTimes::default())?;
    // The model and MCP clients refuse the address of the agent host and of the usage store. Without agents,
    // a list of its own holds the store.
    let usage_denied = runtime::build_usage_deny_list(&config, Arc::new(paigasus_net_guard::SystemLookup));
    let client_denied = agents.as_ref().map(|a| Arc::clone(&a.host_denied)).or_else(|| usage_denied.clone());
    let clients = Arc::new(runtime::build_model_clients(&config, client_denied.clone()).await?);

    // SMA-752 D19: the tool policy. Only after `validate` above (see `build_tool_policy`).
    // SMA-755: one recorder for the decider, the request side and the report site (P-8). The decision log
    // never waits for Redis or NATS, so a broker that is down does not block the boot (spec § 5.6).
    let decision_log = runtime::build_decision_log(&config, Arc::new(SystemClock), Arc::new(OsEntropy)).await?;
    // SMA-1044: the call records of the external agents. The lane never waits for its Redis or its NATS.
    let agent_calls = runtime::build_agent_calls(&config, Arc::new(SystemClock), Arc::new(OsEntropy)).await?;
    // SMA-1173: with usage on, each request to the judge model gives one usage record.
    let judge_usage = usage.as_ref().map(|u| Arc::clone(&u.capture));
    let tool_policy_runtime = runtime::build_tool_policy_with_usage(&config, decision_log.recorder, history.history, &paigasus_gateway::config::ProcessEnv, judge_usage)?;
    let tool_interception = runtime::tool_interception(&config, &tool_policy_runtime);
    // SMA-793: the screen route of the agent host, over the same pipeline, cache and limits.
    let agent_screen = runtime::build_agent_screen(&config, &tool_policy_runtime, limits.limits.clone());
    let tool_policy = tool_policy_runtime.policy.clone();

    // SMA-750 D3, D4: the `/v1/messages` group (its client is in `clients`), only with
    // `[messages] enabled = true`. SMA-986: `[upstream.anthropic]` holds no key, so the route
    // needs no table; without one, the client uses the defaults of the table.
    let messages = if config.messages.enabled {
        tracing::info!("the anthropic messages route is on (SMA-750)");
        let settings = MessagesSettings {
            max_request_bytes: config.messages.max_request_bytes,
            max_record_bytes: config.messages.max_record_bytes,
            max_held_bytes: config.messages.max_held_bytes,
            max_hold: Duration::from_secs(config.messages.max_hold_secs),
        };
        Some(Arc::new(settings))
    } else {
        None
    };

    // SMA-802: the tenant export route, only with `[decision_log.export]`. The client retries its first
    // connection in the background, so a broker that is down does not block the boot.
    // SMA-1040: the agent routes, only with `[agents] enabled = true`.
    // SMA-1047: the health probe and the reports. Their tasks start below, outside the server set.
    let (agent_proxy, agent_observer) = match &agents {
        Some(agents) => {
            let credentials = Arc::new(SealedAgentOpener::new(model_keys));
            let (reports, observer) = agents.observer(&config.agents, runtime::ObserverTimes::default());
            let proxy = agents.proxy(&config, Arc::new(iam.clone()), credentials, Arc::clone(&agent_calls.recorder), reports)?;
            (Some(proxy), Some(observer))
        }
        None => (None, None),
    };
    // SMA-1158: the usage reads prove the organization of a team or a project with IAM.
    let usage_nodes: Arc<dyn TenancyNodes> = Arc::new(iam.clone());
    let iam: Arc<dyn paigasus_gateway::adapters::iam::Iam> = Arc::new(iam);
    let usage_iam = Arc::clone(&iam);
    let decision_trace = match &config.decision_log.export {
        Some(export) => {
            use paigasus_gateway::adapters::decision_log::export_source::{ExportConnection, NatsDecisionSource};
            use paigasus_gateway::application::decision_export::MAX_READ_BYTES;
            use paigasus_gateway::application::decision_trace::{DecisionTraceExport, ExportLimits};
            let source = NatsDecisionSource::connect(
                ExportConnection {
                    url: export.url.clone(),
                    creds_file: Some(export.creds_file.clone().into()),
                    ca_file: export.ca_file.clone().map(Into::into),
                },
                MAX_READ_BYTES,
            )
            .await
            .map_err(|e| anyhow::anyhow!("decision trace export source: {e}"))?;
            let limits = ExportLimits {
                max_events: export.max_events,
                max_range_days: export.max_range_days,
                max_concurrent: export.max_concurrent,
                timeout: Duration::from_secs(export.timeout_secs),
            };
            tracing::info!("the decision trace export route is on (SMA-802)");
            let source = Arc::new(source);
            let clock: Arc<dyn Fn() -> std::time::SystemTime + Send + Sync> = Arc::new(std::time::SystemTime::now);
            // One export core: both routes share its org slots and its semaphore (the consumer budget of SMA-802).
            let trace = Arc::new(DecisionTraceExport::new(source, Arc::clone(&iam), limits, clock));
            let agent = paigasus_gateway::application::agent_decision_export::AgentDecisionExport::new(Arc::clone(&trace));
            (Some(trace), Some(Arc::new(agent)))
        }
        None => (None, None),
    };
    let (decision_trace, agent_export) = decision_trace;

    // SMA-756: the MCP proxy over the tool-policy cache, only with `[mcp] enabled = true`.
    let mcp = runtime::build_mcp(&config, &tool_policy_runtime, client_denied).await?;
    // SMA-986: one IAM source of the model routes. The cache reads it, and so does the vendor key
    // test (SMA-995), which does not use the cache.
    let model_source = runtime::build_model_source(&config)?;
    let model_routes = runtime::build_model_routes(
        Arc::clone(&model_source) as Arc<dyn paigasus_gateway::domain::model_routes::ModelRouteSource>,
        Arc::clone(&secrets) as Arc<dyn ModelRouteObserver>,
    );
    let credential_test = runtime::build_credential_test(Arc::clone(&iam), model_source, Arc::clone(&secrets), Arc::clone(&clients));
    let state = AppState {
        decision_trace,
        agent_export,
        mcp,
        agents: agent_proxy,
        model_routes: Some(Arc::clone(&model_routes)),
        secrets: Some(secrets as Arc<dyn SecretResolver>),
        credential_test: Some(credential_test),
        agent_screen: Some(agent_screen),
        iam,
        clients,
        max_request_bytes: config.max_request_bytes,
        max_response_bytes: config.max_response_bytes,
        capabilities: Capabilities::from_config(&config),
        limits: limits.limits,
        dpop_enabled: config.dpop.enabled,
        tool_interception,
        tool_policy: tool_policy.as_ref().map(|(_, tp)| Arc::clone(tp)),
        responses: config.responses.enabled.then(|| {
            tracing::info!("the responses route is on (SMA-769)");
            Arc::new(ResponsesSettings {
                max_request_bytes: config.responses.max_request_bytes,
                max_record_bytes: config.responses.max_record_bytes,
                max_held_bytes: config.responses.max_held_bytes,
            })
        }),
        messages,
        usage: usage.as_ref().map(|u| Arc::clone(&u.capture)),
    };
    if config.dpop.enabled {
        tracing::info!("DPoP is on: the protected routes accept Authorization: DPoP with one DPoP proof header; IAM must have authn.dpop on");
    }

    let app = router(state);
    // Same-port `/metrics`: merged onto the main router only when enabled AND no separate
    // `metrics.addr` is configured. `metrics.enabled = false`, or a separate `addr`, leaves `app`
    // untouched — in the `addr` case `/metrics` is served on its own listener below instead.
    let app = match (&metrics_handle, config.metrics.addr) {
        (Some(handle), None) => app.merge(paigasus_observability::metrics_router(handle.clone())),
        _ => app,
    };

    // All long-lived tasks share one graceful-shutdown `watch` and one `JoinSet`, so a failure in
    // any of them (metrics listener, upkeep) propagates via `runtime::supervise` instead of being
    // silently swallowed by a detached task that only logs before dying (SMA-463). Mirrors
    // `paigasus-iam`'s composition root. Every task takes an `rx.clone()` made BEFORE `supervise`
    // sends, so its first `changed().await` waits rather than firing immediately.
    let (tx, rx) = tokio::sync::watch::channel(());
    let mut servers: JoinSet<anyhow::Result<()>> = JoinSet::new();

    // Main HTTP server. The listener is bound up-front so a bind failure aborts startup fast (a
    // gateway that can't bind its public port should fail immediately), then moved into the task.
    let http_listener = tokio::net::TcpListener::bind(config.http_addr).await?;

    // SMA-1158: the gRPC listener of the usage reads, only with usage on and `grpc_addr` set. It is
    // also bound before a task starts. The certificate loads after the metrics recorder.
    let usage_grpc = match (&usage, config.grpc_addr) {
        (Some(usage), Some(grpc_addr)) => {
            let tls = config.grpc_tls.clone().map(UsageGrpcTls::boot).transpose()?;
            let listener = tokio::net::TcpListener::bind(grpc_addr).await.context("cannot listen on grpc_addr")?;
            let service = UsageGrpc::new(Arc::clone(&usage_iam), usage_nodes, Arc::clone(&usage.reader), ReadLimits::default());
            Some((listener, tls, service))
        }
        _ => None,
    };
    if usage.is_some() {
        prime_usage_read_metrics();
    }
    if let Some((listener, tls, service)) = usage_grpc {
        tracing::info!(tls = tls.is_some(), "the usage service listens on grpc_addr");
        spawn_usage_server(listener, tls, service, &rx, &mut servers);
    }
    {
        let mut rx = rx.clone();
        servers.spawn(async move {
            axum::serve(http_listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.changed().await;
                })
                .await
                .map_err(anyhow::Error::from)
        });
    }

    // Separate metrics listener, only when both enabled AND `metrics.addr` is configured — the
    // RECOMMENDED posture for a public gateway (keeps `/metrics` off the public HTTP port). Binds
    // INSIDE the task so a bind OR serve failure surfaces as a task error the `JoinSet` observes
    // (SMA-463), rather than a detached task that only logged before dying. On the same
    // shutdown-watch as every other task.
    if let (Some(handle), Some(metrics_addr)) = (metrics_handle.clone(), config.metrics.addr) {
        let mut rx = rx.clone();
        let metrics_app = paigasus_observability::metrics_router(handle);
        servers.spawn(async move {
            let listener = tokio::net::TcpListener::bind(metrics_addr).await?;
            tracing::info!(%metrics_addr, "paigasus-gateway metrics listener started");
            axum::serve(listener, metrics_app)
                .with_graceful_shutdown(async move {
                    let _ = rx.changed().await;
                })
                .await
                .map_err(anyhow::Error::from)
        });
    }

    // Periodic Prometheus upkeep (CodeRabbit round-1 fix): `PrometheusBuilder::install_recorder()`
    // (unlike `install()`) does NOT spawn the maintenance task `PrometheusHandle::run_upkeep()`
    // needs to periodically drain/decay histograms — without calling it ourselves, memory grows
    // unbounded over the life of the process. `init()` itself stays runtime-agnostic (it's also
    // called from plain `#[test]` code with no Tokio runtime), so the spawn lives here. Now on the
    // shared `JoinSet` + shutdown-watch (SMA-463) rather than a detached task, so a panic here is
    // observed rather than silently lost.
    if let Some(handle) = metrics_handle.clone() {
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

    // SMA-752 § 6.3.3: the tool-policy cache refresh, on the same shutdown watch. § 6.3.5: with an
    // `[iam_events.nats]` table (or the deprecated `[tool_policy.nats]`), also the NATS invalidation
    // subscription. SMA-986: it flushes the model route cache too, and it starts with the tool policy
    // off. A broker that is down does not stop the boot; the client connects in the background.
    // SMA-1175: with `[agents] enabled = true`, the same client also subscribes to the route change
    // events for the agent route cache.
    let mut targets: Vec<Arc<dyn Invalidate>> = vec![Arc::clone(&model_routes) as Arc<dyn Invalidate>];
    if let Some((cache, _)) = &tool_policy {
        targets.push(Arc::clone(cache) as Arc<dyn Invalidate>);
    }
    let route_target = agents.as_ref().map(|a| Arc::clone(&a.routes) as Arc<dyn RouteEventTarget>);
    let (policy_events, route_events) = runtime::build_iam_events(&config, Arc::new(FanOut(targets)), route_target).await?;
    if let Some(events) = policy_events {
        servers.spawn(events.run(rx.clone()));
    }
    if let Some(events) = route_events {
        servers.spawn(events.run(rx.clone()));
    }
    if let Some((cache, _)) = tool_policy {
        let rx = rx.clone();
        servers.spawn(async move {
            cache.run_refresh(rx).await;
            Ok(())
        });
    }
    // SMA-1047: never in `servers`, so a defect of the probe does not stop the model traffic.
    if let Some(observer) = agent_observer {
        observer.spawn(&rx);
    }
    if let Some(agents) = agents {
        let rx = rx.clone();
        servers.spawn(async move {
            agents.run(rx).await;
            Ok(())
        });
    }
    {
        let rx = rx.clone();
        servers.spawn(async move {
            model_routes.run_refresh(rx).await;
            Ok(())
        });
    }

    // SMA-1148: the store task and the refused list of the store end only with the shutdown.
    let usage_tasks = usage.map(|usage| {
        let rx = rx.clone();
        servers.spawn(async move {
            usage.store.run(rx).await;
            Ok(())
        });
        usage.tasks
    });
    if let Some(list) = usage_denied {
        let mut rx = rx.clone();
        servers.spawn(async move {
            tokio::select! {
                _ = rx.changed() => {}
                () = list.run(DenyRules::default()) => {}
            }
            Ok(())
        });
    }

    tracing::info!(%config.http_addr, "paigasus-gateway started");

    // Supervise: stop on the first of a shutdown signal or any task ending, broadcast graceful
    // shutdown to the rest, and surface the first error (SMA-463).
    let lanes = decision_log.tasks.into_iter().chain(agent_calls.tasks).collect();
    runtime::supervise(servers, shutdown_signal(), tx, limits.charge_tasks, history.tasks, lanes, usage_tasks).await
}

/// Registers `# HELP`/`# TYPE` exposition text for the metric families that `paigasus-gateway` emits
/// (spec §4.1 and later), via the `names::` consts so this can't drift from `names::ALL`. Mirrors the
/// meanings documented in `docs/ops/RUNBOOK-observability.md` §2.3.
fn describe_gateway_metrics() {
    use metrics::{describe_counter, describe_gauge, describe_histogram};

    describe_counter!(
        names::GATEWAY_USAGE_READS_TOTAL,
        "Usage reads of the gRPC UsageService, labeled by method and result (ok, denied, invalid, limited, iam_unavailable, store_unavailable, too_slow, error, cancelled)."
    );
    describe_histogram!(names::GATEWAY_USAGE_READ_DURATION_SECONDS, "Time of one usage read in seconds, labeled by method.");
    describe_counter!(
        names::GATEWAY_USAGE_ABANDONED_READS_TOTAL,
        "Reads of the usage store that ended after their call was gone, labeled by method and result (ok, invalid, store_unavailable, too_slow, error)."
    );
    // SMA-1158: `UsageGrpcTls::boot` makes these series, so only a gateway with `[grpc_tls]` has them.
    describe_gauge!(
        names::GATEWAY_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS,
        "Unix time at which the certificate of the gRPC listener expires."
    );
    describe_counter!(names::GATEWAY_GRPC_TLS_RELOAD_FAILURES_TOTAL, "Reloads of the gRPC certificate that kept the old one.");
    describe_counter!(
        names::GATEWAY_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL,
        "TLS handshakes on the gRPC listener that did not complete, labeled by reason (failed/timeout/evicted)."
    );
    describe_counter!(
        names::GATEWAY_HTTP_REQUESTS_TOTAL,
        "HTTP requests handled by the gateway's HTTP router, labeled by route, method, and status_class."
    );
    describe_histogram!(
        names::GATEWAY_HTTP_REQUEST_DURATION_SECONDS,
        "Gateway HTTP request latency in seconds (time-to-first-byte for streaming chat completions, not full stream duration)."
    );
    describe_gauge!(names::GATEWAY_HTTP_INFLIGHT_REQUESTS, "Requests currently being handled on the gateway HTTP router.");
    describe_counter!(
        names::GATEWAY_IAM_CALLS_TOTAL,
        "Calls the gateway makes to IAM for its caller (introspect/introspect_token/authorize/list_model_credentials/get_node), labeled by operation and result."
    );
    describe_histogram!(names::GATEWAY_IAM_CALL_DURATION_SECONDS, "Latency of gateway-to-IAM calls in seconds.");
    describe_counter!(
        names::GATEWAY_UPSTREAM_REQUESTS_TOTAL,
        "OpenAI upstream calls made by the gateway, labeled by status_class (time-to-first-byte only for streaming responses)."
    );
    describe_histogram!(
        names::GATEWAY_UPSTREAM_REQUEST_DURATION_SECONDS,
        "OpenAI upstream call latency in seconds (time-to-first-byte only for streaming responses)."
    );
    describe_counter!(
        names::GATEWAY_LIMIT_REFUSALS_TOTAL,
        "Chat requests refused by a limit before egress, labeled by reason (principal_rate, org_rate, org_budget)."
    );
    describe_counter!(
        names::GATEWAY_TOKENS_CHARGED_TOTAL,
        "Tokens the charge guard sent to the limit store, labeled by source (reported, estimated)."
    );
    describe_counter!(
        names::GATEWAY_CACHE_TOKENS_TOTAL,
        "Cached input tokens that an upstream reported, labeled by route and kind (read, write). The charge guard records it, so it exists only with [limits]."
    );
    describe_counter!(names::GATEWAY_LIMIT_UNSCOPED_REQUESTS_TOTAL, "Chat requests whose scope names no organization. Expected 0.");
    describe_counter!(
        names::GATEWAY_LIMIT_STORE_UNAVAILABLE_TOTAL,
        "Limit-store calls that failed or met an open breaker, labeled by op (check, charge) and kind (io, server, decode). A check here is a request admitted with no limit (fail-open)."
    );
    describe_counter!(
        names::GATEWAY_LIMIT_CHARGES_DROPPED_TOTAL,
        "Limit charges that were not sent, labeled by reason (no_runtime, shutdown, period_expired)."
    );
    describe_gauge!(
        names::GATEWAY_REDIS_BREAKER_STATE,
        "A Redis circuit breaker, labeled by role (limits, decision_log, agent_call_log, tool_history): 0 closed, 1 half-open, 2 open. Aggregate max by (job, role), never sum."
    );
    describe_counter!(
        names::GATEWAY_REDIS_BREAKER_TRANSITIONS_TOTAL,
        "Transitions of a Redis circuit breaker, labeled by role (limits, decision_log, agent_call_log, tool_history) and to."
    );
    describe_counter!(
        names::GATEWAY_TOOL_POLICY_CACHE_LOADS_TOTAL,
        "Tool-policy loads, labeled by result (ok, source_error, compile_error, timeout). A timeout counts once per load."
    );
    describe_histogram!(names::GATEWAY_TOOL_POLICY_LOAD_SECONDS, "Seconds one tool-policy source call takes.");
    describe_histogram!(names::GATEWAY_TOOL_POLICY_COMPILE_SECONDS, "Seconds one tool-policy compile takes.");
    describe_gauge!(
        names::GATEWAY_TOOL_POLICY_STALE_ENTRIES,
        "Tool-policy cache entries whose last refresh failed. They are served until max_stale_secs."
    );
    describe_counter!(names::GATEWAY_TOOL_POLICY_EVICTIONS_TOTAL, "Tool-policy tenant entries evicted for idleness.");
    describe_counter!(names::GATEWAY_TOOL_POLICY_REFRESH_ERRORS_TOTAL, "Tool-policy cache entries whose refresh failed.");
    describe_counter!(
        names::GATEWAY_TOOL_POLICY_DECISIONS_TOTAL,
        "Tool-policy decisions, labeled by side (request, response), mode, effect (allow, observe, block) and basis (policy, errored_forbid, unavailable)."
    );
    describe_counter!(
        names::GATEWAY_TOOL_POLICY_REQUEST_REFUSALS_TOTAL,
        "Requests the tool policy refused, and refusals that the mode did not enforce, labeled by mode, reason (unreadable_turn, unknown_tool_choice, unreplaceable_result) and refused (true, false)."
    );
    describe_histogram!(
        names::GATEWAY_TOOL_POLICY_OVERHEAD_SECONDS,
        "Seconds the tool policy adds to one request: the request side plus the decider."
    );
    describe_counter!(
        names::GATEWAY_TOOL_POLICY_FINDINGS_TOTAL,
        "Tool-policy findings, labeled by side (request, response), kind, detector and severity. The labels come from a closed table of triples; the rest is other."
    );
    describe_histogram!(
        names::GATEWAY_TOOL_POLICY_DETECTOR_SECONDS,
        "Seconds one detector stage takes, labeled by side (request, response) and stage (built_in, webhook, judge)."
    );
    describe_counter!(
        names::GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL,
        "Tool calls whose webhook provider failed, and opt-ins that were rejected, labelled by the configured provider name and a fixed reason. The provider is \"unknown\" for an opt-in name that is not registered or not valid (SMA-856)."
    );
    describe_counter!(
        names::GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL,
        "The judge outcomes of the selected tool calls, labelled by a fixed outcome (SMA-857)."
    );
    describe_counter!(names::GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL, "Judge model tokens, labelled by who pays (SMA-857).");
    describe_counter!(
        names::GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL,
        "Sealed model credentials that did not open, labeled by reason (unknown_key_id, aad_mismatch, format, internal) (SMA-986)."
    );
    describe_counter!(names::GATEWAY_MODEL_CREDENTIAL_TESTS_TOTAL, "Tests of a stored vendor key, labeled by provider and outcome (SMA-995).");
    describe_counter!(
        names::GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL,
        "Model route lookups of the gateway calls, labeled by outcome (hit, not_configured, disabled, protocol_mismatch, api_unsupported, registry_unavailable) (SMA-986)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_ROUTE_LOADS_TOTAL,
        "Loads of the external agent routes of one organization from the agent host, labeled by result (ok, unavailable, unresolved, unsupported, decode, timeout) (SMA-1063)."
    );
    describe_gauge!(
        names::GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS,
        "Largest time in seconds since the gateway knew that an agent route entry was current, set after each read of the change feed; the gateway serves an entry below 300 s (SMA-1063, SMA-1175)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_ROUTE_PULLS_TOTAL,
        "Reads of the change feed of the agent routes, labeled by result (ok, reset, stale, unavailable, unresolved, unsupported, decode, timeout) (SMA-1175)."
    );
    describe_gauge!(
        names::GATEWAY_AGENT_ROUTES_VERIFIED_AGE_SECONDS,
        "Age in seconds of the last complete read of the change feed of the agent routes (SMA-1175)."
    );
    describe_gauge!(
        names::GATEWAY_AGENT_ROUTES_BEHIND,
        "Organizations in the agent route cache that wait for a reload, labeled by kind (route, polled, reseal) (SMA-1175)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_ROUTE_EVENTS_TOTAL,
        "Route change events of the agent host that the gateway read, labeled by result (applied, ignored, invalid) (SMA-1175)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_RUNS_TOTAL,
        "Calls to external agents that ended. The metric also counts the calls that the gateway did not send, with credential_unavailable or address. The label outcome is one of: completed, agent_error, client_closed, address, connect, timeout, redirect, credential, status, not_sse, broken, stream_limit, event_refused, idle_limit, route_changed, registry_unavailable, credential_unavailable (SMA-1040, SMA-1045)."
    );
    describe_histogram!(
        names::GATEWAY_AGENT_RUN_DURATION_SECONDS,
        "Seconds from the start of a call to an external agent to its end, with the event stream, labeled by outcome. A call with credential_unavailable adds a sample of almost 0 s (SMA-1040, SMA-1045)."
    );
    describe_gauge!(
        names::GATEWAY_AGENT_STREAMS_OPEN,
        "Runs of external agents that hold a slot of the stream caps now, over every org and principal (SMA-1043)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_EVENTS_TOTAL,
        "Events that the gateway read from external agents, labeled by result (passed, dropped) (SMA-1043)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL,
        "Sealed credentials of external agents that did not open, labeled by reason (unknown_key_id, aad_mismatch, format, internal) (SMA-1045)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_PROBES_TOTAL,
        "Probes of external agents that ended, labeled by kind (health, detection) and result (health: reachable, not_reachable, skipped; detection: identified, unknown, incomplete, skipped) (SMA-1047, SMA-1052)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL,
        "Starts of a state in which a probe worker makes no claim, labeled by reason (not_ready, host_unimplemented, task_ended) (SMA-1047)."
    );
    describe_histogram!(
        names::GATEWAY_AGENT_PROBE_DURATION_SECONDS,
        "Seconds of one probe of an external agent, labeled by kind (health, detection) (SMA-1047, SMA-1052)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_PROBE_CLAIMS_TOTAL,
        "Claims of probe work at the agent host, labeled by kind (health, detection) and result (ok, full, failed) (SMA-1047, SMA-1052)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL,
        "Observations of external agents for the agent host, labeled by kind (health, credential, framework) and result (sent, failed, held_back, dropped) (SMA-1047, SMA-1052)."
    );
    describe_counter!(
        names::GATEWAY_TOOL_HISTORY_STORE_ERRORS_TOTAL,
        "Tool-history store calls that failed or ran past the request budget, labeled by op (lookup, write, reserve, settle, append) and kind (io, server, decode, deadline)."
    );
    describe_counter!(
        names::GATEWAY_TOOL_HISTORY_IDS_CAPPED_TOTAL,
        "Ids that a request sent past the cap of 128 in one list, labeled by list (calls, results, refs)."
    );
    describe_counter!(
        names::GATEWAY_TOOL_HISTORY_EVENTS_TRIMMED_TOTAL,
        "Tool-history events that a write removed, labeled by reason (retention, cap)."
    );
    describe_counter!(
        names::GATEWAY_TOOL_POLICY_NATS_INVALIDATIONS_TOTAL,
        "Tool-policy cache invalidations from NATS, labeled by cause (message, connect, resubscribe, slow_consumer)."
    );
    describe_gauge!(names::GATEWAY_TOOL_POLICY_NATS_CONNECTED, "1 while the tool-policy NATS client is connected, else 0.");
    describe_counter!(names::GATEWAY_DECISION_LOG_RECORDED_TOTAL, "Tool decision records that the decision log accepted.");
    describe_counter!(names::GATEWAY_DECISION_LOG_WRITTEN_TOTAL, "Tool decision events that the writer put into the Redis stream.");
    describe_counter!(
        names::GATEWAY_DECISION_LOG_DROPPED_TOTAL,
        "Tool decision events that the gateway dropped, labeled by reason (queue_full, closed, redis_unavailable, write_error, breaker_open, backlog_full, publish_rejected, redis_deleted, shutdown)."
    );
    describe_counter!(
        names::GATEWAY_DECISION_LOG_TASK_RESTARTS_TOTAL,
        "Panics that a decision-log task caught and survived, labeled by task (writer, relay)."
    );
    describe_counter!(
        names::GATEWAY_DECISION_LOG_PUBLISHED_TOTAL,
        "Tool decision events that the relay published to JetStream and that got a PubAck."
    );
    describe_counter!(
        names::GATEWAY_DECISION_LOG_REDIS_RESETS_TOTAL,
        "Redis losses of the decision stream that the relay detected (the consumer group was gone). One per incident."
    );
    describe_counter!(
        names::GATEWAY_DECISION_LOG_LOST_ESTIMATE_TOTAL,
        "An estimate of the decision events in the Redis losses: the last 15 s XLEN sample of the relay. It can undercount or overcount."
    );
    describe_counter!(
        names::GATEWAY_MCP_MESSAGES_TOTAL,
        "MCP messages that the gateway classified, labeled by era (legacy, modern), direction (to_server, to_client), class and outcome (forwarded, dropped, answered, refused, rewritten, accepted, upstream_unavailable, legacy_upstream)."
    );
    describe_histogram!(
        names::GATEWAY_MCP_UPSTREAM_DURATION_SECONDS,
        "Seconds from the start of one MCP upstream request to its response headers or its failure, labeled by outcome (ok, address, redirect, status, connect, timeout)."
    );
    describe_counter!(
        names::GATEWAY_MCP_UPSTREAM_REFUSALS_TOTAL,
        "MCP upstream requests that the gateway refused or did not forward, labeled by reason (address, redirect, cap, status)."
    );
    describe_counter!(
        names::GATEWAY_MCP_TOOLS_HIDDEN_TOTAL,
        "MCP tools that the gateway removed from a tools/list page, labeled by mode (off, log_only, enforce) and reason (policy, invalid_name)."
    );
    describe_gauge!(names::GATEWAY_MCP_STREAMS_OPEN, "MCP streams that are open now, over every org and principal.");
    describe_counter!(
        names::GATEWAY_MCP_TOOL_EXPORTS_TOTAL,
        "Tool exports of GET /mcp/{label}/tools, labeled by outcome (ok, unauthorized, limit, too_many, unavailable)."
    );
    describe_histogram!(names::GATEWAY_DECISION_LOG_PUBLISH_SECONDS, "Seconds from the publish of a decision event to its JetStream PubAck.");
    describe_gauge!(names::GATEWAY_DECISION_LOG_BACKLOG, "Entries in the decision stream in Redis (XLEN), sampled every 15 s by the relay.");
    describe_counter!(names::GATEWAY_AGENT_CALL_LOG_RECORDED_TOTAL, "Agent call records that the call record log accepted.");
    describe_counter!(names::GATEWAY_AGENT_CALL_LOG_WRITTEN_TOTAL, "Agent call events that the writer put into the Redis stream.");
    describe_counter!(
        names::GATEWAY_AGENT_CALL_LOG_DROPPED_TOTAL,
        "Agent call events that the gateway dropped, labeled by reason (queue_full, closed, redis_unavailable, write_error, breaker_open, backlog_full, publish_rejected, redis_deleted, shutdown)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_CALL_LOG_TASK_RESTARTS_TOTAL,
        "Panics that a task of the agent call lane caught and survived, labeled by task (writer, relay)."
    );
    describe_counter!(
        names::GATEWAY_AGENT_CALL_LOG_PUBLISHED_TOTAL,
        "Agent call events that the relay published to JetStream and that got a PubAck."
    );
    describe_counter!(
        names::GATEWAY_AGENT_CALL_LOG_REDIS_RESETS_TOTAL,
        "Redis losses of the agent call stream that the relay detected (the consumer group was gone)."
    );
    describe_histogram!(
        names::GATEWAY_AGENT_CALL_LOG_PUBLISH_SECONDS,
        "Seconds from the publish of an agent call event to its JetStream PubAck."
    );
    describe_gauge!(
        names::GATEWAY_AGENT_CALL_LOG_BACKLOG,
        "Entries in the agent call stream in Redis (XLEN), sampled every 15 s by the relay."
    );
    describe_counter!(names::GATEWAY_USAGE_RECORDS_TOTAL, "Usage records that the capture made, labeled by kind (model, judge) (SMA-1122).");
    describe_counter!(names::GATEWAY_USAGE_WRITTEN_TOTAL, "Usage records that a backend accepted, labeled by sink (store).");
    describe_counter!(
        names::GATEWAY_USAGE_DROPPED_TOTAL,
        "Usage records that were lost, labeled by sink (store) and reason (queue_full, refusal_shed, system_shed, rejected, backend_panic, worker_dead, shutdown)."
    );
    describe_gauge!(
        names::GATEWAY_USAGE_QUEUE_DEPTH,
        "Usage records that wait in the queue and in the batch of the worker, labeled by sink (store)."
    );
    describe_gauge!(
        names::GATEWAY_USAGE_STORE_UP,
        "1 when the usage store is migrated, the last ping was good and the last write of records did not fail (SMA-1148)."
    );
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.expect("install Ctrl+C handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("install SIGTERM handler").recv().await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
