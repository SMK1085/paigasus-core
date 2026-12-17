// SPDX-License-Identifier: Apache-2.0

//! paigasus-egress-proxy composition root. The start order is:
//!
//! 1. load the configuration, 2. start logging, 3. validate the configuration, 4. refuse uid 0,
//!    the worker uid and an empty `HOSTNAME`, 5. harden the process, 6. load the key ring,
//!    7. serve HTTP (health and metrics), 8. connect to the database, 9. wait for the agent-host
//!    migration, 10. clear `runs_dir`, 11. build the OAuth refresh service, the run proxy deps
//!    and the run registry (each registered run gets its proxy) and start its 30 s re-check on its own database pool, 12. bind the control socket,
//!    13. report ready, 14. serve the control socket until SIGTERM or Ctrl-C.
//!
//! The configuration loads before logging, because the log level comes from it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context as _;
use paigasus_egress_core::HeaderPolicy;
use paigasus_egress_proxy::config::Config;
use paigasus_egress_proxy::control::{bind_control_socket, clear_runs_dir, serve_control};
use paigasus_egress_proxy::forward::UPSTREAM_ALPN;
use paigasus_egress_proxy::hardening::{check_identity, harden_process};
use paigasus_egress_proxy::http::router;
use paigasus_egress_proxy::keys::load_keyring;
use paigasus_egress_proxy::metrics::prime_all;
use paigasus_egress_proxy::migrations::wait_for_migrations;
use paigasus_egress_proxy::net::{IanaAddressPolicy, Resolver, SystemResolver};
use paigasus_egress_proxy::oauth::refresh::RefreshService;
use paigasus_egress_proxy::proxy::ProxyDeps;
use paigasus_egress_proxy::recheck::{RECHECK_INTERVAL, supervise_recheck};
use paigasus_egress_proxy::registry::{GenerationHook, RegistryDeps, RunRegistry, recheck_pool_options};
use paigasus_egress_proxy::sampler::sample_credentials;
use paigasus_egress_proxy::store::PgEgressStore;
use paigasus_egress_proxy::upstream::client_tls;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const SERVICE: &str = "paigasus-egress-proxy";
/// The time between two reads of the credentials gauge.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(60);
/// The poll interval of the migration wait.
const MIGRATION_POLL: Duration = Duration::from_secs(2);

/// Dispatch before any runtime is built. `healthcheck` is what the image `HEALTHCHECK` runs: the
/// image has no shell, so the binary probes itself (the agent-host pattern).
///
/// Exit codes: 0 healthy, 1 unhealthy, 2 usage error.
fn main() -> std::process::ExitCode {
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

/// The name resolver. With the `test-harness` feature (SMA-925, D4) a set `EGRESS_PROXY_TEST_RESOLVE`
/// selects the test resolver. Without the feature this code path does not exist.
#[cfg(feature = "test-harness")]
fn build_resolver() -> anyhow::Result<Arc<dyn Resolver>> {
    let spec = std::env::var(paigasus_egress_proxy::net::TestResolver::ENV).ok();
    resolver_from(spec.as_deref())
}

#[cfg(feature = "test-harness")]
fn resolver_from(spec: Option<&str>) -> anyhow::Result<Arc<dyn Resolver>> {
    use paigasus_egress_proxy::net::TestResolver;
    match spec {
        Some(spec) => {
            let resolver = TestResolver::parse(spec).map_err(|e| anyhow::anyhow!("{}: {e}", TestResolver::ENV))?;
            tracing::warn!("the test resolver is active: the address policy is skipped for its names");
            Ok(Arc::new(resolver))
        }
        None => Ok(Arc::new(SystemResolver)),
    }
}

#[cfg(not(feature = "test-harness"))]
#[allow(clippy::unnecessary_wraps)]
fn build_resolver() -> anyhow::Result<Arc<dyn Resolver>> {
    Ok(Arc::new(SystemResolver))
}

#[tokio::main]
async fn serve() -> anyhow::Result<()> {
    let config = Config::load()?;
    paigasus_logging::init(SERVICE, &config.log_level);
    config.validate()?;
    let hostname = std::env::var("HOSTNAME").ok();
    check_identity(nix::unistd::getuid().as_raw(), config.worker_uid, hostname.as_deref())?;
    harden_process().context("process hardening")?;
    let ring = Arc::new(load_keyring(&config.vault)?);
    tracing::info!(primary_key_id = %ring.primary(), "the key ring is loaded");

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let ready = Arc::new(AtomicBool::new(false));
    let metrics = paigasus_observability::init(SERVICE);
    prime_all();
    let http_listener = tokio::net::TcpListener::bind(config.http_addr)
        .await
        .with_context(|| format!("bind the HTTP listener on {}", config.http_addr))?;
    let mut http_shutdown = shutdown_rx.clone();
    let app = router(ready.clone(), Some(metrics));
    let http = tokio::spawn(async move {
        axum::serve(http_listener, app)
            .with_graceful_shutdown(async move {
                let _ = http_shutdown.wait_for(|stop| *stop).await;
            })
            .await
    });

    let signal = tokio::spawn(async move {
        wait_for_signal().await;
        let _ = shutdown_tx.send(true);
    });

    let db = sea_orm::Database::connect(config.database_url.as_str()).await.context("connect to the database")?;
    let mut waiting = shutdown_rx.clone();
    tokio::select! {
        () = wait_for_migrations(&db, MIGRATION_POLL) => {}
        _ = waiting.wait_for(|stop| *stop) => {
            tracing::info!("shutdown before the migration was applied");
            let _ = http.await;
            return Ok(());
        }
    }
    clear_runs_dir(&config.runs_dir).with_context(|| format!("clear runs_dir {}", config.runs_dir.display()))?;
    let limits = Arc::new(config.limits());
    // One flag for the registry and the proxy (ruling F11).
    let suspended = Arc::new(AtomicBool::new(false));
    let resolver = build_resolver()?;
    let addresses = Arc::new(IanaAddressPolicy { deny: limits.deny_cidrs.clone() });
    let refresh = RefreshService::new(db.clone(), Arc::clone(&ring), Arc::clone(&limits), resolver.clone(), addresses.clone());
    let proxy = Arc::new(ProxyDeps {
        resolver,
        addresses,
        limits: Arc::clone(&limits),
        worker_uid: config.worker_uid,
        policy: Arc::new(HeaderPolicy::new(limits.strip_headers.clone())),
        suspended: Arc::clone(&suspended),
        egress_tls: client_tls(None, &UPSTREAM_ALPN).context("the TLS config of the egress-domain path")?,
        refresh: Arc::clone(&refresh),
    });
    // A changed or deleted credential drops its token memory. The cache keys on the generation
    // too, so this only frees the memory early.
    let forget: GenerationHook = Box::new(move |id| refresh.forget(id));
    // `check_identity` refused an empty `HOSTNAME`; the registry refuses an empty prefix too.
    let store = Arc::new(PgEgressStore::new(db));
    // The re-check has its own small pool, so a token refresh that holds a connection of the main
    // pool cannot make a check wait for one.
    let recheck_db = sea_orm::Database::connect(recheck_pool_options(config.database_url.as_str()))
        .await
        .context("connect the re-check pool to the database")?;
    let registry = RunRegistry::new(RegistryDeps {
        store: store.clone(),
        recheck_store: Arc::new(PgEgressStore::new(recheck_db)),
        ring,
        limits,
        runs_dir: config.runs_dir.clone(),
        worker_uid: config.worker_uid,
        holder_prefix: format!("{}/", hostname.unwrap_or_default()),
        suspended,
        on_generation_change: vec![forget],
        proxy,
    });
    let recheck_cancel = CancellationToken::new();
    // The credentials gauge for `AgentHostEgressCredentialsNeedAttention`. It stops with the re-check.
    let sampler = tokio::spawn(sample_credentials(store, SAMPLE_INTERVAL, recheck_cancel.clone()));
    // A re-check task that ends early sets `suspended` (fail closed).
    let recheck = tokio::spawn(supervise_recheck(Arc::clone(&registry), RECHECK_INTERVAL, recheck_cancel.clone()));
    let listener = bind_control_socket(&config.control_socket).with_context(|| format!("bind the control socket {}", config.control_socket.display()))?;
    ready.store(true, Ordering::Release);
    tracing::info!(control_socket = %config.control_socket.display(), "ready");

    serve_control(listener, registry, shutdown_rx).await;
    ready.store(false, Ordering::Release);
    recheck_cancel.cancel();
    if let Err(e) = recheck.await {
        tracing::warn!(error = %e, "the re-check task failed");
    }
    if let Err(e) = sampler.await {
        tracing::warn!(error = %e, "the credentials sampler task failed");
    }
    let _ = std::fs::remove_file(&config.control_socket);
    signal.abort();
    match http.await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!(error = %e, "the HTTP server ended with an error"),
        Err(e) => tracing::warn!(error = %e, "the HTTP task failed"),
    }
    tracing::info!("stopped");
    Ok(())
}

/// SIGTERM (the pod stops) or Ctrl-C.
async fn wait_for_signal() {
    let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(term) => term,
        Err(e) => {
            tracing::warn!(error = %e, "SIGTERM handler cannot be installed; only Ctrl-C stops the sidecar");
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[cfg(all(test, feature = "test-harness"))]
mod harness_tests {
    use super::*;

    #[tokio::test]
    async fn a_set_map_selects_the_test_resolver() {
        let r = resolver_from(Some("api.test=127.0.0.1:8443")).unwrap();
        assert!(r.skips_address_policy("api.test"));
        assert!(r.honours_answer_port());
        assert_eq!(r.resolve("api.test", 443).await.unwrap().len(), 1);
        assert!(r.resolve("localhost", 443).await.is_err(), "an unmapped name is NXDOMAIN");
    }

    #[test]
    fn a_bad_map_is_an_error_and_no_map_selects_the_system_resolver() {
        assert!(resolver_from(Some("api.test")).is_err());
        let r = resolver_from(None).unwrap();
        assert!(!r.skips_address_policy("api.test"));
        assert!(!r.honours_answer_port());
    }
}
