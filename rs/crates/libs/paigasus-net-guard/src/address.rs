// SPDX-License-Identifier: Apache-2.0

//! The shared outbound address rules: which IP addresses an outbound connection may reach, and
//! how a target shows in logs. The agent host uses them for webhooks, and the gateway uses them
//! for MCP servers.
//!
//! The deny lists follow the IANA IPv4 and IPv6 special-purpose address
//! registries. An entry is denied when its "Globally Reachable" value is not
//! `True`. Where this file denies more than IANA, a comment says so.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Convert an IPv4-mapped (`::ffff:a.b.c.d`) or IPv4-compatible (`::a.b.c.d`)
/// IPv6 address to the IPv4 address. Every other address stays as it is.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return IpAddr::V4(v4);
            }
            let bits = u128::from(v6);
            if bits >> 32 == 0 {
                return IpAddr::V4(Ipv4Addr::from(bits as u32));
            }
            IpAddr::V6(v6)
        }
        v4 => v4,
    }
}

/// `(network, prefix length)` of each denied IPv4 block.
const DENIED_V4: &[(Ipv4Addr, u32)] = &[
    (Ipv4Addr::new(0, 0, 0, 0), 8),       // "this network"
    (Ipv4Addr::new(10, 0, 0, 0), 8),      // private use
    (Ipv4Addr::new(100, 64, 0, 0), 10),   // shared address space
    (Ipv4Addr::new(127, 0, 0, 0), 8),     // loopback
    (Ipv4Addr::new(169, 254, 0, 0), 16),  // link local
    (Ipv4Addr::new(172, 16, 0, 0), 12),   // private use
    (Ipv4Addr::new(192, 0, 0, 0), 24),    // IETF protocol assignments, whole
    (Ipv4Addr::new(192, 0, 2, 0), 24),    // documentation
    (Ipv4Addr::new(192, 88, 99, 0), 24),  // deprecated 6to4 relay anycast
    (Ipv4Addr::new(192, 168, 0, 0), 16),  // private use
    (Ipv4Addr::new(198, 18, 0, 0), 15),   // benchmarking
    (Ipv4Addr::new(198, 51, 100, 0), 24), // documentation
    (Ipv4Addr::new(203, 0, 113, 0), 24),  // documentation
    (Ipv4Addr::new(224, 0, 0, 0), 4),     // multicast
    (Ipv4Addr::new(240, 0, 0, 0), 4),     // reserved, with 255.255.255.255
];

/// `(network, prefix length)` of each denied IPv6 block.
const DENIED_V6: &[(Ipv6Addr, u32)] = &[
    (Ipv6Addr::UNSPECIFIED, 128),                        // unspecified
    (Ipv6Addr::LOCALHOST, 128),                          // loopback
    (Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0, 0), 96), // NAT64 (IANA: reachable; denied here)
    (Ipv6Addr::new(0x64, 0xff9b, 1, 0, 0, 0, 0, 0), 48), // local-use NAT64 (stricter than IANA; fail closed)
    (Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0), 63),     // discard only and dummy prefix (RFC 9780)
    // IETF protocol assignments, whole. Stricter than IANA (fail closed): it also
    // covers Teredo, benchmarking, deprecated ORCHID and ORCHIDv2, and the entries
    // of the registry that IANA marks globally reachable.
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23),
    (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0), 32), // documentation
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),     // 6to4
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),     // documentation (2024)
    (Ipv6Addr::new(0x5f00, 0, 0, 0, 0, 0, 0, 0), 16),     // SRv6 SIDs
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),      // unique local
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),     // link local
    (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10),     // deprecated site local
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),      // multicast
];

fn in_v4(ip: Ipv4Addr, net: Ipv4Addr, prefix: u32) -> bool {
    let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
    u32::from(ip) & mask == u32::from(net) & mask
}

fn in_v6(ip: Ipv6Addr, net: Ipv6Addr, prefix: u32) -> bool {
    let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(0);
    u128::from(ip) & mask == u128::from(net) & mask
}

/// True when an outbound connection may connect to the address. The address is made
/// canonical first, so a mapped or compatible form gets the IPv4 rules.
pub fn is_global(ip: IpAddr) -> bool {
    match canonical(ip) {
        IpAddr::V4(v4) => !DENIED_V4.iter().any(|&(net, p)| in_v4(v4, net, p)),
        IpAddr::V6(v6) => !DENIED_V6.iter().any(|&(net, p)| in_v6(v6, net, p)),
    }
}

/// The IP address of a URL host, when the host is an IP literal. The WHATWG parser of `url` reads
/// every IPv4 form (`2130706433`, `0x7f.1`) as the plain address, so the result is the address the
/// connection would use. A domain name gives `None`.
#[cfg(feature = "resolver")]
pub fn literal_ip(url: &reqwest::Url) -> Option<IpAddr> {
    // The parser has already turned every `Host::Ipv4` and `Host::Ipv6` into its canonical text.
    // `host_str` brackets an IPv6 address.
    let host = url.host_str()?;
    host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host).parse().ok()
}

/// A target URL for logs: scheme and host only. No userinfo, path, query
/// or fragment. An unparsable target gives a fixed marker.
pub fn redact_url(target: &str) -> String {
    let Some((scheme, rest)) = target.split_once("://") else {
        return "<unparsable>".to_string();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    format!("{scheme}://{host}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_special_purpose_table() {
        let denied = [
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.8",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "::",
            "::1",
            "fc00::1",
            "fdff::1",
            "fe80::1",
            "ff02::1",
            "64:ff9b::808:808",
            "2002::1",
            "2001::1",
            "2001:db8::1",
            "::ffff:10.0.0.1",
            "::ffff:127.0.0.1",
            "::10.0.0.1",
            "100::1",
            "100:0:0:1::1",
            "2001:5::1",
            "192.88.99.1",
            "64:ff9b:1::1",
            "fec0::1",
            "100.64.0.0",
            "2001:2::1",
            "2001:10::1",
            "2001:20::1",
            "3fff::1",
            "3fff:fff::1",
            "5f00::1",
        ];
        let allowed = [
            "8.8.8.8",
            "1.1.1.1",
            "100.128.0.1",
            "172.32.0.1",
            "198.20.0.1",
            "2606:4700:4700::1111",
            "2a00:1450:4001::1",
            "::ffff:8.8.8.8",
            "3fff:1000::1",
            "5f01::1",
        ];
        for s in denied {
            assert!(!is_global(s.parse().unwrap()), "{s} must be denied");
        }
        for s in allowed {
            assert!(is_global(s.parse().unwrap()), "{s} must be allowed");
        }
    }

    #[test]
    fn mapped_and_compatible_forms_become_ipv4() {
        assert_eq!(canonical("::ffff:1.2.3.4".parse().unwrap()), "1.2.3.4".parse::<IpAddr>().unwrap());
        assert_eq!(canonical("::1.2.3.4".parse().unwrap()), "1.2.3.4".parse::<IpAddr>().unwrap());
        assert_eq!(canonical("2606::1".parse().unwrap()), "2606::1".parse::<IpAddr>().unwrap());
    }

    #[cfg(feature = "resolver")]
    #[test]
    fn literal_ip_canonicalises_legacy_forms() {
        for (u, ip) in [
            ("http://2130706433/", "127.0.0.1"),
            ("http://0x7f.1/", "127.0.0.1"),
            ("http://[::ffff:127.0.0.1]/", "::ffff:7f00:1"),
            ("http://10.0.0.5/", "10.0.0.5"),
        ] {
            assert_eq!(literal_ip(&u.parse().unwrap()), Some(ip.parse().unwrap()), "{u}");
        }
        assert_eq!(literal_ip(&"https://mcp.example.com/".parse().unwrap()), None);
    }

    #[test]
    fn redact_url_keeps_scheme_and_host_only() {
        assert_eq!(redact_url("https://user:pw@hooks.example.com:8443/a/b?t=1#f"), "https://hooks.example.com:8443");
        assert_eq!(redact_url("not a url"), "<unparsable>");
    }
}
