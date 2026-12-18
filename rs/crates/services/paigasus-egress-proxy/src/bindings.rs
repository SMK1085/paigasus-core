// SPDX-License-Identifier: Apache-2.0

//! The credentials of a run and the route of each host (spec §7.2, §8.2).
//!
//! The binding of a credential comes from its seal, never from the `hosts` column: the column is
//! for display only. The worker can seal any plaintext, so the sealed binding is checked again here
//! with the limits of this sidecar (Review Focus 5, R2). A credential that fails the check is
//! skipped. Its hosts still block the egress-domain path, so the agent cannot send its own
//! `Authorization` to a credential host.

use std::str::FromStr as _;
use std::sync::Arc;

use paigasus_egress_core::address::intersect_private;
use paigasus_egress_core::seal::{self, OpenError, SealedCredential};
use paigasus_egress_core::{
    Binding, CredentialAad, CredentialKind, CredentialSecret, CredentialState, HostPattern, HostRules, Injection, KeyRing, covered_by, parse_domain_pattern, parse_host_pattern,
};
use uuid::Uuid;

use crate::config::EgressLimits;
use crate::store::{CredentialRow, RunContext};

/// A credential that a run may use.
#[derive(Debug)]
pub struct BoundCredential {
    pub id: Uuid,
    pub generation: i64,
    pub kind: CredentialKind,
    /// The sealed binding. `allow_private_cidrs` is already intersected with the operator limit.
    pub binding: Binding,
    pub secret: CredentialSecret,
    /// The header to inject. `None` for an OAuth kind: its header comes from the token.
    pub injection: Option<Arc<Injection>>,
}

/// Why a credential is left out of a run. The strings are the metric labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// The key is not in this key ring, the seal has another format version, or the plaintext
    /// does not parse. No state write: a newer seal during a rolling upgrade must stay readable.
    UnknownKey,
    /// The seal does not authenticate under a known key. The caller writes `unreadable` for an
    /// `active` row.
    AuthFailed,
    /// The sealed binding breaks a limit of this sidecar (a forged binding). No state write.
    InvalidBinding,
}

impl Skip {
    pub const ALL: [Skip; 3] = [Skip::UnknownKey, Skip::AuthFailed, Skip::InvalidBinding];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownKey => "unknown_key",
            Self::AuthFailed => "auth_failed",
            Self::InvalidBinding => "invalid_binding",
        }
    }
}

/// The result of [`bind_credentials`].
#[derive(Debug, Default)]
pub struct BindResult {
    /// Opened, valid and `active`.
    pub usable: Vec<Arc<BoundCredential>>,
    /// The display hosts of every row and the sealed hosts of every opened row.
    pub blocked: Vec<HostPattern>,
    /// `(id, generation, reason)` of each row that did not open or did not pass the checks.
    pub skipped: Vec<(Uuid, i64, Skip)>,
}

/// Open the seal of each row and check its binding. Rows in every state are opened, so the sealed
/// hosts of a disabled credential block too.
pub fn bind_credentials(ctx: &RunContext, rows: Vec<CredentialRow>, ring: &KeyRing, limits: &EgressLimits) -> BindResult {
    let mut out = BindResult::default();
    for row in rows {
        for display in &row.display_hosts {
            // A display host that does not parse cannot match a host, so it blocks nothing.
            if let Ok(pattern) = HostPattern::from_str(display) {
                push_unique(&mut out.blocked, pattern);
            }
        }
        let aad = CredentialAad {
            id: row.id,
            org: ctx.org,
            principal: ctx.principal,
            generation: row.generation,
        };
        let opened = match seal::open(ring, &aad.encode(), &row.sealed) {
            Ok(plaintext) => SealedCredential::from_plaintext(&plaintext),
            Err(e) => Err(e),
        };
        let sealed = match opened {
            Ok(sealed) => sealed,
            Err(OpenError::AuthFailed) => {
                out.skipped.push((row.id, row.generation, Skip::AuthFailed));
                continue;
            }
            Err(OpenError::UnknownKey | OpenError::Malformed) => {
                out.skipped.push((row.id, row.generation, Skip::UnknownKey));
                continue;
            }
        };
        for host in &sealed.binding.hosts {
            push_unique(&mut out.blocked, host.clone());
        }
        let Some(bound) = check_binding(row.id, row.generation, sealed, limits) else {
            out.skipped.push((row.id, row.generation, Skip::InvalidBinding));
            continue;
        };
        if row.state == CredentialState::Active {
            out.usable.push(Arc::new(bound));
        }
    }
    out
}

/// The checks of the sidecar on a sealed binding. `None` when one fails.
fn check_binding(id: Uuid, generation: i64, sealed: SealedCredential, limits: &EgressLimits) -> Option<BoundCredential> {
    let SealedCredential { kind, mut binding, secret, .. } = sealed;
    if binding.hosts.is_empty() {
        return None;
    }
    let rules = HostRules {
        allow_wildcard: binding.allow_wildcard,
        allowed_ports: &limits.allowed_ports,
    };
    for host in &binding.hosts {
        if parse_host_pattern(host.host(), host.port(), &rules).is_err() {
            return None;
        }
    }
    let injection = match kind {
        CredentialKind::StaticHeader { .. } | CredentialKind::Basic { .. } => Some(Arc::new(Injection::for_static(&kind, &secret).ok()?)),
        CredentialKind::OAuthRefresh { .. } | CredentialKind::OAuthClientCredentials { .. } => None,
    };
    binding.allow_private_cidrs = intersect_private(&binding.allow_private_cidrs, &limits.allow_private_cidrs);
    Some(BoundCredential {
        id,
        generation,
        kind,
        binding,
        secret,
        injection,
    })
}

fn push_unique(list: &mut Vec<HostPattern>, pattern: HostPattern) {
    if !list.contains(&pattern) {
        list.push(pattern);
    }
}

/// The agent's egress domains that the operator list covers, on a port in `allowed_ports`. An
/// entry that does not parse is dropped.
pub fn egress_intersection(agent: &[String], limit: &[HostPattern], allowed_ports: &[u16]) -> Vec<HostPattern> {
    let mut out = Vec::new();
    for entry in agent {
        if let Ok(pattern) = parse_domain_pattern(entry)
            && allowed_ports.contains(&pattern.port())
            && covered_by(&pattern, limit)
        {
            push_unique(&mut out, pattern);
        }
    }
    out
}

/// The bindings of a run at one moment.
#[derive(Debug, Default)]
pub struct RunBindings {
    pub usable: Vec<Arc<BoundCredential>>,
    pub blocked: Vec<HostPattern>,
    pub egress: Vec<HostPattern>,
}

/// What the proxy does with a `CONNECT` target.
#[derive(Debug, Clone)]
pub enum Route {
    /// Intercept and inject this credential (the host and the port match).
    Inject(Arc<BoundCredential>),
    /// Two usable credentials match (`ambiguous_binding`).
    Ambiguous,
    /// A credential host and port with no usable credential, or an egress domain whose host a
    /// credential names on any port (`credential_unusable`). Never the egress path.
    Unusable,
    /// An egress domain: intercept with no injection.
    Pass,
    /// No credential and no egress domain (`denied_host`).
    Deny,
}

impl RunBindings {
    /// The route of `host` and `port`. `host` is the normalized host of the `CONNECT`
    /// ([`paigasus_egress_core::Authority::host`]): lower case, no trailing dot.
    pub fn route(&self, host: &str, port: u16) -> Route {
        let mut found = self.usable.iter().filter(|c| c.binding.hosts.iter().any(|h| h.matches(host, port)));
        match (found.next(), found.next()) {
            (Some(_), Some(_)) => return Route::Ambiguous,
            (Some(one), None) => return Route::Inject(Arc::clone(one)),
            (None, _) => {}
        }
        if self.blocked.iter().any(|h| h.matches(host, port)) {
            return Route::Unusable;
        }
        if self.egress.iter().any(|h| h.matches(host, port)) {
            // Fail closed: the egress path forwards the agent's own headers, so it never reaches
            // a host that a credential of the run names, on any port.
            if self.blocked.iter().any(|h| h.matches(host, h.port())) {
                return Route::Unusable;
            }
            return Route::Pass;
        }
        Route::Deny
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use chrono::Utc;
    use paigasus_egress_core::{ClientAuth, HeaderFormat, KeyId};
    use zeroize::Zeroizing;

    use super::*;

    fn ring_of(byte: u8) -> KeyRing {
        let key = [byte; 32];
        KeyRing::new(vec![Zeroizing::new(key)], &KeyId::of(&key).to_hex()).unwrap()
    }

    fn ctx() -> RunContext {
        RunContext {
            org: Uuid::from_u128(1),
            principal: Uuid::from_u128(2),
            agent: Uuid::from_u128(3),
            started_at: Utc::now(),
            egress_domains: Vec::new(),
        }
    }

    fn limits() -> EgressLimits {
        EgressLimits {
            allow_domains: vec![pat("api.test:443"), pat("*.cdn.test:443")],
            allowed_ports: vec![443, 8443],
            allow_private_cidrs: vec!["10.0.0.0/8".parse().unwrap()],
            deny_cidrs: Vec::new(),
            strip_headers: Vec::new(),
            max_runs: 256,
            max_connections_per_run: 64,
        }
    }

    fn pat(s: &str) -> HostPattern {
        s.parse().unwrap()
    }

    fn binding(hosts: &[&str], allow_wildcard: bool) -> Binding {
        Binding {
            hosts: hosts.iter().map(|h| pat(h)).collect(),
            allow_wildcard,
            allow_private_cidrs: Vec::new(),
            upstream_ca_pem: None,
            placeholder_env: None,
        }
    }

    fn static_kind() -> CredentialKind {
        CredentialKind::StaticHeader {
            header: "authorization".into(),
            format: HeaderFormat::Bearer,
        }
    }

    fn plaintext(kind: CredentialKind, binding: Binding) -> Zeroizing<Vec<u8>> {
        SealedCredential {
            v: 1,
            kind,
            binding,
            secret: CredentialSecret {
                value: Zeroizing::new(b"a-secret-value-of-24-byte".to_vec()),
                client_secret: None,
            },
        }
        .to_plaintext()
    }

    /// A row of `id` whose blob is sealed under `ring` for `aad`.
    fn row_with(ring: &KeyRing, aad: CredentialAad, id: u128, generation: i64, state: CredentialState, plain: &[u8], display: &[&str]) -> CredentialRow {
        let blob = seal::seal(ring, &aad.encode(), plain).unwrap();
        CredentialRow {
            id: Uuid::from_u128(id),
            generation,
            state,
            key_id: blob.key_id,
            sealed: Zeroizing::new(blob.bytes),
            display_hosts: display.iter().map(|d| (*d).to_owned()).collect(),
        }
    }

    fn aad_for(id: u128, generation: i64) -> CredentialAad {
        CredentialAad {
            id: Uuid::from_u128(id),
            org: ctx().org,
            principal: ctx().principal,
            generation,
        }
    }

    /// A well-sealed active row with `binding`; the display hosts are the sealed hosts.
    fn row(ring: &KeyRing, id: u128, state: CredentialState, binding: Binding) -> CredentialRow {
        let display: Vec<String> = binding.hosts.iter().map(ToString::to_string).collect();
        let display: Vec<&str> = display.iter().map(String::as_str).collect();
        row_with(ring, aad_for(id, 1), id, 1, state, &plaintext(static_kind(), binding), &display)
    }

    fn run_bindings(result: BindResult, egress: &[&str]) -> RunBindings {
        RunBindings {
            usable: result.usable,
            blocked: result.blocked,
            egress: egress.iter().map(|e| parse_domain_pattern(e).unwrap()).collect(),
        }
    }

    fn route_name(route: &Route) -> String {
        match route {
            Route::Inject(c) => format!("inject {}", c.id.as_u128()),
            Route::Ambiguous => "ambiguous".into(),
            Route::Unusable => "unusable".into(),
            Route::Pass => "pass".into(),
            Route::Deny => "deny".into(),
        }
    }

    #[test]
    fn route_cases() {
        let ring = ring_of(9);
        let rows = vec![
            row(&ring, 10, CredentialState::Active, binding(&["api.test:443"], false)),
            row(&ring, 11, CredentialState::Active, binding(&["*.multi.test:443"], true)),
            row(&ring, 12, CredentialState::Active, binding(&["a.multi.test:443"], false)),
            row(&ring, 13, CredentialState::Disabled, binding(&["off.test:443"], false)),
            row(&ring, 14, CredentialState::Active, binding(&["port.test:8443"], false)),
        ];
        let result = bind_credentials(&ctx(), rows, &ring, &limits());
        assert!(result.skipped.is_empty(), "{:?}", result.skipped);
        let b = run_bindings(result, &["open.test", "off.test", "api.test", "port.test"]);
        for (host, port, want) in [
            ("api.test", 443, "inject 10"),
            ("b.multi.test", 443, "inject 11"),
            ("a.multi.test", 443, "ambiguous"),
            // A disabled credential blocks its host, even when the host is an egress domain.
            ("off.test", 443, "unusable"),
            ("open.test", 443, "pass"),
            ("other.test", 443, "deny"),
            // An egress domain is only for port 443.
            ("open.test", 8443, "deny"),
            ("port.test", 8443, "inject 14"),
            // A credential for `port.test:8443` blocks the egress path of `port.test:443` too:
            // the agent's own headers never reach a credential host, on any port.
            ("port.test", 443, "unusable"),
            // Not an egress domain on 8443: denied as any other host.
            ("api.test", 8443, "deny"),
        ] {
            assert_eq!(route_name(&b.route(host, port)), want, "{host}:{port}");
        }
    }

    #[test]
    fn an_oauth_credential_is_usable_with_no_static_injection() {
        let ring = ring_of(9);
        let kind = CredentialKind::OAuthClientCredentials {
            token_url: "https://idp.test/token".into(),
            client_id: "c".into(),
            scopes: Vec::new(),
            audience: None,
            client_auth: ClientAuth::ClientSecretBasic,
        };
        let r = row_with(
            &ring,
            aad_for(20, 1),
            20,
            1,
            CredentialState::Active,
            &plaintext(kind, binding(&["api.test:443"], false)),
            &["api.test:443"],
        );
        let result = bind_credentials(&ctx(), vec![r], &ring, &limits());
        assert_eq!(result.usable.len(), 1);
        assert!(result.usable[0].injection.is_none());
        let r = row(&ring, 21, CredentialState::Active, binding(&["api.test:443"], false));
        let result = bind_credentials(&ctx(), vec![r], &ring, &limits());
        assert!(result.usable[0].injection.is_some(), "positive control: a static kind injects");
    }

    #[test]
    fn a_forged_binding_with_a_public_suffix_wildcard_is_skipped() {
        let ring = ring_of(9);
        // The worker sealed `*.com:443`; the display column shows a harmless host.
        for (forged, allow_wildcard) in [("*.com:443", true), ("*.example.test:443", false)] {
            let r = row_with(
                &ring,
                aad_for(30, 1),
                30,
                1,
                CredentialState::Active,
                &plaintext(static_kind(), binding(&["api.test:443", forged], allow_wildcard)),
                &["api.test:443"],
            );
            let result = bind_credentials(&ctx(), vec![r], &ring, &limits());
            assert!(result.usable.is_empty(), "{forged}");
            assert_eq!(result.skipped, vec![(Uuid::from_u128(30), 1, Skip::InvalidBinding)], "{forged}");
            // Its display host and its sealed hosts still block the egress path.
            let b = run_bindings(result, &["api.test", "x.example.test"]);
            assert_eq!(route_name(&b.route("api.test", 443)), "unusable", "{forged}");
        }
        // Positive control: a wildcard below a registrable domain binds.
        let r = row(&ring, 31, CredentialState::Active, binding(&["*.example.test:443"], true));
        let result = bind_credentials(&ctx(), vec![r], &ring, &limits());
        assert_eq!(result.usable.len(), 1, "{:?}", result.skipped);
    }

    #[test]
    fn a_sealed_port_outside_allowed_ports_is_skipped() {
        let ring = ring_of(9);
        let r = row(&ring, 40, CredentialState::Active, binding(&["api.test:22"], false));
        let result = bind_credentials(&ctx(), vec![r], &ring, &limits());
        assert!(result.usable.is_empty());
        assert_eq!(result.skipped, vec![(Uuid::from_u128(40), 1, Skip::InvalidBinding)]);
        assert!(result.blocked.contains(&pat("api.test:22")));
        let r = row(&ring, 41, CredentialState::Active, binding(&["api.test:8443"], false));
        assert_eq!(bind_credentials(&ctx(), vec![r], &ring, &limits()).usable.len(), 1, "positive control");
    }

    #[test]
    fn a_header_name_that_cannot_be_injected_is_skipped() {
        let ring = ring_of(9);
        let kind = CredentialKind::StaticHeader {
            header: "bad header".into(),
            format: HeaderFormat::Raw,
        };
        let r = row_with(&ring, aad_for(45, 1), 45, 1, CredentialState::Active, &plaintext(kind, binding(&["api.test:443"], false)), &[]);
        let result = bind_credentials(&ctx(), vec![r], &ring, &limits());
        assert!(result.usable.is_empty());
        assert_eq!(result.skipped, vec![(Uuid::from_u128(45), 1, Skip::InvalidBinding)]);
    }

    fn sealed_header_result(header: &str) -> BindResult {
        let ring = ring_of(9);
        let kind = CredentialKind::StaticHeader {
            header: header.into(),
            format: HeaderFormat::Raw,
        };
        let r = row_with(
            &ring,
            aad_for(46, 1),
            46,
            1,
            CredentialState::Active,
            &plaintext(kind, binding(&["api.test:443"], false)),
            &["api.test:443"],
        );
        bind_credentials(&ctx(), vec![r], &ring, &limits())
    }

    fn assert_invalid_binding(header: &str) {
        let result = sealed_header_result(header);
        assert!(result.usable.is_empty(), "{header}");
        assert_eq!(result.skipped, vec![(Uuid::from_u128(46), 1, Skip::InvalidBinding)], "{header}");
        assert!(result.blocked.contains(&pat("api.test:443")), "{header}");
        let b = run_bindings(result, &[]);
        assert_eq!(route_name(&b.route("api.test", 443)), "unusable", "{header}");
    }

    #[test]
    fn a_sealed_cookie_header_is_an_invalid_binding() {
        for h in ["cookie", "Cookie"] {
            assert_invalid_binding(h);
        }
    }

    #[test]
    fn a_sealed_forwarded_header_is_an_invalid_binding() {
        for h in ["proxy-x", "x-forwarded-for"] {
            assert_invalid_binding(h);
        }
    }

    #[test]
    fn another_static_header_is_still_usable() {
        assert_eq!(sealed_header_result("x-api-key").usable.len(), 1);
    }

    #[test]
    fn an_unknown_key_and_a_newer_seal_version_skip_without_a_write() {
        let ring = ring_of(9);
        let other = ring_of(8);
        let good = plaintext(static_kind(), binding(&["api.test:443"], false));
        // Sealed under a key that this ring does not hold.
        let unknown = row_with(&other, aad_for(50, 1), 50, 1, CredentialState::Active, &good, &["api.test:443"]);
        // A newer seal format version.
        let mut newer = row_with(&ring, aad_for(51, 1), 51, 1, CredentialState::Active, &good, &["api.test:443"]);
        newer.sealed[0] = 2;
        // A plaintext that does not parse (a newer plaintext version).
        let unparsed = row_with(&ring, aad_for(52, 1), 52, 1, CredentialState::Active, br#"{"v":2}"#, &["api.test:443"]);
        let result = bind_credentials(&ctx(), vec![unknown, newer, unparsed], &ring, &limits());
        assert!(result.usable.is_empty());
        assert_eq!(
            result.skipped,
            vec![
                (Uuid::from_u128(50), 1, Skip::UnknownKey),
                (Uuid::from_u128(51), 1, Skip::UnknownKey),
                (Uuid::from_u128(52), 1, Skip::UnknownKey),
            ]
        );
    }

    #[test]
    fn an_auth_failure_is_reported_for_unreadable() {
        let ring = ring_of(9);
        let good = plaintext(static_kind(), binding(&["api.test:443"], false));
        let base = aad_for(60, 1);
        // Each field of the AAD on its own: the blob was sealed for another row identity.
        let cases = [
            CredentialAad { id: Uuid::from_u128(99), ..base },
            CredentialAad { org: Uuid::from_u128(99), ..base },
            CredentialAad {
                principal: Uuid::from_u128(99),
                ..base
            },
            CredentialAad { generation: 2, ..base },
        ];
        for sealed_for in cases {
            let r = row_with(&ring, sealed_for, 60, 1, CredentialState::Active, &good, &["api.test:443"]);
            let result = bind_credentials(&ctx(), vec![r], &ring, &limits());
            assert!(result.usable.is_empty(), "{sealed_for:?}");
            assert_eq!(result.skipped, vec![(Uuid::from_u128(60), 1, Skip::AuthFailed)], "{sealed_for:?}");
        }
        let r = row_with(&ring, base, 60, 1, CredentialState::Active, &good, &["api.test:443"]);
        assert_eq!(bind_credentials(&ctx(), vec![r], &ring, &limits()).usable.len(), 1, "positive control");
    }

    #[test]
    fn the_display_hosts_of_a_skipped_credential_still_block() {
        let ring = ring_of(9);
        let other = ring_of(8);
        let good = plaintext(static_kind(), binding(&["sealed.test:443"], false));
        let unknown = row_with(&other, aad_for(70, 1), 70, 1, CredentialState::Active, &good, &["shown.test:443"]);
        let failed = row_with(&ring, aad_for(71, 2), 71, 1, CredentialState::Active, &good, &["failed.test:443"]);
        let result = bind_credentials(&ctx(), vec![unknown, failed], &ring, &limits());
        let b = run_bindings(result, &["shown.test", "failed.test", "sealed.test"]);
        assert_eq!(route_name(&b.route("shown.test", 443)), "unusable");
        assert_eq!(route_name(&b.route("failed.test", 443)), "unusable");
        // The sealed host of a blob that did not open is unknown, so it is an egress domain.
        assert_eq!(route_name(&b.route("sealed.test", 443)), "pass");
    }

    #[test]
    fn the_sealed_hosts_of_an_opened_row_block() {
        let ring = ring_of(9);
        // The display column of each row names another host than its seal.
        let disabled = row_with(
            &ring,
            aad_for(75, 1),
            75,
            1,
            CredentialState::Disabled,
            &plaintext(static_kind(), binding(&["off.test:443"], false)),
            &["shown-off.test:443"],
        );
        let forged = row_with(
            &ring,
            aad_for(76, 1),
            76,
            1,
            CredentialState::Active,
            &plaintext(static_kind(), binding(&["bad.test:22"], false)),
            &["shown-bad.test:443"],
        );
        let result = bind_credentials(&ctx(), vec![disabled, forged], &ring, &limits());
        assert!(result.usable.is_empty());
        let b = run_bindings(result, &["off.test", "open.test"]);
        assert_eq!(route_name(&b.route("off.test", 443)), "unusable");
        assert_eq!(route_name(&b.route("bad.test", 22)), "unusable");
        assert_eq!(route_name(&b.route("open.test", 443)), "pass", "positive control");
    }

    #[test]
    fn a_credential_host_on_another_port_never_takes_the_egress_path() {
        let ring = ring_of(9);
        let r = row(&ring, 90, CredentialState::Active, binding(&["h.test:8443"], false));
        let b = run_bindings(bind_credentials(&ctx(), vec![r], &ring, &limits()), &["h.test", "other.test"]);
        assert_eq!(route_name(&b.route("h.test", 443)), "unusable");
        assert_eq!(route_name(&b.route("h.test", 8443)), "inject 90", "the bound port still injects");
        assert_eq!(route_name(&b.route("other.test", 443)), "pass", "positive control");
    }

    #[test]
    fn private_cidrs_are_intersected_with_the_operator_limit() {
        let ring = ring_of(9);
        let mut b = binding(&["api.test:443"], false);
        b.allow_private_cidrs = vec!["10.1.0.0/16".parse().unwrap(), "192.168.0.0/16".parse().unwrap(), "10.0.0.0/7".parse().unwrap()];
        let result = bind_credentials(&ctx(), vec![row(&ring, 80, CredentialState::Active, b)], &ring, &limits());
        let kept: Vec<IpAddr> = result.usable[0].binding.allow_private_cidrs.iter().map(|n| n.addr()).collect();
        assert_eq!(kept, vec!["10.1.0.0".parse::<IpAddr>().unwrap()]);
    }

    #[test]
    fn egress_intersection_drops_a_port_outside_allowed_ports() {
        let limit = limits().allow_domains;
        let agent = vec!["api.test".to_owned()];
        assert!(egress_intersection(&agent, &limit, &[8443]).is_empty());
    }

    #[test]
    fn egress_intersection_keeps_only_covered_entries() {
        let limit = limits().allow_domains;
        let agent: Vec<String> = ["api.test", "a.cdn.test", "*.cdn.test", "other.test", "*.other.test", "Bad.Test", "10.0.0.1", "api.test"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let got: Vec<String> = egress_intersection(&agent, &limit, &[443]).iter().map(ToString::to_string).collect();
        assert_eq!(got, vec!["api.test:443", "a.cdn.test:443", "*.cdn.test:443"]);
    }
}
