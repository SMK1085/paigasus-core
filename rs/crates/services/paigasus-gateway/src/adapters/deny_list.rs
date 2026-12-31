// SPDX-License-Identifier: Apache-2.0

//! The addresses that an outbound client must refuse, with names that resolve while the gateway runs
//! (SMA-1040, spec SMA-1038 sections 7.5 and 8.6).
//!
//! The list of [`EgressGuard`](crate::adapters::egress_guard::EgressGuard) is fixed at the start, and a
//! name that does not resolve stops the start. The agent host must not stop the start. So its name, and
//! each other name of this list, resolves in the background and again while the gateway runs. The clients
//! read the list for each lookup and for each IP literal.
//!
//! - [`DenyList::ready`] is true after each name with [`DenyName::wait`] resolved one time. The agent client
//!   makes no call before that. The MCP and model clients do not wait: the agent host must not stop them.
//! - A name with no wait (the usage store, SMA-1148) stops no call. Until it resolved, [`DenyList::holds_back`]
//!   refuses a target on its port or with its host name.
//! - An address stays in the list for [`DenyRules::hold`] after the last answer that had it, because one
//!   DNS answer can hold only a part of the addresses of a name. A failed lookup removes nothing.
//! - One loopback address in the list refuses the whole loopback range, as in the egress guard.
//!
//! - The list applies to a new connection. A client that keeps idle connections, as the MCP and model
//!   clients do, can use a connection that it opened before the address came into the list.
//!
//! No log line shows a host: it names the config key.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use futures::future::{BoxFuture, join_all};
use paigasus_net_guard::{Cidr, Lookup, TargetRefused, canonical};
use tokio::sync::watch;
use tokio::time::Instant;

/// How the names resolve.
#[derive(Debug, Clone, Copy)]
pub struct DenyRules {
    /// The time limit of one lookup.
    pub timeout: Duration,
    /// The wait after a pass with a failure. It doubles for each next one, up to `refresh`.
    pub backoff: Duration,
    /// The wait between two passes when each name resolved.
    pub refresh: Duration,
    /// How long an address stays after the last answer that had it.
    pub hold: Duration,
}

impl Default for DenyRules {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            backoff: Duration::from_millis(500),
            refresh: Duration::from_secs(30),
            hold: Duration::from_secs(600),
        }
    }
}

/// One name whose addresses are refused.
#[derive(Debug, Clone)]
pub struct DenyName {
    /// A host name, or an address with no brackets.
    pub host: String,
    pub port: u16,
    /// The config key, for the log lines.
    pub origin: String,
    /// `false`: [`DenyList::ready`] does not wait for this name.
    pub wait: bool,
}

/// The addresses of one name: `None` until it resolved, then each address with its last answer.
type Seen = Option<HashMap<IpAddr, Instant>>;

/// The refused addresses. The clients share one list.
pub struct DenyList {
    names: Vec<DenyName>,
    nets: Vec<Cidr>,
    lookup: Arc<dyn Lookup>,
    seen: RwLock<Vec<Seen>>,
    ready: watch::Sender<bool>,
    /// As `ready`, but for each name.
    all: watch::Sender<bool>,
}

impl DenyList {
    /// `nets` are refused at all times. A name that is an address needs no lookup.
    #[must_use]
    pub fn new(names: Vec<DenyName>, nets: Vec<Cidr>, lookup: Arc<dyn Lookup>) -> Self {
        let seen: Vec<Seen> = vec![None; names.len()];
        let list = Self {
            names,
            nets,
            lookup,
            seen: RwLock::new(seen),
            ready: watch::Sender::new(false),
            all: watch::Sender::new(false),
        };
        for (i, name) in list.names.iter().enumerate() {
            if let Ok(ip) = name.host.parse::<IpAddr>() {
                list.record(i, &[ip], Duration::MAX);
            }
        }
        list.update_ready();
        list
    }

    /// True when no connection may use the address.
    #[must_use]
    pub fn denies(&self, ip: IpAddr) -> bool {
        let canon = canonical(ip);
        let is_loopback = canon.is_loopback() || ip.is_loopback();
        self.nets.iter().any(|n| n.contains(ip)) || self.any(|denied| denied == canon || (is_loopback && denied.is_loopback()))
    }

    /// True after each name with [`DenyName::wait`] resolved one time.
    #[must_use]
    pub fn ready(&self) -> bool {
        *self.ready.borrow()
    }

    /// Wait until [`ready`](Self::ready) is true.
    pub async fn wait_ready(&self) {
        // The sender lives in `self`, so the wait cannot fail.
        let _ = self.ready.subscribe().wait_for(|ready| *ready).await;
    }

    /// Wait until each name resolved one time, also the names with no wait.
    pub async fn wait_all(&self) {
        let _ = self.all.subscribe().wait_for(|all| *all).await;
    }

    /// True while a name with no wait is not resolved, and the target `host` and `port` can be its server:
    /// the same port, or the same host name. The case and a dot at the end do not count. It does not refuse
    /// another port of that server under an address or another name.
    #[must_use]
    pub fn holds_back(&self, host: &str, port: u16) -> bool {
        fn plain(host: &str) -> &str {
            host.strip_suffix('.').unwrap_or(host)
        }
        let seen = self.seen.read().unwrap_or_else(PoisonError::into_inner);
        self.names
            .iter()
            .zip(seen.iter())
            .any(|(name, seen)| !name.wait && seen.is_none() && (port == name.port || plain(host).eq_ignore_ascii_case(plain(&name.host))))
    }

    /// True when a name of the list has a loopback address.
    #[must_use]
    pub fn holds_loopback(&self) -> bool {
        self.any(|denied| denied.is_loopback())
    }

    /// Resolve the names, and resolve them again, until the future is dropped.
    pub async fn run(&self, rules: DenyRules) {
        let mut failed = vec![false; self.names.len()];
        let mut wait = rules.backoff;
        loop {
            let answers = join_all(self.names.iter().map(|name| self.resolve(name, rules.timeout))).await;
            for (i, (name, answer)) in self.names.iter().zip(answers).enumerate() {
                let ok = answer.is_some();
                if let Some(ips) = answer {
                    self.record(i, &ips, rules.hold);
                }
                // One line for each change, not one for each attempt.
                match (failed[i], ok) {
                    (false, false) => tracing::warn!(key = %name.origin, "a name in the list of refused addresses does not resolve; the gateway tries again in the background"),
                    (true, true) => tracing::info!(key = %name.origin, "a name in the list of refused addresses resolves now"),
                    _ => {}
                }
                failed[i] = !ok;
            }
            self.update_ready();
            wait = if failed.contains(&true) { wait } else { rules.refresh };
            tokio::time::sleep(wait.min(rules.refresh)).await;
            wait = if failed.contains(&true) { wait.saturating_mul(2) } else { rules.backoff };
        }
    }

    async fn resolve(&self, name: &DenyName, timeout: Duration) -> Option<Vec<IpAddr>> {
        if let Ok(ip) = name.host.parse::<IpAddr>() {
            return Some(vec![ip]);
        }
        match tokio::time::timeout(timeout, self.lookup.lookup(&name.host, name.port)).await {
            Ok(Ok(found)) if !found.is_empty() => Some(found.iter().map(SocketAddr::ip).collect()),
            _ => None,
        }
    }

    fn record(&self, i: usize, ips: &[IpAddr], hold: Duration) {
        let now = Instant::now();
        let mut seen = self.seen.write().unwrap_or_else(PoisonError::into_inner);
        let addresses = seen[i].get_or_insert_default();
        addresses.retain(|_, last| now.duration_since(*last) < hold);
        addresses.extend(ips.iter().map(|ip| (canonical(*ip), now)));
    }

    fn update_ready(&self) {
        let (ready, all) = {
            let seen = self.seen.read().unwrap_or_else(PoisonError::into_inner);
            let ready = self.names.iter().zip(seen.iter()).all(|(name, seen)| !name.wait || seen.is_some());
            (ready, seen.iter().all(Option::is_some))
        };
        self.ready.send_if_modified(|r| std::mem::replace(r, ready) != ready);
        self.all.send_if_modified(|a| std::mem::replace(a, all) != all);
    }

    fn any(&self, matches: impl Fn(IpAddr) -> bool) -> bool {
        let seen = self.seen.read().unwrap_or_else(PoisonError::into_inner);
        seen.iter().flatten().flat_map(HashMap::keys).any(|ip| matches(*ip))
    }
}

/// A lookup that leaves out the addresses of a [`DenyList`]. It reads the list after each answer.
pub(crate) struct DenyLookup {
    pub(crate) inner: Arc<dyn Lookup>,
    pub(crate) denied: Arc<DenyList>,
}

impl Lookup for DenyLookup {
    fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
        let (answer, denied) = (self.inner.lookup(host, port), Arc::clone(&self.denied));
        Box::pin(async move {
            let mut found = answer.await?;
            found.retain(|a| !denied.denies(a.ip()));
            if found.is_empty() {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, TargetRefused));
            }
            Ok(found)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    /// A lookup whose answers a test changes. A name with no answer fails.
    #[derive(Default)]
    struct Names(Mutex<HashMap<String, Vec<IpAddr>>>);

    impl Names {
        fn set(&self, host: &str, ips: &[&str]) {
            self.0.lock().unwrap().insert(host.to_owned(), ips.iter().map(|ip| ip.parse().unwrap()).collect());
        }
    }

    impl Lookup for Names {
        fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            let found = self.0.lock().unwrap().get(host).map(|ips| ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect());
            Box::pin(async move { found.ok_or_else(|| std::io::Error::other("no such name")) })
        }
    }

    fn name(host: &str) -> DenyName {
        DenyName {
            host: host.to_owned(),
            port: 1,
            origin: format!("key.of.{}", host.len()),
            wait: true,
        }
    }

    fn list(names: &[&str], nets: &[&str], lookup: &Arc<Names>) -> Arc<DenyList> {
        let nets = nets.iter().map(|n| n.parse().unwrap()).collect();
        Arc::new(DenyList::new(names.iter().map(|n| name(n)).collect(), nets, Arc::clone(lookup) as Arc<dyn Lookup>))
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn spawn(list: &Arc<DenyList>) {
        let list = Arc::clone(list);
        tokio::spawn(async move { list.run(DenyRules::default()).await });
    }

    #[test]
    fn an_address_and_a_range_need_no_lookup() {
        let list = list(&["10.0.0.7"], &["10.1.0.0/16"], &Arc::default());
        assert!(list.ready());
        for denied in ["10.0.0.7", "::ffff:10.0.0.7", "10.1.2.3"] {
            assert!(list.denies(ip(denied)), "{denied}");
        }
        assert!(!list.denies(ip("10.0.0.8")) && !list.denies(ip("127.0.0.1")));
    }

    #[test]
    fn one_loopback_address_refuses_the_whole_range() {
        let list = list(&["127.0.0.1"], &[], &Arc::default());
        for denied in ["127.0.0.1", "127.0.0.2", "::1", "::ffff:127.9.9.9"] {
            assert!(list.denies(ip(denied)), "{denied}");
        }
        assert!(list.holds_loopback() && !list.denies(ip("10.0.0.1")));
    }

    #[tokio::test(start_paused = true)]
    async fn the_list_is_ready_only_when_each_name_resolved() {
        let names = Arc::new(Names::default());
        names.set("a.test", &["10.0.0.1"]);
        let list = list(&["a.test", "b.test"], &[], &names);
        spawn(&list);
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert!(!list.ready());
        assert!(list.denies(ip("10.0.0.1")), "a name that resolved counts at once");
        names.set("b.test", &["10.0.0.2"]);
        tokio::time::timeout(Duration::from_secs(31), list.wait_ready()).await.expect("ready");
        assert!(list.denies(ip("10.0.0.2")));
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_with_no_wait_holds_its_port_and_its_host_until_it_resolved() {
        let names = Arc::new(Names::default());
        names.set("a.test", &["10.0.0.1"]);
        let store = DenyName {
            host: "Db.Test.".to_owned(),
            port: 5432,
            origin: "store".to_owned(),
            wait: false,
        };
        let list = Arc::new(DenyList::new(vec![name("a.test"), store], Vec::new(), Arc::clone(&names) as Arc<dyn Lookup>));
        assert!(!list.ready(), "the other name waits");
        spawn(&list);
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert!(list.ready(), "the name with no wait holds nothing back from `ready`");
        assert!(list.holds_back("other.test", 5432));
        for host in ["db.test", "DB.TEST", "db.test.", "Db.Test."] {
            assert!(list.holds_back(host, 80), "{host}");
        }
        assert!(!list.holds_back("other.test", 80) && !list.holds_back("db.test.other", 80) && !list.holds_back("a.test", 1));
        names.set("Db.Test.", &["10.0.0.2"]);
        tokio::time::timeout(Duration::from_secs(31), list.wait_all()).await.expect("resolved");
        assert!(!list.holds_back("other.test", 5432) && !list.holds_back("db.test", 80));
        assert!(list.denies(ip("10.0.0.2")) && !list.denies(ip("10.0.0.3")));
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_address_joins_the_list_and_an_old_one_leaves_it_later() {
        let names = Arc::new(Names::default());
        names.set("a.test", &["10.0.0.1"]);
        let list = list(&["a.test"], &[], &names);
        spawn(&list);
        list.wait_ready().await;
        names.set("a.test", &["10.0.0.2"]);
        tokio::time::sleep(Duration::from_secs(31)).await;
        assert!(list.denies(ip("10.0.0.1")) && list.denies(ip("10.0.0.2")));
        tokio::time::sleep(Duration::from_secs(700)).await;
        assert!(!list.denies(ip("10.0.0.1")) && list.denies(ip("10.0.0.2")));
        // A name that stops to resolve keeps its addresses, and the list stays ready.
        names.0.lock().unwrap().clear();
        tokio::time::sleep(Duration::from_secs(2000)).await;
        assert!(list.denies(ip("10.0.0.2")) && list.ready());
    }

    #[tokio::test(start_paused = true)]
    async fn the_log_names_the_key_one_time_and_never_the_host() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let list = list(&["secret-host.test"], &[], &Arc::default());
        let _ = tokio::time::timeout(Duration::from_secs(300), list.run(DenyRules::default())).await;
        let text = logs.text();
        assert_eq!(text.matches("does not resolve").count(), 1, "{text}");
        assert!(text.contains("key.of.16") && !text.contains("secret-host"), "{text}");
    }

    #[tokio::test]
    async fn the_lookup_leaves_out_a_denied_address() {
        let names = Arc::new(Names::default());
        names.set("x.test", &["10.0.0.7", "10.0.0.8"]);
        names.set("y.test", &["10.0.0.7"]);
        let lookup = DenyLookup {
            inner: Arc::clone(&names) as Arc<dyn Lookup>,
            denied: list(&["10.0.0.7"], &[], &names),
        };
        assert_eq!(lookup.lookup("x.test", 1).await.unwrap(), ["10.0.0.8:1".parse().unwrap()]);
        let err = lookup.lookup("y.test", 1).await.unwrap_err();
        assert!(err.get_ref().is_some_and(|e| e.is::<TargetRefused>()));
    }
}
