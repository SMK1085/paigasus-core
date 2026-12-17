// SPDX-License-Identifier: Apache-2.0

//! The two ports of the upstream connector (spec §8.3): the name resolver and the address policy.
//! A test injects both; there is no config switch.

#[cfg(feature = "test-harness")]
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};

use async_trait::async_trait;
use ipnet::IpNet;
use paigasus_egress_core::address::{AddressDenial, check_address};

/// Resolves a host name to the addresses the connector may try.
#[async_trait]
pub trait Resolver: Send + Sync {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>>;

    /// True when the connector dials the port of each answer. The default `false`: the
    /// connector dials the URI port, which the route checked, and ignores the port of the
    /// answer. Only a test resolver opts in, to map the fixed port 443 of an egress domain to
    /// its test server. A production resolver must not.
    fn honours_answer_port(&self) -> bool {
        false
    }

    /// True only for a name that a test resolver maps. The connector then skips the address
    /// policy for the answers of that name. The default `false`: every answer goes through the
    /// policy. A production resolver must not return `true`.
    fn skips_address_policy(&self, host: &str) -> bool {
        let _ = host;
        false
    }
}

/// The system resolver. It asks for the absolute name (`host.`), so the search domains of the pod
/// do not apply (decision D3).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

/// The absolute form of `host`: exactly one trailing dot.
pub fn absolute_name(host: &str) -> String {
    format!("{}.", host.strip_suffix('.').unwrap_or(host))
}

#[async_trait]
impl Resolver for SystemResolver {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        Ok(tokio::net::lookup_host((absolute_name(host).as_str(), port)).await?.collect())
    }
}

/// The test resolver (SMA-925, decision D4). It maps a fixed list of names to one address each.
/// A name not in the list does not resolve (NXDOMAIN, no fallback to the system resolver). The
/// connector skips the address policy for a mapped name, so a test can reach a loopback server.
#[cfg(feature = "test-harness")]
#[derive(Debug, Clone, Default)]
pub struct TestResolver {
    map: HashMap<String, SocketAddr>,
}

#[cfg(feature = "test-harness")]
impl TestResolver {
    /// The environment variable that holds the map.
    pub const ENV: &'static str = "EGRESS_PROXY_TEST_RESOLVE";

    /// Reads `host=ip:port,host=ip:port`. It fails on a bad entry or a repeated host.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut map = HashMap::new();
        for entry in spec.split(',') {
            let (host, addr) = entry.split_once('=').ok_or_else(|| format!("the entry {entry:?} is not host=ip:port"))?;
            if host.is_empty() {
                return Err(format!("the entry {entry:?} has no host"));
            }
            let addr: SocketAddr = addr.parse().map_err(|_| format!("the address of {host:?} is not ip:port"))?;
            if map.insert(host.to_owned(), addr).is_some() {
                return Err(format!("the host {host:?} is mapped twice"));
            }
        }
        Ok(TestResolver { map })
    }
}

#[cfg(feature = "test-harness")]
#[async_trait]
impl Resolver for TestResolver {
    async fn resolve(&self, host: &str, _port: u16) -> io::Result<Vec<SocketAddr>> {
        match self.map.get(host.strip_suffix('.').unwrap_or(host)) {
            Some(addr) => Ok(vec![*addr]),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "the name is not mapped")),
        }
    }

    fn honours_answer_port(&self) -> bool {
        true
    }

    fn skips_address_policy(&self, host: &str) -> bool {
        self.map.contains_key(host.strip_suffix('.').unwrap_or(host))
    }
}

/// Decides whether the connector may connect to an address.
pub trait AddressPolicy: Send + Sync {
    /// `private_allow` holds the private ranges of a credential route; it is empty for an egress
    /// domain.
    fn check(&self, ip: IpAddr, private_allow: &[IpNet]) -> Result<(), AddressDenial>;
}

/// The production policy: the allow rule of `paigasus-egress-core` with the operator deny list.
#[derive(Debug, Clone, Default)]
pub struct IanaAddressPolicy {
    pub deny: Vec<IpNet>,
}

impl AddressPolicy for IanaAddressPolicy {
    fn check(&self, ip: IpAddr, private_allow: &[IpNet]) -> Result<(), AddressDenial> {
        check_address(ip, &self.deny, private_allow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn net(s: &str) -> IpNet {
        s.parse().unwrap()
    }

    #[cfg(feature = "test-harness")]
    mod harness {
        use super::*;

        #[test]
        fn parse_reads_the_map() {
            let r = TestResolver::parse("api.test=127.0.0.1:8443,b.test=[::1]:9").unwrap();
            assert_eq!(r.map.len(), 2);
            assert_eq!(r.map["api.test"], "127.0.0.1:8443".parse().unwrap());
            assert_eq!(r.map["b.test"], "[::1]:9".parse().unwrap());
            assert!(r.honours_answer_port());
        }

        #[test]
        fn parse_refuses_a_bad_entry_and_a_repeat() {
            for bad in [
                "",
                "api.test",
                "api.test=",
                "api.test=127.0.0.1",
                "=127.0.0.1:1",
                "api.test=nope:1",
                "a=127.0.0.1:1,a=127.0.0.1:2",
                "a=127.0.0.1:1,",
            ] {
                assert!(TestResolver::parse(bad).is_err(), "{bad:?} must be refused");
            }
        }

        #[tokio::test]
        async fn an_unmapped_name_is_nxdomain() {
            let r = TestResolver::parse("api.test=127.0.0.1:8443").unwrap();
            assert_eq!(r.resolve("api.test", 443).await.unwrap(), vec!["127.0.0.1:8443".parse::<SocketAddr>().unwrap()]);
            assert_eq!(r.resolve("api.test.", 443).await.unwrap().len(), 1, "the absolute form maps too");
            let err = r.resolve("example.com", 443).await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::NotFound);
            assert!(r.resolve("localhost", 443).await.is_err(), "no fallback to the system resolver");
        }

        #[test]
        fn a_mapped_name_skips_the_policy_and_another_does_not() {
            let r = TestResolver::parse("api.test=127.0.0.1:8443").unwrap();
            assert!(r.skips_address_policy("api.test"));
            assert!(!r.skips_address_policy("other.test"));
        }
    }

    #[test]
    fn the_system_resolver_asks_for_the_absolute_name() {
        assert_eq!(absolute_name("api.test"), "api.test.");
        assert_eq!(absolute_name("api.test."), "api.test.", "never two dots");
    }

    #[test]
    fn the_iana_policy_uses_the_private_ranges_it_is_given() {
        let policy = IanaAddressPolicy::default();
        assert_eq!(policy.check(ip("10.1.2.3"), &[]), Err(AddressDenial::NotGlobal));
        assert_eq!(policy.check(ip("10.1.2.3"), &[net("10.0.0.0/8")]), Ok(()));
        assert_eq!(policy.check(ip("8.8.8.8"), &[]), Ok(()));
    }

    #[test]
    fn the_iana_policy_applies_the_operator_deny_list() {
        let policy = IanaAddressPolicy { deny: vec![net("8.8.8.0/24")] };
        assert_eq!(policy.check(ip("8.8.8.8"), &[]), Err(AddressDenial::OperatorDeny));
        assert_eq!(policy.check(ip("8.8.4.4"), &[]), Ok(()));
    }

    #[test]
    fn the_iana_policy_refuses_metadata_and_loopback_inside_the_private_ranges() {
        let policy = IanaAddressPolicy::default();
        let all = [net("0.0.0.0/0"), net("::/0")];
        assert_eq!(policy.check(ip("169.254.169.254"), &all), Err(AddressDenial::Metadata));
        assert_eq!(policy.check(ip("127.0.0.1"), &all), Err(AddressDenial::Loopback));
        assert_eq!(policy.check(ip("::ffff:10.0.0.1"), &all), Err(AddressDenial::Transition));
    }
}
