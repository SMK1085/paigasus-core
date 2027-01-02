// SPDX-License-Identifier: Apache-2.0

//! The reseal of the export secrets to a new gateway key (SMA-1178, spec section 7.11). It follows
//! the reseal of the model credentials (`application::models::reseal`).
//!
//! **The authorization** is `ResealUsageExportTargets` at Root. `forbid-archived-writes` refuses a
//! write at an archived organization, and its blob needs the reseal too.
//!
//! **IAM cannot open a blob.** The authorization, the check of the blob header and the
//! compare-and-swap are the protection. The compare uses the row that IAM reads under the lock.
//!
//! **No event.** The gateway has each private key during the reseal, so a cached old blob continues
//! to open.

use std::fmt;

use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::{Action, Clock, IdGenerator, OrganizationId, UsageExportRow};
use paigasus_kernel::Prn;
use paigasus_model_seal::{KeyId, blob_key_id};
use serde_json::json;
use uuid::Uuid;

use super::{UsageExportService, org_uuid};
use crate::application::error::TenancyError;
use crate::application::models::reseal::{DEFAULT_RESEAL_PAGE, MAX_RESEAL_PAGE, blob_header, is_sealed_secret_blob};

/// One page of the targets whose blob is not sealed to the current recipient key.
pub struct UsageExportResealPage {
    /// The id of the current recipient key of IAM.
    pub recipient_key_id: KeyId,
    /// The candidates, by organization id. The rows hold the sealed blob.
    pub candidates: Vec<UsageExportRow>,
    /// The organization of the last candidate. `None` when there is no next page.
    pub next_cursor: Option<Uuid>,
}

/// `Debug` shows the organization ids only.
impl fmt::Debug for UsageExportResealPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageExportResealPage")
            .field("recipient_key_id", &self.recipient_key_id)
            .field("candidates", &self.candidates.iter().map(|c| c.org).collect::<Vec<_>>())
            .field("next_cursor", &self.next_cursor)
            .finish()
    }
}

/// One new blob for a stored target.
pub struct UsageExportResealInput {
    /// The PRN of the organization of the target.
    pub org: Prn,
    pub target_id: Uuid,
    /// The generation of the row that the new blob comes from. The new blob is sealed with this
    /// value plus 1.
    pub expected_generation: i64,
    /// The key id of the blob that the new blob comes from.
    pub expected_key_id: KeyId,
    /// The new blob.
    pub sealed: Vec<u8>,
}

/// `Debug` shows the length of the blob only.
impl fmt::Debug for UsageExportResealInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageExportResealInput")
            .field("org", &self.org)
            .field("target_id", &self.target_id)
            .field("expected_generation", &self.expected_generation)
            .field("expected_key_id", &self.expected_key_id)
            .field("sealed", &format_args!("<sealed {} bytes>", self.sealed.len()))
            .finish()
    }
}

impl<I: IdGenerator, C: Clock> UsageExportService<I, C> {
    /// The targets of all organizations whose blob is not sealed to the current recipient key,
    /// after `cursor`. It includes disabled targets and targets of archived organizations. A limit
    /// of 0 is 50, and the most is 100. It writes no audit entry.
    pub async fn list_reseal_candidates(&self, actor: &Prn, cursor: Option<Uuid>, limit: u32) -> Result<UsageExportResealPage, TenancyError> {
        self.authorize.check(actor, Action::ResealUsageExportTargets, &root_prn()).await?;
        let recipient_key_id = self.recipient_key_id().await?;
        let limit = if limit == 0 { DEFAULT_RESEAL_PAGE } else { limit.min(MAX_RESEAL_PAGE) };
        // One row more than the page shows if there is a next page.
        let mut candidates = self.repo.reseal_candidates(&blob_header(recipient_key_id), cursor, limit + 1).await?;
        let has_next = candidates.len() > limit as usize;
        candidates.truncate(limit as usize);
        let next_cursor = if has_next { candidates.last().map(|c| c.org) } else { None };
        Ok(UsageExportResealPage {
            recipient_key_id,
            candidates,
            next_cursor,
        })
    }

    /// Stores a new blob of the same secret, and returns the new generation. Only the blob, the
    /// generation and the update stamp change.
    pub async fn reseal(&self, actor: &Prn, input: UsageExportResealInput) -> Result<i64, TenancyError> {
        self.authorize.check(actor, Action::ResealUsageExportTargets, &root_prn()).await?;
        let org = org_uuid(&input.org)?;
        let new_key_id = self.recipient_key_id().await?;
        if !is_sealed_secret_blob(&input.sealed, new_key_id) {
            return Err(TenancyError::UsageExportFieldInvalid { field: "sealed_blob" });
        }

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        // The lock first: the compare below must see every committed row of a concurrent write.
        self.repo.lock_org(&*tx, org).await?;
        let stored = self.repo.target_in(&*tx, org).await?.ok_or(TenancyError::UsageExportTargetNotFound)?;
        if stored.target_id != input.target_id || stored.generation != input.expected_generation || blob_key_id(&stored.sealed) != Some(input.expected_key_id) {
            return Err(TenancyError::UsageExportTargetChanged);
        }

        let now = self.clock.now();
        let row = UsageExportRow {
            sealed: input.sealed,
            generation: stored.generation + 1,
            updated_at: now,
            updated_by: actor.canonical(),
            ..stored
        };
        self.repo.upsert_in(&*tx, &row).await?;
        let detail = json!({
            "target_id": row.target_id.to_string(),
            "generation": row.generation,
            "old_key_id": input.expected_key_id.to_hex(),
            "new_key_id": new_key_id.to_hex(),
        });
        // The entry only, with no event: see the module doc.
        self.record_audit(&*tx, actor, OrganizationId::from_uuid(org).prn(), "ResealUsageExportTarget", detail, corr, now)
            .await?;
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
    use paigasus_iam_core::model_registry::RecordState;
    use paigasus_iam_core::{NodeStatus, UsageExportRepository};
    use paigasus_model_seal::{BLOB_OVERHEAD, open_usage_export, seal_usage_export};

    use super::*;
    use crate::application::fakes::seed_org;
    use crate::application::usage_export::testing::{H, NEW_PK, NEW_SK, OLD_PK, OLD_SK, SECRET, aad, at, harness, key, pk, ring, row};

    /// An operator with the reseal right, one target, and the new key as the current key.
    fn rotated(state: RecordState) -> (H, UsageExportRow) {
        let h = harness();
        h.authz.allow(Action::ResealUsageExportTargets, &root_prn());
        let row = row(&h.org, state);
        h.repo.seed(row.clone());
        std::fs::write(&h.key_path, key(NEW_PK)).unwrap();
        (h, row)
    }

    fn input(h: &H, row: &UsageExportRow) -> UsageExportResealInput {
        UsageExportResealInput {
            org: h.org.prn().clone(),
            target_id: row.target_id,
            expected_generation: row.generation,
            expected_key_id: pk(OLD_PK).id(),
            sealed: seal_usage_export(&pk(NEW_PK), &aad(row, row.generation + 1), SECRET).unwrap(),
        }
    }

    async fn stored(h: &H) -> UsageExportRow {
        h.repo.target(h.org.uuid()).await.unwrap().unwrap()
    }

    async fn assert_nothing_written(h: &H, row: &UsageExportRow) {
        assert_eq!(&stored(h).await, row);
        assert_eq!(h.uow.commits(), 0);
        assert!(h.audit.0.lock().unwrap().is_empty() && h.outbox.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn each_call_needs_its_own_right() {
        let h = harness();
        h.authz.allow(Action::ResealModelCredentials, &root_prn());
        h.authz.allow(Action::ManageUsageExport, &root_prn());
        h.authz.allow(Action::ReadUsageExportRoutes, &root_prn());
        h.authz.allow(Action::ResealUsageExportTargets, h.org.prn());
        let row = row(&h.org, RecordState::Active);
        h.repo.seed(row.clone());
        let list = h.svc.list_reseal_candidates(&h.operator, None, 0).await;
        assert_eq!(list.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.authz.checks().last(), Some(&(Action::ResealUsageExportTargets, root_prn().canonical())));
        assert_eq!(h.svc.reseal(&h.operator, input(&h, &row)).await, Err(TenancyError::Forbidden));
        assert!(h.repo.calls().is_empty());
        assert_nothing_written(&h, &row).await;
    }

    #[tokio::test]
    async fn the_limits_of_a_page() {
        let h = harness();
        h.authz.allow(Action::ResealUsageExportTargets, &root_prn());
        for n in 1..=101 {
            h.repo.seed(row(&seed_org(&h.store, n), RecordState::Active));
        }
        std::fs::write(&h.key_path, key(NEW_PK)).unwrap();
        for (limit, want) in [(0, 50), (101, 100), (7, 7)] {
            let page = h.svc.list_reseal_candidates(&h.operator, None, limit).await.unwrap();
            assert_eq!(page.candidates.len(), want, "limit {limit}");
            assert_eq!(page.next_cursor, Some(Uuid::from_u128(want as u128)), "limit {limit}");
            assert_eq!(page.recipient_key_id, pk(NEW_PK).id());
        }
        let last = h.svc.list_reseal_candidates(&h.operator, Some(Uuid::from_u128(100)), 100).await.unwrap();
        assert_eq!((last.candidates.len(), last.next_cursor), (1, None));
    }

    #[tokio::test]
    async fn a_reseal_changes_the_blob_the_generation_and_the_stamp() {
        let (h, row) = rotated(RecordState::Disabled);
        h.store.orgs.lock().unwrap().get_mut(&h.org.uuid()).unwrap().status = NodeStatus::Archived;
        let listed = h.svc.list_reseal_candidates(&h.operator, None, 0).await.unwrap();
        assert_eq!(listed.candidates, vec![row.clone()]);
        let input = input(&h, &row);
        let blob = input.sealed.clone();
        assert_eq!(h.svc.reseal(&h.operator, input).await, Ok(2));
        let new = stored(&h).await;
        assert_eq!(
            new,
            UsageExportRow {
                sealed: blob,
                generation: 2,
                updated_at: at(1_000),
                updated_by: h.operator.canonical(),
                ..row.clone()
            }
        );
        assert_eq!(open_usage_export(&ring(NEW_SK), &aad(&new, 2), &new.sealed).unwrap().as_str(), SECRET);
        assert!(open_usage_export(&ring(OLD_SK), &aad(&new, 2), &new.sealed).is_err());

        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "ResealUsageExportTarget");
        assert_eq!(audit[0].resource_prn.as_deref(), Some(h.org.prn().canonical().as_str()));
        assert_eq!(
            audit[0].detail,
            serde_json::json!({
                "target_id": row.target_id.to_string(),
                "generation": 2,
                "old_key_id": pk(OLD_PK).id().to_hex(),
                "new_key_id": pk(NEW_PK).id().to_hex(),
            })
        );
        assert!(h.outbox.0.lock().unwrap().is_empty(), "a reseal sends no event");
        assert_eq!(h.uow.commits(), 1);
        assert!(h.svc.list_reseal_candidates(&h.operator, None, 0).await.unwrap().candidates.is_empty());
    }

    #[tokio::test]
    async fn a_bad_blob_is_a_field_error() {
        let (h, row) = rotated(RecordState::Active);
        let good = input(&h, &row).sealed;
        let mut version_2 = good.clone();
        version_2[0] = 2;
        let max = 8192 + BLOB_OVERHEAD;
        let mut too_long = good.clone();
        too_long.resize(max + 1, 0);
        for (case, sealed) in [
            ("no bytes", Vec::new()),
            ("an empty secret", good[..BLOB_OVERHEAD].to_vec()),
            ("version 2", version_2),
            ("the old key", row.sealed.clone()),
            ("too long", too_long),
        ] {
            let bad = UsageExportResealInput { sealed, ..input(&h, &row) };
            assert_eq!(h.svc.reseal(&h.operator, bad).await, Err(TenancyError::UsageExportFieldInvalid { field: "sealed_blob" }), "{case}");
        }
        assert!(h.repo.calls().is_empty(), "the check is before the lock");
        assert_nothing_written(&h, &row).await;
        assert_eq!(blob_key_id(&good), Some(pk(NEW_PK).id()));
    }

    #[tokio::test]
    async fn another_row_is_a_change() {
        let (h, row) = rotated(RecordState::Active);
        for bad in [
            UsageExportResealInput {
                expected_generation: 2,
                ..input(&h, &row)
            },
            UsageExportResealInput {
                expected_key_id: pk(NEW_PK).id(),
                ..input(&h, &row)
            },
            UsageExportResealInput {
                target_id: Uuid::from_u128(1),
                ..input(&h, &row)
            },
        ] {
            assert_eq!(h.svc.reseal(&h.operator, bad).await, Err(TenancyError::UsageExportTargetChanged));
        }
        assert_nothing_written(&h, &row).await;
        let other = seed_org(&h.store, 101);
        let missing = UsageExportResealInput {
            org: other.prn().clone(),
            ..input(&h, &row)
        };
        assert_eq!(h.svc.reseal(&h.operator, missing).await, Err(TenancyError::UsageExportTargetNotFound));
    }

    #[test]
    fn the_reseal_input_prints_no_blob() {
        let input = UsageExportResealInput {
            org: root_prn(),
            target_id: Uuid::nil(),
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
        let page = UsageExportResealPage {
            recipient_key_id: pk(OLD_PK).id(),
            candidates: vec![row(&paigasus_iam_core::OrganizationId::from_uuid(Uuid::from_u128(7)), RecordState::Active)],
            next_cursor: None,
        };
        let text = format!("{page:?}");
        assert!(text.contains(&Uuid::from_u128(7).to_string()), "{text}");
        assert!(!text.contains("lf.example.com") && !text.contains("sealed"), "{text}");
    }
}
