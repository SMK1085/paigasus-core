// SPDX-License-Identifier: Apache-2.0

//! `GrantRegenerator` (SMA-917 spec sections 5.6 and 5.7): it turns the stored grants of one org
//! into the generated Cedar forbid rules, checks them, and stores a new grant set version when
//! the text changed. It runs on the caller's transaction, under the grants lock.

use std::collections::BTreeSet;
use std::sync::Arc;

use paigasus_iam_core::tool_grant::{
    GrantHookError, GrantKey, GrantOrigin, SubjectKind, TOOL_GRANT_GENERATOR_REVISION, ToolGrantRepository, ToolGrantSetVersion, ToolGrantState, ToolGrantsHook, VERSION_PART_LIMIT,
    generate_grant_rules, served_version,
};
use paigasus_iam_core::tool_policy::{CompiledOutput, SetKind, ToolEntry, catalog_names, check_compiled, tenant_schema_json};
use paigasus_iam_core::{Clock, IdGenerator, Outbox, RepositoryError, Transaction, UnitOfWork};
use paigasus_kernel::Prn;
use paigasus_kernel::tool_policy::ToolPolicies;
use uuid::Uuid;

use super::{Author, events};
use crate::application::error::TenancyError;

/// The size limits of one generated grant set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantLimits {
    /// The most bytes of generated Cedar text.
    pub max_grant_bytes: usize,
    /// The most names in one grant.
    pub max_names: usize,
}

/// What a regeneration did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegenOutcome {
    /// The generated text is byte-identical to the live text. Nothing was written.
    Unchanged,
    /// A new grants version was stored. `version` is the served version.
    Published { version: u64 },
}

/// Why a regeneration failed.
#[derive(Debug, thiserror::Error)]
pub enum RegenError {
    #[error("the generated tool grant rules are {bytes} bytes; the limit is {limit} bytes")]
    TooLarge { bytes: usize, limit: usize },
    #[error("the generated tool grant rules are not valid: {0}")]
    Invalid(String),
    #[error(transparent)]
    Tenancy(TenancyError),
}

impl From<RepositoryError> for RegenError {
    fn from(err: RepositoryError) -> Self {
        Self::Tenancy(err.into())
    }
}

/// Generates, checks and stores the grant rules of one org. Every writer of a grants version
/// calls [`Self::lock_in`] first, and [`Self::regenerate_in`] second, on one transaction.
pub struct GrantRegenerator<I, C> {
    repo: Arc<dyn ToolGrantRepository>,
    outbox: Arc<dyn Outbox>,
    limits: GrantLimits,
    ids: Arc<I>,
    clock: Arc<C>,
}

impl<I: IdGenerator, C: Clock> GrantRegenerator<I, C> {
    pub fn new(repo: Arc<dyn ToolGrantRepository>, outbox: Arc<dyn Outbox>, limits: GrantLimits, ids: I, clock: C) -> Self {
        Self {
            repo,
            outbox,
            limits,
            ids: Arc::new(ids),
            clock: Arc::new(clock),
        }
    }

    pub fn repo(&self) -> &Arc<dyn ToolGrantRepository> {
        &self.repo
    }

    pub fn limits(&self) -> GrantLimits {
        self.limits
    }

    /// The grants lock. Every path that writes a grants version calls it before any read. The
    /// tenant `tool_policy_state` row is locked first when a path needs both.
    pub(crate) async fn lock_in(&self, tx: &dyn Transaction, org: Uuid) -> Result<ToolGrantState, TenancyError> {
        Ok(self.repo.lock_state_in(tx, org).await?)
    }

    /// The boot sweep (spec section 5.9). It regenerates every org whose stored generator
    /// revision differs from [`TOOL_GRANT_GENERATOR_REVISION`], one transaction per org. Returns
    /// the number of orgs that were stamped with the current revision, also an org whose text did
    /// not change. An org that fails (`TooLarge`, `Invalid`, or any database error) is logged and
    /// skipped, and its old version stays; the other orgs go on. Only a failure to list the orgs
    /// ends the sweep. `regenerate_in` writes the revision stamp itself on both of its success
    /// paths, so the sweep does not stamp again.
    pub async fn sweep_generator_revision(&self, uow: &dyn UnitOfWork) -> Result<usize, TenancyError> {
        let orgs = self.repo.orgs_with_generator_other_than(TOOL_GRANT_GENERATOR_REVISION).await?;
        let mut processed = 0;
        for org in orgs {
            match self.sweep_org(uow, org).await {
                Ok(true) => processed += 1,
                Ok(false) => {}
                Err(error) => tracing::error!(%org, error = ?error, "the tool grant generator sweep skipped an org; its old grant rules stay"),
            }
        }
        Ok(processed)
    }

    /// One org of the sweep. `Ok(false)` means that another replica stamped the org first.
    async fn sweep_org(&self, uow: &dyn UnitOfWork, org: Uuid) -> Result<bool, RegenError> {
        let tx = uow.begin().await?;
        let state = self.lock_in(&*tx, org).await.map_err(RegenError::Tenancy)?;
        if state.generator_revision == TOOL_GRANT_GENERATOR_REVISION {
            drop(tx); // a dropped transaction rolls back
            return Ok(false);
        }
        let (catalog, _catalog_revision) = self.repo.catalog_in(&*tx, org).await?;
        let corr = self.ids.new_correlation_id();
        self.regenerate_in(&*tx, org, &catalog, GrantOrigin::Regenerate, &Author::of(None), corr).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Precondition: [`Self::lock_in`] ran in `tx`. A text that is byte-identical to the live
    /// text (no live version counts as the empty text) writes nothing.
    pub(crate) async fn regenerate_in(&self, tx: &dyn Transaction, org: Uuid, catalog: &[ToolEntry], origin: GrantOrigin, author: &Author, corr: Uuid) -> Result<RegenOutcome, RegenError> {
        let model = self.repo.model_in(tx, org).await?;
        let names: BTreeSet<String> = catalog.iter().map(|e| e.name.name_key.clone()).collect();
        let text = generate_grant_rules(&model, &names);

        let bytes = text.len();
        if bytes > self.limits.max_grant_bytes {
            return Err(RegenError::TooLarge {
                bytes,
                limit: self.limits.max_grant_bytes,
            });
        }
        validate_text(&text, catalog)?;

        let live_text = self.repo.live_in(tx, org).await?.map(|v| v.cedar).unwrap_or_default();
        // The state row is already locked in this transaction, so this read is idempotent.
        let state = self.repo.lock_state_in(tx, org).await?;
        if text == live_text {
            if state.generator_revision != TOOL_GRANT_GENERATOR_REVISION {
                self.repo.set_generation_in(tx, org, TOOL_GRANT_GENERATOR_REVISION).await?;
            }
            return Ok(RegenOutcome::Unchanged);
        }

        let version = state.live_version + 1;
        let tenant = self.repo.tenant_live_version_in(tx, org).await?;
        let served = match served_version(tenant, version) {
            Some(served) if version < VERSION_PART_LIMIT => served,
            _ => {
                tracing::error!(%org, tenant, version, "the served tool policy version part reached its limit; no new grants version is written");
                return Err(RegenError::Tenancy(TenancyError::Internal));
            }
        };
        let now = self.clock.now();
        self.repo
            .insert_live_version_in(
                tx,
                &ToolGrantSetVersion {
                    org,
                    version,
                    cedar: text,
                    origin,
                    created_by: author.created_by.clone(),
                    created_at: now,
                },
            )
            .await?;
        self.repo.set_generation_in(tx, org, TOOL_GRANT_GENERATOR_REVISION).await?;
        let org_prn = Prn::build("iam", "", None, "organization", org).map_err(|_| RegenError::Tenancy(TenancyError::Internal))?;
        self.outbox.enqueue(tx, &events::grants_published(&*self.ids, corr, author, &org_prn, org, served, origin, now)).await?;
        Ok(RegenOutcome::Published { version: served })
    }
}

/// The CreateProject hook (spec section 5.7). It takes the grants lock without a condition, so a
/// project create and a grant write for the same org run one after the other. A team without a
/// grant needs no regeneration. A team with a grant gets its rules rebuilt, because the new
/// project joins the team scope.
#[async_trait::async_trait]
impl<I: IdGenerator + 'static, C: Clock + 'static> ToolGrantsHook for GrantRegenerator<I, C> {
    async fn on_project_created(&self, tx: &dyn Transaction, org: Uuid, team: Uuid, actor: &Prn, corr: Uuid) -> Result<(), GrantHookError> {
        self.lock_in(tx, org).await.map_err(|err| backend_error(org, err))?;
        let key = GrantKey {
            org,
            kind: SubjectKind::Team,
            id: team,
        };
        if self.repo.grant_in(tx, &key).await?.is_none() {
            return Ok(());
        }
        let (catalog, _revision) = self.repo.catalog_in(tx, org).await?;
        let author = Author::of(Some(actor));
        match self.regenerate_in(tx, org, &catalog, GrantOrigin::TenancyChange, &author, corr).await {
            Ok(_) => Ok(()),
            Err(RegenError::TooLarge { bytes, limit }) => Err(GrantHookError::SetTooLarge { bytes, limit }),
            Err(RegenError::Invalid(reason)) => Err(GrantHookError::Invalid(reason)),
            Err(RegenError::Tenancy(err)) => Err(backend_error(org, err)),
        }
    }
}

/// Maps a `TenancyError` of the regeneration to a logged backend error of the hook.
fn backend_error(org: Uuid, err: TenancyError) -> GrantHookError {
    tracing::error!(%org, error = ?err, "the tool grant regeneration failed in CreateProject");
    GrantHookError::Repository(RepositoryError::Backend(Box::new(err)))
}

/// The strict-validation checks, as the probe runs them: the cedar checks IAM runs, then the
/// kernel compiler the gateway runs.
fn validate_text(text: &str, catalog: &[ToolEntry]) -> Result<(), RegenError> {
    let output = CompiledOutput {
        cedar_policies: text.to_owned(),
        cedar_schema_json: tenant_schema_json(catalog),
        conditions: vec![],
    };
    if let Err(rejections) = check_compiled(SetKind::Tenant, &output) {
        let reasons: Vec<String> = rejections.iter().map(|r| format!("{}: {}", r.reason, r.message)).collect();
        return Err(RegenError::Invalid(reasons.join("; ")));
    }
    let floor = ToolPolicies::compile_floor("").map_err(|e| RegenError::Invalid(e.to_string()))?;
    ToolPolicies::compile(Arc::new(floor), text, &catalog_names(catalog)).map_err(|e| RegenError::Invalid(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use paigasus_iam_core::tool_grant::{GrantKey, GrantLevel, GrantOrigin, StoredGrant, SubjectKind, ToolGrantState, VERSION_PART_LIMIT};
    use paigasus_iam_core::tool_policy::{NameGrammar, ToolEntry, ToolKind, ToolSource, parse_tool_name};
    use paigasus_iam_core::{EventType, UnitOfWork};
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::application::fakes::{FakeOutbox, FakeToolGrants, FakeUnitOfWork, FixedClock, SeqIds};

    const ORG: u128 = 7;
    const TEAM: u128 = 11;

    fn catalog() -> Vec<ToolEntry> {
        ["github.create_issue", "web.search"]
            .iter()
            .map(|name| ToolEntry {
                name: parse_tool_name(None, name, NameGrammar::Mcp).expect("a valid tool name"),
                kind: ToolKind::Custom,
                input_schema: None,
                cedar_input_type: json!({"type": "Record", "attributes": {}}),
                dropped_fields: Vec::new(),
                source: ToolSource::Mcp,
            })
            .collect()
    }

    struct Rig {
        grants: FakeToolGrants,
        outbox: FakeOutbox,
        uow: FakeUnitOfWork,
        regen: GrantRegenerator<SeqIds, FixedClock>,
        org: Uuid,
    }

    fn rig(max_grant_bytes: usize) -> Rig {
        let grants = FakeToolGrants::default();
        let outbox = FakeOutbox::default();
        let org = Uuid::from_u128(ORG);
        let regen = GrantRegenerator::new(
            Arc::new(grants.clone()),
            Arc::new(outbox.clone()),
            GrantLimits { max_grant_bytes, max_names: 1000 },
            SeqIds::default(),
            FixedClock::default(),
        );
        Rig {
            grants,
            outbox,
            uow: FakeUnitOfWork::default(),
            regen,
            org,
        }
    }

    /// A team grant of one name: the generated rule forbids the other catalog tool.
    async fn grant_team(r: &Rig) {
        let tx = r.uow.begin().await.unwrap();
        r.regen
            .repo()
            .put_grant_in(
                &*tx,
                &StoredGrant {
                    key: GrantKey {
                        org: r.org,
                        kind: SubjectKind::Team,
                        id: Uuid::from_u128(TEAM),
                    },
                    names: BTreeSet::from(["web.search".to_owned()]),
                    revision: 1,
                    set_by: "prn".to_owned(),
                    set_at_level: GrantLevel::Org,
                    catalog_revision: 1,
                    updated_at: chrono::DateTime::UNIX_EPOCH,
                },
            )
            .await
            .unwrap();
    }

    async fn run(r: &Rig, origin: GrantOrigin) -> Result<RegenOutcome, RegenError> {
        let tx = r.uow.begin().await.unwrap();
        r.regen.lock_in(&*tx, r.org).await.unwrap();
        r.regen.regenerate_in(&*tx, r.org, &catalog(), origin, &Author::of(None), Uuid::from_u128(99)).await
    }

    #[tokio::test]
    async fn a_first_grant_writes_version_1_and_one_event() {
        let r = rig(524_288);
        r.grants.set_tenant_live(r.org, 4);
        grant_team(&r).await;
        assert_eq!(run(&r, GrantOrigin::GrantChange).await.unwrap(), RegenOutcome::Published { version: (4 << 32) | 1 });
        let events = r.outbox.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, EventType::ToolPolicySetPublished);
        assert_eq!(events[0].payload["version"], (4u64 << 32) | 1);
        assert_eq!(events[0].payload["origin"], "grant_change");
        assert!(r.grants.lock_calls() >= 1);
        assert_eq!(events[0].payload["org_id"], r.org.to_string());
        assert_eq!(events[0].correlation_id, Some(Uuid::from_u128(99)));
    }

    #[tokio::test]
    async fn a_byte_identical_regeneration_writes_nothing() {
        let r = rig(524_288);
        grant_team(&r).await;
        run(&r, GrantOrigin::GrantChange).await.unwrap();
        assert_eq!(run(&r, GrantOrigin::Regenerate).await.unwrap(), RegenOutcome::Unchanged);
        assert_eq!(r.outbox.0.lock().unwrap().len(), 1);
        assert_eq!(r.grants.state(r.org).await.unwrap().live_version, 1);
    }

    #[tokio::test]
    async fn the_event_carries_the_grants_version_alone_without_a_tenant_set() {
        let r = rig(524_288);
        grant_team(&r).await;
        run(&r, GrantOrigin::GrantChange).await.unwrap();
        assert_eq!(r.outbox.0.lock().unwrap()[0].payload["version"], 1);
    }

    #[tokio::test]
    async fn a_set_over_the_budget_is_too_large() {
        let r = rig(10);
        grant_team(&r).await;
        match run(&r, GrantOrigin::GrantChange).await {
            Err(RegenError::TooLarge { bytes, limit }) => {
                assert!(bytes > 10);
                assert_eq!(limit, 10);
            }
            other => panic!("expected TooLarge, got {other:?}"),
        }
        assert!(r.outbox.0.lock().unwrap().is_empty());
        assert_eq!(r.grants.state(r.org).await.unwrap().live_version, 0);
        assert_eq!(r.uow.commits(), 0);
    }

    #[tokio::test]
    async fn a_version_at_the_limit_is_refused() {
        let r = rig(524_288);
        grant_team(&r).await;
        r.grants.set_state(
            r.org,
            ToolGrantState {
                live_version: VERSION_PART_LIMIT - 1,
                next_revision: 0,
                generator_revision: 0,
            },
        );
        assert!(matches!(run(&r, GrantOrigin::GrantChange).await, Err(RegenError::Tenancy(TenancyError::Internal))));
        assert!(r.outbox.0.lock().unwrap().is_empty());
        assert_eq!(r.grants.state(r.org).await.unwrap().live_version, VERSION_PART_LIMIT - 1);
        assert_eq!(r.uow.commits(), 0);
    }

    #[tokio::test]
    async fn an_unchanged_regeneration_records_the_generator_revision() {
        let r = rig(524_288);
        grant_team(&r).await;
        run(&r, GrantOrigin::GrantChange).await.unwrap();
        let mut state = r.grants.state(r.org).await.unwrap();
        state.generator_revision = 0;
        r.grants.set_state(r.org, state);
        assert_eq!(run(&r, GrantOrigin::Regenerate).await.unwrap(), RegenOutcome::Unchanged);
        let after = r.grants.state(r.org).await.unwrap();
        assert_eq!(after.generator_revision, paigasus_iam_core::tool_grant::TOOL_GRANT_GENERATOR_REVISION);
        assert_eq!(after.live_version, 1);
        assert_eq!(r.outbox.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_sweep_skips_a_failing_org_and_continues() {
        let r = rig(4096);
        // The lower uuid comes first in the sweep. Its team rule lists 100 projects and is over the limit.
        let (bad, good) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let stale = ToolGrantState {
            live_version: 0,
            next_revision: 1,
            generator_revision: 0,
        };
        for org in [bad, good] {
            r.grants.set_state(org, stale);
            r.grants.seed_catalog(org, catalog(), 1);
            let tx = r.uow.begin().await.unwrap();
            let grant = StoredGrant {
                key: GrantKey {
                    org,
                    kind: SubjectKind::Team,
                    id: Uuid::from_u128(TEAM),
                },
                names: BTreeSet::from(["web.search".to_owned()]),
                revision: 1,
                set_by: "prn".to_owned(),
                set_at_level: GrantLevel::Org,
                catalog_revision: 1,
                updated_at: chrono::DateTime::UNIX_EPOCH,
            };
            r.grants.put_grant_in(&*tx, &grant).await.unwrap();
        }
        let projects = (0..100).map(|n| Prn::build("iam", "", None, "project", Uuid::from_u128(1000 + n)).unwrap().canonical()).collect();
        r.grants.seed_team_projects(bad, Uuid::from_u128(TEAM), projects);

        assert_eq!(r.regen.sweep_generator_revision(&r.uow).await.unwrap(), 1);

        assert_eq!(r.grants.state(good).await.unwrap().generator_revision, TOOL_GRANT_GENERATOR_REVISION);
        assert!(r.grants.live(good).await.unwrap().is_some());
        assert_eq!(r.grants.state(bad).await.unwrap(), stale);
        assert!(r.grants.live(bad).await.unwrap().is_none());
    }

    // --- The CreateProject hook (Task 14) ---------------------------------------------------

    #[tokio::test]
    async fn the_hook_locks_even_when_the_team_has_no_grant() {
        let r = rig(524_288);
        let tx = r.uow.begin().await.unwrap();
        let actor = Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();
        r.regen.on_project_created(&*tx, r.org, Uuid::from_u128(TEAM), &actor, Uuid::from_u128(99)).await.unwrap();
        assert_eq!(r.grants.lock_calls(), 1);
        assert_eq!(r.grants.state(r.org).await.unwrap().live_version, 0);
        assert!(r.outbox.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_hook_regenerates_when_the_team_has_a_grant() {
        let r = rig(524_288);
        grant_team(&r).await;
        r.grants.seed_catalog(r.org, catalog(), 1);
        let project_prn = Prn::build("iam", "", None, "project", Uuid::from_u128(500)).unwrap().canonical();
        r.grants.seed_team_projects(r.org, Uuid::from_u128(TEAM), vec![project_prn.clone()]);
        let tx = r.uow.begin().await.unwrap();
        let actor = Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap();
        r.regen.on_project_created(&*tx, r.org, Uuid::from_u128(TEAM), &actor, Uuid::from_u128(99)).await.unwrap();
        let live = r.grants.live(r.org).await.unwrap().expect("a live version");
        assert!(live.cedar.contains(&project_prn), "{}", live.cedar);
        assert_eq!(live.origin, GrantOrigin::TenancyChange);
        let events = r.outbox.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        // The correlation id of the caller, not a new one.
        assert_eq!(events[0].correlation_id, Some(Uuid::from_u128(99)));
    }
}
