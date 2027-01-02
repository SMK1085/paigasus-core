// SPDX-License-Identifier: Apache-2.0

//! The reseal of the vendor keys to a new gateway key: list the candidates, and store one new
//! blob (SMA-994, spec sections 5.2 to 5.4).
//!
//! **IAM cannot open a blob.** So IAM cannot check that a new blob holds the same vendor key. The
//! authorization, the validation of the blob header and the compare-and-swap are the protection.
//!
//! **The authorization** is at Root, not at the owner scope. The policy `forbid-archived-writes`
//! refuses each write at an archived organization, and its blobs need the reseal too.
//!
//! **The order of a reseal.** Authorize, validate the blob, `uow.begin`, `lock_org`, read the row,
//! compare, write, one audit entry, commit. The compare uses the row that it reads under the lock.
//! So a reseal never overwrites a vendor key that an admin replaced at the same time.
//!
//! **No event.** A reseal sends no `iam.policy.models.changed`. That event empties the route cache
//! of each gateway, and one event for each credential can cause 503 answers. During the reseal each
//! gateway has both private keys, so a cached old blob continues to open.

use std::fmt;

use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::model_registry::CredentialRow;
use paigasus_iam_core::{Action, Clock, IdGenerator};
use paigasus_kernel::Prn;
use paigasus_model_seal::{BLOB_OVERHEAD, BLOB_VERSION, KeyId, blob_key_id};
use serde_json::json;
use uuid::Uuid;

use super::ModelRegistryService;
use super::credentials::{MAX_SECRET_BYTES, audit_detail};
use super::grants::scope_prn;
use super::routes::scope_of;
use crate::application::error::TenancyError;

/// The page size of a list call with the limit 0.
pub const DEFAULT_RESEAL_PAGE: u32 = 50;
/// The largest page size. A larger limit gives this size.
pub const MAX_RESEAL_PAGE: u32 = 100;

/// One page of the credentials whose blob is not sealed to the current recipient key.
pub struct ResealPage {
    /// The id of the current recipient key of IAM.
    pub recipient_key_id: KeyId,
    /// The candidates, by id. The rows hold the sealed blob.
    pub candidates: Vec<CredentialRow>,
    /// The id of the last candidate. `None` when there is no next page.
    pub next_cursor: Option<Uuid>,
    /// `true` only on the last page, for a caller that does not reseal the usage export targets,
    /// when at least one export blob does not use the current key (SMA-1178). The transport then
    /// adds the marker row.
    pub usage_export_left: bool,
}

/// `Debug` shows the ids only. The rows hold secret hints and base URLs of all organizations.
impl fmt::Debug for ResealPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResealPage")
            .field("recipient_key_id", &self.recipient_key_id)
            .field("candidates", &self.candidates.iter().map(|c| c.id).collect::<Vec<_>>())
            .field("next_cursor", &self.next_cursor)
            .field("usage_export_left", &self.usage_export_left)
            .finish()
    }
}

/// One new blob for a stored credential.
pub struct ResealInput {
    /// The scope that owns the credential.
    pub scope: Prn,
    pub credential_id: Uuid,
    /// The generation of the row that the new blob comes from. The new blob is sealed with this
    /// value plus 1.
    pub expected_generation: i64,
    /// The key id of the blob that the new blob comes from.
    pub expected_key_id: KeyId,
    /// The new blob.
    pub sealed: Vec<u8>,
}

/// `Debug` shows the length of the blob only.
impl fmt::Debug for ResealInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResealInput")
            .field("scope", &self.scope)
            .field("credential_id", &self.credential_id)
            .field("expected_generation", &self.expected_generation)
            .field("expected_key_id", &self.expected_key_id)
            .field("sealed", &format_args!("<sealed {} bytes>", self.sealed.len()))
            .finish()
    }
}

/// `true` when the blob has the version 1, the id of the current key and the size of a sealed
/// secret. The reseal of the usage export targets uses it too.
pub(crate) fn is_sealed_secret_blob(blob: &[u8], current: KeyId) -> bool {
    // A blob of `BLOB_OVERHEAD` bytes holds an empty secret, and IAM never stores one.
    let size_ok = blob.len() > BLOB_OVERHEAD && blob.len() <= MAX_SECRET_BYTES + BLOB_OVERHEAD;
    // `blob_key_id` also refuses another version.
    size_ok && blob_key_id(blob) == Some(current)
}

/// The first 9 bytes of each blob of the key `current`: the version and the key id.
pub(crate) fn blob_header(current: KeyId) -> [u8; 9] {
    let mut header = [BLOB_VERSION; 9];
    header[1..].copy_from_slice(current.as_bytes());
    header
}

impl<I: IdGenerator, C: Clock> ModelRegistryService<I, C> {
    /// The credentials of every organization whose blob is not sealed to the current recipient
    /// key, by id, after `cursor`. It includes disabled credentials, credentials of archived scopes
    /// and blobs with a bad header. A limit of 0 is [`DEFAULT_RESEAL_PAGE`], and the most is
    /// [`MAX_RESEAL_PAGE`]. Authorized as `ResealModelCredentials` at Root. It writes no audit
    /// entry.
    pub async fn list_reseal_candidates(&self, actor: &Prn, cursor: Option<Uuid>, limit: u32, reseals_usage_export: bool) -> Result<ResealPage, TenancyError> {
        self.authorize.check(actor, Action::ResealModelCredentials, &root_prn()).await?;
        let recipient_key_id = self.recipient_key_id().await?;
        let header = blob_header(recipient_key_id);
        let limit = if limit == 0 { DEFAULT_RESEAL_PAGE } else { limit.min(MAX_RESEAL_PAGE) };
        // One row more than the page shows if there is a next page.
        let mut candidates = self.repo.reseal_candidates(&header, cursor, limit + 1).await?;
        let has_next = candidates.len() > limit as usize;
        candidates.truncate(limit as usize);
        let next_cursor = if has_next { candidates.last().map(|c| c.id) } else { None };
        // SMA-1178: a command that does not know the export store must not report success while
        // an export blob uses an old key. The marker is on the last page only.
        let usage_export_left = next_cursor.is_none() && !reseals_usage_export && self.usage_exports.has_reseal_candidate(&header).await?;
        Ok(ResealPage {
            recipient_key_id,
            candidates,
            next_cursor,
            usage_export_left,
        })
    }

    /// Stores a new blob of the same vendor key, and returns the new generation. Only the blob,
    /// the generation and the update stamp change. Authorized as `ResealModelCredentials` at Root.
    ///
    /// A blob that is not for the current recipient key is `model-field-invalid`. An id that the
    /// scope does not own is `model-credential-not-found`. When the stored generation or the stored
    /// key id is not the expected one, the answer is `model-credential-changed`. Each of these
    /// writes nothing.
    pub async fn reseal_credential(&self, actor: &Prn, input: ResealInput) -> Result<i64, TenancyError> {
        self.authorize.check(actor, Action::ResealModelCredentials, &root_prn()).await?;
        let (org, owner) = scope_of(&input.scope)?;
        let new_key_id = self.recipient_key_id().await?;
        if !is_sealed_secret_blob(&input.sealed, new_key_id) {
            return Err(TenancyError::ModelFieldInvalid { field: "sealed_blob" });
        }

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        // The lock first: the compare below must see every committed row of a concurrent write.
        self.repo.lock_org(&*tx, org).await?;
        let stored = self
            .repo
            .credential_by_id_in(&*tx, org, input.credential_id)
            .await?
            .filter(|c| c.owner == owner)
            .ok_or(TenancyError::ModelCredentialNotFound)?;
        let stored_key_id = stored.sealed.as_deref().and_then(blob_key_id);
        if stored.generation != input.expected_generation || stored_key_id != Some(input.expected_key_id) {
            return Err(TenancyError::ModelCredentialChanged);
        }

        let now = self.clock.now();
        let row = CredentialRow {
            sealed: Some(input.sealed),
            generation: stored.generation + 1,
            updated_at: now,
            updated_by: actor.canonical(),
            ..stored
        };
        self.repo.upsert_credential_in(&*tx, &row).await?;
        let mut detail = audit_detail(&row);
        detail["old_key_id"] = json!(input.expected_key_id.to_hex());
        detail["new_key_id"] = json!(new_key_id.to_hex());
        // The entry only, with no event: see the module doc.
        self.record_model_audit(&*tx, actor, &scope_prn(row.org, row.owner), "ResealModelCredential", detail, corr, now).await?;
        tx.commit().await?;
        Ok(row.generation)
    }

    /// The id of the current recipient key. A sealer failure is `internal`: the sealer logged the
    /// cause.
    async fn recipient_key_id(&self) -> Result<KeyId, TenancyError> {
        self.sealer.recipient_key_id().await.map_err(|_| TenancyError::Internal)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use chrono::{DateTime, Utc};
    use paigasus_iam_core::authz::model::root_prn;
    use paigasus_iam_core::model_registry::{CredentialRow, ModelProvider, ModelRegistryRepository, OwnerScope, RecordState, SourceKind};
    use paigasus_iam_core::{Action, NodeStatus, OrganizationId, TeamId, UnitOfWork};
    use paigasus_kernel::Prn;
    use paigasus_model_seal::{BLOB_OVERHEAD, CredentialAad, KeyId, KeyRing, RecipientPublicKey, ScopeRef, blob_key_id, open, seal};
    use uuid::Uuid;
    use zeroize::Zeroizing;

    use super::*;
    use crate::application::authorize::Authorize;
    use crate::application::error::TenancyError;
    use crate::application::fakes::{
        FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeUnitOfWork, FixedClock, InMemoryModelRegistry, InMemoryUsageExports, SeqIds, TenancyStore, seed_org, seed_team, tenancy_nodes,
    };
    use crate::application::models::credentials::MAX_SECRET_BYTES;
    use crate::application::models::{BaseUrlChange, FileSealer, ModelLimits, ModelRegistryDeps, ModelRegistryService, SecretInput};

    // RFC 7748 section 6.1 key pairs (Alice and Bob). The first is the old key.
    const OLD_SK: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    const OLD_PK: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const NEW_SK: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
    const NEW_PK: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";

    const SECRET: &str = "sk-ant-TOPSECRET-0123456789-WXYZ";
    const HINT: &str = "WXYZ";

    fn key(s: &str) -> [u8; 32] {
        let v: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
        v.try_into().unwrap()
    }

    fn pk(s: &str) -> RecipientPublicKey {
        RecipientPublicKey::from_bytes(key(s))
    }

    fn ring(sk: &str) -> KeyRing {
        KeyRing::new(vec![Zeroizing::new(key(sk))]).unwrap()
    }

    fn at(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(secs, 0).unwrap()
    }

    struct H {
        svc: ModelRegistryService<SeqIds, FixedClock>,
        store: TenancyStore,
        repo: InMemoryModelRegistry,
        exports: InMemoryUsageExports,
        authz: FakeAuthorizer,
        audit: FakeAuditLog,
        outbox: FakeOutbox,
        uow: FakeUnitOfWork,
        clock: FixedClock,
        org: OrganizationId,
        org_b: OrganizationId,
        team: TeamId,
        /// The admin that puts and replaces a vendor key.
        admin: Prn,
        /// The operator that reseals.
        operator: Prn,
        key_path: PathBuf,
        _dir: tempfile::TempDir,
    }

    /// The operator holds `ResealModelCredentials` at Root only. The key file has the old key.
    fn harness() -> H {
        let h = harness_without_reseal();
        h.authz.allow(Action::ResealModelCredentials, &root_prn());
        h
    }

    fn harness_without_reseal() -> H {
        let store = TenancyStore::default();
        let org = seed_org(&store, 100);
        let org_b = seed_org(&store, 101);
        let team = seed_team(&store, &org, 200);
        let dir = tempfile::tempdir().unwrap();
        let key_path = dir.path().join("model.pub");
        std::fs::write(&key_path, key(OLD_PK)).unwrap();
        let repo = InMemoryModelRegistry::default();
        let exports = InMemoryUsageExports::new(&store);
        let authz = FakeAuthorizer::default();
        let audit = FakeAuditLog::default();
        let outbox = FakeOutbox::default();
        let uow = FakeUnitOfWork::default();
        let clock = FixedClock::default();
        let svc = ModelRegistryService::new(ModelRegistryDeps {
            repo: Arc::new(repo.clone()),
            usage_exports: Arc::new(exports.clone()),
            scopes: tenancy_nodes(&store),
            authorize: Authorize::new(Arc::new(authz.clone())),
            uow: Arc::new(uow.clone()),
            audit: Arc::new(audit.clone()),
            outbox: Arc::new(outbox.clone()),
            sealer: Arc::new(FileSealer::new(key_path.clone())),
            limits: ModelLimits {
                max_model_credentials: 50,
                max_models: 200,
                max_model_grants: 1000,
            },
            allowed_kinds: vec!["sealed".to_owned()],
            ids: SeqIds::default(),
            clock: clock.clone(),
        });
        authz.allow(Action::ManageModels, org.prn());
        authz.allow(Action::ManageModels, team.prn());
        let principal = |n: u128| Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap();
        H {
            svc,
            store,
            repo,
            exports,
            authz,
            audit,
            outbox,
            uow,
            clock,
            org,
            org_b,
            team,
            admin: principal(9),
            operator: principal(10),
            key_path,
            _dir: dir,
        }
    }

    impl H {
        /// Makes the new key the current recipient key of IAM.
        fn rotate(&self) {
            std::fs::write(&self.key_path, key(NEW_PK)).unwrap();
        }

        async fn put_in(&self, scope: &Prn, name: &str, state: RecordState) -> CredentialRow {
            let secret = SecretInput::Value(Zeroizing::new(SECRET.to_owned()));
            self.svc
                .put_credential(
                    &self.admin,
                    scope,
                    None,
                    name,
                    ModelProvider::OpenAiCompatible,
                    Some("https://llm.example.com/base"),
                    state,
                    Some(secret),
                )
                .await
                .unwrap()
                .record
        }

        /// A credential of the organization, sealed to the old key. The rotation follows, and
        /// the records of the put are removed.
        async fn put_then_rotate(&self, state: RecordState) -> CredentialRow {
            let row = self.put_in(self.org.prn(), "vendor", state).await;
            self.rotate();
            self.forget();
            self.clock.set(at(1_000));
            row
        }

        fn forget(&self) {
            self.audit.0.lock().unwrap().clear();
            self.outbox.0.lock().unwrap().clear();
            self.repo.clear_calls();
        }

        /// Stores a row with this id and blob, with no use case.
        async fn seed_blob(&self, id: u128, blob: Vec<u8>) {
            let row = CredentialRow {
                id: Uuid::from_u128(id),
                org: self.org.uuid(),
                owner: OwnerScope::Org,
                name: format!("seed-{id}"),
                provider: ModelProvider::Anthropic,
                base_url: None,
                state: RecordState::Active,
                source_kind: SourceKind::Sealed,
                sealed: Some(blob),
                secret_hint: None,
                generation: 1,
                created_at: at(0),
                updated_at: at(0),
                created_by: self.admin.canonical(),
                updated_by: self.admin.canonical(),
            };
            let tx = self.uow.begin().await.unwrap();
            self.repo.upsert_credential_in(&*tx, &row).await.unwrap();
        }

        async fn stored(&self, row: &CredentialRow) -> CredentialRow {
            let rows = self.repo.credentials(row.org, row.owner).await.unwrap();
            rows.into_iter().find(|c| c.id == row.id).expect("the row is stored")
        }

        async fn list(&self, cursor: Option<Uuid>, limit: u32) -> Result<ResealPage, TenancyError> {
            self.svc.list_reseal_candidates(&self.operator, cursor, limit, false).await
        }

        async fn reseal(&self, input: ResealInput) -> Result<i64, TenancyError> {
            self.svc.reseal_credential(&self.operator, input).await
        }

        /// The row is as before, and there is no commit, no audit entry and no event.
        async fn assert_nothing_written(&self, row: &CredentialRow, commits: usize) {
            assert_eq!(self.stored(row).await, *row);
            assert_eq!(self.uow.commits(), commits);
            assert!(self.audit.0.lock().unwrap().is_empty());
            assert!(self.outbox.0.lock().unwrap().is_empty());
        }
    }

    /// The AAD of a row, built here on its own, not with the helper of the service.
    fn aad(row: &CredentialRow, generation: i64) -> CredentialAad<'_> {
        CredentialAad {
            org: row.org,
            scope: match row.owner {
                OwnerScope::Org => ScopeRef::Org,
                OwnerScope::Team(t) => ScopeRef::Team(t),
                OwnerScope::Project(p) => ScopeRef::Project(p),
            },
            credential_id: row.id,
            generation,
            provider: row.provider.as_str(),
            base_url: row.base_url.as_deref(),
        }
    }

    /// The input that the command sends for `row`: the same secret, sealed to the new key.
    fn input(scope: &Prn, row: &CredentialRow) -> ResealInput {
        ResealInput {
            scope: scope.clone(),
            credential_id: row.id,
            expected_generation: row.generation,
            expected_key_id: pk(OLD_PK).id(),
            sealed: seal(&pk(NEW_PK), &aad(row, row.generation + 1), SECRET).unwrap(),
        }
    }

    /// Bytes with a valid header for `id`, of `len` bytes.
    fn blob_of(id: KeyId, len: usize) -> Vec<u8> {
        let mut blob = vec![0xab; len];
        blob[0] = 1;
        blob[1..9].copy_from_slice(id.as_bytes());
        blob
    }

    /// `ReadModelRoutes` at Root, and the reseal action at the organization, as an admin of the
    /// organization could have it at most.
    fn allow_all_but_reseal_at_root(h: &H) {
        h.authz.allow(Action::ReadModelRoutes, &root_prn());
        h.authz.allow(Action::ReadModelRoutes, h.org.prn());
        h.authz.allow(Action::ResealModelCredentials, h.org.prn());
    }

    #[tokio::test]
    async fn the_list_needs_the_action_at_root() {
        let h = harness_without_reseal();
        allow_all_but_reseal_at_root(&h);
        h.put_then_rotate(RecordState::Active).await;
        assert_eq!(h.list(None, 0).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.authz.checks().last(), Some(&(Action::ResealModelCredentials, root_prn().canonical())));
        // The check is before the read of the key file and of the repository.
        std::fs::remove_file(&h.key_path).unwrap();
        assert_eq!(h.list(None, 0).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.repo.calls(), Vec::<&str>::new());
    }

    #[tokio::test]
    async fn a_reseal_needs_the_action_at_root() {
        let h = harness_without_reseal();
        allow_all_but_reseal_at_root(&h);
        let row = h.put_then_rotate(RecordState::Active).await;
        let commits = h.uow.commits();
        assert_eq!(h.reseal(input(h.org.prn(), &row)).await, Err(TenancyError::Forbidden));
        assert_eq!(h.authz.checks().last(), Some(&(Action::ResealModelCredentials, root_prn().canonical())));
        // The check is before the validation of the blob.
        std::fs::remove_file(&h.key_path).unwrap();
        assert_eq!(h.reseal(input(h.org.prn(), &row)).await, Err(TenancyError::Forbidden));
        assert_eq!(h.repo.calls(), Vec::<&str>::new());
        h.assert_nothing_written(&row, commits).await;
    }

    #[tokio::test]
    async fn the_list_returns_only_blobs_of_another_key_and_the_current_key_id() {
        let h = harness();
        let row = h.put_in(h.org.prn(), "vendor", RecordState::Active).await;
        let before = h.list(None, 0).await.unwrap();
        assert_eq!(before.recipient_key_id, pk(OLD_PK).id());
        assert!(before.candidates.is_empty(), "{before:?}");
        assert_eq!(before.next_cursor, None);

        h.rotate();
        h.seed_blob(5_000, vec![1, 2, 3]).await;
        h.seed_blob(5_001, blob_of(pk(NEW_PK).id(), 80)).await;
        let after = h.list(None, 0).await.unwrap();
        assert_eq!(after.recipient_key_id, pk(NEW_PK).id());
        assert_eq!(after.candidates.iter().map(|c| c.id).collect::<Vec<_>>(), [row.id, Uuid::from_u128(5_000)]);
        assert_eq!(after.candidates[0], row);
        assert_eq!(after.next_cursor, None);
        assert!(h.audit.0.lock().unwrap().iter().all(|e| e.action == "PutModelCredential"), "a list writes no audit entry");
    }

    #[tokio::test]
    async fn the_limit_is_50_by_default_and_100_at_most() {
        let h = harness();
        for n in 1..=101 {
            h.seed_blob(n, blob_of(pk(NEW_PK).id(), 80)).await;
        }
        for (limit, want) in [(0, 50), (500, 100), (100, 100), (7, 7)] {
            let page = h.list(None, limit).await.unwrap();
            assert_eq!(page.candidates.len(), want, "limit {limit}");
            assert_eq!(page.next_cursor, Some(Uuid::from_u128(want as u128)), "limit {limit}");
        }
        let last = h.list(Some(Uuid::from_u128(100)), 500).await.unwrap();
        assert_eq!(last.candidates.iter().map(|c| c.id).collect::<Vec<_>>(), [Uuid::from_u128(101)]);
        assert_eq!(last.next_cursor, None);
        // A last page that is exactly full has no next page.
        let full = h.list(Some(Uuid::from_u128(1)), 100).await.unwrap();
        assert_eq!((full.candidates.len(), full.next_cursor), (100, None));
    }

    #[tokio::test]
    async fn a_missing_key_file_is_internal() {
        let h = harness();
        let row = h.put_then_rotate(RecordState::Active).await;
        let commits = h.uow.commits();
        std::fs::remove_file(&h.key_path).unwrap();
        assert_eq!(h.list(None, 0).await.unwrap_err(), TenancyError::Internal);
        assert_eq!(h.reseal(input(h.org.prn(), &row)).await, Err(TenancyError::Internal));
        h.assert_nothing_written(&row, commits).await;
    }

    #[tokio::test]
    async fn a_reseal_stores_the_blob_and_raises_the_generation_only() {
        let h = harness();
        let row = h.put_then_rotate(RecordState::Active).await;
        let commits = h.uow.commits();
        let input = input(h.org.prn(), &row);
        let blob = input.sealed.clone();
        assert_eq!(h.reseal(input).await, Ok(2));
        assert_eq!(h.uow.commits(), commits + 1);
        // The compare uses the row that the use case reads after it takes the lock.
        assert_eq!(h.repo.calls(), ["lock_org", "credential_by_id_in", "upsert_credential_in"]);

        let stored = h.stored(&row).await;
        let want = CredentialRow {
            sealed: Some(blob),
            generation: 2,
            updated_at: at(1_000),
            updated_by: h.operator.canonical(),
            ..row.clone()
        };
        assert_eq!(stored, want);
        assert_ne!((stored.updated_at, &stored.updated_by), (row.updated_at, &row.updated_by));
        let opened = open(&ring(NEW_SK), &aad(&stored, stored.generation), stored.sealed.as_deref().unwrap()).unwrap();
        assert_eq!(opened.as_str(), SECRET);
        assert!(open(&ring(OLD_SK), &aad(&stored, stored.generation), stored.sealed.as_deref().unwrap()).is_err());
        assert!(h.list(None, 0).await.unwrap().candidates.is_empty());
    }

    #[tokio::test]
    async fn a_reseal_keeps_a_disabled_credential_disabled() {
        let h = harness();
        let row = h.put_then_rotate(RecordState::Disabled).await;
        assert_eq!(h.reseal(input(h.org.prn(), &row)).await, Ok(2));
        assert_eq!(h.stored(&row).await.state, RecordState::Disabled);
    }

    #[tokio::test]
    async fn a_wrong_generation_or_a_wrong_old_key_id_is_changed_and_writes_nothing() {
        let h = harness();
        let row = h.put_then_rotate(RecordState::Active).await;
        let commits = h.uow.commits();
        for generation in [0, 2] {
            let bad = ResealInput {
                expected_generation: generation,
                ..input(h.org.prn(), &row)
            };
            assert_eq!(h.reseal(bad).await, Err(TenancyError::ModelCredentialChanged), "generation {generation}");
        }
        let bad = ResealInput {
            expected_key_id: pk(NEW_PK).id(),
            ..input(h.org.prn(), &row)
        };
        assert_eq!(h.reseal(bad).await, Err(TenancyError::ModelCredentialChanged));
        h.assert_nothing_written(&row, commits).await;
    }

    /// An admin replaces the vendor key between the list and the reseal. The new vendor key stays.
    #[tokio::test]
    async fn a_reseal_does_not_overwrite_a_replaced_vendor_key() {
        let h = harness();
        let row = h.put_then_rotate(RecordState::Active).await;
        // The replace seals to the old key, so that only the generation shows the change.
        std::fs::write(&h.key_path, key(OLD_PK)).unwrap();
        let other = "sk-ant-REPLACED-9876543210-QRST";
        let secret = SecretInput::Value(Zeroizing::new(other.to_owned()));
        let replaced = h.svc.replace_credential_secret(&h.admin, h.org.prn(), "vendor", secret, None, BaseUrlChange::Keep).await.unwrap();
        h.rotate();
        h.forget();
        let commits = h.uow.commits();
        assert_eq!(h.reseal(input(h.org.prn(), &row)).await, Err(TenancyError::ModelCredentialChanged));
        h.assert_nothing_written(&replaced, commits).await;
    }

    #[tokio::test]
    async fn an_unknown_id_and_another_scope_are_not_found() {
        let h = harness();
        let row = h.put_then_rotate(RecordState::Active).await;
        let commits = h.uow.commits();
        let unknown = ResealInput {
            credential_id: Uuid::from_u128(4242),
            ..input(h.org.prn(), &row)
        };
        assert_eq!(h.reseal(unknown).await, Err(TenancyError::ModelCredentialNotFound));
        for scope in [h.org_b.prn(), h.team.prn()] {
            assert_eq!(h.reseal(input(scope, &row)).await, Err(TenancyError::ModelCredentialNotFound), "{scope:?}");
        }
        h.assert_nothing_written(&row, commits).await;
    }

    #[tokio::test]
    async fn a_blob_that_is_not_for_the_current_key_is_refused() {
        let h = harness();
        let row = h.put_then_rotate(RecordState::Active).await;
        let commits = h.uow.commits();
        let new_id = pk(NEW_PK).id();
        let max = MAX_SECRET_BYTES + BLOB_OVERHEAD;
        let mut version_2 = blob_of(new_id, 80);
        version_2[0] = 2;
        for (case, sealed) in [
            ("the old key", blob_of(pk(OLD_PK).id(), 80)),
            ("version 2", version_2),
            ("56 bytes", blob_of(new_id, 56)),
            ("57 bytes, an empty secret", blob_of(new_id, 57)),
            ("no bytes", vec![]),
            ("too large", blob_of(new_id, max + 1)),
        ] {
            let bad = ResealInput { sealed, ..input(h.org.prn(), &row) };
            assert_eq!(h.reseal(bad).await, Err(TenancyError::ModelFieldInvalid { field: "sealed_blob" }), "{case}");
        }
        assert_eq!(h.repo.calls(), Vec::<&str>::new(), "the validation is before the lock");
        h.assert_nothing_written(&row, commits).await;

        for len in [58, max] {
            let h = harness();
            let row = h.put_then_rotate(RecordState::Active).await;
            let good = ResealInput {
                sealed: blob_of(new_id, len),
                ..input(h.org.prn(), &row)
            };
            assert_eq!(h.reseal(good).await, Ok(2), "{len} bytes");
        }
    }

    #[tokio::test]
    async fn a_reseal_writes_one_audit_entry_and_no_event() {
        let h = harness();
        // A team credential, so that the resource is not only the organization.
        let row = h.put_in(h.team.prn(), "vendor", RecordState::Active).await;
        h.rotate();
        h.forget();
        let input = input(h.team.prn(), &row);
        let blob = input.sealed.clone();
        assert_eq!(h.reseal(input).await, Ok(2));

        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 1);
        let entry = &audit[0];
        assert_eq!(entry.action, "ResealModelCredential");
        assert_eq!(entry.resource_prn.as_deref(), Some(h.team.prn().canonical().as_str()));
        assert_eq!(entry.actor_prn.as_deref(), Some(h.operator.canonical().as_str()));
        assert!(entry.correlation_id.is_some());
        assert_eq!(
            entry.detail,
            serde_json::json!({
                "name": "vendor",
                "provider": "openai_compatible",
                "state": "active",
                "base_url": "https://llm.example.com",
                "generation": 2,
                "old_key_id": pk(OLD_PK).id().to_hex(),
                "new_key_id": pk(NEW_PK).id().to_hex(),
            })
        );
        let text = entry.detail.to_string();
        let hex: String = blob.iter().map(|b| format!("{b:02x}")).collect();
        assert!(!text.contains(SECRET) && !text.contains(HINT) && !text.contains(&hex), "{text}");
        assert!(h.outbox.0.lock().unwrap().is_empty(), "a reseal sends no change event");
    }

    #[tokio::test]
    async fn an_archived_scope_can_be_resealed() {
        let h = harness();
        let row = h.put_then_rotate(RecordState::Active).await;
        h.store.orgs.lock().unwrap().get_mut(&h.org.uuid()).unwrap().status = NodeStatus::Archived;
        assert_eq!(h.list(None, 0).await.unwrap().candidates, vec![row.clone()]);
        assert_eq!(h.reseal(input(h.org.prn(), &row)).await, Ok(2));
        assert_eq!(blob_key_id(h.stored(&row).await.sealed.as_deref().unwrap()), Some(pk(NEW_PK).id()));
    }

    /// Stores an export row whose blob uses `id`.
    fn seed_export(h: &H, id: KeyId) {
        h.exports.seed(paigasus_iam_core::UsageExportRow {
            org: h.org.uuid(),
            target_id: Uuid::from_u128(1),
            endpoint: "https://lf.example.com/".to_owned(),
            backend: paigasus_iam_core::ExportBackend::Langfuse { public_key: "pk-lf-1".to_owned() },
            state: RecordState::Disabled,
            sealed: blob_of(id, 80),
            secret_hint: None,
            generation: 1,
            created_at: at(0),
            updated_at: at(0),
            created_by: "a".to_owned(),
            updated_by: "a".to_owned(),
        });
    }

    /// The marker flag of each page, with pages of 50.
    async fn markers(h: &H, reseals_usage_export: bool) -> Vec<bool> {
        let mut out = Vec::new();
        let mut cursor = None;
        loop {
            let page = h.svc.list_reseal_candidates(&h.operator, cursor, 50, reseals_usage_export).await.unwrap();
            out.push(page.usage_export_left);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => return out,
            }
        }
    }

    #[tokio::test]
    async fn the_marker_is_only_on_the_last_page() {
        for (rows, want) in [(0, vec![true]), (50, vec![true]), (51, vec![false, true]), (100, vec![false, true])] {
            let h = harness();
            for n in 1..=rows {
                h.seed_blob(n, blob_of(pk(NEW_PK).id(), 80)).await;
            }
            seed_export(&h, pk(NEW_PK).id());
            assert_eq!(markers(&h, false).await, want, "{rows} model rows");
        }
    }

    #[tokio::test]
    async fn a_caller_that_reseals_exports_gets_no_marker() {
        let h = harness();
        seed_export(&h, pk(NEW_PK).id());
        assert_eq!(markers(&h, true).await, [false]);
        assert_eq!(markers(&h, false).await, [true]);
    }

    #[tokio::test]
    async fn no_old_export_blob_gives_no_marker() {
        let h = harness();
        assert_eq!(markers(&h, false).await, [false], "no target");
        seed_export(&h, pk(OLD_PK).id());
        assert_eq!(markers(&h, false).await, [false], "a target of the current key");
    }

    #[test]
    fn debug_of_an_input_shows_the_length_of_the_blob_only() {
        let input = ResealInput {
            scope: root_prn(),
            credential_id: Uuid::nil(),
            expected_generation: 1,
            expected_key_id: pk(OLD_PK).id(),
            sealed: vec![0xab; 60],
        };
        let text = format!("{input:?}");
        assert!(text.contains("<sealed 60 bytes>"), "{text}");
        assert!(!text.contains("171") && !text.contains("abab"), "{text}");
    }

    #[test]
    fn debug_of_a_page_shows_the_ids_only() {
        let row = CredentialRow {
            id: Uuid::from_u128(7),
            org: Uuid::from_u128(8),
            owner: OwnerScope::Org,
            name: "canary-name".to_owned(),
            provider: ModelProvider::OpenAiCompatible,
            base_url: Some("https://canary-url.example.com".to_owned()),
            state: RecordState::Active,
            source_kind: SourceKind::Sealed,
            sealed: Some(vec![0xab; 60]),
            secret_hint: Some("canary-hint".to_owned()),
            generation: 1,
            created_at: at(0),
            updated_at: at(0),
            created_by: "canary-actor".to_owned(),
            updated_by: "canary-actor".to_owned(),
        };
        let page = ResealPage {
            recipient_key_id: pk(OLD_PK).id(),
            candidates: vec![row],
            next_cursor: Some(Uuid::from_u128(9)),
            usage_export_left: false,
        };
        let text = format!("{page:?}");
        for shown in [pk(OLD_PK).id().to_hex(), Uuid::from_u128(7).to_string(), Uuid::from_u128(9).to_string()] {
            assert!(text.contains(&shown), "{shown} is not in {text}");
        }
        assert!(!text.contains("canary") && !text.contains("sealed"), "{text}");
    }
}
