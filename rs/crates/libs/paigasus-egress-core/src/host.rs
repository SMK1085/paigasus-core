// SPDX-License-Identifier: Apache-2.0

//! Host patterns for credential scoping and egress allow lists.

use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::psl;

/// Why a host pattern is refused. The messages never hold the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("host is empty")]
    Empty,
    #[error("host must be lower case")]
    NotLowerCase,
    #[error("host must not end with a dot")]
    TrailingDot,
    #[error("host has an invalid label")]
    InvalidLabel,
    #[error("host must not be an IP literal")]
    IpLiteral,
    #[error("a wildcard host is not allowed here")]
    WildcardNotAllowed,
    #[error("a wildcard must be exactly one leading label")]
    WildcardNotSingleLabel,
    #[error("the wildcard base is a public suffix")]
    PublicSuffixBase,
    #[error("the public suffix list has a rule below the wildcard base")]
    RuleBelowBase,
    #[error("port is not allowed")]
    PortNotAllowed,
    #[error("port is missing or invalid")]
    InvalidPort,
}

/// A host (`example.com` or `*.example.com`) and a port.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostPattern {
    host: String,
    port: u16,
}

impl HostPattern {
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn is_wildcard(&self) -> bool {
        self.host.starts_with("*.")
    }

    /// True when `host` and `port` fall under this pattern. A wildcard matches exactly one label.
    pub fn matches(&self, host: &str, port: u16) -> bool {
        if port != self.port {
            return false;
        }
        let host = host.to_ascii_lowercase();
        match self.host.strip_prefix("*.") {
            None => host == self.host,
            Some(base) => host
                .strip_suffix(base)
                .and_then(|head| head.strip_suffix('.'))
                .is_some_and(|label| !label.is_empty() && !label.contains('.')),
        }
    }
}

impl fmt::Display for HostPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

impl FromStr for HostPattern {
    type Err = HostError;

    /// Checks syntax only. The PSL and the port list are checked by [`parse_host_pattern`].
    fn from_str(s: &str) -> Result<Self, HostError> {
        let (host, port) = s.rsplit_once(':').ok_or(HostError::InvalidPort)?;
        // An IP literal such as `[::1]:443` or `::1:443` must report `IpLiteral`, not a port error.
        if host.contains('[') || host.contains(':') {
            return Err(HostError::IpLiteral);
        }
        check_syntax(host)?;
        Ok(Self {
            host: host.to_owned(),
            port: parse_port(port)?,
        })
    }
}

impl Serialize for HostPattern {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for HostPattern {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

fn parse_port(s: &str) -> Result<u16, HostError> {
    match s.parse::<u16>() {
        Ok(0) | Err(_) => Err(HostError::InvalidPort),
        Ok(port) => Ok(port),
    }
}

/// The rules for [`parse_host_pattern`].
#[derive(Debug, Clone, Copy)]
pub struct HostRules<'a> {
    pub allow_wildcard: bool,
    pub allowed_ports: &'a [u16],
}

/// Syntax checks: lower case, no trailing dot, valid labels, no IP literal, wildcard shape.
fn check_syntax(host: &str) -> Result<(), HostError> {
    if host.is_empty() {
        return Err(HostError::Empty);
    }
    if host.contains('[') || host.contains(':') || host.parse::<IpAddr>().is_ok() {
        return Err(HostError::IpLiteral);
    }
    if host.ends_with('.') {
        return Err(HostError::TrailingDot);
    }
    if host.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err(HostError::NotLowerCase);
    }
    let base = match host.strip_prefix("*.") {
        Some(base) => {
            if base.contains('*') {
                return Err(HostError::WildcardNotSingleLabel);
            }
            base
        }
        None if host.contains('*') => return Err(HostError::WildcardNotSingleLabel),
        None => host,
    };
    // An all-number last label, or `0x` and then only hex digits (none is allowed: a URL parser
    // reads `0x` as 0), is a number form of an IPv4 address (`2130706433`, `0x7f.1`). A label such
    // as `0xlab` is a name.
    let last = base.rsplit('.').next().unwrap_or_default();
    let hex_form = last.strip_prefix("0x").is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_hexdigit()));
    if !last.is_empty() && (last.bytes().all(|b| b.is_ascii_digit()) || hex_form) {
        return Err(HostError::IpLiteral);
    }
    if host.len() > 253 || host.split('.').count() < 2 {
        return Err(HostError::InvalidLabel);
    }
    if !base.split('.').all(valid_label) {
        return Err(HostError::InvalidLabel);
    }
    Ok(())
}

/// Syntax check for a concrete DNS name: the rules of a host pattern with no wildcard.
pub fn check_dns_name(host: &str) -> Result<(), HostError> {
    if host.contains('*') {
        return Err(HostError::WildcardNotAllowed);
    }
    check_syntax(host)
}

fn valid_label(label: &str) -> bool {
    (1..=63).contains(&label.len()) && !label.starts_with('-') && !label.ends_with('-') && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Parse and check a host pattern in full: syntax, wildcard policy, PSL and port list.
pub fn parse_host_pattern(host: &str, port: u16, rules: &HostRules<'_>) -> Result<HostPattern, HostError> {
    if host.contains('*') && !rules.allow_wildcard {
        return Err(HostError::WildcardNotAllowed);
    }
    check_syntax(host)?;
    if port == 0 {
        return Err(HostError::InvalidPort);
    }
    if let Some(base) = host.strip_prefix("*.") {
        if psl::is_public_suffix(base) {
            return Err(HostError::PublicSuffixBase);
        }
        if psl::has_rule_below(base) {
            return Err(HostError::RuleBelowBase);
        }
    }
    if !rules.allowed_ports.contains(&port) {
        return Err(HostError::PortNotAllowed);
    }
    Ok(HostPattern { host: host.to_owned(), port })
}

/// Parse an egress-domain entry: a wildcard is allowed and the port is 443.
pub fn parse_domain_pattern(entry: &str) -> Result<HostPattern, HostError> {
    parse_host_pattern(
        entry,
        443,
        &HostRules {
            allow_wildcard: true,
            allowed_ports: &[443],
        },
    )
}

/// True when some host and port fall under both patterns.
pub fn overlaps(a: &HostPattern, b: &HostPattern) -> bool {
    if a.port != b.port {
        return false;
    }
    match (a.is_wildcard(), b.is_wildcard()) {
        (false, false) | (true, true) => a.host == b.host,
        (true, false) => a.matches(&b.host, b.port),
        (false, true) => b.matches(&a.host, a.port),
    }
}

/// True when `limit` allows `entry`. An exact entry is equal to a limit or matched by a limit
/// wildcard. A wildcard entry needs an equal wildcard in the limit.
pub fn covered_by(entry: &HostPattern, limit: &[HostPattern]) -> bool {
    if entry.is_wildcard() {
        limit.iter().any(|l| l == entry)
    } else {
        limit.iter().any(|l| l.matches(&entry.host, entry.port))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WILD: HostRules<'static> = HostRules {
        allow_wildcard: true,
        allowed_ports: &[443],
    };
    const EXACT: HostRules<'static> = HostRules {
        allow_wildcard: false,
        allowed_ports: &[443],
    };

    fn p(s: &str) -> HostPattern {
        s.parse().unwrap()
    }

    #[test]
    fn an_exact_pattern_matches_only_its_host_and_port() {
        let x = parse_host_pattern("api.example.com", 443, &EXACT).unwrap();
        assert!(x.matches("api.example.com", 443));
        assert!(!x.matches("api.example.com", 8443));
        assert!(!x.matches("a.api.example.com", 443));
        assert!(!x.matches("example.com", 443));
    }

    #[test]
    fn a_wildcard_matches_one_label_only() {
        let x = parse_host_pattern("*.example.com", 443, &WILD).unwrap();
        assert!(x.matches("a.example.com", 443));
        assert!(!x.matches("a.b.example.com", 443));
        assert!(!x.matches("example.com", 443));
        assert!(!x.matches(".example.com", 443));
        assert!(!x.matches("aexample.com", 443));
    }

    #[test]
    fn a_wildcard_needs_allow_wildcard() {
        assert_eq!(parse_host_pattern("*.example.com", 443, &EXACT), Err(HostError::WildcardNotAllowed));
    }

    #[test]
    fn a_wildcard_must_be_one_leading_label() {
        for h in ["a*.example.com", "a.*.example.com", "*.*.example.com"] {
            assert_eq!(parse_host_pattern(h, 443, &WILD), Err(HostError::WildcardNotSingleLabel), "{h}");
        }
    }

    #[test]
    fn ip_literals_are_refused() {
        for h in ["10.0.0.1", "[::1]", "::1", "0x7f.1", "2130706433"] {
            assert_eq!(parse_host_pattern(h, 443, &WILD), Err(HostError::IpLiteral), "{h}");
        }
    }

    #[test]
    fn upper_case_and_a_trailing_dot_are_refused() {
        assert_eq!(parse_host_pattern("API.example.com", 443, &WILD), Err(HostError::NotLowerCase));
        assert_eq!(parse_host_pattern("api.example.com.", 443, &WILD), Err(HostError::TrailingDot));
    }

    #[test]
    fn bad_labels_are_refused() {
        for h in ["", "localhost", "a..com", "-a.com", "a-.com", "a_b.com", "é.com"] {
            assert!(parse_host_pattern(h, 443, &WILD).is_err(), "{h}");
        }
        let long = format!("{}.com", "a".repeat(64));
        assert_eq!(parse_host_pattern(&long, 443, &WILD), Err(HostError::InvalidLabel));
    }

    #[test]
    fn public_suffix_wildcard_bases_are_refused() {
        for h in ["*.com", "*.co.uk", "*.blob.core.windows.net", "*.herokuapp.com", "*.github.io", "*.cloudfront.net"] {
            assert_eq!(parse_host_pattern(h, 443, &WILD), Err(HostError::PublicSuffixBase), "{h}");
        }
    }

    #[test]
    fn a_wildcard_with_a_rule_below_its_base_is_refused() {
        assert_eq!(parse_host_pattern("*.amazonaws.com", 443, &WILD), Err(HostError::RuleBelowBase));
    }

    #[test]
    fn a_base_with_a_wildcard_rule_of_its_own_is_refused() {
        // `*.sch.uk` (ICANN) and `*.0emm.com` (PRIVATE) are PSL rules: a rule lies below the base.
        for h in ["*.sch.uk", "*.0emm.com"] {
            let err = parse_host_pattern(h, 443, &WILD).unwrap_err();
            assert!(matches!(err, HostError::RuleBelowBase | HostError::PublicSuffixBase), "{h}: {err:?}");
        }
    }

    #[test]
    fn an_ordinary_wildcard_is_accepted() {
        let x = parse_host_pattern("*.api.example.com", 443, &WILD).unwrap();
        assert!(x.is_wildcard());
        assert_eq!(x.host(), "*.api.example.com");
        assert_eq!(x.port(), 443);
    }

    #[test]
    fn a_punycode_public_suffix_is_refused_as_a_wildcard_base() {
        assert_eq!(parse_host_pattern("*.xn--p1ai", 443, &WILD), Err(HostError::PublicSuffixBase));
        // The Unicode form is not a valid label at all.
        assert_eq!(parse_host_pattern("*.рф", 443, &WILD), Err(HostError::InvalidLabel));
    }

    #[test]
    fn a_port_outside_the_allowed_list_is_refused() {
        assert_eq!(parse_host_pattern("api.example.com", 8443, &EXACT), Err(HostError::PortNotAllowed));
    }

    #[test]
    fn domain_entries_are_wildcard_capable_on_443() {
        let x = parse_domain_pattern("*.example.com").unwrap();
        assert_eq!(x.port(), 443);
        assert_eq!(parse_domain_pattern("*.com"), Err(HostError::PublicSuffixBase));
    }

    #[test]
    fn overlap_cases() {
        assert!(overlaps(&p("a.x.com:443"), &p("a.x.com:443")));
        assert!(overlaps(&p("*.x.com:443"), &p("a.x.com:443")));
        assert!(overlaps(&p("a.x.com:443"), &p("*.x.com:443")));
        assert!(!overlaps(&p("*.x.com:443"), &p("x.com:443")));
        assert!(!overlaps(&p("a.x.com:443"), &p("a.x.com:8443")));
        assert!(overlaps(&p("*.x.com:443"), &p("*.x.com:443")));
        assert!(!overlaps(&p("*.x.com:443"), &p("*.y.x.com:443")));
    }

    #[test]
    fn covered_by_cases() {
        let limit = [p("*.x.com:443")];
        assert!(covered_by(&p("api.x.com:443"), &limit));
        assert!(covered_by(&p("*.x.com:443"), &limit));
        assert!(!covered_by(&p("a.b.x.com:443"), &limit));
        assert!(!covered_by(&p("api.x.com:8443"), &limit));
        assert!(!covered_by(&p("*.x.com:443"), &[p("api.x.com:443")]));
    }

    #[test]
    fn from_str_checks_syntax_only() {
        assert!("*.com:443".parse::<HostPattern>().is_ok());
        assert!("a.x.com:8443".parse::<HostPattern>().is_ok());
        for s in ["A.x.com:443", "a.x.com.:443", "10.0.0.1:443", "a.x.com", "a.x.com:0", "a.x.com:99999", "[::1]:443"] {
            assert!(s.parse::<HostPattern>().is_err(), "{s}");
        }
    }

    #[test]
    fn a_host_pattern_serialises_as_a_host_port_string() {
        let x = p("*.x.com:443");
        assert_eq!(x.to_string(), "*.x.com:443");
        let json = serde_json::to_string(&x).unwrap();
        assert_eq!(json, "\"*.x.com:443\"");
        assert_eq!(serde_json::from_str::<HostPattern>(&json).unwrap(), x);
        assert!(serde_json::from_str::<HostPattern>("\"A.x.com:443\"").is_err());
    }

    #[test]
    fn port_0_is_refused_before_the_port_list() {
        assert_eq!(
            parse_host_pattern(
                "a.x.com",
                0,
                &HostRules {
                    allow_wildcard: false,
                    allowed_ports: &[0, 443]
                }
            ),
            Err(HostError::InvalidPort)
        );
    }

    #[test]
    fn a_label_that_starts_with_0x_is_a_name_unless_it_is_hex() {
        assert_eq!(check_dns_name("api.0xlab"), Ok(()));
        for h in ["0x7f.1", "a.0x7f", "a.0x"] {
            assert_eq!(check_dns_name(h), Err(HostError::IpLiteral), "{h}");
        }
    }

    #[test]
    fn check_dns_name_has_no_wildcard() {
        assert_eq!(check_dns_name("*.x.com"), Err(HostError::WildcardNotAllowed));
        assert_eq!(check_dns_name("api.x.com"), Ok(()));
    }

    #[test]
    fn errors_do_not_hold_the_value() {
        let e = parse_host_pattern("SECRET.example.com", 443, &WILD).unwrap_err();
        assert!(!e.to_string().contains("SECRET"));
    }
}
