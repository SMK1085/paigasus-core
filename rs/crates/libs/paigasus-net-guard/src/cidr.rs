// SPDX-License-Identifier: Apache-2.0

//! A CIDR block, as an operator writes it in a config file.

use std::net::IpAddr;
use std::str::FromStr;

use crate::address::canonical;

/// An address block such as `10.20.0.0/16` or `::1/128`. The host bits are zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    prefix: u8,
}

/// The reason a CIDR text did not parse. The text names no input.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CidrParseError {
    #[error("a CIDR block is `address/prefix`")]
    Shape,
    #[error("the address of a CIDR block does not parse")]
    Address,
    #[error("the prefix length is not valid for the address family")]
    Prefix,
    #[error("a host bit of the CIDR block is set")]
    HostBits,
    #[error("an IPv4-mapped IPv6 block never matches; write the IPv4 block")]
    Mapped,
}

fn is_mapped(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some())
}

fn mask(bits: u128, width: u32, prefix: u32) -> u128 {
    let shift = width - prefix;
    if shift >= 128 { 0 } else { bits & (u128::MAX << shift) }
}

fn as_bits(ip: IpAddr) -> (u128, u32) {
    match ip {
        IpAddr::V4(v4) => (u128::from(u32::from(v4)), 32),
        IpAddr::V6(v6) => (u128::from(v6), 128),
    }
}

impl FromStr for Cidr {
    type Err = CidrParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (addr, prefix) = s.split_once('/').ok_or(CidrParseError::Shape)?;
        let net: IpAddr = addr.parse().map_err(|_| CidrParseError::Address)?;
        let prefix: u8 = prefix.parse().map_err(|_| CidrParseError::Prefix)?;
        let (bits, width) = as_bits(net);
        if u32::from(prefix) > width {
            return Err(CidrParseError::Prefix);
        }
        if mask(bits, width, u32::from(prefix)) != bits {
            return Err(CidrParseError::HostBits);
        }
        // `contains` judges a mapped address by its IPv4 form only, so a block inside
        // `::ffff:0:0/96` can never match. Refuse it, so that the config is not a silent no-op.
        if prefix >= 96 && is_mapped(net) {
            return Err(CidrParseError::Mapped);
        }
        Ok(Cidr { net, prefix })
    }
}

impl Cidr {
    /// True when the address is in the block. The canonical form of the address is tested, so a
    /// mapped IPv6 form matches an IPv4 block. The address as written is tested too, because the
    /// canonical form of `::1` is the IPv4 address `0.0.0.1`, and `::1/128` must still match it.
    /// An IPv4-mapped address (`::ffff:0:0/96`) is judged by its IPv4 form only, so `::/0` does
    /// not allow `::ffff:127.0.0.1`.
    ///
    /// This is the deny-side test: it fails closed, so an IPv4 block also matches the
    /// IPv4-compatible form (`::a.b.c.d`). Use [`Cidr::admits`] for an allow block.
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        self.contains_exact(canonical(ip)) || (!is_mapped(ip) && self.contains_exact(ip))
    }

    /// True when an allow block admits the address. An IPv4-mapped address reaches the IPv4
    /// host, so it is judged by its IPv4 form only. Every other address is judged as written.
    /// So an IPv4 block never admits an IPv4-compatible IPv6 address: `0.0.0.1/32` does not
    /// admit `::1`, which is IPv6 loopback.
    #[must_use]
    pub fn admits(&self, ip: IpAddr) -> bool {
        if is_mapped(ip) { self.contains_exact(canonical(ip)) } else { self.contains_exact(ip) }
    }

    fn contains_exact(&self, ip: IpAddr) -> bool {
        if ip.is_ipv4() != self.net.is_ipv4() {
            return false;
        }
        let (bits, width) = as_bits(ip);
        let (net, _) = as_bits(self.net);
        mask(bits, width, u32::from(self.prefix)) == net
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidr_parse_and_contains() {
        let c: Cidr = "10.20.0.0/16".parse().unwrap();
        assert!(c.contains("10.20.3.4".parse().unwrap()) && !c.contains("10.21.0.1".parse().unwrap()));
        assert!(c.contains("::ffff:10.20.0.9".parse().unwrap())); // canonical first
        assert!(c.admits("10.20.3.4".parse().unwrap()) && c.admits("::ffff:10.20.0.9".parse().unwrap()));
        assert!(c.contains("::a14:9".parse().unwrap()) && !c.admits("::a14:9".parse().unwrap())); // compatible
        assert!("10.20.0.1/16".parse::<Cidr>().is_err() && "10.0.0.0/33".parse::<Cidr>().is_err());
    }

    #[test]
    fn edge_prefixes_and_families() {
        let all4: Cidr = "0.0.0.0/0".parse().unwrap();
        let all6: Cidr = "::/0".parse().unwrap();
        assert!(all4.contains("8.8.8.8".parse().unwrap()) && !all4.contains("2606::1".parse().unwrap()));
        assert!(all6.contains("2606::1".parse().unwrap()) && !all6.contains("8.8.8.8".parse().unwrap()));
        let lo: Cidr = "::1/128".parse().unwrap();
        assert!(lo.contains("::1".parse().unwrap()) && !lo.contains("::2".parse().unwrap()));
        assert!(!all6.contains("::ffff:127.0.0.1".parse().unwrap()) && !all6.contains("::ffff:169.254.169.254".parse().unwrap()));
        assert!(lo.contains("::1".parse().unwrap()) && lo.admits("::1".parse().unwrap()));
        for v4 in ["0.0.0.1/32", "0.0.0.0/8", "0.0.0.0/0"] {
            let c: Cidr = v4.parse().unwrap();
            assert!(c.contains("::1".parse().unwrap()) && !c.admits("::1".parse().unwrap()), "{v4}");
        }
        assert!(!all6.admits("::ffff:127.0.0.1".parse().unwrap()));
        assert!("127.0.0.0/8".parse::<Cidr>().unwrap().contains("::ffff:127.0.0.1".parse().unwrap()));
        assert!("::1/129".parse::<Cidr>().is_err());
        assert!("10.0.0.0".parse::<Cidr>().is_err());
        assert!("nope/8".parse::<Cidr>().is_err());
    }

    #[test]
    fn a_mapped_ipv6_block_is_refused_because_it_can_never_match() {
        for bad in ["::ffff:10.0.0.0/104", "::ffff:0:0/96", "::ffff:127.0.0.1/128"] {
            assert_eq!(bad.parse::<Cidr>(), Err(CidrParseError::Mapped), "{bad}");
        }
        // A wider IPv6 block that holds the mapped range is still a valid block.
        assert!("::/0".parse::<Cidr>().is_ok() && "::/64".parse::<Cidr>().is_ok());
    }
}
