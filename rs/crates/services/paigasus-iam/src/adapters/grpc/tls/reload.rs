// SPDX-License-Identifier: Apache-2.0

//! The certificate of the gRPC listener, read again without a restart (SMA-972).
//!
//! A task reads both files every [`RELOAD_INTERVAL`]. A pair that cannot be read or used, or whose
//! leaf is not valid now, leaves the old certificate in place. No log line holds file content: it
//! holds the path, the failure class and the expiry time.

use super::load::{LoadedCertificate, TlsLoadError, load};
use crate::config::GrpcTlsConfig;
use chrono::Utc;
use paigasus_observability::names;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;
use tokio::sync::watch;

/// The time between two reads of the files.
pub const RELOAD_INTERVAL: Duration = Duration::from_secs(60);

/// Why a TLS handshake did not complete: the `reason` label of
/// `iam_grpc_tls_handshake_failures_total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeFailure {
    /// A TLS error.
    Failed,
    /// Not done in the handshake limit.
    Timeout,
    /// Closed to make room for a newer handshake.
    Evicted,
}

impl HandshakeFailure {
    pub const ALL: [Self; 3] = [Self::Failed, Self::Timeout, Self::Evicted];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Evicted => "evicted",
        }
    }

    /// Adds `n` to the series of this reason. `0` makes the series.
    pub fn count(self, n: u64) {
        metrics::counter!(names::IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL, "reason" => self.as_str()).increment(n);
    }
}

/// What one reload did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReloadOutcome {
    /// The files did not change.
    Unchanged,
    /// New handshakes get the new certificate.
    Replaced,
    /// The new pair cannot be used. The old certificate stays.
    Kept,
}

/// The certificate that new handshakes get.
pub struct ReloadingCertificate {
    cfg: GrpcTlsConfig,
    current: RwLock<Arc<LoadedCertificate>>,
}

// Written by hand: the certificate holds the key.
impl fmt::Debug for ReloadingCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReloadingCertificate").finish_non_exhaustive()
    }
}

impl ResolvesServerCert for ReloadingCertificate {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.current().key.clone())
    }
}

impl ReloadingCertificate {
    /// Loads the files of `cfg` for the first time. Call it after the metrics recorder is
    /// installed: it sets the expiry gauge and makes each counter series at zero.
    ///
    /// A leaf that is not valid now writes an error line and is used anyway.
    ///
    /// # Errors
    /// [`TlsLoadError`] when a file cannot be read or used, or when the key does not match the
    /// leaf.
    pub fn boot(cfg: GrpcTlsConfig) -> Result<Arc<Self>, TlsLoadError> {
        let loaded = load(&cfg)?;
        if !loaded.is_valid_at(Utc::now()) {
            tracing::error!(path = %cfg.cert_path.display(), not_after = %loaded.not_after.to_rfc3339(), "the gRPC certificate is not valid now; clients will refuse it");
        }
        set_expiry(&loaded);
        metrics::counter!(names::IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL).increment(0);
        for reason in HandshakeFailure::ALL {
            reason.count(0);
        }
        Ok(Arc::new(Self {
            cfg,
            current: RwLock::new(Arc::new(loaded)),
        }))
    }

    /// Reads the files every `interval`. It returns only on `shutdown`, a dropped sender included:
    /// IAM stops when any of its server tasks ends.
    pub async fn run(self: Arc<Self>, interval: Duration, mut shutdown: watch::Receiver<()>) {
        let reloads = async {
            loop {
                tokio::time::sleep(interval).await;
                self.reload_once().await;
            }
        };
        tokio::select! {
            _ = shutdown.changed() => {}
            () = reloads => {}
        }
    }

    async fn reload_once(self: &Arc<Self>) -> ReloadOutcome {
        self.reload_with(load).await
    }

    /// [`Self::reload_once`] with the load as an argument, so that a test can make it panic.
    async fn reload_with<F>(self: &Arc<Self>, load: F) -> ReloadOutcome
    where
        F: FnOnce(&GrpcTlsConfig) -> Result<LoadedCertificate, TlsLoadError> + Send + 'static,
    {
        let cfg = self.cfg.clone();
        // The load reads files, so it does not run on a worker thread. A panic in it comes back
        // as a `JoinError`.
        // The load has no time limit. A read that hangs stops the reloads and counts no failure.
        // The alert `IamGrpcCertificateExpiringSoon` covers that case.
        let loaded = match tokio::task::spawn_blocking(move || load(&cfg)).await {
            Ok(Ok(loaded)) => loaded,
            Ok(Err(e)) => return self.kept(&e),
            // Never print the `JoinError`: it holds the panic message.
            Err(_) => return self.kept(&"the load task failed"),
        };
        if loaded.digest == self.current().digest {
            return ReloadOutcome::Unchanged;
        }
        if !loaded.is_valid_at(Utc::now()) {
            let error = format!("{}: the leaf is not valid now; it expires at {}", self.cfg.cert_path.display(), loaded.not_after.to_rfc3339());
            return self.kept(&error);
        }
        tracing::info!(path = %self.cfg.cert_path.display(), not_after = %loaded.not_after.to_rfc3339(), "loaded a new gRPC certificate");
        set_expiry(&loaded);
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(loaded);
        ReloadOutcome::Replaced
    }

    fn kept(&self, error: &dyn fmt::Display) -> ReloadOutcome {
        metrics::counter!(names::IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL).increment(1);
        tracing::error!(%error, "the gRPC certificate was not replaced");
        ReloadOutcome::Kept
    }

    fn current(&self) -> Arc<LoadedCertificate> {
        self.current.read().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[allow(clippy::cast_precision_loss)] // A Unix time in seconds is exact in an `f64`.
fn set_expiry(loaded: &LoadedCertificate) {
    metrics::gauge!(names::IAM_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS).set(loaded.not_after.timestamp() as f64);
}

#[cfg(test)]
mod tests {
    use super::*;
    use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
    use paigasus_logging::test_support::capture_logs;
    use rcgen::{CertificateParams, KeyPair, date_time_ymd};
    use rustls::pki_types::{CertificateDer, ServerName};
    use tempfile::TempDir;

    struct Pair {
        cert: String,
        key: String,
        der: CertificateDer<'static>,
    }

    fn pair_valid(from: i32, to: i32) -> Pair {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
        params.not_before = date_time_ymd(from, 1, 1);
        params.not_after = date_time_ymd(to, 1, 1);
        let cert = params.self_signed(&key).unwrap();
        Pair {
            cert: cert.pem(),
            key: key.serialize_pem(),
            der: cert.der().clone(),
        }
    }

    fn pair() -> Pair {
        pair_valid(2000, 2090)
    }

    fn write(cfg: &GrpcTlsConfig, cert: &str, key: &str) {
        std::fs::write(&cfg.cert_path, cert).unwrap();
        std::fs::write(&cfg.key_path, key).unwrap();
    }

    fn files(p: &Pair) -> (TempDir, GrpcTlsConfig) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = GrpcTlsConfig {
            cert_path: dir.path().join("tls.crt"),
            key_path: dir.path().join("tls.key"),
        };
        write(&cfg, &p.cert, &p.key);
        (dir, cfg)
    }

    fn boot(cfg: &GrpcTlsConfig) -> Arc<ReloadingCertificate> {
        ReloadingCertificate::boot(cfg.clone()).unwrap_or_else(|e| panic!("the boot must pass: {e}"))
    }

    /// The leaf that a client gets in a real handshake, so this goes through `resolve`.
    fn served(resolver: &Arc<ReloadingCertificate>, trusted: &CertificateDer<'static>) -> CertificateDer<'static> {
        let server_config = rustls::ServerConfig::builder_with_provider(paigasus_tls::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(resolver.clone());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(trusted.clone()).unwrap();
        let client_config = rustls::ClientConfig::builder_with_provider(paigasus_tls::provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut client = rustls::ClientConnection::new(Arc::new(client_config), ServerName::try_from("localhost").unwrap()).unwrap();
        let mut server = rustls::ServerConnection::new(Arc::new(server_config)).unwrap();
        while client.is_handshaking() {
            let mut wire = Vec::new();
            while client.wants_write() {
                client.write_tls(&mut wire).unwrap();
            }
            let mut read = wire.as_slice();
            while !read.is_empty() {
                server.read_tls(&mut read).unwrap();
                server.process_new_packets().unwrap();
            }
            let mut wire = Vec::new();
            while server.wants_write() {
                server.write_tls(&mut wire).unwrap();
            }
            let mut read = wire.as_slice();
            while !read.is_empty() {
                client.read_tls(&mut read).unwrap();
                client.process_new_packets().unwrap();
            }
        }
        client.peer_certificates().unwrap()[0].clone().into_owned()
    }

    type Series = Vec<(String, Option<String>, DebugValue)>;

    /// Every series with its `reason` label. A snapshot sets each counter and gauge of the
    /// recorder back to zero, so a value is the change since the snapshot before.
    fn snapshot(snapshotter: &Snapshotter) -> Series {
        let series = snapshotter.snapshot().into_vec();
        series
            .into_iter()
            .map(|(k, _, _, v)| (k.key().name().to_owned(), k.key().labels().find(|l| l.key() == "reason").map(|l| l.value().to_owned()), v))
            .collect()
    }

    fn value<'a>(series: &'a Series, name: &str, reason: Option<&str>) -> Option<&'a DebugValue> {
        series.iter().find(|(n, r, _)| n == name && r.as_deref() == reason).map(|(_, _, v)| v)
    }

    /// The reload failures since the last snapshot.
    fn new_failures(snapshotter: &Snapshotter) -> u64 {
        match value(&snapshot(snapshotter), names::IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL, None) {
            Some(DebugValue::Counter(n)) => *n,
            other => panic!("no reload failure counter: {other:?}"),
        }
    }

    /// The expiry gauge if it was set since the last snapshot, else 0.
    fn new_expiry(snapshotter: &Snapshotter) -> f64 {
        match value(&snapshot(snapshotter), names::IAM_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS, None) {
            Some(DebugValue::Gauge(v)) => v.into_inner(),
            other => panic!("no expiry gauge: {other:?}"),
        }
    }

    fn year(y: i32) -> f64 {
        date_time_ymd(y, 1, 1).unix_timestamp() as f64
    }

    #[test]
    fn boot_primes_every_counter_at_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let (_dir, cfg) = files(&pair());
        let _cert = boot(&cfg);

        let series = snapshot(&snapshotter);
        let zero = Some(&DebugValue::Counter(0));
        assert_eq!(value(&series, names::IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL, None), zero);
        for reason in ["failed", "timeout", "evicted"] {
            assert_eq!(value(&series, names::IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL, Some(reason)), zero, "{reason}");
        }
    }

    #[test]
    fn boot_refuses_a_file_that_it_cannot_use() {
        let good = pair();
        let (_dir, cfg) = files(&good);
        write(&cfg, "garbage", &good.key);
        assert!(ReloadingCertificate::boot(cfg).is_err());
    }

    #[test]
    fn boot_with_a_leaf_that_is_not_valid_now_writes_an_error_line_and_goes_on() {
        let (logs, _guard) = capture_logs();
        let old = pair_valid(2000, 2001);
        let (_dir, cfg) = files(&old);
        let cert = boot(&cfg);
        assert_eq!(cert.current().key.cert[0], old.der);
        let text = logs.text();
        assert!(
            text.lines()
                .any(|l| l.contains(" ERROR ") && l.contains("not valid now") && l.contains("tls.crt") && l.contains("2001-01-01")),
            "{text}"
        );
    }

    #[tokio::test]
    async fn an_unchanged_pair_is_not_replaced() {
        let (_dir, cfg) = files(&pair());
        let cert = boot(&cfg);
        assert_eq!(cert.reload_once().await, ReloadOutcome::Unchanged);
    }

    #[tokio::test]
    async fn a_new_pair_is_replaced() {
        let (logs, _guard) = capture_logs();
        let (first, second) = (pair(), pair_valid(2000, 2080));
        let (_dir, cfg) = files(&first);
        let cert = boot(&cfg);
        assert_eq!(served(&cert, &first.der), first.der);

        write(&cfg, &second.cert, &second.key);
        assert_eq!(cert.reload_once().await, ReloadOutcome::Replaced);
        assert_eq!(served(&cert, &second.der), second.der);
        assert_eq!(cert.reload_once().await, ReloadOutcome::Unchanged);
        let text = logs.text();
        assert!(text.lines().any(|l| l.contains(" INFO ") && l.contains("2080-01-01")), "{text}");
    }

    #[tokio::test]
    async fn a_bad_pair_keeps_the_old_certificate() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let (old, other) = (pair(), pair());
        let (expired, early) = (pair_valid(2000, 2001), pair_valid(2080, 2090));
        let damaged = format!("{}-----BEGIN CERTIFICATE-----\nbm90IGEgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n", other.cert);
        let (_dir, cfg) = files(&old);
        let cert = boot(&cfg);

        let table: [(&str, Option<(&str, &str)>); 6] = [
            ("mismatched key", Some((&other.cert, &old.key))),
            ("expired leaf", Some((&expired.cert, &expired.key))),
            ("leaf not valid yet", Some((&early.cert, &early.key))),
            ("damaged intermediate", Some((&damaged, &other.key))),
            ("garbage", Some(("garbage", "garbage"))),
            ("deleted file", None),
        ];
        for (case, content) in table {
            match content {
                Some((c, k)) => write(&cfg, c, k),
                None => std::fs::remove_file(&cfg.cert_path).unwrap(),
            }
            // A bad pair counts on every attempt, not only on the first one.
            for _ in 0..2 {
                assert_eq!(cert.reload_once().await, ReloadOutcome::Kept, "{case}");
                assert_eq!(cert.current().key.cert[0], old.der, "{case}");
                assert_eq!(new_failures(&snapshotter), 1, "{case}");
            }
        }

        write(&cfg, &other.cert, &other.key);
        assert_eq!(cert.reload_once().await, ReloadOutcome::Replaced);
        assert_eq!(cert.current().key.cert[0], other.der);
        assert_eq!(new_failures(&snapshotter), 0);
    }

    #[tokio::test]
    async fn a_panic_in_the_load_keeps_the_old_certificate() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let old = pair();
        let (_dir, cfg) = files(&old);
        let cert = boot(&cfg);

        assert_eq!(cert.reload_with(|_| panic!("a test panic")).await, ReloadOutcome::Kept);
        assert_eq!(cert.current().key.cert[0], old.der);
        assert_eq!(new_failures(&snapshotter), 1);
    }

    #[tokio::test]
    async fn run_ends_only_on_shutdown() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let (_dir, cfg) = files(&pair());
        let cert = boot(&cfg);
        std::fs::remove_file(&cfg.cert_path).unwrap();

        let (shutdown, rx) = watch::channel(());
        let task = tokio::spawn(cert.run(Duration::from_millis(10), rx));
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut failures = 0;
            while failures < 2 {
                tokio::time::sleep(Duration::from_millis(5)).await;
                failures += new_failures(&snapshotter);
            }
        })
        .await
        .expect("run must try again after a failure");
        assert!(!task.is_finished());

        shutdown.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("run must end on shutdown").unwrap();
    }

    #[tokio::test]
    async fn a_dropped_shutdown_sender_ends_run() {
        let (_dir, cfg) = files(&pair());
        let (shutdown, rx) = watch::channel(());
        let task = tokio::spawn(boot(&cfg).run(RELOAD_INTERVAL, rx));
        drop(shutdown);
        tokio::time::timeout(Duration::from_secs(5), task).await.expect("run must end").unwrap();
    }

    #[tokio::test]
    async fn the_expiry_gauge_follows_the_certificate() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _metrics = metrics::set_default_local_recorder(&recorder);
        let (_dir, cfg) = files(&pair_valid(2000, 2090));
        let cert = boot(&cfg);
        assert_eq!(new_expiry(&snapshotter), year(2090));

        // A refused pair does not set the gauge.
        let expired = pair_valid(2000, 2001);
        write(&cfg, &expired.cert, &expired.key);
        assert_eq!(cert.reload_once().await, ReloadOutcome::Kept);
        assert_eq!(new_expiry(&snapshotter), 0.0);

        let next = pair_valid(2000, 2080);
        write(&cfg, &next.cert, &next.key);
        assert_eq!(cert.reload_once().await, ReloadOutcome::Replaced);
        assert_eq!(new_expiry(&snapshotter), year(2080));
    }
}
