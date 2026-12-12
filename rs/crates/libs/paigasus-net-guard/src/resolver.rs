// SPDX-License-Identifier: Apache-2.0

//! The DNS resolver of an outbound client. It resolves a host name and drops every address that
//! the [`AddressPolicy`] refuses. The client connects only to an address that this resolver
//! returned, so a DNS rebinding cannot reach a private address. An IP literal does not reach a
//! resolver: the caller checks it before the send.

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;

use futures::future::BoxFuture;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use crate::policy::AddressPolicy;

/// A name lookup. The production lookup is [`SystemLookup`]; a test maps a name to a loopback
/// address.
pub trait Lookup: Send + Sync {
    /// Resolve `host`. `port` goes into each address; the client replaces it with the port of the
    /// URL.
    fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>>;
}

/// The lookup of the operating system (`tokio::net::lookup_host`).
pub struct SystemLookup;

impl Lookup for SystemLookup {
    fn lookup(&self, host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
        let host = host.to_owned();
        Box::pin(async move { Ok(tokio::net::lookup_host((host.as_str(), port)).await?.collect()) })
    }
}

/// The error when every address of a name failed the address rules. Its text names no host and no
/// address (no oracle).
#[derive(Debug)]
pub struct TargetRefused;

impl fmt::Display for TargetRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no allowed address")
    }
}

impl std::error::Error for TargetRefused {}

/// A `reqwest` resolver that keeps only the addresses that the [`AddressPolicy`] permits.
pub struct FilteringResolver {
    lookup: Arc<dyn Lookup>,
    policy: AddressPolicy,
}

impl FilteringResolver {
    #[must_use]
    pub fn new(lookup: Arc<dyn Lookup>, policy: AddressPolicy) -> Self {
        FilteringResolver { lookup, policy }
    }
}

impl Resolve for FilteringResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.lookup.lookup(name.as_str(), 0);
        let policy = self.policy.clone();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = lookup.await?.into_iter().filter(|a| policy.permits(a.ip())).collect();
            if addrs.is_empty() {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, TargetRefused).into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    struct Fixed(Vec<IpAddr>);

    impl Lookup for Fixed {
        fn lookup(&self, _host: &str, port: u16) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>> {
            let addrs = self.0.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
            Box::pin(async move { Ok(addrs) })
        }
    }

    async fn resolve(addrs: Vec<IpAddr>, policy: AddressPolicy) -> Result<Vec<IpAddr>, String> {
        let r = FilteringResolver::new(Arc::new(Fixed(addrs)), policy);
        match r.resolve("hooks.example.test".parse().unwrap()).await {
            Ok(a) => Ok(a.map(|a| a.ip()).collect()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn allow_everything() -> AddressPolicy {
        AddressPolicy {
            allow_global: true,
            allowed: vec!["0.0.0.0/0".parse().unwrap(), "::/0".parse().unwrap()],
            denied: vec![],
            denied_nets: vec![],
        }
    }

    const PUBLIC: IpAddr = IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14));

    #[tokio::test]
    async fn private_addresses_are_dropped() {
        let mixed = vec![IpAddr::V4(Ipv4Addr::LOCALHOST), PUBLIC, IpAddr::V6(Ipv6Addr::LOCALHOST), "10.1.2.3".parse().unwrap()];
        assert_eq!(resolve(mixed.clone(), AddressPolicy::global()).await, Ok(vec![PUBLIC]));
        assert_eq!(resolve(mixed.clone(), allow_everything()).await, Ok(mixed));
    }

    #[tokio::test]
    async fn no_allowed_address_is_an_error_that_names_no_address() {
        let err = resolve(vec!["169.254.169.254".parse().unwrap(), "::ffff:127.0.0.1".parse().unwrap()], AddressPolicy::global())
            .await
            .unwrap_err();
        assert_eq!(err, "no allowed address");
    }

    #[tokio::test]
    async fn a_mixed_answer_keeps_only_permitted_addresses() {
        let one_one: IpAddr = "1.1.1.1".parse().unwrap();
        assert_eq!(resolve(vec![one_one, "10.0.0.1".parse().unwrap()], AddressPolicy::global()).await, Ok(vec![one_one]));
    }
}
