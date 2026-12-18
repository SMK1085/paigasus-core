// SPDX-License-Identifier: Apache-2.0

//! The request policy of the egress proxy: the authority of a `CONNECT`, the method and upgrade
//! rules, the removal of agent headers and the injection of the credential (spec §7).

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::header::{ACCEPT_ENCODING, AUTHORIZATION, CONNECTION, HOST, UPGRADE};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, Version};
use zeroize::Zeroizing;

use crate::credential::{CredentialKind, CredentialSecret, HeaderFormat};
use crate::host::{HostError, check_dns_name};
use crate::marker::AGENT_EGRESS_HEADER;
use crate::validate::check_credential_header;

/// Why the target of a `CONNECT` is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthorityError {
    #[error("the target is an IP literal")]
    IpLiteral,
    #[error("the target is not a valid host and port")]
    Invalid,
}

/// The host and port of a `CONNECT`, normalized: lower case, no trailing dot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authority {
    host: String,
    port: u16,
}

impl Authority {
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// True when `value` (`host` or `host:port`, any case, one trailing dot) names this
    /// authority. A missing port means 443.
    pub fn same_as(&self, value: &str) -> bool {
        let (host, port) = match value.rsplit_once(':') {
            Some((host, port)) => match parse_port(port) {
                Some(port) => (host, port),
                None => return false,
            },
            None => (value, 443),
        };
        port == self.port && self.same_host(host)
    }

    /// True when `host` (any case, one trailing dot) is the host of this authority.
    fn same_host(&self, host: &str) -> bool {
        normalize_host(host) == self.host
    }
}

impl fmt::Display for Authority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// A port of ASCII digits only. `u16::from_str` also accepts a leading `+`.
fn parse_port(s: &str) -> Option<u16> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn normalize_host(host: &str) -> String {
    let host = host.to_ascii_lowercase();
    match host.strip_suffix('.') {
        Some(rest) => rest.to_owned(),
        None => host,
    }
}

/// Parse the authority form `host:port` of a `CONNECT` target. The port is required and in
/// 1..=65535. The host is lower-cased, loses one trailing dot, and must be a DNS name.
pub fn parse_connect(target: &str) -> Result<Authority, AuthorityError> {
    let (host, port) = target.rsplit_once(':').ok_or(AuthorityError::Invalid)?;
    // `[::1]:443` and `::1:443` are IP literals, not a port error.
    if host.contains('[') || host.contains(':') {
        return Err(AuthorityError::IpLiteral);
    }
    let port = match parse_port(port) {
        Some(0) | None => return Err(AuthorityError::Invalid),
        Some(port) => port,
    };
    let host = normalize_host(host);
    check_dns_name(&host).map_err(|e| match e {
        HostError::IpLiteral => AuthorityError::IpLiteral,
        _ => AuthorityError::Invalid,
    })?;
    Ok(Authority { host, port })
}

/// Why a request is refused after the tunnel is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    /// An authority source names another host than the `CONNECT` (domain fronting).
    Fronting,
    /// A method or upgrade that the proxy does not forward.
    Method,
}

impl Denial {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Fronting => StatusCode::MISDIRECTED_REQUEST,
            Self::Method => StatusCode::METHOD_NOT_ALLOWED,
        }
    }
}

/// Check the request against the `CONNECT` authority. Every source of an authority (the SNI,
/// the URI authority of the absolute form or `:authority`, each `Host` value) must name the
/// `CONNECT` host. Then the method rules apply.
pub fn check_request(connect: &Authority, sni: &str, parts: &http::request::Parts) -> Result<(), Denial> {
    if !connect.same_host(sni) {
        return Err(Denial::Fronting);
    }
    if parts.uri.scheme().is_some_and(|s| s.as_str() != "https") {
        return Err(Denial::Fronting);
    }
    if let Some(authority) = parts.uri.authority()
        && !connect.same_as(authority.as_str())
    {
        return Err(Denial::Fronting);
    }
    let hosts = parts.headers.get_all(HOST);
    if hosts.iter().count() > 1 {
        return Err(Denial::Fronting);
    }
    for value in hosts {
        match value.to_str() {
            Ok(v) if connect.same_as(v) => {}
            _ => return Err(Denial::Fronting),
        }
    }
    check_method(parts)
}

fn check_method(parts: &http::request::Parts) -> Result<(), Denial> {
    // The asterisk form (`OPTIONS *`) has no path to forward.
    if parts.uri.path_and_query().is_some_and(|p| p.as_str() == "*") {
        return Err(Denial::Method);
    }
    let method = parts.method.as_str();
    if ["TRACE", "TRACK", "CONNECT"].iter().any(|m| method.eq_ignore_ascii_case(m)) {
        return Err(Denial::Method);
    }
    if parts.headers.contains_key(UPGRADE) && !is_websocket_upgrade(parts) {
        return Err(Denial::Method);
    }
    Ok(())
}

/// An HTTP/1.1 request whose every `Upgrade` token is `websocket`.
fn is_websocket_upgrade(parts: &http::request::Parts) -> bool {
    parts.version == Version::HTTP_11
        && parts
            .headers
            .get_all(UPGRADE)
            .iter()
            .all(|v| v.to_str().is_ok_and(|v| v.split(',').all(|t| t.trim().eq_ignore_ascii_case("websocket"))))
}

/// Why an injection cannot be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InjectionError {
    #[error("the credential kind is not a static one")]
    NotStatic,
    #[error("the header name is invalid")]
    InvalidName,
    #[error("the header value is invalid")]
    InvalidValue,
}

/// The header that holds the real credential, and the forms of the secret to mask in a reply.
pub struct Injection {
    name: HeaderName,
    value: HeaderValue,
    mask_forms: Vec<Zeroizing<Vec<u8>>>,
}

impl fmt::Debug for Injection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Injection")
            .field("name", &self.name)
            .field("value", &"[REDACTED]")
            .field("mask_forms", &"[REDACTED]")
            .finish()
    }
}

impl Injection {
    /// The injection of a static credential.
    pub fn for_static(kind: &CredentialKind, secret: &CredentialSecret) -> Result<Injection, InjectionError> {
        let raw: &[u8] = &secret.value;
        let (name, value) = match kind {
            CredentialKind::StaticHeader { header, format } => {
                check_credential_header(header).map_err(|_| InjectionError::InvalidName)?;
                let name = HeaderName::from_bytes(header.as_bytes()).map_err(|_| InjectionError::InvalidName)?;
                let value = match format {
                    HeaderFormat::Bearer => bearer_bytes(raw),
                    HeaderFormat::Raw => Zeroizing::new(raw.to_vec()),
                };
                (name, value)
            }
            CredentialKind::Basic { username } => {
                let mut pair = Zeroizing::new(Vec::with_capacity(username.len() + 1 + raw.len()));
                pair.extend_from_slice(username.as_bytes());
                pair.push(b':');
                pair.extend_from_slice(raw);
                let mut value = Zeroizing::new(b"Basic ".to_vec());
                value.extend_from_slice(STANDARD.encode(&*pair).as_bytes());
                (AUTHORIZATION, value)
            }
            _ => return Err(InjectionError::NotStatic),
        };
        let basic_user = match kind {
            CredentialKind::Basic { username } => Some(username.as_str()),
            _ => None,
        };
        Self::build(name, &value, raw, basic_user)
    }

    /// The injection of an OAuth access token: `authorization: Bearer <token>`.
    pub fn bearer(token: &[u8]) -> Result<Injection, InjectionError> {
        Self::build(AUTHORIZATION, &bearer_bytes(token), token, None)
    }

    fn build(name: HeaderName, value: &[u8], secret: &[u8], basic_user: Option<&str>) -> Result<Injection, InjectionError> {
        let mut value = HeaderValue::from_bytes(value).map_err(|_| InjectionError::InvalidValue)?;
        value.set_sensitive(true);
        Ok(Injection {
            name,
            value,
            mask_forms: crate::mask::mask_forms(secret, basic_user),
        })
    }

    pub fn name(&self) -> &HeaderName {
        &self.name
    }

    pub fn mask_forms(&self) -> &[Zeroizing<Vec<u8>>] {
        &self.mask_forms
    }
}

fn bearer_bytes(token: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut value = Zeroizing::new(Vec::with_capacity(7 + token.len()));
    value.extend_from_slice(b"Bearer ");
    value.extend_from_slice(token);
    value
}

/// The headers that are removed from every request that gets an injection.
pub const ALWAYS_STRIPPED: [&str; 8] = [
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "api-key",
    "x-auth-token",
    "private-token",
    "x-goog-api-key",
    "x-amz-security-token",
];

/// Hop-by-hop headers (RFC 9110 section 7.6.1, and the de facto `proxy-connection`).
const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// The header rules of the proxy. `extra` holds the header names of the sidecar setting `egress.strip_headers`.
#[derive(Debug, Clone, Default)]
pub struct HeaderPolicy {
    extra: Vec<HeaderName>,
}

impl HeaderPolicy {
    pub fn new(extra: Vec<HeaderName>) -> HeaderPolicy {
        HeaderPolicy { extra }
    }

    /// Rewrite the request for the upstream. Without an injection (an egress domain) the agent
    /// headers stay, except the hop-by-hop ones.
    pub fn prepare(&self, parts: &mut http::request::Parts, connect: &Authority, injection: Option<&Injection>) -> Result<(), UriError> {
        let websocket = parts.headers.contains_key(UPGRADE) && is_websocket_upgrade(parts);
        remove_hop_by_hop(&mut parts.headers);
        parts.headers.remove(HOST);
        if websocket {
            parts.headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
            parts.headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        }
        parts.uri = https_uri(connect, &parts.uri)?;
        if let Some(injection) = injection {
            for name in ALWAYS_STRIPPED {
                parts.headers.remove(name);
            }
            parts.headers.remove(&injection.name);
            for name in &self.extra {
                parts.headers.remove(name);
            }
            parts.headers.insert(injection.name.clone(), injection.value.clone());
            parts.headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        }
        // Last step, and no setting: the agent cannot set, change or remove the marker.
        parts.headers.remove(AGENT_EGRESS_HEADER);
        parts.headers.insert(AGENT_EGRESS_HEADER, HeaderValue::from_static("1"));
        Ok(())
    }
}

fn remove_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|t| HeaderName::from_bytes(t.trim().as_bytes()).ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}

/// The upstream URI cannot be built. The request must not be forwarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the upstream URI cannot be built")]
pub struct UriError;

/// `https://<connect><path-and-query>`, built from parts so that the authority is the `CONNECT`
/// authority and nothing else. An asterisk-form target is an error.
fn https_uri(connect: &Authority, old: &Uri) -> Result<Uri, UriError> {
    let path = old.path_and_query().map_or("/", |p| p.as_str());
    if path == "*" {
        return Err(UriError);
    }
    Uri::builder().scheme("https").authority(connect.to_string()).path_and_query(path).build().map_err(|_| UriError)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Request;

    fn api() -> Authority {
        parse_connect("api.test:443").unwrap()
    }

    fn parts(builder: http::request::Builder) -> http::request::Parts {
        builder.body(()).unwrap().into_parts().0
    }

    fn secret(v: &str) -> CredentialSecret {
        CredentialSecret {
            value: Zeroizing::new(v.as_bytes().to_vec()),
            client_secret: None,
        }
    }

    fn bearer_inj() -> Injection {
        Injection::bearer(b"tok-123").unwrap()
    }

    fn raw_kind(header: &str) -> CredentialKind {
        CredentialKind::StaticHeader {
            header: header.to_owned(),
            format: HeaderFormat::Raw,
        }
    }

    #[test]
    fn userinfo_is_refused_in_every_authority_source() {
        // A `CONNECT` target with userinfo.
        assert_eq!(parse_connect("user:tok@api.test:443"), Err(AuthorityError::IpLiteral));
        assert_eq!(parse_connect("tok@api.test:443"), Err(AuthorityError::Invalid));
        // The absolute form of a request in the tunnel, and a `Host` value.
        for uri in ["https://user:tok@api.test/x", "https://tok@api.test/x", "https://tok@api.test:443/x"] {
            let p = parts(Request::get(uri).header(HOST, "api.test"));
            assert_eq!(check_request(&api(), "api.test", &p), Err(Denial::Fronting), "{uri}");
        }
        for host in ["user:tok@api.test", "tok@api.test", "tok@api.test:443"] {
            let p = parts(Request::get("/x").header(HOST, host));
            assert_eq!(check_request(&api(), "api.test", &p), Err(Denial::Fronting), "{host}");
        }
        // The control: the same requests without userinfo pass.
        let p = parts(Request::get("https://api.test/x").header(HOST, "api.test:443"));
        assert_eq!(check_request(&api(), "api.test", &p), Ok(()));
    }

    #[test]
    fn parse_connect_normalizes() {
        let a = parse_connect("API.Test.:443").unwrap();
        assert_eq!((a.host(), a.port()), ("api.test", 443));
        assert_eq!(a.to_string(), "api.test:443");
        for t in ["api.test", "api.test:+443", "api.test:0", "api.test:70000", "api.test:x", ":443", "*.x.com:443", "api.test..:443"] {
            assert_eq!(parse_connect(t), Err(AuthorityError::Invalid), "{t}");
        }
        for t in ["10.0.0.1:443", "[::1]:443", "::1:443", "0x7f.1:443", "2130706433:443"] {
            assert_eq!(parse_connect(t), Err(AuthorityError::IpLiteral), "{t}");
        }
    }

    #[test]
    fn same_as_cases() {
        let a = api();
        assert!(a.same_as("API.test"));
        assert!(a.same_as("api.test:443"));
        assert!(a.same_as("api.test.:443"));
        assert!(!a.same_as("api.test:8443"));
        assert!(!a.same_as("evil.test"));
        assert!(!a.same_as("api.test:"));
        assert!(!a.same_as("api.test:+443"));
        assert!(!a.same_as("u@api.test"));
        assert!(!parse_connect("api.test:8443").unwrap().same_as("api.test"));
    }

    #[test]
    fn each_authority_source_alone_can_deny() {
        let ok = || Request::builder().method("GET").uri("/p").header("host", "API.test:443");
        let rows: Vec<(&str, &str, http::request::Parts)> = vec![
            ("sni", "evil.test", parts(ok())),
            ("absolute form", "api.test", parts(Request::builder().uri("https://evil.test/"))),
            ("host", "api.test", parts(Request::builder().uri("/").header("host", "evil.test"))),
            ("h2 authority", "api.test", parts(Request::builder().version(Version::HTTP_2).uri("https://evil.test/"))),
            ("two hosts", "api.test", parts(Request::builder().uri("/").header("host", "api.test").header("host", "api.test"))),
            ("wrong scheme", "api.test", parts(Request::builder().uri("http://api.test/"))),
            ("host port", "api.test", parts(Request::builder().uri("/").header("host", "api.test:8443"))),
        ];
        for (name, sni, p) in rows {
            assert_eq!(check_request(&api(), sni, &p), Err(Denial::Fronting), "{name}");
        }
        assert_eq!(check_request(&api(), "API.test", &parts(ok())), Ok(()));
        let h2_ok = parts(Request::builder().version(Version::HTTP_2).uri("https://api.test/"));
        assert_eq!(check_request(&api(), "api.test", &h2_ok), Ok(()));
        // The asterisk form is refused, and it never reaches `prepare`.
        let star = parts(Request::builder().method("OPTIONS").uri("*").header("host", "api.test"));
        assert_eq!(check_request(&api(), "api.test", &star), Err(Denial::Method));
        let mut star = star;
        assert_eq!(HeaderPolicy::default().prepare(&mut star, &api(), None), Err(UriError));
        assert_eq!(Denial::Fronting.status().as_u16(), 421);
        assert_eq!(Denial::Method.status().as_u16(), 405);
    }

    #[test]
    fn methods_and_upgrades() {
        let with = |m: &str| parts(Request::builder().method(m).uri("/").header("host", "api.test"));
        for m in ["TRACE", "TRACK", "CONNECT"] {
            assert_eq!(check_request(&api(), "api.test", &with(m)), Err(Denial::Method), "{m}");
        }
        assert_eq!(check_request(&api(), "api.test", &with("GET")), Ok(()));
        let up = |v: &str, version| parts(Request::builder().version(version).uri("/").header("host", "api.test").header("upgrade", v));
        assert_eq!(check_request(&api(), "api.test", &up("h2c", Version::HTTP_11)), Err(Denial::Method));
        assert_eq!(check_request(&api(), "api.test", &up("websocket, h2c", Version::HTTP_11)), Err(Denial::Method));
        assert_eq!(check_request(&api(), "api.test", &up("WebSocket", Version::HTTP_11)), Ok(()));
        assert_eq!(check_request(&api(), "api.test", &up("websocket", Version::HTTP_2)), Err(Denial::Method));
    }

    fn agent_request() -> http::request::Parts {
        parts(
            Request::builder()
                .uri("/p?q=1")
                .header("Authorization", "Bearer agent-1")
                .header("authorization", "Bearer agent-2")
                .header("X-API-KEY", "k")
                .header("api-key", "k")
                .header("x-auth-token", "k")
                .header("private-token", "k")
                .header("x-goog-api-key", "k")
                .header("proxy-authorization", "k")
                .header("x-amz-security-token", "k")
                .header("X-Extra", "k")
                .header("Connection", "x-custom")
                .header("X-Custom", "1")
                .header("Keep-Alive", "timeout=5")
                .header("TE", "trailers")
                .header("Host", "api.test")
                .header("x-keep", "yes"),
        )
    }

    fn names(p: &http::request::Parts) -> Vec<String> {
        p.headers.keys().map(|k| k.as_str().to_owned()).collect()
    }

    #[test]
    fn prepare_strips_every_copy_in_any_case() {
        let policy = HeaderPolicy::new(vec![HeaderName::from_static("x-extra")]);
        let mut p = agent_request();
        policy.prepare(&mut p, &api(), Some(&bearer_inj())).unwrap();
        let mut left = names(&p);
        left.sort();
        assert_eq!(left, ["accept-encoding", "authorization", "paigasus-agent-egress", "x-keep"]);
        let all: Vec<_> = p.headers.get_all("authorization").iter().collect();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0], "Bearer tok-123");
    }

    #[test]
    fn each_always_stripped_name_is_removed_alone() {
        let inj = Injection::for_static(&raw_kind("x-other"), &secret("s")).unwrap();
        for name in ALWAYS_STRIPPED {
            let mut p = parts(Request::builder().uri("/").header(name.to_ascii_uppercase(), "agent"));
            p.headers.append(HeaderName::from_bytes(name.as_bytes()).unwrap(), HeaderValue::from_static("agent2"));
            HeaderPolicy::default().prepare(&mut p, &api(), Some(&inj)).unwrap();
            assert!(!p.headers.contains_key(name), "{name}");
        }
    }

    #[test]
    fn the_injected_name_and_an_extra_name_are_removed_alone() {
        let inj = Injection::for_static(&raw_kind("x-vendor-key"), &secret("s3cret-value")).unwrap();
        let mut p = parts(Request::builder().uri("/").header("X-Vendor-Key", "agent").header("x-extra", "e"));
        HeaderPolicy::new(vec![HeaderName::from_static("x-extra")]).prepare(&mut p, &api(), Some(&inj)).unwrap();
        assert_eq!(p.headers.get_all("x-vendor-key").iter().count(), 1);
        assert_eq!(p.headers["x-vendor-key"], "s3cret-value");
        assert!(!p.headers.contains_key("x-extra"));
    }

    #[test]
    fn prepare_without_an_injection_keeps_the_agent_headers() {
        let mut p = agent_request();
        HeaderPolicy::new(vec![HeaderName::from_static("x-extra")]).prepare(&mut p, &api(), None).unwrap();
        assert_eq!(p.headers["authorization"], "Bearer agent-1");
        assert_eq!(p.headers.get_all("authorization").iter().count(), 2);
        assert!(p.headers.contains_key("x-api-key"));
        assert!(p.headers.contains_key("x-extra"));
        for gone in ["host", "keep-alive", "connection", "x-custom", "te", "proxy-authorization"] {
            assert!(!p.headers.contains_key(gone), "{gone}");
        }
        assert!(!p.headers.contains_key("accept-encoding"));
    }

    #[test]
    fn every_hop_by_hop_name_is_removed() {
        for name in HOP_BY_HOP {
            let mut p = parts(Request::builder().uri("/").header(name, "x"));
            HeaderPolicy::default().prepare(&mut p, &api(), None).unwrap();
            assert!(!p.headers.contains_key(name), "{name}");
        }
    }

    #[test]
    fn prepare_injects_by_overwrite() {
        let mut p = parts(Request::builder().uri("/").header("Authorization", "Bearer agent"));
        HeaderPolicy::default().prepare(&mut p, &api(), Some(&bearer_inj())).unwrap();
        let all: Vec<_> = p.headers.get_all("authorization").iter().collect();
        assert_eq!(all, ["Bearer tok-123"]);
        assert!(all[0].is_sensitive());
    }

    #[test]
    fn prepare_sets_identity_encoding_and_rebuilds_the_uri() {
        let mut p = parts(Request::builder().uri("/p?q=1").header("accept-encoding", "gzip, br"));
        let connect = parse_connect("api.test:8443").unwrap();
        HeaderPolicy::default().prepare(&mut p, &connect, Some(&bearer_inj())).unwrap();
        assert_eq!(p.uri.to_string(), "https://api.test:8443/p?q=1");
        let enc: Vec<_> = p.headers.get_all("accept-encoding").iter().collect();
        assert_eq!(enc, ["identity"]);
        // An absolute-form target keeps its path and query.
        let mut q = parts(Request::builder().uri("https://api.test/a/b?c=d"));
        HeaderPolicy::default().prepare(&mut q, &api(), None).unwrap();
        assert_eq!(q.uri.to_string(), "https://api.test:443/a/b?c=d");
    }

    fn marker_values(p: &http::request::Parts) -> Vec<String> {
        p.headers.get_all(AGENT_EGRESS_HEADER).iter().map(|v| v.to_str().unwrap().to_owned()).collect()
    }

    #[test]
    fn for_static_refuses_the_shared_rule() {
        for n in ["cookie", "Cookie", "proxy-x", "x-forwarded-for"] {
            assert!(matches!(Injection::for_static(&raw_kind(n), &secret("s3cret-value")), Err(InjectionError::InvalidName)), "{n}");
        }
    }

    #[test]
    fn prepare_marks_every_request() {
        let policy = HeaderPolicy::default();
        let mut a = agent_request();
        policy.prepare(&mut a, &api(), Some(&bearer_inj())).unwrap();
        let mut b = agent_request();
        policy.prepare(&mut b, &api(), None).unwrap();
        let mut ws = parts(
            Request::builder()
                .uri("/ws")
                .header("connection", "Upgrade")
                .header("upgrade", "WebSocket")
                .header("sec-websocket-key", "abc")
                .header("host", "api.test"),
        );
        policy.prepare(&mut ws, &api(), Some(&bearer_inj())).unwrap();
        let mut h2 = parts(Request::builder().uri("/").version(Version::HTTP_2));
        policy.prepare(&mut h2, &api(), None).unwrap();
        for p in [&a, &b, &ws, &h2] {
            assert_eq!(marker_values(p), ["1"]);
        }
    }

    #[test]
    fn the_agent_cannot_set_or_remove_the_marker() {
        let policy = HeaderPolicy::default();
        let cases = [
            parts(Request::builder().uri("/").header("paigasus-agent-egress", "0")),
            parts(Request::builder().uri("/").header("paigasus-agent-egress", "")),
            parts(Request::builder().uri("/").header("paigasus-agent-egress", "0").header("paigasus-agent-egress", "2")),
            parts(Request::builder().uri("/").header("Paigasus-Agent-Egress", "0")),
            parts(Request::builder().uri("/").header("Connection", "paigasus-agent-egress").header("paigasus-agent-egress", "0")),
        ];
        for mut p in cases {
            policy.prepare(&mut p, &api(), None).unwrap();
            assert_eq!(marker_values(&p), ["1"]);
        }
    }

    #[test]
    fn a_websocket_upgrade_keeps_its_two_headers() {
        let mut p = parts(
            Request::builder()
                .uri("/ws")
                .header("connection", "Upgrade")
                .header("upgrade", "WebSocket")
                .header("sec-websocket-key", "abc")
                .header("host", "api.test"),
        );
        HeaderPolicy::default().prepare(&mut p, &api(), Some(&bearer_inj())).unwrap();
        assert_eq!(p.headers["connection"], "upgrade");
        assert_eq!(p.headers["upgrade"], "websocket");
        assert_eq!(p.headers["sec-websocket-key"], "abc");
        assert!(!p.headers.contains_key("host"));
        // A request without an upgrade gets neither header.
        let mut q = parts(Request::builder().uri("/").header("connection", "keep-alive"));
        HeaderPolicy::default().prepare(&mut q, &api(), None).unwrap();
        assert!(!q.headers.contains_key("connection") && !q.headers.contains_key("upgrade"));
    }

    #[test]
    fn injection_values() {
        let bearer = CredentialKind::StaticHeader {
            header: "authorization".to_owned(),
            format: HeaderFormat::Bearer,
        };
        let i = Injection::for_static(&bearer, &secret("s3cret-value")).unwrap();
        assert_eq!(i.name(), "authorization");
        assert_eq!(i.value, "Bearer s3cret-value");
        assert!(i.value.is_sensitive());
        let i = Injection::for_static(&raw_kind("x-api-key"), &secret("s3cret-value")).unwrap();
        assert_eq!((i.name().as_str(), i.value.as_bytes()), ("x-api-key", &b"s3cret-value"[..]));
        let basic = CredentialKind::Basic { username: "bot".to_owned() };
        let i = Injection::for_static(&basic, &secret("s3cret-value")).unwrap();
        assert_eq!(i.name(), "authorization");
        assert_eq!(i.value, format!("Basic {}", STANDARD.encode("bot:s3cret-value")).as_str());
        assert!(i.value.is_sensitive());
        assert_eq!(i.mask_forms()[0].as_slice(), b"s3cret-value");
        // The Basic pair is a mask form too.
        let pair = STANDARD.encode("bot:s3cret-value");
        assert!(i.mask_forms().iter().any(|f| f.as_slice() == pair.as_bytes()));
        // Every injection masks the base64 form of its secret, a bearer token included.
        let t = Injection::bearer(b"tok-with-/-and-+").unwrap();
        assert!(t.mask_forms().iter().any(|f| f.as_slice() == STANDARD.encode("tok-with-/-and-+").as_bytes()));
        let dbg = format!("{i:?}");
        assert!(!dbg.contains("s3cret") && !dbg.contains(&STANDARD.encode("bot:s3cret-value")), "{dbg}");
        let t = Injection::bearer(b"tok").unwrap();
        assert_eq!(t.value, "Bearer tok");
        assert!(t.value.is_sensitive());
    }

    #[test]
    fn injection_errors() {
        let oauth = CredentialKind::OAuthRefresh {
            token_url: "https://t.test/token".to_owned(),
            client_id: "c".to_owned(),
            scopes: vec![],
            client_auth: Default::default(),
        };
        assert_eq!(Injection::for_static(&oauth, &secret("s")).unwrap_err(), InjectionError::NotStatic);
        assert_eq!(Injection::for_static(&raw_kind("bad name"), &secret("s")).unwrap_err(), InjectionError::InvalidName);
        assert_eq!(Injection::for_static(&raw_kind("x-k"), &secret("a\nb")).unwrap_err(), InjectionError::InvalidValue);
        assert_eq!(Injection::bearer(b"a\r\nb").unwrap_err(), InjectionError::InvalidValue);
    }
}
