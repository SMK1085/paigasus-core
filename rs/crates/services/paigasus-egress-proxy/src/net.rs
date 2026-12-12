// SPDX-License-Identifier: Apache-2.0

//! The two ports of the upstream connector (spec §8.3): the name resolver and the address policy.
//! A test injects both; there is no config switch.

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
