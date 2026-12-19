// SPDX-License-Identifier: Apache-2.0

//! The tool grant use cases (SMA-917 spec sections 5.3, 5.4 and 5.8): `get_tool_grant`,
//! `put_tool_grant` and `delete_tool_grant`.
//!
//! **Authorization.** A write checks `ManageToolGrants` once, audited, at the PRN of the
//! subject's parent. Unaudited probes at the org, then the team, then the project find the level
//! that the grant stores as `set_at_level`: the first allow gives it. A read checks `ReadToolGrants` at the subject's own PRN. A subject
//! that does not resolve is still authorized at its org first, so a caller with no access to the
//! org learns nothing about it.
//!
//! **Order of a write.** Resolve, authorize, check the subject, canonicalise the names, then open
//! a transaction and take the grants lock. Every read after the lock goes through that
//! transaction. The first one resolves and checks the subject again. The write ends with the regeneration of the grant rules, one audit entry and the
//! commit.

use std::collections::{BTreeMap, BTreeSet};

use paigasus_iam_core::tool_grant::{
    ChainLink, GrantLevel, GrantOrigin, GrantViolation, ResolvedSubject, StoredGrant, SubjectKind, SubjectRef, blocked_by, effective_tools, split_served, validate_grant,
};
use paigasus_iam_core::tool_policy::{ToolPolicyMode, ToolPolicySetKey, ToolPolicySettings, name_key};
use paigasus_iam_core::{AccessRequest, Action, Clock, Effect, IdGenerator, RequestContext};
use paigasus_kernel::Prn;
use serde_json::json;
use uuid::Uuid;

use super::grants::{RegenError, RegenOutcome};
use super::{Author, RejectionReason, ToolPolicyRejection, ToolPolicyService, WriteResult};
use crate::application::error::TenancyError;

/// An accepted grant write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantAccepted {
    /// The revision of the grant, which the next write must send. 0 after a delete, which
    /// consumes a counter value but leaves no grant.
    pub revision: u64,
    /// The live grants version after the write. 0 when a delete found no grant.
    pub grants_version: u64,
}

/// The state of one stored name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantNameState {
    Effective,
    /// A level above the subject has a grant that does not hold the name.
    BlockedAbove,
    NotInCatalog,
}

/// One stored name of a grant, with its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantNameView {
    pub name: String,
    pub state: GrantNameState,
    /// The nearest level that blocks the name. `Some` only for `BlockedAbove`.
    pub blocked_at: Option<SubjectKind>,
}

/// One name that the parent allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentNameView {
    pub name: String,
    /// The name entered the catalog after the last save of the grant, and the grant does not hold it.
    pub new_not_selected: bool,
}

/// Whether the grants of the org reach the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantEnforcement {
    Enforced,
    LogOnly,
    Off,
    /// The org has no live tenant set, so no grant is served.
    NoTenantSet,
}

/// The answer of `get_tool_grant`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolGrantView {
    pub grant: Option<StoredGrant>,
    pub names: Vec<GrantNameView>,
    pub parent_effective: Vec<ParentNameView>,
    pub enforcement: GrantEnforcement,
}

/// What a grant write does.
enum GrantOp {
    Put(Vec<String>),
    Delete,
}

impl GrantOp {
    fn action(&self) -> &'static str {
        match self {
            Self::Put(_) => "PutToolGrant",
            Self::Delete => "DeleteToolGrant",
        }
    }
}

fn org_prn_of(org: Uuid) -> Result<Prn, TenancyError> {
    Prn::build("iam", "", None, "organization", org).map_err(|_| TenancyError::Internal)
}

fn names_of(chain: &[(SubjectKind, Option<StoredGrant>)]) -> Vec<ChainLink<'_>> {
    chain
        .iter()
        .map(|(kind, grant)| ChainLink {
            kind: *kind,
            names: grant.as_ref().map(|g| &g.names),
        })
        .collect()
}

impl<I: IdGenerator, C: Clock> ToolPolicyService<I, C> {
    /// Step 1: resolves the subject. An unresolved node PRN is authorized (one audited check of
    /// `action`) at the org inside the PRN before the caller learns that it does not resolve. An
    /// unresolved key id is `Forbidden`, like a key of another org, so the answer does not tell
    /// whether the key exists.
    ///
    /// A node PRN that differs from the stored canonical PRN (for example a forged region) is a
    /// `PrnMismatch`, like in the node RPCs. The check of `action` runs first, at the stored PRN
    /// that the RPC uses, so a caller with no access gets `Forbidden`.
    async fn resolve_authorized(&self, actor: &Prn, subject: &SubjectRef, action: Action) -> Result<Option<ResolvedSubject>, TenancyError> {
        let resolved = self.grants.repo().resolve_subject(subject).await?;
        if resolved.is_none() {
            match subject {
                SubjectRef::Key(_) => return Err(TenancyError::Forbidden),
                SubjectRef::Node(prn) => {
                    let org_prn = match (prn.resource_type(), prn.org()) {
                        ("organization", _) => Some(prn.clone()),
                        (_, Some(org)) => Some(org_prn_of(org)?),
                        _ => None,
                    };
                    if let Some(org_prn) = org_prn {
                        self.authorize.check(actor, action, &org_prn).await?;
                    }
                }
            }
        }
        if let (Some(found), SubjectRef::Node(prn)) = (&resolved, subject)
            && found.own_prn != *prn
        {
            let target = if action == Action::ManageToolGrants { &found.parent_prn } else { &found.own_prn };
            self.authorize.check(actor, action, target).await?;
            return Err(TenancyError::PrnMismatch);
        }
        Ok(resolved)
    }

    /// Step 2: the authorization and the level of the person who saves. The ONE audited check
    /// always runs at `parent_prn` (spec section 5.4), so a `forbid` that an operator writes on
    /// `ManageToolGrants` for a subtree applies. The probes only find `set_at_level`: they run top
    /// down on the uncached, unaudited path (an allow cached by a probe would hide the audited
    /// check), and the first allow gives the level. The write is allowed only when the audited
    /// check allows and a probe allowed; otherwise it is `Forbidden`.
    async fn manage_level(&self, actor: &Prn, subject: &ResolvedSubject) -> Result<GrantLevel, TenancyError> {
        let mut probes: Vec<(GrantLevel, &Prn)> = vec![(GrantLevel::Org, &subject.org_prn)];
        if let Some(team) = &subject.team_prn {
            probes.push((GrantLevel::Team, team));
        }
        if !probes.iter().any(|(_, prn)| prn.canonical() == subject.parent_prn.canonical()) {
            probes.push((GrantLevel::Project, &subject.parent_prn));
        }
        let mut level = None;
        for (candidate, prn) in probes {
            let req = AccessRequest {
                principal: actor.clone(),
                action: Action::ManageToolGrants,
                resource: prn.clone(),
                context: RequestContext::empty(),
            };
            if self.authorize.decide_uncached_unaudited(&req).await?.effect == Effect::Allow {
                level = Some(candidate);
                break;
            }
        }
        self.authorize.check(actor, Action::ManageToolGrants, &subject.parent_prn).await?;
        level.ok_or(TenancyError::Forbidden)
    }

    /// The grant of every ancestor, nearest first, read on `tx`.
    async fn ancestor_chain_in(&self, tx: &dyn paigasus_iam_core::Transaction, subject: &ResolvedSubject) -> Result<Vec<(SubjectKind, Option<StoredGrant>)>, TenancyError> {
        let mut chain = Vec::with_capacity(subject.ancestors.len());
        for key in &subject.ancestors {
            chain.push((key.kind, self.grants.repo().grant_in(tx, key).await?));
        }
        Ok(chain)
    }

    /// Saves the names of one subject (spec section 5.3).
    pub async fn put_tool_grant(&self, actor: &Prn, subject: &SubjectRef, names: &[String], expected_revision: u64) -> Result<WriteResult<GrantAccepted>, TenancyError> {
        self.grant_write(actor, subject, GrantOp::Put(names.to_vec()), expected_revision).await
    }

    /// Removes the grant of one subject, so that it inherits again.
    pub async fn delete_tool_grant(&self, actor: &Prn, subject: &SubjectRef, expected_revision: u64) -> Result<WriteResult<GrantAccepted>, TenancyError> {
        self.grant_write(actor, subject, GrantOp::Delete, expected_revision).await
    }

    async fn grant_write(&self, actor: &Prn, subject: &SubjectRef, op: GrantOp, expected_revision: u64) -> Result<WriteResult<GrantAccepted>, TenancyError> {
        let reject = |reason: RejectionReason, message: &str| Ok(WriteResult::Rejected(vec![ToolPolicyRejection::new(reason, message)]));

        // Steps 1 to 3: resolve, authorize, check the subject.
        let Some(resolved) = self.resolve_authorized(actor, subject, Action::ManageToolGrants).await? else {
            return reject(RejectionReason::GrantSubjectInvalid, "the subject does not exist");
        };
        let level = self.manage_level(actor, &resolved).await?;
        if resolved.revoked {
            return reject(RejectionReason::GrantSubjectInvalid, "the key is revoked");
        }
        if resolved.archived {
            return reject(RejectionReason::GrantSubjectArchived, "the subject is archived");
        }

        // Step 4: canonical names.
        let new_names: BTreeSet<String> = match &op {
            GrantOp::Put(names) => names.iter().map(|n| name_key(n)).collect(),
            GrantOp::Delete => BTreeSet::new(),
        };

        // Step 5: transaction, grants lock, the subject again, revision check.
        let org = resolved.key.org;
        let tx = self.uow.begin().await?;
        self.grants.lock_in(&*tx, org).await?;
        // The subject can change while the write waits for the lock. Each answer equals the answer
        // of steps 1 to 3 for the same change, except for a subject that is gone: the caller has
        // the right to write it, so the answer can say so. A dropped transaction rolls back.
        let Some(resolved) = self.grants.repo().resolve_subject_in(&*tx, subject).await? else {
            return reject(RejectionReason::GrantSubjectInvalid, "the subject does not exist");
        };
        if resolved.parent_archived {
            // `forbid-archived-writes` denies a write below an archived parent. No authorization
            // check runs here: it would take a second connection while this one holds the lock.
            return Err(TenancyError::Forbidden);
        }
        if resolved.revoked {
            return reject(RejectionReason::GrantSubjectInvalid, "the key is revoked");
        }
        if resolved.archived {
            return reject(RejectionReason::GrantSubjectArchived, "the subject is archived");
        }
        let stored = self.grants.repo().grant_in(&*tx, &resolved.key).await?;
        let current = stored.as_ref().map_or(0, |g| g.revision);
        if expected_revision != current {
            return Err(TenancyError::ToolPolicyVersionConflict);
        }
        if matches!(op, GrantOp::Delete) && stored.is_none() {
            return Ok(WriteResult::Accepted(GrantAccepted { revision: 0, grants_version: 0 }));
        }

        // Step 6: validate a put against the parent and the catalog.
        let chain = self.ancestor_chain_in(&*tx, &resolved).await?;
        let (catalog, catalog_revision) = self.grants.repo().catalog_in(&*tx, org).await?;
        if matches!(op, GrantOp::Put(_)) {
            let catalog_names: BTreeSet<String> = catalog.iter().map(|e| e.name.name_key.clone()).collect();
            let parent_effective = effective_tools(&names_of(&chain), &catalog_names);
            let violations = validate_grant(&new_names, stored.as_ref().map(|g| &g.names), &parent_effective, &catalog_names, self.grants.limits().max_names);
            if !violations.is_empty() {
                let rejections = violations
                    .into_iter()
                    .map(|v| match v {
                        GrantViolation::UnknownTools(names) => ToolPolicyRejection::new(RejectionReason::GrantUnknownTool, format!("the catalog has no tool named: {}", names.join(", "))),
                        GrantViolation::ExceedsParent(names) => ToolPolicyRejection::new(RejectionReason::GrantExceedsParent, format!("the parent does not allow: {}", names.join(", "))),
                        GrantViolation::TooManyNames { count, limit } => {
                            ToolPolicyRejection::new(RejectionReason::GrantSetTooLarge, format!("a grant holds at most {limit} names; this one holds {count}"))
                        }
                    })
                    .collect();
                return Ok(WriteResult::Rejected(rejections));
            }
        }

        // Step 7: write and regenerate.
        let now = self.clock.now();
        let author = Author::of(Some(actor));
        let corr = self.ids.new_correlation_id();
        let revision = self.grants.repo().take_revision_in(&*tx, org).await?;
        match &op {
            GrantOp::Put(_) => {
                self.grants
                    .repo()
                    .put_grant_in(
                        &*tx,
                        &StoredGrant {
                            key: resolved.key,
                            names: new_names.clone(),
                            revision,
                            set_by: actor.canonical(),
                            set_at_level: level,
                            catalog_revision,
                            updated_at: now,
                        },
                    )
                    .await?;
            }
            GrantOp::Delete => {
                self.grants.repo().delete_grant_in(&*tx, &resolved.key).await?;
            }
        }
        let grants_version = match self.grants.regenerate_in(&*tx, org, &catalog, GrantOrigin::GrantChange, &author, corr).await {
            Ok(RegenOutcome::Published { version }) => split_served(version).1,
            Ok(RegenOutcome::Unchanged) => self.grants.repo().live_in(&*tx, org).await?.map_or(0, |v| v.version),
            Err(RegenError::TooLarge { bytes, limit }) => {
                return reject(
                    RejectionReason::GrantSetTooLarge,
                    &format!("the generated tool grant rules are {bytes} bytes; the limit is {limit} bytes"),
                );
            }
            Err(RegenError::Invalid(reason)) => {
                tracing::error!(%org, %reason, "the tool grant rules of a grant write are not valid");
                return Err(TenancyError::Internal);
            }
            Err(RegenError::Tenancy(error)) => return Err(error),
        };

        // Step 8: audit and commit.
        let before = stored.map(|g| g.names).unwrap_or_default();
        let detail = json!({
            "subject_kind": resolved.key.kind.as_str(),
            "subject_id": resolved.key.id.to_string(),
            "level": level.as_str(),
            "added": new_names.difference(&before).cloned().collect::<Vec<_>>(),
            "removed": before.difference(&new_names).cloned().collect::<Vec<_>>(),
            "revision": revision,
            "grants_version": grants_version,
        });
        let entry = self.audit_entry(&author, op.action(), &resolved.own_prn, detail, now, corr);
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        Ok(WriteResult::Accepted(GrantAccepted {
            revision: if matches!(op, GrantOp::Delete) { 0 } else { revision },
            grants_version,
        }))
    }

    /// The grant of one subject, the state of each name and the names that the parent allows.
    pub async fn get_tool_grant(&self, actor: &Prn, subject: &SubjectRef) -> Result<ToolGrantView, TenancyError> {
        let Some(resolved) = self.resolve_authorized(actor, subject, Action::ReadToolGrants).await? else {
            return Err(TenancyError::NotFound);
        };
        self.authorize.check(actor, Action::ReadToolGrants, &resolved.own_prn).await?;
        let org = resolved.key.org;
        let grant = self.grants.repo().grant(&resolved.key).await?;
        let mut chain = Vec::with_capacity(resolved.ancestors.len());
        for key in &resolved.ancestors {
            chain.push((key.kind, self.grants.repo().grant(key).await?));
        }
        let (tools, _catalog_revision) = self.repo.catalog_snapshot(org).await?;
        let catalog: BTreeSet<String> = tools.iter().map(|t| t.entry.name.name_key.clone()).collect();
        let links = names_of(&chain);
        let first_seen: BTreeMap<String, u64> = self.grants.repo().first_seen(org).await?;

        let names = grant
            .iter()
            .flat_map(|g| g.names.iter())
            .map(|name| {
                if !catalog.contains(name) {
                    return GrantNameView {
                        name: name.clone(),
                        state: GrantNameState::NotInCatalog,
                        blocked_at: None,
                    };
                }
                match blocked_by(name, &links) {
                    Some(kind) => GrantNameView {
                        name: name.clone(),
                        state: GrantNameState::BlockedAbove,
                        blocked_at: Some(kind),
                    },
                    None => GrantNameView {
                        name: name.clone(),
                        state: GrantNameState::Effective,
                        blocked_at: None,
                    },
                }
            })
            .collect();
        let parent_effective = effective_tools(&links, &catalog)
            .into_iter()
            .map(|name| {
                let new_not_selected = grant
                    .as_ref()
                    .is_some_and(|g| !g.names.contains(&name) && first_seen.get(&name).is_some_and(|seen| *seen > g.catalog_revision));
                ParentNameView { name, new_not_selected }
            })
            .collect();

        // The same reads as `get_compiled`, with no `ReadToolPolicies` check: the caller passed `ReadToolGrants`.
        let enforcement = if self.repo.live(&ToolPolicySetKey::Tenant(org)).await?.is_none() {
            GrantEnforcement::NoTenantSet
        } else {
            match self.repo.settings(org).await?.unwrap_or_else(ToolPolicySettings::default_for_absent_row).mode {
                ToolPolicyMode::Enforce => GrantEnforcement::Enforced,
                ToolPolicyMode::LogOnly => GrantEnforcement::LogOnly,
                ToolPolicyMode::Off => GrantEnforcement::Off,
            }
        };
        Ok(ToolGrantView {
            grant,
            names,
            parent_effective,
            enforcement,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use paigasus_iam_core::tool_grant::{GrantKey, GrantLevel, ResolvedSubject, StoredGrant, SubjectKind, SubjectRef, ToolGrantRepository};
    use paigasus_iam_core::tool_policy::{FailMode, NameGrammar, ToolEntry, ToolKind, ToolPolicyMode, ToolPolicyRepository, ToolPolicySettings, ToolSource, parse_tool_name};
    use paigasus_iam_core::{Action, ApiKeyId, ProjectId, TeamId, UnitOfWork};
    use serde_json::json;
    use uuid::Uuid;

    use super::super::tests::{Harness, accepted, bare_harness, bare_harness_full, harness, seed_live_tenant};
    use super::*;

    const TEAM: u128 = 11;
    const PROJECT: u128 = 12;
    const KEY: u128 = 13;
    const GITHUB: &str = "github.create_issue";
    const SEARCH: &str = "web.search";

    fn catalog() -> Vec<ToolEntry> {
        [GITHUB, SEARCH]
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

    fn team_prn(h: &Harness) -> Prn {
        TeamId::from_parts(h.org, Uuid::from_u128(TEAM)).prn().clone()
    }

    fn project_prn(h: &Harness) -> Prn {
        ProjectId::from_parts(h.org, Uuid::from_u128(PROJECT)).prn().clone()
    }

    fn key_of(h: &Harness, kind: SubjectKind, n: u128) -> GrantKey {
        GrantKey {
            org: h.org,
            kind,
            id: Uuid::from_u128(n),
        }
    }

    /// A team, saved by an org admin: parent is the org.
    fn team_subject(h: &Harness) -> SubjectRef {
        let subject = SubjectRef::Node(team_prn(h));
        h.grants.seed_subject(
            subject.clone(),
            ResolvedSubject {
                key: key_of(h, SubjectKind::Team, TEAM),
                own_prn: team_prn(h),
                parent_prn: h.org_prn.clone(),
                org_prn: h.org_prn.clone(),
                team_prn: None,
                ancestors: vec![],
                archived: false,
                parent_archived: false,
                revoked: false,
            },
        );
        subject
    }

    fn project_subject(h: &Harness) -> SubjectRef {
        let subject = SubjectRef::Node(project_prn(h));
        h.grants.seed_subject(
            subject.clone(),
            ResolvedSubject {
                key: key_of(h, SubjectKind::Project, PROJECT),
                own_prn: project_prn(h),
                parent_prn: team_prn(h),
                org_prn: h.org_prn.clone(),
                team_prn: Some(team_prn(h)),
                ancestors: vec![key_of(h, SubjectKind::Team, TEAM)],
                archived: false,
                parent_archived: false,
                revoked: false,
            },
        );
        subject
    }

    /// A key scoped to the project: parent is the project.
    fn key_subject(h: &Harness, revoked: bool) -> SubjectRef {
        let subject = SubjectRef::Key(ApiKeyId::from_uuid(Uuid::from_u128(KEY)));
        h.grants.seed_subject(
            subject.clone(),
            ResolvedSubject {
                key: key_of(h, SubjectKind::Key, KEY),
                own_prn: project_prn(h),
                parent_prn: project_prn(h),
                org_prn: h.org_prn.clone(),
                team_prn: Some(team_prn(h)),
                ancestors: vec![key_of(h, SubjectKind::Project, PROJECT), key_of(h, SubjectKind::Team, TEAM)],
                archived: false,
                parent_archived: false,
                revoked,
            },
        );
        subject
    }

    /// An org admin: the starter role permits `resource in ?resource`, so the allow at the org
    /// also holds at its team and project (`starter_policy_table` rows 206 to 208). The fake
    /// authorizer matches exact PRNs, so the allow is set at each node.
    fn allow_manage_at_org(h: &Harness) {
        h.authz.allow(Action::ManageToolGrants, &h.org_prn);
        h.authz.allow(Action::ManageToolGrants, &team_prn(h));
        h.authz.allow(Action::ManageToolGrants, &project_prn(h));
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn set(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn seeded(h: &Harness) {
        h.grants.seed_catalog(h.org, catalog(), 1);
    }

    async fn store_grant(h: &Harness, kind: SubjectKind, id: u128, grant_names: &[&str], catalog_revision: u64) {
        let tx = h.uow.begin().await.unwrap();
        h.grants
            .put_grant_in(
                &*tx,
                &StoredGrant {
                    key: key_of(h, kind, id),
                    names: set(grant_names),
                    revision: 1,
                    set_by: "prn:x".to_owned(),
                    set_at_level: GrantLevel::Org,
                    catalog_revision,
                    updated_at: chrono::DateTime::UNIX_EPOCH,
                },
            )
            .await
            .unwrap();
    }

    fn reasons(r: Result<WriteResult<GrantAccepted>, TenancyError>) -> Vec<(RejectionReason, String)> {
        match r {
            Ok(WriteResult::Rejected(v)) => v.into_iter().map(|r| (r.reason, r.message)).collect(),
            other => panic!("expected Rejected, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn put_creates_a_grant_and_one_audit_entry() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        let done = accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        assert_eq!(done, GrantAccepted { revision: 1, grants_version: 1 });
        let audit = h.audit.0.lock().unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "PutToolGrant");
        assert_eq!(audit[0].resource_prn.as_deref(), Some(team_prn(&h).canonical().as_str()));
        assert_eq!(audit[0].detail["level"], "org");
        assert_eq!(audit[0].detail["subject_kind"], "team");
        assert_eq!(audit[0].detail["added"], json!([SEARCH]));
        assert_eq!(audit[0].detail["removed"], json!([]));
        assert_eq!(audit[0].detail["revision"], 1);
        assert_eq!(audit[0].detail["grants_version"], 1);
        let events = h.outbox.0.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].correlation_id, audit[0].correlation_id);
    }

    #[tokio::test]
    async fn set_at_level_is_the_level_of_the_saver() {
        // Allowed at the team PRN only: a project subject is stored at the team level.
        let h = harness();
        seeded(&h);
        h.authz.allow(Action::ManageToolGrants, &team_prn(&h));
        let subject = project_subject(&h);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        let stored = h.grants.grant(&key_of(&h, SubjectKind::Project, PROJECT)).await.unwrap().unwrap();
        assert_eq!(stored.set_at_level, GrantLevel::Team);
        assert_eq!(stored.set_by, h.actor.canonical());

        // Allowed at the org PRN.
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = project_subject(&h);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        let stored = h.grants.grant(&key_of(&h, SubjectKind::Project, PROJECT)).await.unwrap().unwrap();
        assert_eq!(stored.set_at_level, GrantLevel::Org);

        // A project-scoped key, saved by a project admin.
        let h = harness();
        seeded(&h);
        h.authz.allow(Action::ManageToolGrants, &project_prn(&h));
        let subject = key_subject(&h, false);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        let stored = h.grants.grant(&key_of(&h, SubjectKind::Key, KEY)).await.unwrap().unwrap();
        assert_eq!(stored.set_at_level, GrantLevel::Project);
    }

    #[tokio::test]
    async fn put_canonicalises_names_to_name_keys() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&["GitHub.Create_Issue", "github.create_issue"]), 0).await);
        let stored = h.grants.grant(&key_of(&h, SubjectKind::Team, TEAM)).await.unwrap().unwrap();
        assert_eq!(stored.names, set(&[GITHUB]));
    }

    #[tokio::test]
    async fn put_rejects_an_added_name_the_parent_blocks() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        store_grant(&h, SubjectKind::Team, TEAM, &[SEARCH], 1).await;
        let subject = project_subject(&h);
        let got = reasons(h.svc.put_tool_grant(&h.actor, &subject, &names(&[GITHUB]), 0).await);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, RejectionReason::GrantExceedsParent);
        assert!(got[0].1.contains(GITHUB), "{}", got[0].1);
        assert!(h.audit.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn put_rejects_an_unknown_tool() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        let got = reasons(h.svc.put_tool_grant(&h.actor, &subject, &names(&["no.such_tool"]), 0).await);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, RejectionReason::GrantUnknownTool);
        assert!(got[0].1.contains("no.such_tool"), "{}", got[0].1);
    }

    #[tokio::test]
    async fn put_rejects_a_revoked_key() {
        let h = harness();
        seeded(&h);
        h.authz.allow(Action::ManageToolGrants, &project_prn(&h));
        let subject = key_subject(&h, true);
        let got = reasons(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        assert_eq!(got[0].0, RejectionReason::GrantSubjectInvalid);
    }

    #[tokio::test]
    async fn put_rejects_an_archived_subject() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = SubjectRef::Node(team_prn(&h));
        h.grants.seed_subject(
            subject.clone(),
            ResolvedSubject {
                key: key_of(&h, SubjectKind::Team, TEAM),
                own_prn: team_prn(&h),
                parent_prn: h.org_prn.clone(),
                org_prn: h.org_prn.clone(),
                team_prn: None,
                ancestors: vec![],
                archived: true,
                parent_archived: false,
                revoked: false,
            },
        );
        let got = reasons(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        assert_eq!(got[0].0, RejectionReason::GrantSubjectArchived);
    }

    /// The order of the checks under the lock: gone, parent archived, revoked, archived. Each row
    /// sets every later flag too, so a changed order gives another answer.
    #[tokio::test]
    async fn the_checks_under_the_lock_have_a_fixed_order() {
        let invalid = Some(RejectionReason::GrantSubjectInvalid);
        /// Parent archived, revoked, archived.
        type Flags = (bool, bool, bool);
        // No flags: the subject is gone. No reason: the answer is `Forbidden`.
        let rows: [(Option<Flags>, Option<RejectionReason>); 4] = [
            (None, invalid),
            (Some((true, true, true)), None),
            (Some((false, true, true)), invalid),
            (Some((false, false, true)), Some(RejectionReason::GrantSubjectArchived)),
        ];
        for (flags, want) in rows {
            for put in [true, false] {
                let h = harness();
                seeded(&h);
                allow_manage_at_org(&h);
                let subject = key_subject(&h, false);
                let before = h.grants.resolve_subject(&subject).await.unwrap().unwrap();
                let after = flags.map(|(parent_archived, revoked, archived)| ResolvedSubject {
                    parent_archived,
                    revoked,
                    archived,
                    ..before
                });
                h.grants.change_subject_after_lock(subject.clone(), after);
                // The revision is stale: the subject checks come before the revision check.
                let got = if put {
                    h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 5).await
                } else {
                    h.svc.delete_tool_grant(&h.actor, &subject, 5).await
                };
                match want {
                    Some(reason) => assert_eq!(reasons(got)[0].0, reason, "{flags:?}, put {put}"),
                    None => assert_eq!(got.unwrap_err(), TenancyError::Forbidden, "{flags:?}, put {put}"),
                }
                assert_eq!(h.uow.commits(), 0);
                assert!(h.audit.0.lock().unwrap().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn put_rejects_an_unknown_subject() {
        let h = harness();
        allow_manage_at_org(&h);
        let node = SubjectRef::Node(team_prn(&h));
        let got = reasons(h.svc.put_tool_grant(&h.actor, &node, &names(&[SEARCH]), 0).await);
        assert_eq!(got[0].0, RejectionReason::GrantSubjectInvalid);
        // An unknown key id is Forbidden, like a key of another org: no existence oracle.
        let key = SubjectRef::Key(ApiKeyId::from_uuid(Uuid::from_u128(KEY)));
        assert_eq!(h.svc.put_tool_grant(&h.actor, &key, &names(&[SEARCH]), 0).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.svc.delete_tool_grant(&h.actor, &key, 0).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.svc.get_tool_grant(&h.actor, &key).await.unwrap_err(), TenancyError::Forbidden);
        // The node PRN is authorized at its org first, with one audited check.
        let h = bare_harness();
        let node = SubjectRef::Node(team_prn(&h));
        assert_eq!(h.svc.put_tool_grant(&h.actor, &node, &names(&[SEARCH]), 0).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.authz.audited_checks(), vec![(Action::ManageToolGrants, h.org_prn.canonical())]);
    }

    #[tokio::test]
    async fn a_stale_expected_revision_is_a_conflict() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        assert_eq!(
            h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 5).await.unwrap_err(),
            TenancyError::ToolPolicyVersionConflict
        );
        assert!(h.audit.0.lock().unwrap().is_empty());
        assert_eq!(h.uow.commits(), 0);
    }

    #[tokio::test]
    async fn a_recreated_grant_never_reuses_a_revision() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        assert_eq!(accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await).revision, 1);
        assert_eq!(accepted(h.svc.delete_tool_grant(&h.actor, &subject, 1).await).revision, 0);
        assert_eq!(accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await).revision, 3);
        assert_eq!(
            h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 1).await.unwrap_err(),
            TenancyError::ToolPolicyVersionConflict
        );
        let actions: Vec<String> = h.audit.0.lock().unwrap().iter().map(|e| e.action.clone()).collect();
        assert_eq!(actions, ["PutToolGrant", "DeleteToolGrant", "PutToolGrant"]);
    }

    #[tokio::test]
    async fn a_delete_of_a_missing_grant_with_revision_zero_writes_nothing() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        assert_eq!(accepted(h.svc.delete_tool_grant(&h.actor, &subject, 0).await), GrantAccepted { revision: 0, grants_version: 0 });
        assert!(h.audit.0.lock().unwrap().is_empty());
        assert!(h.outbox.0.lock().unwrap().is_empty());
        assert_eq!(h.uow.commits(), 0);
        assert_eq!(h.svc.delete_tool_grant(&h.actor, &subject, 3).await.unwrap_err(), TenancyError::ToolPolicyVersionConflict);
    }

    #[tokio::test]
    async fn manage_is_checked_at_the_parent_and_read_at_the_subject() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        h.authz.allow(Action::ReadToolGrants, &team_prn(&h));
        let subject = team_subject(&h);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        assert_eq!(h.authz.audited_checks(), vec![(Action::ManageToolGrants, h.org_prn.canonical())]);
        h.svc.get_tool_grant(&h.actor, &subject).await.unwrap();
        assert_eq!(h.authz.audited_checks().last(), Some(&(Action::ReadToolGrants, team_prn(&h).canonical())));

        // A project put: the org, then the team, and it stops at the first allow.
        let h = harness();
        seeded(&h);
        h.authz.allow(Action::ManageToolGrants, &team_prn(&h));
        let subject = project_subject(&h);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        let manage = |prn: Prn| (Action::ManageToolGrants, prn.canonical());
        assert_eq!(h.authz.checks(), vec![manage(h.org_prn.clone()), manage(team_prn(&h)), manage(team_prn(&h))]);
        // One audited decision only, at the parent (the team): no false deny at the org.
        assert_eq!(h.authz.audited_checks(), vec![manage(team_prn(&h))]);
        // The probes use the uncached path, so a cached allow cannot hide the audited check.
        assert_eq!(h.authz.uncached_checks(), vec![manage(h.org_prn.clone()), manage(team_prn(&h))]);

        // An org admin saves a project grant: the probe allows at the org, and the one audited
        // check is at the parent (the team), not at the org.
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = project_subject(&h);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        assert_eq!(h.authz.uncached_checks(), vec![manage(h.org_prn.clone())]);
        assert_eq!(h.authz.audited_checks(), vec![manage(team_prn(&h))]);
        let stored = h.grants.grant(&key_of(&h, SubjectKind::Project, PROJECT)).await.unwrap().unwrap();
        assert_eq!(stored.set_at_level, GrantLevel::Org);

        // An org admin saves a key grant: the audited check is at the key's project.
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = key_subject(&h, false);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        assert_eq!(h.authz.uncached_checks(), vec![manage(h.org_prn.clone())]);
        assert_eq!(h.authz.audited_checks(), vec![manage(project_prn(&h))]);

        // A project-scoped key probes the org, the team, then the project. All deny: one audited check at the parent.
        let h = harness();
        seeded(&h);
        let subject = key_subject(&h, false);
        assert_eq!(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(
            h.authz.checks(),
            vec![
                (Action::ManageToolGrants, h.org_prn.canonical()),
                (Action::ManageToolGrants, team_prn(&h).canonical()),
                (Action::ManageToolGrants, project_prn(&h).canonical()),
                (Action::ManageToolGrants, project_prn(&h).canonical()),
            ]
        );
        assert_eq!(h.authz.audited_checks(), vec![(Action::ManageToolGrants, project_prn(&h).canonical())]);
    }

    /// An operator `forbid` on `ManageToolGrants` at a team: the org admin's probe allows at the
    /// org, but the audited check at the parent (the team) denies, so the project save fails.
    /// The fake models the forbid as an allow at the org and the project with no allow at the
    /// team.
    #[tokio::test]
    async fn a_forbid_at_the_parent_blocks_an_org_admin() {
        let h = harness();
        seeded(&h);
        h.authz.allow(Action::ManageToolGrants, &h.org_prn);
        h.authz.allow(Action::ManageToolGrants, &project_prn(&h));
        let subject = project_subject(&h);
        assert_eq!(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await.unwrap_err(), TenancyError::Forbidden);
        let manage = |prn: Prn| (Action::ManageToolGrants, prn.canonical());
        assert_eq!(h.authz.uncached_checks(), vec![manage(h.org_prn.clone())]);
        assert_eq!(h.authz.audited_checks(), vec![manage(team_prn(&h))]);
        assert!(h.grants.grant(&key_of(&h, SubjectKind::Project, PROJECT)).await.unwrap().is_none());
        assert!(h.audit.0.lock().unwrap().is_empty());
        assert_eq!(h.uow.commits(), 0);

        // The same for a delete.
        store_grant(&h, SubjectKind::Project, PROJECT, &[SEARCH], 1).await;
        assert_eq!(h.svc.delete_tool_grant(&h.actor, &subject, 1).await.unwrap_err(), TenancyError::Forbidden);
        assert!(h.grants.grant(&key_of(&h, SubjectKind::Project, PROJECT)).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_team_only_manager_cannot_save_a_team_grant() {
        let h = harness();
        seeded(&h);
        h.authz.allow(Action::ManageToolGrants, &team_prn(&h));
        let subject = team_subject(&h);
        assert_eq!(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.authz.audited_checks(), vec![(Action::ManageToolGrants, h.org_prn.canonical())]);
    }

    #[tokio::test]
    async fn a_project_put_denied_at_org_and_team_never_probes_the_project() {
        let h = harness();
        seeded(&h);
        h.authz.allow(Action::ManageToolGrants, &project_prn(&h));
        let subject = project_subject(&h);
        assert_eq!(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await.unwrap_err(), TenancyError::Forbidden);
        assert!(h.authz.checks().iter().all(|(_, prn)| *prn != project_prn(&h).canonical()));
        assert_eq!(h.authz.audited_checks(), vec![(Action::ManageToolGrants, team_prn(&h).canonical())]);
    }

    #[tokio::test]
    async fn a_put_takes_the_grants_lock() {
        let h = harness();
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        // One call from `lock_in`, one from `regenerate_in`, which reads the locked state row again.
        assert_eq!(h.grants.lock_calls(), 2);
    }

    #[tokio::test]
    async fn a_save_over_the_budget_is_rejected_and_writes_nothing() {
        let h = bare_harness_full(2_097_152, false, 10);
        seeded(&h);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        let got = reasons(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, RejectionReason::GrantSetTooLarge);
        assert!(h.grants.live(h.org).await.unwrap().is_none());
        assert_eq!(h.grants.state(h.org).await.unwrap().live_version, 0);
        assert!(h.outbox.0.lock().unwrap().is_empty());
        assert!(h.audit.0.lock().unwrap().is_empty());
        assert_eq!(h.uow.commits(), 0);
    }

    #[tokio::test]
    async fn a_put_uses_the_catalog_revision_of_the_tenant_state() {
        let h = harness();
        h.grants.seed_catalog(h.org, catalog(), 7);
        allow_manage_at_org(&h);
        let subject = team_subject(&h);
        accepted(h.svc.put_tool_grant(&h.actor, &subject, &names(&[SEARCH]), 0).await);
        let stored = h.grants.grant(&key_of(&h, SubjectKind::Team, TEAM)).await.unwrap().unwrap();
        assert_eq!(stored.catalog_revision, 7);
    }

    /// Three tools in the tenant catalog (alpha at revision 1, beta at 2, gamma at 3).
    async fn catalog_of_three(h: &Harness) {
        for (name, revision) in [("alpha", 0), ("beta", 1), ("gamma", 2)] {
            accepted(h.svc.put_tool(&h.actor, h.org, name, ToolKind::Custom, None, revision).await);
        }
    }

    #[tokio::test]
    async fn get_marks_blocked_above_not_in_catalog_and_new_not_selected() {
        let h = harness();
        catalog_of_three(&h).await;
        h.authz.allow(Action::ReadToolGrants, &project_prn(&h));
        let subject = project_subject(&h);
        store_grant(&h, SubjectKind::Team, TEAM, &["alpha", "gamma"], 3).await;
        store_grant(&h, SubjectKind::Project, PROJECT, &["alpha", "beta", "ghost"], 2).await;
        let view = h.svc.get_tool_grant(&h.actor, &subject).await.unwrap();
        let state = |n: &str| view.names.iter().find(|v| v.name == n).map(|v| (v.state, v.blocked_at));
        assert_eq!(state("alpha"), Some((GrantNameState::Effective, None)));
        assert_eq!(state("beta"), Some((GrantNameState::BlockedAbove, Some(SubjectKind::Team))));
        assert_eq!(state("ghost"), Some((GrantNameState::NotInCatalog, None)));
        let parent: Vec<(&str, bool)> = view.parent_effective.iter().map(|p| (p.name.as_str(), p.new_not_selected)).collect();
        assert_eq!(parent, vec![("alpha", false), ("gamma", true)]);
        assert_eq!(view.grant.unwrap().names, set(&["alpha", "beta", "ghost"]));
    }

    #[tokio::test]
    async fn get_of_an_unknown_subject_is_not_found_after_the_org_check() {
        let h = harness();
        h.authz.allow(Action::ReadToolGrants, &h.org_prn);
        let node = SubjectRef::Node(team_prn(&h));
        assert_eq!(h.svc.get_tool_grant(&h.actor, &node).await.unwrap_err(), TenancyError::NotFound);
        let h = bare_harness();
        let node = SubjectRef::Node(team_prn(&h));
        assert_eq!(h.svc.get_tool_grant(&h.actor, &node).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(h.authz.audited_checks(), vec![(Action::ReadToolGrants, h.org_prn.canonical())]);
    }

    async fn store_settings(h: &Harness, mode: ToolPolicyMode) {
        let tx = h.uow.begin().await.unwrap();
        let settings = ToolPolicySettings {
            mode,
            fail_mode: FailMode::Closed,
            updated_at: Some(chrono::DateTime::UNIX_EPOCH),
            updated_by: Some("prn:x".to_owned()),
            first_enabled_at: None,
            webhooks: vec![],
            judge: false,
        };
        h.repo.upsert_settings_in(&*tx, h.org, &settings, None, None).await.unwrap();
    }

    async fn enforcement(h: &Harness) -> GrantEnforcement {
        h.authz.allow(Action::ReadToolGrants, &team_prn(h));
        let subject = team_subject(h);
        h.svc.get_tool_grant(&h.actor, &subject).await.unwrap().enforcement
    }

    #[tokio::test]
    async fn get_enforcement_is_no_tenant_set_without_a_live_tenant_set() {
        let h = harness();
        store_settings(&h, ToolPolicyMode::Enforce).await;
        assert_eq!(enforcement(&h).await, GrantEnforcement::NoTenantSet);
    }

    #[tokio::test]
    async fn get_enforcement_follows_the_org_mode() {
        for (mode, want) in [
            (ToolPolicyMode::Enforce, GrantEnforcement::Enforced),
            (ToolPolicyMode::LogOnly, GrantEnforcement::LogOnly),
            (ToolPolicyMode::Off, GrantEnforcement::Off),
        ] {
            let h = harness();
            seed_live_tenant(&h, "", 1, 3);
            store_settings(&h, mode).await;
            assert_eq!(enforcement(&h).await, want, "{mode:?}");
        }
    }

    #[tokio::test]
    async fn get_enforcement_needs_no_read_tool_policies() {
        let h = bare_harness();
        seed_live_tenant(&h, "", 1, 3);
        store_settings(&h, ToolPolicyMode::Enforce).await;
        assert_eq!(enforcement(&h).await, GrantEnforcement::Enforced);
        assert!(h.authz.checks().iter().all(|(action, _)| *action != Action::ReadToolPolicies));
    }
}
