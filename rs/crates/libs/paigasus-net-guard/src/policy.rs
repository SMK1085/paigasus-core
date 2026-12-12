// SPDX-License-Identifier: Apache-2.0

//! Which addresses an outbound connection may reach.

use std::net::IpAddr;

use crate::address::{canonical, is_global};
use crate::cidr::Cidr;

/// The address policy of one client. A denied address or an address in a `denied_nets` block always
/// loses. Every other address needs a reason: `allow_global` (the address passes [`is_global`]) or
/// an `allowed` block.
/// A deny block matches through [`Cidr::contains`], which fails closed. An allow block matches
/// through [`Cidr::admits`], so an IPv4 allow block never admits an IPv4-compatible IPv6 address.
#[derive(Debug, Clone, Default)]
pub struct AddressPolicy {
    pub allow_global: bool,
    pub allowed: Vec<Cidr>,
    pub denied: Vec<IpAddr>,
    /// Blocks that always lose, like `denied`. For example the whole loopback range when a
    /// dependency listens on loopback: a process bound to `0.0.0.0` answers on every loopback address.
    pub denied_nets: Vec<Cidr>,
}

impl AddressPolicy {
    /// The policy that permits only global addresses.
    #[must_use]
    pub fn global() -> Self {
        AddressPolicy {
            allow_global: true,
            allowed: Vec::new(),
            denied: Vec::new(),
            denied_nets: Vec::new(),
        }
    }

    /// True when the connection may use the address.
    #[must_use]
    pub fn permits(&self, ip: IpAddr) -> bool {
        let canon = canonical(ip);
        !self.denied.iter().any(|d| canonical(*d) == canon) && !self.denied_nets.iter().any(|c| c.contains(ip)) && ((self.allow_global && is_global(ip)) || self.allowed.iter().any(|c| c.admits(ip)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_denied_ip_wins_over_an_allowed_cidr() {
        let p = AddressPolicy {
            allow_global: true,
            allowed: vec!["10.0.0.0/8".parse().unwrap()],
            denied: vec!["10.0.0.7".parse().unwrap()],
            denied_nets: vec![],
        };
        assert!(p.permits("10.0.0.6".parse().unwrap()) && !p.permits("10.0.0.7".parse().unwrap()) && !p.permits("::ffff:10.0.0.7".parse().unwrap()));
    }

    #[test]
    fn a_denied_net_wins_over_an_allowed_cidr_and_over_global() {
        let p = AddressPolicy {
            allow_global: true,
            allowed: vec!["127.0.0.0/8".parse().unwrap(), "::1/128".parse().unwrap()],
            denied: vec![],
            denied_nets: vec!["127.0.0.0/8".parse().unwrap(), "::1/128".parse().unwrap(), "93.184.215.0/24".parse().unwrap()],
        };
        for ip in ["127.0.0.1", "127.0.0.2", "127.255.255.254", "::1", "::ffff:127.0.0.2", "93.184.215.14"] {
            assert!(!p.permits(ip.parse().unwrap()), "{ip}");
        }
        assert!(p.permits("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn an_ipv4_allow_block_does_not_admit_an_ipv4_compatible_ipv6_target() {
        // `::1` is IPv6 loopback. Its IPv4-compatible reading `0.0.0.1` must not let an IPv4
        // block admit it.
        for block in ["0.0.0.1/32", "0.0.0.0/8", "0.0.0.0/0"] {
            let p = AddressPolicy {
                allowed: vec![block.parse().unwrap()],
                ..AddressPolicy::default()
            };
            for ip in ["::1", "::a00:1"] {
                assert!(!p.permits(ip.parse().unwrap()), "{block} admitted {ip}");
            }
        }
        // A mapped address reaches the IPv4 host, so the IPv4 block still admits it.
        let p = AddressPolicy {
            allowed: vec!["10.0.0.0/8".parse().unwrap()],
            ..AddressPolicy::default()
        };
        assert!(p.permits("::ffff:10.0.0.1".parse().unwrap()) && p.permits("10.0.0.1".parse().unwrap()));
        // An IPv6 block still admits the address as written.
        let p = AddressPolicy {
            allowed: vec!["::1/128".parse().unwrap()],
            ..AddressPolicy::default()
        };
        assert!(p.permits("::1".parse().unwrap()) && !p.permits("0.0.0.1".parse().unwrap()));
    }

    #[test]
    fn an_ipv4_deny_block_still_refuses_the_mapped_and_compatible_forms() {
        let p = AddressPolicy {
            allowed: vec!["::/0".parse().unwrap(), "0.0.0.0/0".parse().unwrap()],
            denied_nets: vec!["10.0.0.0/8".parse().unwrap()],
            ..AddressPolicy::default()
        };
        for ip in ["10.0.0.1", "::ffff:10.0.0.1", "::a00:1"] {
            assert!(!p.permits(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn the_default_policy_permits_nothing_and_global_permits_only_global() {
        assert!(!AddressPolicy::default().permits("8.8.8.8".parse().unwrap()));
        let g = AddressPolicy::global();
        assert!(g.permits("8.8.8.8".parse().unwrap()) && !g.permits("10.0.0.1".parse().unwrap()));
    }
}
