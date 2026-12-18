// SPDX-License-Identifier: Apache-2.0

//! Validation of a credential draft. An error names the field only, never a value.

use crate::credential::{CredentialDraft, CredentialKind, HeaderFormat, OperatorLimits};
use crate::host::{HostPattern, HostRules, overlaps, parse_host_pattern};

pub const MAX_HOSTS_PER_CREDENTIAL: usize = 16;
pub const MIN_SECRET_LEN: usize = 16;
/// The largest `value`. It stays far below the 1 MiB control frame.
pub const MAX_SECRET_LEN: usize = 64 * 1024;
/// The largest `client_secret` of an `OAuthRefresh` credential.
pub const MAX_CLIENT_SECRET_LEN: usize = 4096;
/// The value that the sandbox sees in the placeholder environment variable.
pub const PLACEHOLDER_VALUE: &str = "paigasus-egress-placeholder";
pub const DEFAULT_TOKEN_LIFETIME_SECS: u64 = 300;

const MAX_SCOPES: usize = 32;
const MAX_ALLOW_PRIVATE_CIDRS: usize = 256;
const MAX_FIELD_LEN: usize = 256;
const MAX_PEM_LEN: usize = 64 * 1024;

/// The name of the field that failed validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid field: {0}")]
pub struct FieldError(pub &'static str);

/// Check a whole draft against the operator limits.
pub fn validate_draft(draft: &CredentialDraft, limits: &OperatorLimits) -> Result<(), FieldError> {
    validate_name(&draft.name)?;
    validate_hosts(draft, limits)?;
    validate_cidrs(draft, limits)?;
    if let Some(pem) = &draft.binding.upstream_ca_pem {
        validate_pem(pem)?;
    }
    if let Some(env) = &draft.binding.placeholder_env {
        validate_placeholder_env(env)?;
    }
    validate_client_secret(draft)?;
    match &draft.kind {
        CredentialKind::StaticHeader { header, format } => {
            check_credential_header(header)?;
            if *format == HeaderFormat::Bearer && !header.eq_ignore_ascii_case("authorization") {
                return Err(FieldError("header"));
            }
            check_secret_len(draft)?;
            // Check the bytes in place. A copy into a `Vec` or a `HeaderValue` would leave an
            // unwiped secret. The `Bearer ` prefix is plain ASCII, so only the secret needs a check.
            if !draft.secret.value.iter().all(|&b| is_header_value_byte(b)) {
                return Err(FieldError("secret"));
            }
        }
        CredentialKind::Basic { username } => {
            if username.is_empty() || username.len() > MAX_FIELD_LEN || username.contains(':') || has_control(username) {
                return Err(FieldError("username"));
            }
            check_secret_len(draft)?;
        }
        CredentialKind::OAuthRefresh { token_url, client_id, scopes, .. } => {
            validate_token_url(token_url)?;
            validate_client_id(client_id)?;
            validate_scopes(scopes)?;
            check_secret_len(draft)?;
        }
        CredentialKind::OAuthClientCredentials {
            token_url,
            client_id,
            scopes,
            audience,
            ..
        } => {
            validate_token_url(token_url)?;
            validate_client_id(client_id)?;
            validate_scopes(scopes)?;
            if let Some(a) = audience
                && (a.is_empty() || a.len() > 2 * MAX_FIELD_LEN || has_control(a))
            {
                return Err(FieldError("audience"));
            }
            check_secret_len(draft)?;
        }
    }
    Ok(())
}

fn check_secret_len(draft: &CredentialDraft) -> Result<(), FieldError> {
    if !(MIN_SECRET_LEN..=MAX_SECRET_LEN).contains(&draft.secret.value.len()) {
        return Err(FieldError("secret"));
    }
    Ok(())
}

/// Only an `OAuthRefresh` credential may carry a `client_secret`.
fn validate_client_secret(draft: &CredentialDraft) -> Result<(), FieldError> {
    match (&draft.kind, &draft.secret.client_secret) {
        (_, None) => Ok(()),
        (CredentialKind::OAuthRefresh { .. }, Some(cs)) if (1..=MAX_CLIENT_SECRET_LEN).contains(&cs.len()) => Ok(()),
        _ => Err(FieldError("client_secret")),
    }
}

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

/// A credential name matches `^[a-z0-9][a-z0-9-]{0,62}$`.
pub fn validate_name(name: &str) -> Result<(), FieldError> {
    let b = name.as_bytes();
    let ok = (1..=63).contains(&b.len()) && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-');
    if ok { Ok(()) } else { Err(FieldError("name")) }
}

/// True when some pattern of `new` overlaps some pattern of `existing`.
pub fn find_overlap(new: &[HostPattern], existing: &[HostPattern]) -> bool {
    new.iter().any(|n| existing.iter().any(|e| overlaps(n, e)))
}

fn validate_hosts(draft: &CredentialDraft, limits: &OperatorLimits) -> Result<(), FieldError> {
    let hosts = &draft.binding.hosts;
    if hosts.is_empty() || hosts.len() > MAX_HOSTS_PER_CREDENTIAL {
        return Err(FieldError("hosts"));
    }
    let rules = HostRules {
        allow_wildcard: draft.binding.allow_wildcard,
        allowed_ports: &limits.allowed_ports,
    };
    for h in hosts {
        parse_host_pattern(h.host(), h.port(), &rules).map_err(|_| FieldError("hosts"))?;
    }
    for (i, h) in hosts.iter().enumerate() {
        if find_overlap(std::slice::from_ref(h), &hosts[i + 1..]) {
            return Err(FieldError("hosts"));
        }
    }
    Ok(())
}

const DENIED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "forwarded",
    "cookie",
    "paigasus-agent-egress",
];

/// The one rule for the header name of a `StaticHeader` credential. The write path (`validate_draft`)
/// and the run path (`Injection::for_static`) both call it, so the two cannot drift.
pub fn check_credential_header(header: &str) -> Result<(), FieldError> {
    let name = header.to_ascii_lowercase();
    if http::HeaderName::from_bytes(name.as_bytes()).is_err() || DENIED_HEADERS.contains(&name.as_str()) || name.starts_with("proxy-") || name.starts_with("x-forwarded-") || name.starts_with(':') {
        return Err(FieldError("header"));
    }
    Ok(())
}

fn validate_client_id(id: &str) -> Result<(), FieldError> {
    if id.is_empty() || id.len() > MAX_FIELD_LEN || has_control(id) {
        return Err(FieldError("client_id"));
    }
    Ok(())
}

/// The rule of `http::HeaderValue::from_bytes`: a tab, or a byte from 0x20 up except DEL.
fn is_header_value_byte(b: u8) -> bool {
    b == b'\t' || (b >= 32 && b != 127)
}

fn validate_scopes(scopes: &[String]) -> Result<(), FieldError> {
    let bad = |s: &String| s.is_empty() || s.len() > MAX_FIELD_LEN || s.chars().any(|c| !matches!(c, '\x21' | '\x23'..='\x5B' | '\x5D'..='\x7E'));
    if scopes.len() > MAX_SCOPES || scopes.iter().any(bad) {
        return Err(FieldError("scopes"));
    }
    Ok(())
}

fn validate_token_url(url: &str) -> Result<(), FieldError> {
    let err = FieldError("token_url");
    let uri: http::Uri = url.parse().map_err(|_| err)?;
    if uri.scheme_str() != Some("https") {
        return Err(err);
    }
    let authority = uri.authority().ok_or(err)?;
    if authority.as_str().contains('@') {
        return Err(err);
    }
    let host = authority.host().to_ascii_lowercase();
    // `port_u16()` gives `None` for an explicit port that does not fit in 16 bits. Read the text
    // after the host, so that only an absent port means 443.
    let tail = &authority.as_str()[authority.host().len()..];
    let port = if tail.is_empty() {
        443
    } else {
        tail.strip_prefix(':')
            .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p != 0)
            .ok_or(err)?
    };
    let rules = HostRules {
        allow_wildcard: false,
        allowed_ports: &[port],
    };
    parse_host_pattern(&host, port, &rules).map_err(|_| err)?;
    Ok(())
}

/// True when `name` is a valid placeholder env name. It has 1 to 64 upper-case letters, digits
/// or `_`, and it starts with a letter or `_`. It is none of the names that the sandbox sets,
/// and none of the names that change how a program loads code, uses a proxy or trusts a CA.
#[must_use]
pub fn is_valid_placeholder_env(name: &str) -> bool {
    let b = name.as_bytes();
    let shape = (1..=64).contains(&b.len()) && (b[0].is_ascii_uppercase() || b[0] == b'_') && b.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_');
    if !shape {
        return false;
    }
    let exact = ["PATH", "HOME", "ENV", "BASH_ENV", "NO_PROXY"];
    let prefixes = ["SSL_", "LD_", "GIT_", "NODE_", "PYTHON", "CURL_", "REQUESTS_"];
    !(exact.contains(&name) || name.ends_with("_PROXY") || name.contains("_CA_") || prefixes.iter().any(|p| name.starts_with(p)))
}

fn validate_placeholder_env(env: &str) -> Result<(), FieldError> {
    if is_valid_placeholder_env(env) { Ok(()) } else { Err(FieldError("placeholder_env")) }
}

fn validate_cidrs(draft: &CredentialDraft, limits: &OperatorLimits) -> Result<(), FieldError> {
    // The sealed binding must fit the control frame, so the list has an upper bound.
    if draft.binding.allow_private_cidrs.len() > MAX_ALLOW_PRIVATE_CIDRS {
        return Err(FieldError("allow_private_cidrs"));
    }
    for net in &draft.binding.allow_private_cidrs {
        if !limits.allow_private_cidrs.iter().any(|l| l.contains(net)) {
            return Err(FieldError("allow_private_cidrs"));
        }
    }
    Ok(())
}

/// A minimal PEM check: at least one `CERTIFICATE` block with a non-empty base64 body.
/// It does not parse X.509.
fn validate_pem(pem: &str) -> Result<(), FieldError> {
    let err = FieldError("upstream_ca_pem");
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    if pem.len() > MAX_PEM_LEN {
        return Err(err);
    }
    let mut rest = pem.trim();
    let mut blocks = 0;
    while !rest.is_empty() {
        let after = rest.strip_prefix(BEGIN).ok_or(err)?;
        let (body, tail) = after.split_once(END).ok_or(err)?;
        let body: String = body.split_whitespace().collect();
        let alphabet = body.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='));
        if body.is_empty() || !body.len().is_multiple_of(4) || !alphabet {
            return Err(err);
        }
        blocks += 1;
        rest = tail.trim_start();
    }
    if blocks == 0 { Err(err) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;
    use crate::credential::{Binding, ClientAuth, CredentialSecret};

    fn p(s: &str) -> HostPattern {
        s.parse().unwrap()
    }

    fn limits() -> OperatorLimits {
        OperatorLimits {
            allowed_ports: vec![443],
            allow_private_cidrs: vec![],
            max_credentials_per_principal: 32,
        }
    }

    fn secret(bytes: &[u8]) -> CredentialSecret {
        CredentialSecret {
            value: Zeroizing::new(bytes.to_vec()),
            client_secret: None,
        }
    }

    fn draft() -> CredentialDraft {
        CredentialDraft {
            name: "gh".into(),
            kind: CredentialKind::StaticHeader {
                header: "authorization".into(),
                format: HeaderFormat::Bearer,
            },
            binding: Binding {
                hosts: vec![p("api.x.com:443")],
                allow_wildcard: false,
                allow_private_cidrs: vec![],
                upstream_ca_pem: None,
                placeholder_env: None,
            },
            secret: secret(b"0123456789abcdef"),
        }
    }

    fn field(d: &CredentialDraft, l: &OperatorLimits) -> &'static str {
        validate_draft(d, l).unwrap_err().0
    }

    fn refresh(url: &str) -> CredentialKind {
        CredentialKind::OAuthRefresh {
            token_url: url.into(),
            client_id: "id".into(),
            scopes: vec![],
            client_auth: ClientAuth::default(),
        }
    }

    #[test]
    fn a_good_draft_passes() {
        assert_eq!(validate_draft(&draft(), &limits()), Ok(()));
    }

    #[test]
    fn name_rules() {
        for n in ["gh", "a-1", "0"] {
            assert_eq!(validate_name(n), Ok(()), "{n}");
        }
        for n in ["", "-a", "A", "a_b", &"a".repeat(64)] {
            assert_eq!(validate_name(n), Err(FieldError("name")), "{n}");
        }
        assert_eq!(validate_name(&"a".repeat(63)), Ok(()));
    }

    #[test]
    fn a_cookie_header_is_refused_in_any_case() {
        let mut d = draft();
        for h in ["cookie", "Cookie", "COOKIE"] {
            d.kind = CredentialKind::StaticHeader {
                header: h.into(),
                format: HeaderFormat::Raw,
            };
            assert_eq!(field(&d, &limits()), "header", "{h}");
        }
    }

    /// SMA-954: the sidecar overwrites the agent marker, so a credential with that header is
    /// refused at write time, in any case, instead of losing its secret in silence.
    #[test]
    fn the_agent_marker_header_is_refused_in_any_case() {
        let mut d = draft();
        for h in ["paigasus-agent-egress", "Paigasus-Agent-Egress"] {
            d.kind = CredentialKind::StaticHeader {
                header: h.into(),
                format: HeaderFormat::Raw,
            };
            assert_eq!(field(&d, &limits()), "header", "{h}");
            assert_eq!(check_credential_header(h), Err(FieldError("header")), "{h}");
        }
    }

    #[test]
    fn check_credential_header_matches_the_draft_rule() {
        assert_eq!(check_credential_header("x-api-key"), Ok(()));
        for h in [
            "Host",
            "TRANSFER-ENCODING",
            "Proxy-Authorization",
            "X-Forwarded-For",
            ":authority",
            "bad header",
            "",
            "Content-Length",
            "Forwarded",
            "cookie",
        ] {
            assert_eq!(check_credential_header(h), Err(FieldError("header")), "{h}");
        }
    }

    #[test]
    fn raw_header_rules() {
        let mut d = draft();
        d.kind = CredentialKind::StaticHeader {
            header: "x-api-key".into(),
            format: HeaderFormat::Raw,
        };
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        for h in [
            "Host",
            "TRANSFER-ENCODING",
            "Proxy-Authorization",
            "X-Forwarded-For",
            ":authority",
            "bad header",
            "",
            "Content-Length",
            "Forwarded",
            "Cookie",
        ] {
            d.kind = CredentialKind::StaticHeader {
                header: h.into(),
                format: HeaderFormat::Raw,
            };
            assert_eq!(field(&d, &limits()), "header", "{h}");
        }
    }

    #[test]
    fn the_injected_value_must_be_a_header_value() {
        let mut d = draft();
        d.secret = secret(b"0123456789abcdef\n");
        assert_eq!(field(&d, &limits()), "secret");
        d.kind = CredentialKind::Basic { username: "bot".into() };
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
    }

    #[test]
    fn a_secret_below_16_bytes_is_refused() {
        let mut d = draft();
        d.secret = secret(&[b'a'; 15]);
        assert_eq!(field(&d, &limits()), "secret");
        d.secret = secret(&[b'a'; 16]);
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        d.kind = CredentialKind::Basic { username: "bot".into() };
        d.secret = secret(&[b'a'; 15]);
        assert_eq!(field(&d, &limits()), "secret");
    }

    #[test]
    fn a_bearer_credential_must_use_the_authorization_header() {
        let mut d = draft();
        for h in ["Authorization", "AUTHORIZATION", "authorization"] {
            d.kind = CredentialKind::StaticHeader {
                header: h.into(),
                format: HeaderFormat::Bearer,
            };
            assert_eq!(validate_draft(&d, &limits()), Ok(()), "{h}");
        }
        d.kind = CredentialKind::StaticHeader {
            header: "x-api-key".into(),
            format: HeaderFormat::Bearer,
        };
        assert_eq!(field(&d, &limits()), "header");
    }

    #[test]
    fn a_secret_has_an_upper_length() {
        let mut d = draft();
        d.secret = secret(&vec![b'a'; MAX_SECRET_LEN]);
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        d.secret = secret(&vec![b'a'; MAX_SECRET_LEN + 1]);
        assert_eq!(field(&d, &limits()), "secret");
        d.kind = CredentialKind::Basic { username: "bot".into() };
        assert_eq!(field(&d, &limits()), "secret");
        d.kind = refresh("https://idp.example.com/token");
        assert_eq!(field(&d, &limits()), "secret");
    }

    #[test]
    fn client_secret_is_accepted_for_oauth_refresh_only() {
        let cs = |n: usize| Some(Zeroizing::new(vec![b'c'; n]));
        let mut d = draft();
        d.kind = refresh("https://idp.example.com/token");
        d.secret.client_secret = cs(1);
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        d.secret.client_secret = cs(MAX_CLIENT_SECRET_LEN);
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        d.secret.client_secret = cs(MAX_CLIENT_SECRET_LEN + 1);
        assert_eq!(field(&d, &limits()), "client_secret");
        d.secret.client_secret = cs(0);
        assert_eq!(field(&d, &limits()), "client_secret");
        let kinds = [
            CredentialKind::StaticHeader {
                header: "authorization".into(),
                format: HeaderFormat::Bearer,
            },
            CredentialKind::StaticHeader {
                header: "x-api-key".into(),
                format: HeaderFormat::Raw,
            },
            CredentialKind::Basic { username: "bot".into() },
            CredentialKind::OAuthClientCredentials {
                token_url: "https://idp.example.com/token".into(),
                client_id: "id".into(),
                scopes: vec![],
                audience: None,
                client_auth: ClientAuth::default(),
            },
        ];
        for k in kinds {
            d.kind = k;
            d.secret.client_secret = cs(16);
            assert_eq!(field(&d, &limits()), "client_secret", "{}", d.kind.as_str());
            d.secret.client_secret = None;
            assert_eq!(validate_draft(&d, &limits()), Ok(()), "{}", d.kind.as_str());
        }
    }

    #[test]
    fn hosts_rules() {
        let mut d = draft();
        d.binding.hosts = vec![];
        assert_eq!(field(&d, &limits()), "hosts");
        d.binding.hosts = (0..17).map(|i| p(&format!("h{i}.x.com:443"))).collect();
        assert_eq!(field(&d, &limits()), "hosts");
        d.binding.hosts = (0..16).map(|i| p(&format!("h{i}.x.com:443"))).collect();
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        d.binding.hosts = vec![p("a.x.com:443"), p("a.x.com:443")];
        assert_eq!(field(&d, &limits()), "hosts");
        d.binding.allow_wildcard = true;
        d.binding.hosts = vec![p("*.x.com:443"), p("a.x.com:443")];
        assert_eq!(field(&d, &limits()), "hosts");
    }

    #[test]
    fn validate_draft_reruns_the_host_rules() {
        let mut d = draft();
        d.binding.allow_wildcard = true;
        d.binding.hosts = vec![p("*.com:443")];
        assert_eq!(field(&d, &limits()), "hosts");
        d.binding.hosts = vec![p("a.x.com:8443")];
        assert_eq!(field(&d, &limits()), "hosts");
        d.binding.allow_wildcard = false;
        d.binding.hosts = vec![p("*.x.com:443")];
        assert_eq!(field(&d, &limits()), "hosts");
    }

    #[test]
    fn basic_username_rules() {
        let mut d = draft();
        d.kind = CredentialKind::Basic { username: "bot".into() };
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        for u in ["", "a:b"] {
            d.kind = CredentialKind::Basic { username: u.into() };
            assert_eq!(field(&d, &limits()), "username", "{u}");
        }
    }

    #[test]
    fn binding_and_kinds_round_trip_through_serde_json() {
        let b = Binding {
            hosts: vec![p("api.x.com:443"), p("*.y.com:443")],
            allow_wildcard: true,
            allow_private_cidrs: vec!["10.1.0.0/16".parse().unwrap()],
            upstream_ca_pem: Some("pem".into()),
            placeholder_env: Some("GITHUB_TOKEN".into()),
        };
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(serde_json::from_str::<Binding>(&json).unwrap(), b);
        let kinds = [
            CredentialKind::StaticHeader {
                header: "x-api-key".into(),
                format: HeaderFormat::Raw,
            },
            CredentialKind::Basic { username: "bot".into() },
            CredentialKind::OAuthRefresh {
                token_url: "https://auth.x.com/token".into(),
                client_id: "id".into(),
                scopes: vec!["a".into()],
                client_auth: ClientAuth::ClientSecretPost,
            },
            CredentialKind::OAuthClientCredentials {
                token_url: "https://auth.x.com/token".into(),
                client_id: "id".into(),
                scopes: vec![],
                audience: Some("aud".into()),
                client_auth: ClientAuth::default(),
            },
        ];
        for k in kinds {
            let json = serde_json::to_string(&k).unwrap();
            assert_eq!(serde_json::from_str::<CredentialKind>(&json).unwrap(), k);
            assert!(json.contains(&format!("\"type\":\"{}\"", k.as_str())), "{json}");
        }
    }

    #[test]
    fn oauth_token_url_must_be_https_and_a_valid_host() {
        let mut d = draft();
        d.kind = refresh("https://auth.x.com/token");
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        for u in ["http://auth.x.com/token", "https://10.0.0.1/", "https://u@auth.x.com/", "not a url", "/token", "https://*.x.com/"] {
            d.kind = refresh(u);
            assert_eq!(field(&d, &limits()), "token_url", "{u}");
        }
    }

    #[test]
    fn oauth_token_url_port_must_be_absent_or_valid() {
        let mut d = draft();
        d.kind = refresh("https://auth.x.com:443/token");
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        for u in ["https://auth.x.com:65536/token", "https://auth.x.com:0/token", "https://auth.x.com:/token"] {
            d.kind = refresh(u);
            assert_eq!(field(&d, &limits()), "token_url", "{u}");
        }
    }

    #[test]
    fn too_many_private_cidrs_are_refused_before_sealing() {
        let mut d = draft();
        let mut l = limits();
        l.allow_private_cidrs = vec!["10.0.0.0/8".parse().unwrap()];
        d.binding.allow_private_cidrs = vec!["10.1.0.0/16".parse().unwrap(); MAX_ALLOW_PRIVATE_CIDRS];
        assert_eq!(validate_draft(&d, &l), Ok(()));
        d.binding.allow_private_cidrs.push("10.1.0.0/16".parse().unwrap());
        assert_eq!(field(&d, &l), "allow_private_cidrs");
    }

    #[test]
    fn static_header_secret_with_a_control_byte_is_refused() {
        let mut d = draft();
        d.kind = CredentialKind::StaticHeader {
            header: "x-api-key".into(),
            format: HeaderFormat::Raw,
        };
        d.secret.value = zeroize::Zeroizing::new(b"0123456789abcdef\x7f".to_vec());
        assert_eq!(field(&d, &limits()), "secret");
    }

    #[test]
    fn oauth_other_fields() {
        let mut d = draft();
        d.kind = CredentialKind::OAuthClientCredentials {
            token_url: "https://auth.x.com/t".into(),
            client_id: String::new(),
            scopes: vec![],
            audience: None,
            client_auth: ClientAuth::default(),
        };
        assert_eq!(field(&d, &limits()), "client_id");
        d.kind = CredentialKind::OAuthClientCredentials {
            token_url: "https://auth.x.com/t".into(),
            client_id: "id".into(),
            scopes: vec!["a b".into()],
            audience: None,
            client_auth: ClientAuth::default(),
        };
        assert_eq!(field(&d, &limits()), "scopes");
        d.kind = CredentialKind::OAuthClientCredentials {
            token_url: "https://auth.x.com/t".into(),
            client_id: "id".into(),
            scopes: vec!["r\u{e9}ad".into()],
            audience: None,
            client_auth: ClientAuth::default(),
        };
        assert_eq!(field(&d, &limits()), "scopes");
        d.kind = CredentialKind::OAuthClientCredentials {
            token_url: "https://auth.x.com/t".into(),
            client_id: "id".into(),
            scopes: vec![],
            audience: Some(String::new()),
            client_auth: ClientAuth::default(),
        };
        assert_eq!(field(&d, &limits()), "audience");
    }

    #[test]
    fn the_public_placeholder_check_is_the_write_rule() {
        assert!(is_valid_placeholder_env("GITHUB_TOKEN"));
        for e in [
            "PATH",
            "HTTPS_PROXY",
            "SSL_CERT_FILE",
            "MY_CA_BUNDLE",
            "LD_PRELOAD",
            "GIT_ASKPASS",
            "NODE_OPTIONS",
            "PYTHONPATH",
            "CURL_HOME",
            "REQUESTS_CA_BUNDLE",
            "lower",
            "HOME",
            "ENV",
            "BASH_ENV",
            "NO_PROXY",
            "",
        ] {
            assert!(!is_valid_placeholder_env(e), "{e}");
        }
        assert!(!is_valid_placeholder_env(&"A".repeat(65)));
    }

    #[test]
    fn placeholder_rules() {
        let mut d = draft();
        d.binding.placeholder_env = Some("GITHUB_TOKEN".into());
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        let long = "A".repeat(65);
        for e in [
            "PATH",
            "HTTPS_PROXY",
            "SSL_CERT_FILE",
            "MY_CA_BUNDLE",
            "LD_PRELOAD",
            "GIT_ASKPASS",
            "NODE_OPTIONS",
            "PYTHONPATH",
            "CURL_HOME",
            "REQUESTS_CA_BUNDLE",
            "lower",
            "HOME",
            "ENV",
            "BASH_ENV",
            "NO_PROXY",
            "",
            &long,
        ] {
            d.binding.placeholder_env = Some(e.into());
            assert_eq!(field(&d, &limits()), "placeholder_env", "{e}");
        }
    }

    #[test]
    fn private_cidrs_must_be_inside_the_operator_limit() {
        let mut d = draft();
        let mut l = limits();
        d.binding.allow_private_cidrs = vec!["10.1.0.0/16".parse().unwrap()];
        assert_eq!(field(&d, &l), "allow_private_cidrs");
        l.allow_private_cidrs = vec!["10.0.0.0/8".parse().unwrap()];
        assert_eq!(validate_draft(&d, &l), Ok(()));
        d.binding.allow_private_cidrs = vec!["192.168.0.0/16".parse().unwrap()];
        assert_eq!(field(&d, &l), "allow_private_cidrs");
    }

    #[test]
    fn upstream_ca_pem_must_parse_as_pem_certificates() {
        let mut d = draft();
        let good = "-----BEGIN CERTIFICATE-----\nMIIB\nabcd\n-----END CERTIFICATE-----\n";
        d.binding.upstream_ca_pem = Some(good.into());
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        d.binding.upstream_ca_pem = Some(format!("{good}{good}"));
        assert_eq!(validate_draft(&d, &limits()), Ok(()));
        for bad in [
            "garbage",
            "",
            "-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----",
            "-----BEGIN CERTIFICATE-----\nMI!B\n-----END CERTIFICATE-----",
            "-----BEGIN CERTIFICATE-----\nMIIB",
        ] {
            d.binding.upstream_ca_pem = Some(bad.into());
            assert_eq!(field(&d, &limits()), "upstream_ca_pem", "{bad}");
        }
    }

    #[test]
    fn the_secret_debug_is_redacted() {
        let mut s = secret(b"hunter2hunter2hunter2");
        s.client_secret = Some(Zeroizing::new(b"clientsecretvalue".to_vec()));
        let out = format!("{s:?}");
        assert!(out.contains("[REDACTED]"));
        assert!(!out.contains("hunter2") && !out.contains("clientsecret"));
        assert!(!format!("{:?}", draft()).contains("0123456789abcdef"));
    }

    #[test]
    fn the_error_names_the_field_only() {
        let mut d = draft();
        d.name = "SECRET-NAME".into();
        let e = validate_draft(&d, &limits()).unwrap_err();
        assert_eq!(e.to_string(), "invalid field: name");
    }

    #[test]
    fn find_overlap_cases() {
        assert!(find_overlap(&[p("a.x.com:443")], &[p("*.x.com:443")]));
        assert!(!find_overlap(&[p("a.x.com:443")], &[p("b.x.com:443")]));
        assert!(!find_overlap(&[], &[p("b.x.com:443")]));
    }

    #[test]
    fn state_round_trip() {
        use crate::credential::CredentialState as S;
        for s in [S::Active, S::Disabled, S::NeedsReauthorization, S::Unreadable] {
            assert_eq!(S::parse(s.as_str()), Some(s));
        }
        assert_eq!(S::parse("x"), None);
    }
}
