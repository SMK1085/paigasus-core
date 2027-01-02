// SPDX-License-Identifier: Apache-2.0

//! Get, Put and Delete of the target of one organization (SMA-1178, spec section 7.6). All three
//! are authorized as `ManageUsageExport` at the organization.

use paigasus_iam_core::{Action, Clock, IdGenerator, OrganizationId, TenancyNodeRef, UsageExportRow};
use paigasus_kernel::Prn;
use paigasus_model_seal::UsageExportAad;
use serde_json::json;

use super::input::{PutTarget, validate};
use super::{UsageExportService, events};
use crate::application::error::TenancyError;
use crate::application::models::credentials::secret_hint;
use crate::application::tool_policies::mcp_servers::audit_url;

/// The audit detail of a target: never a secret, a hint or a blob. The endpoint is reduced to
/// `scheme://host[:port]`.
pub(super) fn audit_detail(row: &UsageExportRow) -> Result<serde_json::Value, TenancyError> {
    let endpoint = url::Url::parse(&row.endpoint).map_err(|_| TenancyError::Internal)?;
    Ok(json!({
        "target_id": row.target_id.to_string(),
        "kind": row.backend.kind(),
        "endpoint": audit_url(&endpoint),
        "public_ref": row.backend.public_ref(),
        "state": row.state.as_str(),
        "generation": row.generation,
    }))
}

/// The AAD of a row: its organization, target id, generation, kind, endpoint and public reference.
fn aad_of(row: &UsageExportRow) -> UsageExportAad<'_> {
    UsageExportAad {
        org: row.org,
        target_id: row.target_id,
        generation: row.generation,
        kind: row.backend.kind(),
        endpoint: &row.endpoint,
        public_ref: row.backend.public_ref(),
    }
}

impl<I: IdGenerator, C: Clock> UsageExportService<I, C> {
    /// Loads the organization of `org`, authorizes `ManageUsageExport` at its stored PRN, and
    /// returns it. A PRN of another resource is `invalid-prn`. An unknown organization is
    /// `NotFound`.
    async fn managed_org(&self, actor: &Prn, org: &Prn, operation: &'static str) -> Result<OrganizationId, TenancyError> {
        let claimed = TenancyNodeRef::from_prn(org.clone())?;
        if !matches!(claimed, TenancyNodeRef::Organization(_)) {
            return Err(TenancyError::InvalidPrn(org.canonical()));
        }
        match self.scopes.resolve_and_authorize(&self.authorize, actor, Action::ManageUsageExport, &claimed, operation).await? {
            TenancyNodeRef::Organization(id) => Ok(id),
            TenancyNodeRef::Team(_) | TenancyNodeRef::Project(_) => Err(TenancyError::Internal),
        }
    }

    /// The target of `org`, or `None`. The row holds the blob: a transport must not return it.
    pub async fn get(&self, actor: &Prn, org: &Prn) -> Result<Option<UsageExportRow>, TenancyError> {
        let org = self.managed_org(actor, org, "GetUsageExportTarget").await?;
        Ok(self.repo.target(org.uuid()).await?)
    }

    /// Makes or changes the target of `org` (the table of spec section 7.6).
    ///
    /// A new target needs the secret. A secret replaces the blob and raises the generation. Without
    /// a secret, only the state can change: another kind, endpoint or public key is
    /// `usage-export-secret-required`, because the AAD of the blob binds them. A put that changes
    /// nothing writes nothing.
    pub async fn put(&self, actor: &Prn, org: &Prn, input: PutTarget) -> Result<UsageExportRow, TenancyError> {
        let org = self.managed_org(actor, org, "PutUsageExportTarget").await?;
        let valid = validate(input)?;
        let endpoint = valid.endpoint.as_str().to_owned();

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        // The lock first: the checks below must see every committed row of a concurrent write.
        self.repo.lock_org(&*tx, org.uuid()).await?;
        let stored = self.repo.target_in(&*tx, org.uuid()).await?;
        let now = self.clock.now();
        let created = stored.is_none();
        let secret_replaced = valid.secret.is_some();
        let row = match (stored, valid.secret) {
            (None, None) => return Err(TenancyError::UsageExportSecretRequired),
            (Some(stored), None) => {
                if stored.backend != valid.backend || stored.endpoint != endpoint {
                    return Err(TenancyError::UsageExportSecretRequired);
                }
                if stored.state == valid.state {
                    // No change: drop the transaction, with no audit entry and no event.
                    return Ok(stored);
                }
                UsageExportRow {
                    state: valid.state,
                    updated_at: now,
                    updated_by: actor.canonical(),
                    ..stored
                }
            }
            (stored, Some(secret)) => {
                let mut row = UsageExportRow {
                    org: org.uuid(),
                    target_id: stored.as_ref().map_or_else(|| self.ids.new_model_record_id(), |s| s.target_id),
                    endpoint,
                    backend: valid.backend,
                    state: valid.state,
                    sealed: Vec::new(),
                    secret_hint: secret_hint(&secret),
                    generation: stored.as_ref().map_or(1, |s| s.generation + 1),
                    created_at: stored.as_ref().map_or(now, |s| s.created_at),
                    updated_at: now,
                    created_by: stored.map_or_else(|| actor.canonical(), |s| s.created_by),
                    updated_by: actor.canonical(),
                };
                // A sealer failure is `internal`: the sealer logged the cause.
                row.sealed = self.sealer.seal_usage_export(&aad_of(&row), &secret).await.map_err(|_| TenancyError::Internal)?;
                // The clear secret drops here.
                row
            }
        };
        self.repo.upsert_in(&*tx, &row).await?;
        let mut detail = audit_detail(&row)?;
        detail["created"] = json!(created);
        detail["secret_replaced"] = json!(secret_replaced);
        self.outbox.enqueue(&*tx, &events::usage_export_changed(&self.ids, corr, actor, org.prn(), org.uuid(), now)).await?;
        self.record_audit(&*tx, actor, org.prn(), "PutUsageExportTarget", detail, corr, now).await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Removes the target of `org` and its blob. `Ok(false)` when there was none; then nothing is
    /// written.
    pub async fn delete(&self, actor: &Prn, org: &Prn) -> Result<bool, TenancyError> {
        let org = self.managed_org(actor, org, "DeleteUsageExportTarget").await?;
        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        self.repo.lock_org(&*tx, org.uuid()).await?;
        let Some(stored) = self.repo.target_in(&*tx, org.uuid()).await? else {
            return Ok(false);
        };
        let now = self.clock.now();
        if !self.repo.delete_in(&*tx, org.uuid()).await? {
            return Ok(false);
        }
        self.outbox.enqueue(&*tx, &events::usage_export_changed(&self.ids, corr, actor, org.prn(), org.uuid(), now)).await?;
        self.record_audit(&*tx, actor, org.prn(), "DeleteUsageExportTarget", audit_detail(&stored)?, corr, now).await?;
        tx.commit().await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use chrono::DateTime;
    use paigasus_iam_core::model_registry::RecordState;
    use paigasus_iam_core::{Action, EventType, ExportBackend, OrganizationId, UsageExportRow};
    use paigasus_kernel::Prn;
    use paigasus_model_seal::{KeyRing, UsageExportAad, open_usage_export};
    use uuid::Uuid;
    use zeroize::Zeroizing;

    use super::*;
    use crate::application::authorize::Authorize;
    use crate::application::fakes::{FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeUnitOfWork, FixedClock, InMemoryUsageExports, SeqIds, TenancyStore, seed_org, seed_team, tenancy_nodes};
    use crate::application::models::FileSealer;
    use crate::application::usage_export::UsageExportDeps;

    // RFC 7748 section 6.1 key pair (Alice).
    const SK: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    const PK: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const SECRET: &str = "sk-lf-TOPSECRET-0123456789-WXYZ";

    fn key(s: &str) -> [u8; 32] {
        let v: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
        v.try_into().unwrap()
    }

    struct H {
        svc: UsageExportService<SeqIds, FixedClock>,
        repo: InMemoryUsageExports,
        store: TenancyStore,
        authz: FakeAuthorizer,
        audit: FakeAuditLog,
        outbox: FakeOutbox,
        uow: FakeUnitOfWork,
        clock: FixedClock,
        org: OrganizationId,
        actor: Prn,
        _path: PathBuf,
        _dir: tempfile::TempDir,
    }

    fn harness() -> H {
        let store = TenancyStore::default();
        let org = seed_org(&store, 100);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.pub");
        std::fs::write(&path, key(PK)).unwrap();
        let repo = InMemoryUsageExports::new(&store);
        let authz = FakeAuthorizer::default();
        let audit = FakeAuditLog::default();
        let outbox = FakeOutbox::default();
        let uow = FakeUnitOfWork::default();
        let clock = FixedClock::default();
        let svc = UsageExportService::new(UsageExportDeps {
            repo: Arc::new(repo.clone()),
            scopes: tenancy_nodes(&store),
            authorize: Authorize::new(Arc::new(authz.clone())),
            uow: Arc::new(uow.clone()),
            audit: Arc::new(audit.clone()),
            outbox: Arc::new(outbox.clone()),
            sealer: Arc::new(FileSealer::new(path.clone())),
            ids: SeqIds::default(),
            clock: clock.clone(),
        });
        authz.allow(Action::ManageUsageExport, org.prn());
        let actor = Prn::build("iam", "", None, "principal", Uuid::from_u128(9)).unwrap();
        H {
            svc,
            repo,
            store,
            authz,
            audit,
            outbox,
            uow,
            clock,
            org,
            actor,
            _path: path,
            _dir: dir,
        }
    }

    fn input(endpoint: &str, public_key: &str, secret: Option<&str>) -> PutTarget {
        PutTarget {
            endpoint: endpoint.to_owned(),
            backend: Some(ExportBackend::Langfuse { public_key: public_key.to_owned() }),
            state: Some(RecordState::Active),
            secret: secret.map(|s| Zeroizing::new(s.to_owned())),
        }
    }

    fn first() -> PutTarget {
        input("https://lf.example.com/base", "pk-lf-1", Some(SECRET))
    }

    fn keep() -> PutTarget {
        input("https://lf.example.com/base", "pk-lf-1", None)
    }

    impl H {
        async fn put(&self, input: PutTarget) -> Result<UsageExportRow, TenancyError> {
            self.svc.put(&self.actor, self.org.prn(), input).await
        }

        async fn delete(&self) -> Result<bool, TenancyError> {
            self.svc.delete(&self.actor, self.org.prn()).await
        }

        fn forget(&self) {
            self.audit.0.lock().unwrap().clear();
            self.outbox.0.lock().unwrap().clear();
            self.repo.clear_calls();
        }

        fn assert_nothing_written(&self, commits: usize) {
            assert_eq!(self.uow.commits(), commits);
            assert!(self.audit.0.lock().unwrap().is_empty());
            assert!(self.outbox.0.lock().unwrap().is_empty());
            assert!(!self.repo.calls().contains(&"upsert_in"));
        }
    }

    /// Opens the blob of a row with an AAD that this test builds on its own.
    fn open(row: &UsageExportRow) -> String {
        let ExportBackend::Langfuse { public_key } = &row.backend;
        let aad = UsageExportAad {
            org: row.org,
            target_id: row.target_id,
            generation: row.generation,
            kind: "langfuse",
            endpoint: &row.endpoint,
            public_ref: Some(public_key),
        };
        let ring = KeyRing::new(vec![Zeroizing::new(key(SK))]).unwrap();
        open_usage_export(&ring, &aad, &row.sealed).unwrap().as_str().to_owned()
    }

    #[tokio::test]
    async fn put_follows_its_table() {
        let h = harness();
        // No row and no secret.
        assert_eq!(h.put(keep()).await, Err(TenancyError::UsageExportSecretRequired));
        h.assert_nothing_written(0);
        // No row and a secret.
        let created = h.put(first()).await.unwrap();
        assert_eq!((created.generation, created.secret_hint.as_deref()), (1, Some("WXYZ")));
        assert_eq!(created.org, h.org.uuid());
        assert_eq!(created.endpoint, "https://lf.example.com/base");
        assert_eq!((created.created_by.as_str(), created.updated_by.as_str()), (h.actor.canonical().as_str(), h.actor.canonical().as_str()));
        assert_eq!(open(&created), SECRET);
        // A row and a secret: a new blob and hint, the same target id.
        h.clock.set(DateTime::from_timestamp(100, 0).unwrap());
        let replaced = h.put(input("https://lf.example.com/base", "pk-lf-1", Some("short"))).await.unwrap();
        assert_eq!((replaced.target_id, replaced.generation, replaced.secret_hint.as_deref()), (created.target_id, 2, None));
        assert_eq!(replaced.created_at, created.created_at);
        assert_eq!(replaced.updated_at, DateTime::from_timestamp(100, 0).unwrap());
        assert_eq!(open(&replaced), "short");
        // A row, the same target and no secret: only the state changes.
        let mut disable = keep();
        disable.state = Some(RecordState::Disabled);
        let disabled = h.put(disable).await.unwrap();
        assert_eq!(
            disabled,
            UsageExportRow {
                state: RecordState::Disabled,
                ..replaced.clone()
            }
        );
        // A row, another endpoint or public key, and no secret.
        h.forget();
        let commits = h.uow.commits();
        for other in [input("https://other.example.com/base", "pk-lf-1", None), input("https://lf.example.com/base", "pk-lf-2", None)] {
            assert_eq!(h.put(other).await, Err(TenancyError::UsageExportSecretRequired));
        }
        h.assert_nothing_written(commits);
    }

    #[tokio::test]
    async fn another_spelling_of_the_endpoint_needs_no_secret() {
        let h = harness();
        let created = h.put(input("https://lf.example.com", "pk-lf-1", Some(SECRET))).await.unwrap();
        assert_eq!(created.endpoint, "https://lf.example.com/");
        for spelling in ["https://lf.example.com", "https://lf.example.com/", "https://LF.example.com"] {
            let same = h.put(input(spelling, "pk-lf-1", None)).await.unwrap();
            assert_eq!((same.generation, same.endpoint.as_str()), (1, "https://lf.example.com/"), "{spelling}");
        }
    }

    #[tokio::test]
    async fn another_public_key_or_path_needs_the_secret() {
        let h = harness();
        h.put(first()).await.unwrap();
        for other in [
            input("https://lf.example.com/base", "PK-lf-1", None),
            input("https://lf.example.com/Base", "pk-lf-1", None),
            input("https://lf.example.com/base/", "pk-lf-1", None),
            input("http://lf.example.com/base", "pk-lf-1", None),
        ] {
            assert_eq!(h.put(other).await, Err(TenancyError::UsageExportSecretRequired));
        }
    }

    #[tokio::test]
    async fn a_put_with_no_change_writes_nothing() {
        let h = harness();
        let created = h.put(first()).await.unwrap();
        h.forget();
        let commits = h.uow.commits();
        h.clock.set(DateTime::from_timestamp(100, 0).unwrap());
        assert_eq!(h.put(keep()).await, Ok(created));
        h.assert_nothing_written(commits);
    }

    #[tokio::test]
    async fn an_empty_delete_writes_nothing() {
        let h = harness();
        assert_eq!(h.delete().await, Ok(false));
        h.assert_nothing_written(0);
        assert!(!h.repo.calls().contains(&"delete_in"));
    }

    #[tokio::test]
    async fn a_new_target_gets_a_new_id() {
        let h = harness();
        let old = h.put(first()).await.unwrap();
        assert_eq!(h.delete().await, Ok(true));
        assert_eq!(h.svc.get(&h.actor, h.org.prn()).await, Ok(None));
        let new = h.put(first()).await.unwrap();
        assert_eq!(new.generation, 1);
        assert_ne!(new.target_id, old.target_id);
        assert_eq!(h.svc.get(&h.actor, h.org.prn()).await, Ok(Some(new)));
    }

    #[tokio::test]
    async fn the_right_is_asked_before_the_input_is_checked() {
        let h = harness();
        let stranger = Prn::build("iam", "", None, "principal", Uuid::from_u128(77)).unwrap();
        let other = seed_org(&h.store, 101);
        let bad = || input("ftp://x", "pk-lf-1", None);
        assert_eq!(h.svc.put(&stranger, other.prn(), bad()).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.get(&stranger, other.prn()).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.delete(&stranger, other.prn()).await, Err(TenancyError::Forbidden));
        assert_eq!(h.authz.checks().last(), Some(&(Action::ManageUsageExport, other.prn().canonical())));
        assert!(h.repo.calls().is_empty());
        h.assert_nothing_written(0);
    }

    fn keys(value: &serde_json::Value) -> Vec<&str> {
        let mut keys: Vec<&str> = value.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        keys
    }

    #[tokio::test]
    async fn the_audit_entry_has_exactly_its_keys() {
        let h = harness();
        let created = h.put(input("https://lf.example.com:8443/tenant/lf", "pk-lf-1", Some(SECRET))).await.unwrap();
        assert_eq!(h.delete().await, Ok(true));
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(), ["PutUsageExportTarget", "DeleteUsageExportTarget"]);
        assert_eq!(
            audit[0].detail,
            serde_json::json!({
                "target_id": created.target_id.to_string(),
                "kind": "langfuse",
                "endpoint": "https://lf.example.com:8443",
                "public_ref": "pk-lf-1",
                "state": "active",
                "generation": 1,
                "created": true,
                "secret_replaced": true,
            })
        );
        assert_eq!(keys(&audit[1].detail), ["endpoint", "generation", "kind", "public_ref", "state", "target_id"]);
        assert_eq!(audit[1].detail["endpoint"], "https://lf.example.com:8443");
        for entry in &audit {
            assert_eq!(entry.resource_prn.as_deref(), Some(h.org.prn().canonical().as_str()));
            assert_eq!(entry.actor_prn.as_deref(), Some(h.actor.canonical().as_str()));
            let text = entry.detail.to_string();
            assert!(!text.contains("TOPSECRET") && !text.contains("WXYZ") && !text.contains("tenant"), "{text}");
        }
    }

    #[tokio::test]
    async fn a_change_of_state_only_is_audited_as_no_new_secret() {
        let h = harness();
        h.put(first()).await.unwrap();
        let mut disable = keep();
        disable.state = Some(RecordState::Disabled);
        h.put(disable).await.unwrap();
        let detail = h.audit.0.lock().unwrap().last().unwrap().detail.clone();
        assert_eq!((&detail["created"], &detail["secret_replaced"], &detail["state"]), (&false.into(), &false.into(), &"disabled".into()));
    }

    #[tokio::test]
    async fn the_event_holds_the_organization_only() {
        let h = harness();
        h.put(first()).await.unwrap();
        h.delete().await.unwrap();
        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        let audit = h.audit.0.lock().unwrap().clone();
        for (event, entry) in events.iter().zip(&audit) {
            assert_eq!(event.event_type, EventType::UsageExportChanged);
            assert_eq!(event.aggregate_prn, h.org.prn().canonical());
            assert_eq!(event.payload, serde_json::json!({"org_id": h.org.uuid().to_string()}));
            assert_eq!(event.correlation_id, entry.correlation_id);
        }
    }

    #[tokio::test]
    async fn a_project_prn_is_refused() {
        let h = harness();
        let team = seed_team(&h.store, &h.org, 200);
        let error = h.svc.get(&h.actor, team.prn()).await.unwrap_err();
        assert!(matches!(error, TenancyError::InvalidPrn(_)), "{error:?}");
        // The id of the organization in a PRN that is not the stored one, after the right check.
        let forged = Prn::build("iam", "eu-west-1", None, "organization", h.org.uuid()).unwrap();
        assert_eq!(h.svc.get(&h.actor, &forged).await, Err(TenancyError::PrnMismatch));
        let unknown = Prn::build("iam", "", None, "organization", Uuid::from_u128(999)).unwrap();
        assert_eq!(h.svc.get(&h.actor, &unknown).await, Err(TenancyError::NotFound));
    }
}
