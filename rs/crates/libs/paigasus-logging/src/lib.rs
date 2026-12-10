// SPDX-License-Identifier: Apache-2.0

//! Structured JSON logging conventions shared by every Paigasus service.
//!
//! `init` installs a global JSON `tracing-subscriber` honoring `RUST_LOG`
//! (falling back to the caller-supplied default level, e.g. a service's own
//! config). `init_with_layer` also takes an optional extra layer, for example the trace
//! layer of `paigasus-telemetry`. The env filter is a per-layer filter on the JSON layer
//! only. It never limits the extra layer. Kept tiny and dependency-light so every service shares one log
//! shape (ADR-0005-adjacent; the first consumer is `paigasus-iam`).
//!
//! The `test-support` feature adds the `test_support` module, a log-capture helper for tests
//! that assert on a log line. Turn it on from `[dev-dependencies]` only (SMA-689).

use tracing_subscriber::{EnvFilter, fmt, fmt::MakeWriter, prelude::*};

/// An extra layer for the subscriber. It is the same type as `paigasus_telemetry::BoxedLayer`.
/// This crate does not depend on `paigasus-telemetry`, so the type is written out here.
pub type ExtraLayer = Box<dyn tracing_subscriber::Layer<tracing_subscriber::Registry> + Send + Sync>;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

/// The env-filter for logging: `RUST_LOG` if set, else `default_directive`. Pure so it is
/// unit-testable without touching the process-global subscriber.
#[must_use]
pub fn env_filter(default_directive: &str) -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_directive))
}

/// The production stack: the optional extra layer, then the JSON layer on `writer`. The env
/// filter is a per-layer filter on the JSON layer, so it does not limit the extra layer.
fn subscriber<W>(default_level: &str, extra: Option<ExtraLayer>, writer: W) -> impl tracing::Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::registry().with(extra).with(
        fmt::layer()
            .json()
            .with_current_span(true)
            .with_span_list(true)
            .with_writer(writer)
            .with_filter(env_filter(default_level)),
    )
}

/// Install the global JSON tracing subscriber for `service`, defaulting the filter to
/// `default_level` unless `RUST_LOG` is set. Call once at process start; a second call is
/// a no-op-with-error (the global subscriber is already set).
pub fn init(service: &str, default_level: &str) {
    init_with_layer(service, default_level, None);
}

/// Like [`init`], with an optional extra layer. `RUST_LOG` and `default_level` filter the
/// JSON layer only. The extra layer keeps its own filter.
pub fn init_with_layer(service: &str, default_level: &str, extra: Option<ExtraLayer>) {
    let _ = subscriber(default_level, extra, std::io::stdout).try_init();
    tracing::info!(service, "logging initialized");
}

#[cfg(test)]
mod tests {
    use super::env_filter;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // `RUST_LOG` is a process-global; these tests mutate it, so serialize access to avoid a
    // race under `cargo test` (thread-parallel). `cargo nextest` process-isolates each test and
    // doesn't need this, but the lock is harmless there too.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn env_filter_defaults_to_info_without_rust_log() {
        let _guard = ENV_LOCK.lock().unwrap();
        // SAFETY: single-threaded test; we remove RUST_LOG so the default branch runs.
        unsafe { std::env::remove_var("RUST_LOG") };
        assert_eq!(env_filter("info").to_string(), "info");
    }

    #[test]
    fn env_filter_defaults_to_given_level_without_rust_log() {
        let _guard = ENV_LOCK.lock().unwrap();
        // SAFETY: single-threaded test; we remove RUST_LOG so the default branch runs.
        unsafe { std::env::remove_var("RUST_LOG") };
        assert_eq!(env_filter("debug").to_string(), "debug");
    }

    #[test]
    fn env_filter_rust_log_overrides_default() {
        let _guard = ENV_LOCK.lock().unwrap();
        // SAFETY: single-threaded test; we set then remove RUST_LOG to stay hermetic.
        unsafe { std::env::set_var("RUST_LOG", "warn") };
        assert_eq!(env_filter("info").to_string(), "warn");
        unsafe { std::env::remove_var("RUST_LOG") };
    }

    struct Counting(Arc<AtomicUsize>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Counting {
        fn on_event(&self, _event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_env_filter_applies_to_the_json_layer_only() {
        let _guard = ENV_LOCK.lock().unwrap();
        // SAFETY: the lock serializes every `RUST_LOG` access of this module.
        unsafe { std::env::remove_var("RUST_LOG") };
        let seen = Arc::new(AtomicUsize::new(0));
        let (logs, _guard) = crate::test_support::capture_json("warn", Some(Box::new(Counting(seen.clone()))));
        tracing::info!("filtered-probe");
        assert!(!logs.text().contains("filtered-probe"), "warn must hide INFO from JSON: {:?}", logs.text());
        assert_eq!(seen.load(Ordering::SeqCst), 1, "the extra layer must still see the INFO event");
    }
}
