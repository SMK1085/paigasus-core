// SPDX-License-Identifier: Apache-2.0

//! The harness of the tests of the usage export targets.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use paigasus_iam_core::model_registry::RecordState;
use paigasus_iam_core::{ExportBackend, OrganizationId, UsageExportRow};
use paigasus_kernel::Prn;
use paigasus_model_seal::{KeyRing, RecipientPublicKey, UsageExportAad, seal_usage_export};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{UsageExportDeps, UsageExportService};
use crate::application::authorize::Authorize;
use crate::application::fakes::{FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeUnitOfWork, FixedClock, InMemoryUsageExports, SeqIds, TenancyStore, seed_org, tenancy_nodes};
use crate::application::models::FileSealer;

// RFC 7748 section 6.1 key pairs (Alice and Bob). The first is the old key.
pub(super) const OLD_SK: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
pub(super) const OLD_PK: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
pub(super) const NEW_SK: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
pub(super) const NEW_PK: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";

pub(super) const SECRET: &str = "sk-lf-TOPSECRET-0123456789-WXYZ";

pub(super) fn key(s: &str) -> [u8; 32] {
    let v: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    v.try_into().unwrap()
}

pub(super) fn pk(s: &str) -> RecipientPublicKey {
    RecipientPublicKey::from_bytes(key(s))
}

pub(super) fn ring(sk: &str) -> KeyRing {
    KeyRing::new(vec![Zeroizing::new(key(sk))]).unwrap()
}

pub(super) fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(secs, 0).unwrap()
}

/// The AAD of a row, built here on its own, not with the helper of the service.
pub(super) fn aad(row: &UsageExportRow, generation: i64) -> UsageExportAad<'_> {
    let ExportBackend::Langfuse { public_key } = &row.backend;
    UsageExportAad {
        org: row.org,
        target_id: row.target_id,
        generation,
        kind: "langfuse",
        endpoint: &row.endpoint,
        public_ref: Some(public_key),
    }
}

/// A row of `org`, sealed to the old key.
pub(super) fn row(org: &OrganizationId, state: RecordState) -> UsageExportRow {
    let mut row = UsageExportRow {
        org: org.uuid(),
        target_id: Uuid::from_u128(org.uuid().as_u128() + 10_000),
        endpoint: "https://lf.example.com/".to_owned(),
        backend: ExportBackend::Langfuse { public_key: "pk-lf-1".to_owned() },
        state,
        sealed: Vec::new(),
        secret_hint: Some("WXYZ".to_owned()),
        generation: 1,
        created_at: at(0),
        updated_at: at(0),
        created_by: "creator".to_owned(),
        updated_by: "creator".to_owned(),
    };
    row.sealed = seal_usage_export(&pk(OLD_PK), &aad(&row, 1), SECRET).unwrap();
    row
}

pub(super) struct H {
    pub svc: UsageExportService<SeqIds, FixedClock>,
    pub repo: InMemoryUsageExports,
    pub store: TenancyStore,
    pub authz: FakeAuthorizer,
    pub audit: FakeAuditLog,
    pub outbox: FakeOutbox,
    pub uow: FakeUnitOfWork,
    pub org: OrganizationId,
    pub clock: FixedClock,
    /// The gateway account.
    pub gateway: Prn,
    /// The operator that reseals.
    pub operator: Prn,
    pub key_path: PathBuf,
    _dir: tempfile::TempDir,
}

/// No principal has a right yet. The key file holds the old key.
pub(super) fn harness() -> H {
    let store = TenancyStore::default();
    let org = seed_org(&store, 100);
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("model.pub");
    std::fs::write(&key_path, key(OLD_PK)).unwrap();
    let repo = InMemoryUsageExports::new(&store);
    let authz = FakeAuthorizer::default();
    let audit = FakeAuditLog::default();
    let outbox = FakeOutbox::default();
    let uow = FakeUnitOfWork::default();
    let clock = FixedClock::default();
    clock.set(at(1_000));
    let svc = UsageExportService::new(UsageExportDeps {
        repo: Arc::new(repo.clone()),
        scopes: tenancy_nodes(&store),
        authorize: Authorize::new(Arc::new(authz.clone())),
        uow: Arc::new(uow.clone()),
        audit: Arc::new(audit.clone()),
        outbox: Arc::new(outbox.clone()),
        sealer: Arc::new(FileSealer::new(key_path.clone())),
        ids: SeqIds::default(),
        clock: clock.clone(),
    });
    let principal = |n: u128| Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap();
    H {
        svc,
        repo,
        store,
        authz,
        audit,
        outbox,
        uow,
        org,
        clock,
        gateway: principal(11),
        operator: principal(10),
        key_path,
        _dir: dir,
    }
}
