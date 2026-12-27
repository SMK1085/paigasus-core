// SPDX-License-Identifier: Apache-2.0

//! Reads the certificate and key files of `[grpc_tls]` into a rustls key.
//!
//! No key material goes into an error. The `Display` text of a PEM error of `rustls-pki-types`
//! holds the bytes of the bad line. So [`TlsLoadError`] holds only a path and a class. It never
//! keeps the error of a PEM or key parse.

use crate::config::GrpcTlsConfig;
use chrono::{DateTime, Utc};
use rustls::InconsistentKeys;
use rustls::pki_types::pem::{Error as PemError, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

/// A certificate chain and its key, ready for rustls. It has no `Debug` on purpose: it holds the
/// key.
pub struct LoadedCertificate {
    pub key: Arc<CertifiedKey>,
    /// `notBefore` of the leaf.
    pub not_before: DateTime<Utc>,
    /// `notAfter` of the leaf.
    pub not_after: DateTime<Utc>,
    /// SHA-256 over the SHA-256 of the certificate file and of the key file. It changes when the
    /// content of one of them changes.
    pub digest: [u8; 32],
}

impl LoadedCertificate {
    /// True when the leaf is valid at `now`.
    #[must_use]
    pub fn is_valid_at(&self, now: DateTime<Utc>) -> bool {
        self.not_before <= now && now < self.not_after
    }
}

/// Why a load failed: the file and the failure class.
#[derive(Debug, thiserror::Error)]
#[error("{}: {kind}", path.display())]
pub struct TlsLoadError {
    pub path: PathBuf,
    pub kind: TlsLoadErrorKind,
}

/// The failure classes of [`load`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TlsLoadErrorKind {
    #[error("cannot read the file ({0})")]
    Read(std::io::ErrorKind),
    #[error("no certificate in the file")]
    NoCertificate,
    #[error("no private key in the file (an encrypted key is not supported)")]
    NoPrivateKey,
    #[error("the PEM is not valid")]
    InvalidPem,
    #[error("a certificate cannot be parsed")]
    InvalidCertificate,
    #[error("the private key cannot be used")]
    InvalidKey,
    #[error("the key does not match the first certificate of the certificate file; the leaf must come first")]
    KeyMismatch,
}

/// Reads both files of `cfg`. It blocks, so an async caller uses `spawn_blocking`.
///
/// It does not check the dates of the leaf: see [`LoadedCertificate::is_valid_at`].
///
/// # Errors
/// [`TlsLoadError`] when a file cannot be read or used, or when the key does not match the leaf.
pub fn load(cfg: &GrpcTlsConfig) -> Result<LoadedCertificate, TlsLoadError> {
    let cert_pem = read(&cfg.cert_path)?;
    let key_pem = Zeroizing::new(read(&cfg.key_path)?);
    let cert_error = |kind| TlsLoadError { path: cfg.cert_path.clone(), kind };
    let key_error = |kind| TlsLoadError { path: cfg.key_path.clone(), kind };

    let chain = CertificateDer::pem_slice_iter(&cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| cert_error(TlsLoadErrorKind::InvalidPem))?;
    // Every certificate must parse. The dates are those of the first one, the leaf.
    let mut leaf_dates = None;
    for der in &chain {
        let dates = dates(der).ok_or_else(|| cert_error(TlsLoadErrorKind::InvalidCertificate))?;
        leaf_dates.get_or_insert(dates);
    }
    let (not_before, not_after) = leaf_dates.ok_or_else(|| cert_error(TlsLoadErrorKind::NoCertificate))?;

    let key = PrivateKeyDer::from_pem_slice(&key_pem).map_err(|e| {
        key_error(match e {
            PemError::NoItemsFound => TlsLoadErrorKind::NoPrivateKey,
            _ => TlsLoadErrorKind::InvalidPem,
        })
    })?;
    // `from_der` accepts `InconsistentKeys::Unknown`, as rustls does everywhere.
    let key = CertifiedKey::from_der(chain, key, &paigasus_tls::provider()).map_err(|e| match e {
        rustls::Error::InconsistentKeys(InconsistentKeys::KeyMismatch) => key_error(TlsLoadErrorKind::KeyMismatch),
        rustls::Error::InvalidCertificate(_) => cert_error(TlsLoadErrorKind::InvalidCertificate),
        _ => key_error(TlsLoadErrorKind::InvalidKey),
    })?;

    Ok(LoadedCertificate {
        key: Arc::new(key),
        not_before,
        not_after,
        digest: digest(&cert_pem, &key_pem),
    })
}

fn read(path: &Path) -> Result<Vec<u8>, TlsLoadError> {
    std::fs::read(path).map_err(|e| TlsLoadError {
        path: path.to_owned(),
        kind: TlsLoadErrorKind::Read(e.kind()),
    })
}

/// `notBefore` and `notAfter` of one certificate, or `None` when it cannot be parsed or when bytes
/// follow it.
fn dates(der: &[u8]) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let (rest, cert) = x509_parser::parse_x509_certificate(der).ok()?;
    if !rest.is_empty() {
        return None;
    }
    let validity = cert.validity();
    Some((
        DateTime::from_timestamp(validity.not_before.timestamp(), 0)?,
        DateTime::from_timestamp(validity.not_after.timestamp(), 0)?,
    ))
}

fn digest(cert_pem: &[u8], key_pem: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(Sha256::digest(cert_pem));
    hasher.update(Sha256::digest(key_pem));
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use chrono::{TimeZone, Utc};
    use p256::pkcs8::{DecodePrivateKey, PrivateKeyInfoRef};
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, date_time_ymd};
    use tempfile::TempDir;

    const MARKER: &str = "S3CRETKEYMATERIAL";

    struct Files {
        _dir: TempDir,
        cfg: GrpcTlsConfig,
    }

    fn files(cert: &str, key: &str) -> Files {
        let dir = tempfile::tempdir().unwrap();
        let cfg = GrpcTlsConfig {
            cert_path: dir.path().join("tls.crt"),
            key_path: dir.path().join("tls.key"),
        };
        std::fs::write(&cfg.cert_path, cert).unwrap();
        std::fs::write(&cfg.key_path, key).unwrap();
        Files { _dir: dir, cfg }
    }

    fn pair() -> (String, String) {
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&key).unwrap();
        (cert.pem(), key.serialize_pem())
    }

    fn pem_block(label: &str, der: &[u8]) -> String {
        format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", STANDARD.encode(der))
    }

    /// The PEM of a leaf, of the CA that signed it, and of the key of the leaf.
    fn chain() -> (String, String, String) {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::from_params(&ca_params, &ca_key);
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().signed_by(&key, &issuer).unwrap();
        (leaf.pem(), ca.pem(), key.serialize_pem())
    }

    fn assert_no_leak(e: &TlsLoadError) {
        let mut text = format!("{e} {e:?}");
        let mut src = std::error::Error::source(e);
        while let Some(s) = src {
            text.push_str(&format!("{s} {s:?}"));
            src = s.source();
        }
        assert!(!text.contains(MARKER), "{text}");
        assert!(text.contains(&e.path.display().to_string()));
    }

    /// The error of a load that must fail. `LoadedCertificate` has no `Debug`, so no `expect_err`.
    fn refused(cfg: &GrpcTlsConfig) -> TlsLoadError {
        let Err(e) = load(cfg) else { panic!("the load must fail") };
        assert_no_leak(&e);
        assert!(std::error::Error::source(&e).is_none());
        e
    }

    fn assert_refused(cert: &str, key: &str, kind: TlsLoadErrorKind, blamed: &str) -> TlsLoadError {
        let f = files(cert, key);
        let e = refused(&f.cfg);
        assert_eq!(e.kind, kind, "{e}");
        assert!(e.path.ends_with(blamed), "{e}");
        e
    }

    fn loaded(cert: &str, key: &str) -> LoadedCertificate {
        load(&files(cert, key).cfg).unwrap_or_else(|e| panic!("the load must pass: {e}"))
    }

    #[test]
    fn loads_a_matching_pair() {
        let ec = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&ec).unwrap().pem();
        let pkcs8 = ec.serialize_pem();
        assert!(pkcs8.contains("BEGIN PRIVATE KEY"));
        assert_eq!(loaded(&cert, &pkcs8).key.cert.len(), 1);

        // rcgen writes PKCS#8 only. `p256` writes the same key as SEC1.
        let sec1 = p256::SecretKey::from_pkcs8_pem(&pkcs8).unwrap().to_sec1_pem(Default::default()).unwrap();
        assert!(sec1.contains("BEGIN EC PRIVATE KEY"));
        assert_eq!(loaded(&cert, &sec1).key.cert.len(), 1);
    }

    #[test]
    fn loads_a_pkcs1_key() {
        let rsa = KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256).unwrap();
        let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&rsa).unwrap().pem();
        // rcgen writes PKCS#8 only. The private key octets of an RSA PKCS#8 key are its PKCS#1 form.
        let der = rsa.serialize_der();
        let info = PrivateKeyInfoRef::try_from(der.as_slice()).unwrap();
        let pkcs1 = pem_block("RSA PRIVATE KEY", info.private_key.as_bytes());
        assert_eq!(loaded(&cert, &pkcs1).key.cert.len(), 1);
    }

    #[test]
    fn bytes_after_the_der_of_a_certificate_are_refused() {
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["localhost".to_owned()]).unwrap().self_signed(&key).unwrap();
        let mut der = cert.der().to_vec();
        der.push(0);
        let long = pem_block("CERTIFICATE", &der);
        for chain in [long.clone(), format!("{}{long}", cert.pem())] {
            assert_refused(&chain, &key.serialize_pem(), TlsLoadErrorKind::InvalidCertificate, "tls.crt");
        }
    }

    #[test]
    fn loads_a_chain() {
        let (leaf, ca, key) = chain();
        assert_eq!(loaded(&format!("{leaf}{ca}"), &key).key.cert.len(), 2);
    }

    #[test]
    fn the_digest_follows_the_content_of_both_files() {
        let (cert, key) = pair();
        let first = loaded(&cert, &key).digest;
        assert_eq!(loaded(&cert, &key).digest, first);
        assert_ne!(loaded(&format!("{cert}\n"), &key).digest, first);
        assert_ne!(loaded(&cert, &format!("{key}\n")).digest, first);
    }

    #[test]
    fn a_missing_file_is_a_read_error() {
        let (cert, key) = pair();
        for missing in ["tls.crt", "tls.key"] {
            let f = files(&cert, &key);
            std::fs::remove_file(f.cfg.cert_path.with_file_name(missing)).unwrap();
            let e = refused(&f.cfg);
            assert_eq!(e.kind, TlsLoadErrorKind::Read(std::io::ErrorKind::NotFound));
            assert!(e.path.ends_with(missing), "{e}");
        }
    }

    #[test]
    fn an_empty_certificate_file_has_no_certificate() {
        let (_, key) = pair();
        assert_refused("", &key, TlsLoadErrorKind::NoCertificate, "tls.crt");
    }

    #[test]
    fn an_empty_or_encrypted_key_file_has_no_private_key() {
        let (cert, _) = pair();
        assert_refused(&cert, "", TlsLoadErrorKind::NoPrivateKey, "tls.key");
        let encrypted = format!("-----BEGIN ENCRYPTED PRIVATE KEY-----\n{MARKER}\n-----END ENCRYPTED PRIVATE KEY-----\n");
        assert_refused(&cert, &encrypted, TlsLoadErrorKind::NoPrivateKey, "tls.key");
    }

    #[test]
    fn damaged_pem_is_invalid_pem() {
        let (cert, key) = pair();
        let bad_start = format!("-----BEGIN {MARKER}\n");
        let bad_base64 = format!("-----BEGIN PRIVATE KEY-----\n{MARKER}!!!!\n-----END PRIVATE KEY-----\n");
        assert_refused(&cert, &bad_start, TlsLoadErrorKind::InvalidPem, "tls.key");
        assert_refused(&cert, &bad_base64, TlsLoadErrorKind::InvalidPem, "tls.key");
        assert_refused(&format!("{cert}{bad_start}"), &key, TlsLoadErrorKind::InvalidPem, "tls.crt");
    }

    #[test]
    fn key_bytes_that_do_not_parse_are_an_invalid_key() {
        let (cert, _) = pair();
        // Valid PEM and base64; the decoded bytes are the marker text, not a key.
        let key = "-----BEGIN PRIVATE KEY-----\nUzNDUkVUS0VZTUFURVJJQUw=\n-----END PRIVATE KEY-----\n";
        assert_refused(&cert, key, TlsLoadErrorKind::InvalidKey, "tls.key");
    }

    #[test]
    fn a_certificate_of_the_chain_that_does_not_parse_is_refused() {
        let (cert, key) = pair();
        let damaged = "-----BEGIN CERTIFICATE-----\nbm90IGEgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n";
        assert_refused(&format!("{cert}{damaged}"), &key, TlsLoadErrorKind::InvalidCertificate, "tls.crt");
    }

    #[test]
    fn the_key_of_another_certificate_does_not_match() {
        let (cert, _) = pair();
        let (_, other_key) = pair();
        assert_refused(&cert, &other_key, TlsLoadErrorKind::KeyMismatch, "tls.key");
    }

    #[test]
    fn an_intermediate_before_the_leaf_is_a_key_mismatch_that_says_so() {
        let (leaf, ca, key) = chain();
        let e = assert_refused(&format!("{ca}{leaf}"), &key, TlsLoadErrorKind::KeyMismatch, "tls.key");
        assert!(e.to_string().contains("the leaf must come first"), "{e}");
    }

    #[test]
    fn an_expired_leaf_loads_and_is_not_valid_now() {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
        params.not_before = date_time_ymd(2000, 1, 1);
        params.not_after = date_time_ymd(2001, 1, 1);
        let cert = params.self_signed(&key).unwrap();
        let got = loaded(&cert.pem(), &key.serialize_pem());

        let not_before = Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).unwrap();
        let not_after = Utc.with_ymd_and_hms(2001, 1, 1, 0, 0, 0).unwrap();
        assert_eq!((got.not_before, got.not_after), (not_before, not_after));
        assert!(!got.is_valid_at(Utc::now()));
        assert!(got.is_valid_at(not_before));
        assert!(!got.is_valid_at(not_after));
        assert!(!got.is_valid_at(not_before - chrono::TimeDelta::seconds(1)));
        assert!(got.is_valid_at(not_after - chrono::TimeDelta::seconds(1)));
    }
}
