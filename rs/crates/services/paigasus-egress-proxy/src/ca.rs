// SPDX-License-Identifier: Apache-2.0

//! The per-run CA and its leaf certificates (SMA-921, spec section on the run CA).
//!
//! A run gets its own CA. The CA carries X.509 name constraints: the permitted DNS subtrees are
//! the hosts of the run (`invalid` when there are none), and `0.0.0.0/0` and `::/0` are excluded.
//! A client that enforces name constraints refuses a leaf outside the subtrees. webpki does this on
//! the full chain. A stolen CA key can still sign any certificate; a client that does not enforce
//! the constraints would accept it.
//!
//! The CA declares `pathLenConstraint` 0 and a validity end. webpki (rustls 0.23.48) does not
//! enforce the path length or the validity of a trust anchor (measured). These two are
//! declarations only. The guarantees rest on the key staying in the sidecar, on the name
//! constraints and on the per-run bundle. The bundle that the agent trusts also holds the WebPKI
//! roots (spec section 9.2), so the agent does not trust only this CA.
//!
//! Residual: `rcgen` 0.14 `KeyPair` keeps its PKCS#8 DER in a plain `Vec` and does not zeroize it
//! on drop. The CA `Issuer` owns such a `KeyPair` until the `RunCa` drops. A leaf `KeyPair`
//! and the `PrivatePkcs8KeyDer` that the leaf signing key is loaded from are plain copies too.
//! The patch of rcgen is out of scope. Core dumps are off (`hardening.rs`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use paigasus_egress_core::HostPattern;
use rcgen::{BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use time::OffsetDateTime;

/// The most leaf certificates one run may mint (spec limits).
pub const MAX_LEAVES_PER_RUN: usize = 256;

/// The only host that a run without any permitted host may reach.
const NO_HOSTS_SUBTREE: &str = "invalid";

/// How far before now the CA and the leaf start, for a small clock difference with the agent.
const BACKDATE_SECONDS: i64 = 300;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CaError {
    #[error("the run has reached the limit of leaf certificates")]
    LeafCapReached,
    #[error("the certificate could not be built")]
    Build,
}

/// The leaf certificates of one run, by host. At most `MAX_LEAVES_PER_RUN`.
#[derive(Default)]
struct LeafCache {
    leaves: HashMap<String, Arc<CertifiedKey>>,
}

/// The CA of one run.
pub struct RunCa {
    ca_pem: String,
    ca_der: CertificateDer<'static>,
    issuer: Issuer<'static, KeyPair>,
    not_after: DateTime<Utc>,
    /// The permitted DNS subtrees, without the `invalid` placeholder of a run with no host.
    subtrees: Vec<String>,
    leaves: Mutex<LeafCache>,
}

impl RunCa {
    /// Make the CA of one run. `permitted` are the hosts the run may reach. `not_after` is the end
    /// of the CA and of every leaf.
    pub fn new(permitted: &[HostPattern], not_after: DateTime<Utc>) -> Result<RunCa, CaError> {
        let now = Utc::now();
        if not_after <= now {
            return Err(CaError::Build);
        }
        let mut subtrees: Vec<String> = Vec::new();
        for pattern in permitted {
            let host = pattern.host();
            let base = host.strip_prefix("*.").unwrap_or(host).to_ascii_lowercase();
            if !subtrees.contains(&base) {
                subtrees.push(base);
            }
        }
        let permitted_subtrees = subtrees.clone();
        if subtrees.is_empty() {
            subtrees.push(NO_HOSTS_SUBTREE.to_owned());
        }

        let mut params = CertificateParams::new(Vec::<String>::new()).map_err(|_| CaError::Build)?;
        let (not_before, not_after_odt) = validity(now, not_after)?;
        params.not_before = not_before;
        params.not_after = not_after_odt;
        params.distinguished_name = DistinguishedName::new();
        params.distinguished_name.push(DnType::CommonName, "paigasus run ca");
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params.name_constraints = Some(NameConstraints {
            permitted_subtrees: subtrees.into_iter().map(GeneralSubtree::DnsName).collect(),
            excluded_subtrees: vec![
                GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([0; 4], 0)),
                GeneralSubtree::IpAddress(CidrSubnet::from_v6_prefix([0; 16], 0)),
            ],
        });

        let key = KeyPair::generate().map_err(|_| CaError::Build)?;
        let cert = params.self_signed(&key).map_err(|_| CaError::Build)?;
        Ok(RunCa {
            ca_pem: cert.pem(),
            ca_der: cert.der().clone(),
            issuer: Issuer::new(params, key),
            not_after,
            subtrees: permitted_subtrees,
            leaves: Mutex::new(LeafCache::default()),
        })
    }

    /// True when the name constraints of this CA permit every host that `pattern` matches: its
    /// base (without `*.`) is a permitted subtree or a name below one. The re-check keeps a
    /// reloaded credential only when the CA permits each of its hosts (spec §7.3).
    pub fn permits(&self, pattern: &HostPattern) -> bool {
        let host = pattern.host();
        let base = host.strip_prefix("*.").unwrap_or(host).to_ascii_lowercase();
        self.subtrees
            .iter()
            .any(|tree| base == *tree || base.strip_suffix(tree.as_str()).is_some_and(|head| head.ends_with('.')))
    }

    /// The CA certificate in PEM form, for the trust store of the agent.
    pub fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    /// The end of the CA and of every leaf.
    pub fn not_after(&self) -> DateTime<Utc> {
        self.not_after
    }

    /// The CA certificate in DER form.
    pub fn ca_der(&self) -> &CertificateDer<'static> {
        &self.ca_der
    }

    /// The leaf certificate for `host`. A cached host returns the cached key. The CA name
    /// constraints, not this function, refuse a host outside the run: this function has no subtree
    /// check of its own.
    pub fn leaf(&self, host: &str) -> Result<Arc<CertifiedKey>, CaError> {
        let mut cache = self.leaves.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(found) = cache.leaves.get(host) {
            return Ok(Arc::clone(found));
        }
        if cache.leaves.len() >= MAX_LEAVES_PER_RUN {
            return Err(CaError::LeafCapReached);
        }
        let minted = Arc::new(self.mint(host)?);
        cache.leaves.insert(host.to_owned(), Arc::clone(&minted));
        Ok(minted)
    }

    fn mint(&self, host: &str) -> Result<CertifiedKey, CaError> {
        let mut params = CertificateParams::new(vec![host.to_owned()]).map_err(|_| CaError::Build)?;
        let (not_before, not_after) = validity(Utc::now(), self.not_after)?;
        params.not_before = not_before;
        params.not_after = not_after;
        params.distinguished_name = DistinguishedName::new();
        params.distinguished_name.push(DnType::CommonName, host);
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let key = KeyPair::generate().map_err(|_| CaError::Build)?;
        let cert = params.signed_by(&key, &self.issuer).map_err(|_| CaError::Build)?;
        let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let signing = paigasus_tls::provider().key_provider.load_private_key(private).map_err(|_| CaError::Build)?;
        Ok(CertifiedKey::new(vec![cert.der().clone()], signing))
    }
}

/// The validity window: a few minutes before `now`, up to `not_after`.
fn validity(now: DateTime<Utc>, not_after: DateTime<Utc>) -> Result<(OffsetDateTime, OffsetDateTime), CaError> {
    let start = OffsetDateTime::from_unix_timestamp(now.timestamp() - BACKDATE_SECONDS).map_err(|_| CaError::Build)?;
    let end = OffsetDateTime::from_unix_timestamp(not_after.timestamp()).map_err(|_| CaError::Build)?;
    Ok((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::RootCertStore;
    use rustls::client::WebPkiServerVerifier;
    use rustls::client::danger::ServerCertVerifier;
    use rustls::pki_types::{ServerName, UnixTime};

    fn pat(s: &str) -> HostPattern {
        s.parse().unwrap()
    }

    fn far() -> DateTime<Utc> {
        Utc::now() + chrono::Duration::hours(1)
    }

    fn verifier(root: &CertificateDer<'static>) -> Arc<WebPkiServerVerifier> {
        let mut roots = RootCertStore::empty();
        roots.add(root.clone()).unwrap();
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots), paigasus_tls::provider()).build().unwrap()
    }

    fn verify_at(root: &CertificateDer<'static>, chain: &[CertificateDer<'static>], host: &str, at: DateTime<Utc>) -> Result<(), rustls::Error> {
        let name = ServerName::try_from(host.to_owned()).unwrap();
        verifier(root)
            .verify_server_cert(&chain[0], &chain[1..], &name, &[], UnixTime::since_unix_epoch(std::time::Duration::from_secs(at.timestamp() as u64)))
            .map(|_| ())
    }

    fn verify_leaf(ca: &RunCa, host: &str) -> Result<(), rustls::Error> {
        let leaf = ca.leaf(host).expect("the leaf is minted");
        verify_at(ca.ca_der(), &leaf.cert, host, Utc::now())
    }

    fn is_name_constraint_error(err: &rustls::Error) -> bool {
        format!("{err:?}").contains("NameConstraint")
    }

    #[test]
    fn a_leaf_for_a_bound_host_verifies() {
        let ca = RunCa::new(&[pat("api.example.com:443"), pat("*.x.com:443")], far()).unwrap();
        verify_leaf(&ca, "api.example.com").unwrap();
        verify_leaf(&ca, "a.x.com").unwrap();
    }

    #[test]
    fn a_leaf_outside_the_subtrees_fails_name_constraints() {
        let ca = RunCa::new(&[pat("api.example.com:443"), pat("*.x.com:443")], far()).unwrap();
        let err = verify_leaf(&ca, "evil.test").unwrap_err();
        assert!(is_name_constraint_error(&err), "{err:?}");
        let err = verify_leaf(&ca, "other.example.com").unwrap_err();
        assert!(is_name_constraint_error(&err), "{err:?}");
    }

    #[test]
    fn a_run_with_no_hosts_permits_only_invalid() {
        let ca = RunCa::new(&[], far()).unwrap();
        verify_leaf(&ca, "invalid").unwrap();
        let err = verify_leaf(&ca, "a.test").unwrap_err();
        assert!(is_name_constraint_error(&err), "{err:?}");
    }

    #[test]
    fn an_ip_leaf_is_refused_by_the_excluded_ranges() {
        let ca = RunCa::new(&[pat("api.example.com:443")], far()).unwrap();
        for ip in ["127.0.0.1", "10.1.2.3", "::1"] {
            let leaf = ca.leaf(ip).expect("an IP leaf is minted");
            let name = ServerName::try_from(ip.to_owned()).unwrap();
            let err = verifier(ca.ca_der()).verify_server_cert(&leaf.cert[0], &[], &name, &[], UnixTime::now()).unwrap_err();
            assert!(is_name_constraint_error(&err), "{ip}: {err:?}");
        }
    }

    #[test]
    fn the_ca_has_path_len_0() {
        let ca = RunCa::new(&[pat("a.test:443")], far()).unwrap();
        // MEASURED: webpki (rustls 0.23.48) does NOT enforce the `pathLenConstraint` of a trust
        // anchor. A chain root -> sub CA -> leaf verifies, so a verifier test cannot bite. The
        // test reads the BasicConstraints value in the DER instead: OID 2.5.29.19, then the
        // value SEQUENCE { BOOLEAN TRUE, INTEGER 0 }. A CA with no path length encodes
        // SEQUENCE { BOOLEAN TRUE } only.
        let der: &[u8] = ca.ca_der();
        let oid = [0x06, 0x03, 0x55, 0x1d, 0x13];
        let at = der.windows(oid.len()).position(|w| w == oid).expect("a BasicConstraints extension");
        let value = [0x30, 0x06, 0x01, 0x01, 0xff, 0x02, 0x01, 0x00];
        let tail = &der[at + oid.len()..];
        assert!(tail.windows(value.len()).take(8).any(|w| w == value), "pathLenConstraint 0 is missing");
    }

    #[test]
    fn the_ca_is_not_a_leaf_and_signs_only_certificates() {
        // The key usage `keyCertSign` and `cRLSign` are in the CA certificate: bits 5 and 6 of
        // the KeyUsage bit string, `06` unused-bits 1, value `0x06`.
        let ca = RunCa::new(&[pat("a.test:443")], far()).unwrap();
        let der: &[u8] = ca.ca_der();
        let oid = [0x06, 0x03, 0x55, 0x1d, 0x0f];
        let at = der.windows(oid.len()).position(|w| w == oid).expect("a KeyUsage extension");
        let bits = [0x03, 0x02, 0x01, 0x06];
        assert!(der[at..].windows(bits.len()).take(12).any(|w| w == bits), "keyCertSign + cRLSign");
    }

    #[test]
    fn the_leaf_cache_returns_the_same_key_and_stops_at_256() {
        let ca = RunCa::new(&[pat("*.x.com:443")], far()).unwrap();
        let first = ca.leaf("h0.x.com").unwrap();
        for i in 1..MAX_LEAVES_PER_RUN {
            ca.leaf(&format!("h{i}.x.com")).unwrap();
        }
        assert_eq!(ca.leaf("h256.x.com").unwrap_err(), CaError::LeafCapReached);
        let again = ca.leaf("h0.x.com").unwrap();
        assert!(Arc::ptr_eq(&first, &again));
    }

    #[test]
    fn the_ca_and_leaf_expire_at_not_after() {
        let not_after = Utc::now() + chrono::Duration::minutes(10);
        let ca = RunCa::new(&[pat("a.test:443")], not_after).unwrap();
        let leaf = ca.leaf("a.test").unwrap();
        let just_before = not_after - chrono::Duration::seconds(5);
        verify_at(ca.ca_der(), &leaf.cert, "a.test", just_before).unwrap();
        // webpki does not check the validity of a trust anchor, so the CA end date is read from
        // the DER: an ASN.1 UTCTime, `YYMMDDHHMMSSZ`.
        let utc_time = not_after.format("%y%m%d%H%M%SZ").to_string();
        let der: &[u8] = ca.ca_der();
        assert!(der.windows(utc_time.len()).any(|w| w == utc_time.as_bytes()), "CA not_after {utc_time}");
        let just_after = not_after + chrono::Duration::seconds(5);
        let err = verify_at(ca.ca_der(), &leaf.cert, "a.test", just_after).unwrap_err();
        assert!(format!("{err:?}").contains("Expired"), "{err:?}");
    }

    #[test]
    fn permits_agrees_with_the_name_constraints() {
        let ca = RunCa::new(&[pat("api.example.com:443"), pat("*.x.com:443")], far()).unwrap();
        // (pattern, a host that the pattern matches, permitted)
        let cases = [
            ("api.example.com:443", "api.example.com", true),
            ("a.api.example.com:443", "a.api.example.com", true),
            ("*.x.com:443", "a.x.com", true),
            ("x.com:8443", "x.com", true),
            ("other.example.com:443", "other.example.com", false),
            ("example.com:443", "example.com", false),
            ("evilx.com:443", "evilx.com", false),
            // The pattern also matches `evil.com`, which is outside `x.com`.
            ("*.com:443", "evil.com", false),
            ("evil.test:443", "evil.test", false),
        ];
        for (pattern, host, permitted) in cases {
            assert_eq!(ca.permits(&pat(pattern)), permitted, "{pattern}");
            assert_eq!(verify_leaf(&ca, host).is_ok(), permitted, "{pattern}: the verifier agrees");
        }
        // A run with no host permits nothing (`invalid` is only a placeholder subtree, and a
        // host pattern cannot name it).
        let none = RunCa::new(&[], far()).unwrap();
        assert!(!none.permits(&pat("a.test:443")));
        assert!(!none.permits(&pat("a.invalid:443")));
    }

    #[test]
    fn a_past_not_after_is_refused() {
        let past = Utc::now() - chrono::Duration::hours(1);
        assert_eq!(RunCa::new(&[], past).err(), Some(CaError::Build));
    }
}
