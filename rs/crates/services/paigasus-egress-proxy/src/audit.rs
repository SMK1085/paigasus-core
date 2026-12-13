// SPDX-License-Identifier: Apache-2.0

//! The audit lines of the run proxy (spec §8.10): one line for each `CONNECT` and each request
//! inside a tunnel. A line holds the run id, the credential id (if any), the host (at most 253
//! characters), and for a request the method, the path without the query, the status, the outcome
//! and whether the masking was skipped. It never holds a header value, a query, a body or a secret.
//!
//! A line whose outcome is not `injected` or `passed` is a denied line. The denied lines of one
//! run are limited to 10 per second; the counter `AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL`
//! records the rest.
//!
//! Each request and each refused `CONNECT` increments `agent_host_egress_requests_total{outcome}`
//! once, here. A `CONNECT` that opens a tunnel is logged but not counted: its requests are.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use http::Method;
use paigasus_egress_core::Outcome;
use uuid::Uuid;

use crate::metrics as m;

/// The longest host in a line (the longest DNS name).
pub const MAX_HOST_CHARS: usize = 253;
/// The denied lines of one run in one second.
pub const DENIED_LINES_PER_SECOND: u32 = 10;
/// The window of the limiter.
const WINDOW: Duration = Duration::from_secs(1);
/// Above this many runs in the limiter map, the windows that ended are removed.
const PRUNE_ABOVE: usize = 1024;

/// The window of one run: its start and the denied lines logged in it.
#[derive(Debug, Clone, Copy)]
struct Window {
    start: Instant,
    lines: u32,
}

/// The denied-line limiter: one window per run.
#[derive(Debug, Default)]
struct Limiter {
    windows: HashMap<Uuid, Window>,
}

impl Limiter {
    /// True when a denied line of `run` may be logged at `now`.
    fn admit(&mut self, run: Uuid, now: Instant) -> bool {
        if self.windows.len() > PRUNE_ABOVE {
            self.windows.retain(|_, w| now.duration_since(w.start) < WINDOW);
        }
        let window = self.windows.entry(run).or_insert(Window { start: now, lines: 0 });
        if now.duration_since(window.start) >= WINDOW {
            *window = Window { start: now, lines: 0 };
        }
        if window.lines >= DENIED_LINES_PER_SECOND {
            return false;
        }
        window.lines += 1;
        true
    }
}

static LIMITER: LazyLock<Mutex<Limiter>> = LazyLock::new(|| Mutex::new(Limiter::default()));

/// True for an outcome other than `injected` and `passed`.
pub fn is_denied(outcome: Outcome) -> bool {
    !matches!(outcome, Outcome::Injected | Outcome::Passed)
}

/// True when a line with `outcome` of `run` may be logged. A dropped denied line is counted.
fn admit(run: Uuid, outcome: Outcome) -> bool {
    if !is_denied(outcome) {
        return true;
    }
    let admitted = LIMITER.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).admit(run, Instant::now());
    if !admitted {
        m::log_lines_dropped(1);
    }
    admitted
}

/// `host` cut to [`MAX_HOST_CHARS`] characters.
fn cut_host(host: &str) -> &str {
    match host.char_indices().nth(MAX_HOST_CHARS) {
        Some((end, _)) => &host[..end],
        None => host,
    }
}

/// The line of one `CONNECT`. A refused `CONNECT` (any outcome but `injected` and `passed`) is
/// counted in `agent_host_egress_requests_total`.
pub fn log_connect(run: Uuid, credential: Option<Uuid>, host: &str, outcome: Outcome) {
    if is_denied(outcome) {
        m::request(outcome);
    }
    if !admit(run, outcome) {
        return;
    }
    tracing::info!(
        run_id = %run,
        credential_id = credential.map(tracing::field::display),
        host = cut_host(host),
        outcome = outcome.as_str(),
        "egress connect"
    );
}

/// The line of one request inside a tunnel. Every request is counted in
/// `agent_host_egress_requests_total`. `path` must not hold the query.
#[allow(clippy::too_many_arguments, reason = "one argument per field of the audit line (spec §8.10)")]
pub fn log_request(run: Uuid, credential: Option<Uuid>, host: &str, method: &Method, path: &str, status: u16, outcome: Outcome, mask_skipped: bool) {
    m::request(outcome);
    if !admit(run, outcome) {
        return;
    }
    tracing::info!(
        run_id = %run,
        credential_id = credential.map(tracing::field::display),
        host = cut_host(host),
        method = method.as_str(),
        path,
        status,
        outcome = outcome.as_str(),
        mask_skipped,
        "egress request"
    );
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use paigasus_logging::test_support::capture_logs;
    use paigasus_observability::names::{AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL, AGENT_HOST_EGRESS_REQUESTS_TOTAL};

    use super::*;

    fn run(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn the_limiter_admits_ten_denied_lines_per_second_and_run() {
        let mut limiter = Limiter::default();
        let t0 = Instant::now();
        let admitted = (0..15).filter(|_| limiter.admit(run(1), t0)).count();
        assert_eq!(admitted, 10);
        // Another run has its own window.
        assert!(limiter.admit(run(2), t0));
        // Still the same second.
        assert!(!limiter.admit(run(1), t0 + Duration::from_millis(999)));
        // A new second opens a new window.
        assert!(limiter.admit(run(1), t0 + Duration::from_secs(1)));
    }

    #[test]
    fn the_limiter_removes_ended_windows_when_it_is_large() {
        let mut limiter = Limiter::default();
        let t0 = Instant::now();
        for n in 0..=PRUNE_ABOVE as u128 {
            limiter.admit(run(1000 + n), t0);
        }
        limiter.admit(run(1), t0 + Duration::from_secs(2));
        assert_eq!(limiter.windows.len(), 1);
    }

    #[test]
    fn a_host_is_cut_to_253_characters() {
        let long = "a".repeat(300);
        assert_eq!(cut_host(&long).len(), MAX_HOST_CHARS);
        assert_eq!(cut_host("api.test"), "api.test");
        // A cut never splits a character.
        let wide = "é".repeat(300);
        assert_eq!(cut_host(&wide).chars().count(), MAX_HOST_CHARS);
    }

    #[test]
    fn denied_lines_over_the_limit_are_counted_and_not_logged() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let (logs, _guard) = capture_logs();
        metrics::with_local_recorder(&recorder, || {
            for _ in 0..15 {
                log_request(run(77), None, "api.test", &Method::GET, "/x", 403, Outcome::DeniedFronting, false);
            }
            // An allowed line is never limited.
            for _ in 0..12 {
                log_request(run(77), None, "api.test", &Method::GET, "/y", 200, Outcome::Passed, false);
            }
            log_connect(run(77), None, "nope.test", Outcome::DeniedHost);
            log_connect(run(77), None, "api.test", Outcome::Injected);
        });
        let text = logs.text();
        assert_eq!(text.matches("denied_fronting").count(), 10);
        assert_eq!(text.matches("\"passed\"").count(), 12);
        assert!(!text.contains("nope.test"), "the 26th line of the run in this second is a denied line too");
        assert_eq!(text.matches("egress connect").count(), 1);
        let snap = snapshotter.snapshot().into_vec();
        let counter = |name: &str, label: Option<&str>| -> u64 {
            snap.iter()
                .filter(|(k, _, _, _)| k.key().name() == name && label.is_none_or(|l| k.key().labels().any(|x| x.value() == l)))
                .map(|(_, _, _, v)| match v {
                    DebugValue::Counter(c) => *c,
                    _ => 0,
                })
                .sum()
        };
        assert_eq!(counter(AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL, None), 6);
        // Every request and every refused CONNECT is counted once; the opened tunnel is not.
        assert_eq!(counter(AGENT_HOST_EGRESS_REQUESTS_TOTAL, Some("denied_fronting")), 15);
        assert_eq!(counter(AGENT_HOST_EGRESS_REQUESTS_TOTAL, Some("passed")), 12);
        assert_eq!(counter(AGENT_HOST_EGRESS_REQUESTS_TOTAL, Some("denied_host")), 1);
        assert_eq!(counter(AGENT_HOST_EGRESS_REQUESTS_TOTAL, Some("injected")), 0);
    }

    #[test]
    fn a_line_holds_the_fields_of_the_spec() {
        let (logs, _guard) = capture_logs();
        let credential = run(5);
        log_request(run(78), Some(credential), "api.test", &Method::POST, "/v1/items", 201, Outcome::Injected, true);
        let text = logs.text();
        for field in [
            format!("run_id={}", run(78)),
            format!("credential_id={credential}"),
            "host=\"api.test\"".to_owned(),
            "method=\"POST\"".to_owned(),
            "path=\"/v1/items\"".to_owned(),
            "status=201".to_owned(),
            "outcome=\"injected\"".to_owned(),
            "mask_skipped=true".to_owned(),
        ] {
            assert!(text.contains(&field), "{field} in {text}");
        }
    }
}
