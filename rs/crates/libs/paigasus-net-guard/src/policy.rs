// SPDX-License-Identifier: Apache-2.0

//! Which addresses an outbound connection may reach.

use std::net::IpAddr;

use crate::address::{canonical, is_global};
use crate::cidr::Cidr;

/// The address policy of one client. A denied address always loses. Every other address needs a
/// reason: `allow_global` (the address passes [`is_global`]) or an `allowed` block.
#[derive(Debug, Clone, Default)]
pub struct AddressPolicy {
    pub allow_global: bool,
    pub allowed: Vec<Cidr>,
    pub denied: Vec<IpAddr>,
}

impl AddressPolicy {
    /// The policy that permits only global addresses.
    #[must_use]
    pub fn global() -> Self {
        AddressPolicy {
            allow_global: true,
            allowed: Vec::new(),
            denied: Vec::new(),
        }
    }

    /// True when the connection may use the address.
    #[must_use]
    pub fn permits(&self, ip: IpAddr) -> bool {
        let canon = canonical(ip);
        !self.denied.iter().any(|d| canonical(*d) == canon) && ((self.allow_global && is_global(ip)) || self.allowed.iter().any(|c| c.contains(ip)))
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
        };
        assert!(p.permits("10.0.0.6".parse().unwrap()) && !p.permits("10.0.0.7".parse().unwrap()) && !p.permits("::ffff:10.0.0.7".parse().unwrap()));
    }

    #[test]
    fn the_default_policy_permits_nothing_and_global_permits_only_global() {
        assert!(!AddressPolicy::default().permits("8.8.8.8".parse().unwrap()));
        let g = AddressPolicy::global();
        assert!(g.permits("8.8.8.8".parse().unwrap()) && !g.permits("10.0.0.1".parse().unwrap()));
    }
}
