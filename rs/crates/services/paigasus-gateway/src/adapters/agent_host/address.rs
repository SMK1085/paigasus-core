// SPDX-License-Identifier: Apache-2.0

//! The addresses of the agent host (spec section 7.5, rule 4). A name that does not resolve does not
//! stop the start of the gateway: the lookup runs in the background and starts again after a failure.
//! Until it succeeds, the gateway sends nothing to the agent host and the agent routes give 503,
//! because the list of the addresses that an agent URL must not reach is not complete.
//!
//! No log line shows the host: it names the config key.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use paigasus_net_guard::Lookup;

/// How the lookup waits.
#[derive(Debug, Clone, Copy)]
pub struct LookupRules {
    /// The time limit of one lookup.
    pub timeout: Duration,
    /// The wait before the second lookup. It doubles for each next one.
    pub backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for LookupRules {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
        }
    }
}

/// The name of the agent host and the addresses that it resolved to.
pub struct AgentHostAddress {
    host: String,
    port: u16,
    lookup: Arc<dyn Lookup>,
    addresses: OnceLock<Vec<IpAddr>>,
}

impl AgentHostAddress {
    #[must_use]
    pub fn new(host: String, port: u16, lookup: Arc<dyn Lookup>) -> Self {
        Self {
            host,
            port,
            lookup,
            addresses: OnceLock::new(),
        }
    }

    /// The addresses, or `None` while the name did not resolve. No agent URL can use one of them.
    #[must_use]
    pub fn addresses(&self) -> Option<&[IpAddr]> {
        self.addresses.get().map(Vec::as_slice)
    }

    /// Look the name up until it resolves.
    pub async fn resolve(&self, rules: LookupRules) {
        let mut wait = rules.backoff;
        let mut failed = false;
        loop {
            match tokio::time::timeout(rules.timeout, self.lookup.lookup(&self.host, self.port)).await {
                Ok(Ok(found)) if !found.is_empty() => {
                    let mut ips: Vec<IpAddr> = found.iter().map(SocketAddr::ip).collect();
                    ips.sort();
                    ips.dedup();
                    let _ = self.addresses.set(ips);
                    if failed {
                        tracing::info!("the name in agents.host.grpc_addr resolves now");
                    }
                    return;
                }
                // One line for the state, not one for each attempt.
                _ if !failed => {
                    failed = true;
                    tracing::warn!("the name in agents.host.grpc_addr does not resolve: the agent registry is unavailable, and the gateway tries again in the background");
                }
                _ => {}
            }
            tokio::time::sleep(wait).await;
            wait = wait.saturating_mul(2).min(rules.max_backoff);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use futures::future::BoxFuture;

    use super::*;

    /// Fails the first `failures` lookups. Every second failure is an empty answer.
    struct Flaky {
        failures: u32,
        calls: AtomicU32,
    }

    impl Lookup for Flaky {
        fn lookup(&self, _host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let result = match n {
                n if n >= self.failures => Ok(vec![SocketAddr::from(([10, 0, 0, 7], port)); 2]),
                n if n % 2 == 1 => Ok(Vec::new()),
                _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no such test name")),
            };
            Box::pin(async move { result })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_lookup_goes_on_until_the_name_resolves() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let lookup = Arc::new(Flaky {
            failures: 12,
            calls: AtomicU32::new(0),
        });
        let address = AgentHostAddress::new("agent-host.example.test".to_owned(), 9096, Arc::clone(&lookup) as Arc<dyn Lookup>);
        assert!(address.addresses().is_none());
        let started = tokio::time::Instant::now();
        address.resolve(LookupRules::default()).await;
        assert_eq!(address.addresses(), Some(&[IpAddr::from([10, 0, 0, 7])][..]));
        assert_eq!(lookup.calls.load(Ordering::SeqCst), 13);
        // 0.5 + 1 + 2 + 4 + 8 + 16, and then 30 s for each wait.
        assert_eq!(started.elapsed().as_secs(), 31 + 6 * 30);
        let text = logs.text();
        assert_eq!(text.matches("does not resolve").count(), 1, "{text}");
        assert!(!text.contains("example.test"), "{text}");
    }
}
