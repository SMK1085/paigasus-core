// SPDX-License-Identifier: Apache-2.0

//! The DNS resolver of the webhook client (spec §5.7, A4). It resolves a host name and drops every
//! address that fails the address rules of §5.4. The client connects only to an address that this
//! resolver returned, so a DNS rebinding cannot reach a private address. An IP literal does not
//! reach a resolver: the webhook channel checks it before the send.

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;

use futures::future::BoxFuture;
use paigasus_agent_host_core::outbox::address::is_global;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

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

/// A `reqwest` resolver that keeps only the addresses that pass [`is_global`], unless
/// `allow_private` is set.
pub struct FilteringResolver {
    lookup: Arc<dyn Lookup>,
    allow_private: bool,
}

impl FilteringResolver {
    #[must_use]
    pub fn new(lookup: Arc<dyn Lookup>, allow_private: bool) -> Self {
        FilteringResolver { lookup, allow_private }
    }
}

impl Resolve for FilteringResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let lookup = self.lookup.lookup(name.as_str(), 0);
        let allow_private = self.allow_private;
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = lookup.await?.into_iter().filter(|a| allow_private || is_global(a.ip())).collect();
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

    async fn resolve(addrs: Vec<IpAddr>, allow_private: bool) -> Result<Vec<IpAddr>, String> {
        let r = FilteringResolver::new(Arc::new(Fixed(addrs)), allow_private);
        match r.resolve("hooks.example.test".parse().unwrap()).await {
            Ok(a) => Ok(a.map(|a| a.ip()).collect()),
            Err(e) => Err(e.to_string()),
        }
    }

    const PUBLIC: IpAddr = IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14));

    #[tokio::test]
    async fn private_addresses_are_dropped() {
        let mixed = vec![IpAddr::V4(Ipv4Addr::LOCALHOST), PUBLIC, IpAddr::V6(Ipv6Addr::LOCALHOST), "10.1.2.3".parse().unwrap()];
        assert_eq!(resolve(mixed.clone(), false).await, Ok(vec![PUBLIC]));
        assert_eq!(resolve(mixed.clone(), true).await, Ok(mixed));
    }

    #[tokio::test]
    async fn no_allowed_address_is_an_error_that_names_no_address() {
        let err = resolve(vec!["169.254.169.254".parse().unwrap(), "::ffff:127.0.0.1".parse().unwrap()], false).await.unwrap_err();
        assert_eq!(err, "no allowed address");
    }
}
