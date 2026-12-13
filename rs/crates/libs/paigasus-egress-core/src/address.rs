// SPDX-License-Identifier: Apache-2.0

//! The address allow rule of the egress proxy (spec §8.3).
//!
//! `check_address` decides whether the proxy may connect to a resolved address. The order is fixed:
//! metadata list, operator deny list, loopback, transition forms, globally reachable, private allow.
//!
//! The registry tables hold the IANA special-purpose address registries:
//! - IPv4: <https://www.iana.org/assignments/iana-ipv4-special-registry/iana-ipv4-special-registry.xhtml>
//! - IPv6: <https://www.iana.org/assignments/iana-ipv6-special-registry/iana-ipv6-special-registry.xhtml>
//!
//! Retrieved (CSV) on 2026-12-12. Each row holds the block, the "Globally Reachable" value, and the
//! RFC. A row where IANA gives no value or `N/A` (`192.88.99.0/24`, `2001:10::/28`, `2001::/32`,
//! `2002::/16`) is coded `false`: the proxy treats it as not globally reachable. The IPv6 rule is
//! also stricter than the registry: an address outside `2000::/3` is never global, so
//! `64:ff9b::/96` is `true` in the table and still refused by `is_global_unicast`.
//! Multicast (`224.0.0.0/4`, `ff00::/8`) and `240.0.0.0/4` are not global either.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;

use ipnet::IpNet;

/// One registry row: block, "globally reachable", RFC.
type Row = (&'static str, bool, &'static str);

/// IANA IPv4 special-purpose address registry. Longest prefix wins. No match means global.
const IPV4_SPECIAL: &[Row] = &[
    ("0.0.0.0/8", false, "RFC 791"),
    ("0.0.0.0/32", false, "RFC 1122"),
    ("10.0.0.0/8", false, "RFC 1918"),
    ("100.64.0.0/10", false, "RFC 6598"),
    ("127.0.0.0/8", false, "RFC 1122"),
    ("169.254.0.0/16", false, "RFC 3927"),
    ("172.16.0.0/12", false, "RFC 1918"),
    ("192.0.0.0/24", false, "RFC 6890"),
    ("192.0.0.0/29", false, "RFC 7335"),
    ("192.0.0.8/32", false, "RFC 7600"),
    ("192.0.0.9/32", true, "RFC 7723"),
    ("192.0.0.10/32", true, "RFC 8155"),
    ("192.0.0.170/32", false, "RFC 8880"),
    ("192.0.0.171/32", false, "RFC 8880"),
    ("192.0.2.0/24", false, "RFC 5737"),
    ("192.31.196.0/24", true, "RFC 7535"),
    ("192.52.193.0/24", true, "RFC 7450"),
    ("192.88.99.0/24", false, "RFC 7526 (no registry value)"),
    ("192.88.99.2/32", false, "RFC 6751"),
    ("192.168.0.0/16", false, "RFC 1918"),
    ("192.175.48.0/24", true, "RFC 7534"),
    ("198.18.0.0/15", false, "RFC 2544"),
    ("198.51.100.0/24", false, "RFC 5737"),
    ("203.0.113.0/24", false, "RFC 5737"),
    ("224.0.0.0/4", false, "RFC 5771 (multicast)"),
    ("240.0.0.0/4", false, "RFC 1112"),
    ("255.255.255.255/32", false, "RFC 919"),
];

/// IANA IPv6 special-purpose address registry. Longest prefix wins. No match means global
/// (inside `2000::/3` only).
const IPV6_SPECIAL: &[Row] = &[
    ("::1/128", false, "RFC 4291"),
    ("::/128", false, "RFC 4291"),
    ("::ffff:0:0/96", false, "RFC 4291"),
    ("64:ff9b::/96", true, "RFC 6052"),
    ("64:ff9b:1::/48", false, "RFC 8215"),
    ("100::/64", false, "RFC 6666"),
    ("100:0:0:1::/64", false, "RFC 9780"),
    ("2001::/23", false, "RFC 2928"),
    // IANA: N/A. Coded false.
    ("2001::/32", false, "RFC 4380"),
    ("2001:1::1/128", true, "RFC 7723"),
    ("2001:1::2/128", true, "RFC 8155"),
    ("2001:1::3/128", true, "RFC 9665"),
    ("2001:2::/48", false, "RFC 5180"),
    ("2001:3::/32", true, "RFC 7450"),
    ("2001:4:112::/48", true, "RFC 7535"),
    // IANA: no value. Coded false.
    ("2001:10::/28", false, "RFC 4843"),
    ("2001:20::/28", true, "RFC 7343"),
    ("2001:30::/28", true, "RFC 9374"),
    ("2001:db8::/32", false, "RFC 3849"),
    // IANA: N/A. Coded false.
    ("2002::/16", false, "RFC 3056"),
    ("2620:4f:8000::/48", true, "RFC 7534"),
    ("3fff::/20", false, "RFC 9637"),
    ("5f00::/16", false, "RFC 9602"),
    ("fc00::/7", false, "RFC 4193"),
    ("fe80::/10", false, "RFC 4291"),
    ("ff00::/8", false, "RFC 4291 (multicast)"),
];

/// Cloud metadata addresses. Refused first, even inside `private_allow`.
pub const METADATA_NETS: [&str; 5] = ["169.254.0.0/16", "100.100.100.200/32", "168.63.129.16/32", "fd00:ec2::254/128", "192.0.0.192/32"];

/// Transition forms. The proxy refuses them and never unwraps them.
pub const REFUSED_TRANSITION_NETS: [&str; 7] = ["::ffff:0:0/96", "::ffff:0:0:0/96", "::/96", "64:ff9b::/96", "64:ff9b:1::/48", "2002::/16", "2001::/32"];

/// Why the proxy refuses an address. The text never holds the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressDenial {
    #[error("address is on the metadata list")]
    Metadata,
    #[error("address is on the operator deny list")]
    OperatorDeny,
    #[error("address is a transition form")]
    Transition,
    #[error("address is a loopback address")]
    Loopback,
    #[error("address is not globally reachable")]
    NotGlobal,
}

fn parse_table(rows: &[Row]) -> Vec<(IpNet, bool)> {
    rows.iter()
        .map(|(net, reachable, _)| (net.parse().expect("registry table row is a valid network"), *reachable))
        .collect()
}

fn parse_nets(nets: &[&str]) -> Vec<IpNet> {
    nets.iter().map(|n| n.parse().expect("constant network is valid")).collect()
}

static V4_TABLE: LazyLock<Vec<(IpNet, bool)>> = LazyLock::new(|| parse_table(IPV4_SPECIAL));
static V6_TABLE: LazyLock<Vec<(IpNet, bool)>> = LazyLock::new(|| parse_table(IPV6_SPECIAL));
static METADATA: LazyLock<Vec<IpNet>> = LazyLock::new(|| parse_nets(&METADATA_NETS));
static TRANSITION: LazyLock<Vec<IpNet>> = LazyLock::new(|| parse_nets(&REFUSED_TRANSITION_NETS));
static GLOBAL_UNICAST_V6: LazyLock<IpNet> = LazyLock::new(|| "2000::/3".parse().expect("valid network"));

/// Longest-prefix match. `None` when no row contains the address.
fn lookup(table: &[(IpNet, bool)], ip: IpAddr) -> Option<bool> {
    table
        .iter()
        .filter(|(net, _)| net.contains(&ip))
        .max_by_key(|(net, _)| net.prefix_len())
        .map(|(_, reachable)| *reachable)
}

/// True when the address is globally reachable unicast by the IANA registries.
pub fn is_global_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(_) => lookup(&V4_TABLE, ip).unwrap_or(true),
        IpAddr::V6(_) => {
            if !GLOBAL_UNICAST_V6.contains(&ip) {
                return false;
            }
            lookup(&V6_TABLE, ip).unwrap_or(true)
        }
    }
}

fn is_loopback_form(ip: IpAddr) -> bool {
    ip.is_loopback() || ip.is_unspecified()
}

/// Decide whether the proxy may connect to `ip`.
///
/// Order: metadata, operator deny, loopback (`::1` is inside `::/96`, so it comes before the
/// transition check), transition, globally reachable, `private_allow`.
pub fn check_address(ip: IpAddr, deny: &[IpNet], private_allow: &[IpNet]) -> Result<(), AddressDenial> {
    if METADATA.iter().any(|n| n.contains(&ip)) {
        return Err(AddressDenial::Metadata);
    }
    if deny.iter().any(|n| n.contains(&ip)) {
        return Err(AddressDenial::OperatorDeny);
    }
    if is_loopback_form(ip) {
        return Err(AddressDenial::Loopback);
    }
    if TRANSITION.iter().any(|n| n.contains(&ip)) {
        return Err(AddressDenial::Transition);
    }
    if is_global_unicast(ip) {
        return Ok(());
    }
    if private_allow.iter().any(|n| n.contains(&ip)) {
        return Ok(());
    }
    Err(AddressDenial::NotGlobal)
}

/// Keep a sealed range only when one operator range contains it. Drop any range that holds a
/// loopback address.
pub fn intersect_private(sealed: &[IpNet], operator: &[IpNet]) -> Vec<IpNet> {
    let loopback_v4 = IpNet::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 0)), 8).expect("valid network");
    let loopback_v6 = IpNet::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 128).expect("valid network");
    sealed
        .iter()
        .filter(|s| operator.iter().any(|o| o.contains(*s)))
        .filter(|s| {
            let loopback = if s.addr().is_ipv4() { &loopback_v4 } else { &loopback_v6 };
            !(s.contains(loopback) || loopback.contains(*s))
        })
        .copied()
        .collect()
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
    fn every_ipv4_registry_entry_has_its_reachability() {
        for (block, reachable, rfc) in IPV4_SPECIAL {
            let first = block.parse::<IpNet>().unwrap().network();
            assert_eq!(is_global_unicast(first), *reachable, "{block} ({rfc})");
        }
    }

    #[test]
    fn every_ipv6_registry_entry_has_its_reachability() {
        let global = net("2000::/3");
        for (block, reachable, rfc) in IPV6_SPECIAL {
            let first = block.parse::<IpNet>().unwrap().network();
            let expected = *reachable && global.contains(&first);
            assert_eq!(is_global_unicast(first), expected, "{block} ({rfc})");
        }
    }

    #[test]
    fn ordinary_public_addresses_are_global() {
        for a in ["1.1.1.1", "8.8.8.8", "2606:4700::1111"] {
            assert!(is_global_unicast(ip(a)), "{a}");
            assert_eq!(check_address(ip(a), &[], &[]), Ok(()), "{a}");
        }
    }

    #[test]
    fn transition_forms_are_refused_not_unwrapped() {
        for a in ["::ffff:1.1.1.1", "::ffff:0:1.1.1.1", "::1.1.1.1", "64:ff9b::101:101", "64:ff9b:1::1", "2002:101:101::1", "2001:0:1::1"] {
            assert_eq!(check_address(ip(a), &[], &[]), Err(AddressDenial::Transition), "{a}");
        }
    }

    #[test]
    fn transition_forms_are_refused_even_inside_private_allow() {
        let allow = [net("::/0")];
        for a in ["::ffff:1.1.1.1", "::ffff:0:1.1.1.1", "::1.1.1.1", "64:ff9b::101:101", "64:ff9b:1::1", "2002:101:101::1", "2001:0:1::1"] {
            assert_eq!(check_address(ip(a), &[], &allow), Err(AddressDenial::Transition), "{a}");
        }
    }

    #[test]
    fn private_ranges_are_not_global_each_on_their_own() {
        for a in ["100.64.0.1", "172.16.0.1", "192.168.0.1", "fc00::1", "fe80::1"] {
            assert_eq!(check_address(ip(a), &[], &[]), Err(AddressDenial::NotGlobal), "{a}");
        }
    }

    #[test]
    fn the_metadata_list_is_refused_even_inside_private_allow() {
        let allow = [net("0.0.0.0/0"), net("::/0")];
        for a in ["169.254.169.254", "169.254.0.1", "100.100.100.200", "168.63.129.16", "fd00:ec2::254", "192.0.0.192"] {
            assert_eq!(check_address(ip(a), &[], &allow), Err(AddressDenial::Metadata), "{a}");
        }
    }

    #[test]
    fn operator_deny_wins_over_a_global_address() {
        assert_eq!(check_address(ip("1.1.1.1"), &[net("1.1.1.0/24")], &[]), Err(AddressDenial::OperatorDeny));
    }

    #[test]
    fn loopback_is_never_allowed() {
        let allow = [net("127.0.0.0/8"), net("::1/128"), net("0.0.0.0/8"), net("::/128")];
        for a in ["127.0.0.1", "::1", "0.0.0.0", "::"] {
            assert_eq!(check_address(ip(a), &[], &allow), Err(AddressDenial::Loopback), "{a}");
        }
    }

    #[test]
    fn a_private_address_needs_private_allow() {
        assert_eq!(check_address(ip("10.1.2.3"), &[], &[]), Err(AddressDenial::NotGlobal));
        assert_eq!(check_address(ip("10.1.2.3"), &[], &[net("10.0.0.0/8")]), Ok(()));
    }

    #[test]
    fn intersect_private_keeps_only_contained_ranges() {
        let sealed = [net("10.1.0.0/16"), net("192.168.0.0/16"), net("127.0.0.0/8")];
        let operator = [net("10.0.0.0/8"), net("127.0.0.0/8")];
        assert_eq!(intersect_private(&sealed, &operator), vec![net("10.1.0.0/16")]);
        assert!(intersect_private(&sealed, &[]).is_empty());
    }

    #[test]
    fn intersect_private_drops_a_range_that_holds_loopback() {
        let all = [net("0.0.0.0/0"), net("::/0")];
        assert!(intersect_private(&all, &all).is_empty());
    }
}
