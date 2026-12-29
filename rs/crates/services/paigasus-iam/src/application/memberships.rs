// SPDX-License-Identifier: Apache-2.0

//! `MembershipService`: attach/detach/list principal-to-tenancy-node memberships
//! (SMA-442, ADR-0014).
//!
//! **SMA-606 D1/D2/D6 — the UoW reference pattern, applied to memberships:** same shape as
//! `TeamService` (see its module docs for the full rationale), minus even the `entity_gen`
//! bump — `MembershipRepository` has no `gens` field and has never bumped one, because
//! `pg_entity_slice.rs` never reads memberships, so a membership change invalidates nothing
//! (D7). `attach` calls `attach_in` first and builds its event/entry from the **returned**
//! `MembershipRecord`, never from its own locally-parsed PRN or the caller's raw input string:
//! `attach_in` byte-matches the supplied node PRN against the stored one and answers
//! `PrnMismatch` on a mismatch, and echoing the caller's input would route a forged org slot
//! straight past that defense into the event stream (the security corollary
//! `tests/authz_forged_org_slot_escalation.rs` covers end-to-end). `detach` fans out: it calls
//! `detach_in`, which returns every row its cascade deleted (D6), and emits ONE event and ONE
//! audit entry PER DELETED ROW, all sharing one correlation id — the directly requested row's
//! detail carries no extra key, while each cascaded row's detail carries `"cascade_of"` naming
//! the requested membership id, since authorization ran once, at the requested node, and an
//! unmarked entry would misstate what was authorized.
//!
//! **SMA-1073 — the end of an organization membership ends the grants at its agents.** The console
//! revokes the grants at a node before it detaches a member, but a grant at one agent is not at the
//! node. So `detach` deletes the principal's grants at the agents of that organization, on the same
//! transaction, with the records of a normal revoke, and then bumps the POLICY generation. Each client
//! gets this. A grant at a tenancy node is not deleted, as before.

use crate::application::error::TenancyError;
use crate::application::pagination::Page;
use crate::application::principal_kind::PrincipalKindFilter;
use crate::application::roles::revoke_records;
use paigasus_iam_core::{
    Action, AgentGrantRemover, AuditEntry, AuditLog, AuditOutcome, Clock, DomainEvent, EventType, IdGenerator, Membership, MembershipAxis, MembershipListQuery, MembershipRecord, MembershipRepository,
    Outbox, PolicyGenBumper, PrincipalId, Stamp, TenancyNodeRef, UnitOfWork,
};
use paigasus_kernel::Prn;
use std::sync::Arc;
use uuid::Uuid;

/// Which axis to filter a membership listing by — raw PRN strings from the wire, parsed
/// the same way `attach`'s arguments are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembershipFilter {
    Principal(String),
    Node(String),
}

/// Parses a raw principal PRN string: must be syntactically valid (else `InvalidPrn` with
/// the kernel's stable error-kind token), and must be service `"iam"`, resource type
/// `"principal"` (else `InvalidPrn` with the PRN's canonical form). It checks ONLY the syntax,
/// the service and the type. This helper is shared. The region and the organization slot are
/// confirmed against the stored principal at these sites: `attach_in`,
/// `MembershipListQuery::list`, `RoleService::resolve_principal` and `RoleService::list`
/// (SMA-649), and `UserDirectoryService::batch_get` (through the full-PRN match in the
/// repository).
pub(crate) fn parse_principal_prn(raw: &str) -> Result<PrincipalId, TenancyError> {
    let prn = Prn::parse(raw).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))?;
    if prn.service() != "iam" || prn.resource_type() != "principal" {
        return Err(TenancyError::InvalidPrn(prn.canonical()));
    }
    Ok(PrincipalId::from_prn(prn))
}

/// Parses a raw tenancy-node PRN string into a typed node ref (organization/team/project).
/// A `DomainError` from `TenancyNodeRef::from_prn` (wrong resource type, malformed org slot)
/// auto-converts into `TenancyError::InvalidPrn`.
fn parse_node_prn(raw: &str) -> Result<TenancyNodeRef, TenancyError> {
    let prn = Prn::parse(raw).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))?;
    Ok(TenancyNodeRef::from_prn(prn)?)
}

/// The outbox event and the audit entry of one attach, with `stamp.by` as the actor. `record` is
/// the value that `attach_in` returned (the SMA-606 D2 corollary, see [`MembershipService::attach`]).
/// The first login that applies an invite writes the same two records (SMA-930).
pub(crate) fn attach_records(ids: &dyn IdGenerator, record: &MembershipRecord, stamp: &Stamp, corr: Uuid) -> (DomainEvent, AuditEntry) {
    // SMA-606 D5: the audit detail carries the same payload shape as the event, not an
    // empty object.
    let detail = serde_json::json!({
        "membership_id": record.id,
        "principal_prn": record.principal_prn,
        "node_prn": record.node_prn,
    });
    let event = DomainEvent {
        id: ids.new_event_id(),
        event_type: EventType::MembershipAttached,
        schema_version: 1,
        aggregate_prn: record.node_prn.clone(),
        actor_prn: Some(stamp.by.canonical()),
        occurred_at: stamp.at,
        payload: detail.clone(),
        correlation_id: Some(corr),
    };
    let entry = AuditEntry {
        id: ids.new_audit_id(),
        occurred_at: stamp.at,
        actor_prn: Some(stamp.by.canonical()),
        action: Action::AttachMembership.as_wire().to_string(),
        resource_prn: Some(record.node_prn.clone()),
        outcome: AuditOutcome::Committed,
        determining_policies: vec![],
        detail,
        correlation_id: Some(corr),
    };
    (event, entry)
}

/// Named-field constructor params for [`MembershipService::new`] (SMA-606 D1), mirroring
/// `TeamServiceDeps` — one field per dependency, built with struct syntax at the call site so
/// each argument is self-labeling. There is deliberately no `EntityGenBumper`, unlike
/// `TeamServiceDeps`: memberships never feed the entity slice (D7). `policy_gen` is for the agent
/// grants that a detach deletes (SMA-1073).
pub struct MembershipServiceDeps<M, I, C> {
    pub repo: M,
    /// SMA-676 D8, SMA-649: the guarded read port for every wire listing
    /// (`MembershipListQuery::list`).
    pub listing: Arc<dyn MembershipListQuery>,
    pub uow: Arc<dyn UnitOfWork>,
    pub outbox: Arc<dyn Outbox>,
    pub audit: Arc<dyn AuditLog>,
    pub agent_grants: Arc<dyn AgentGrantRemover>,
    pub policy_gen: Arc<dyn PolicyGenBumper>,
    pub ids: I,
    pub clock: C,
}

/// Membership lifecycle use cases: attach a principal to a tenancy node, detach, list.
/// Generic-DI-by-value (`M`embership repository, `I`d generator, `C`lock) — no `Arc<dyn>`,
/// mirroring `OrganizationService`/`TeamService`/`ProjectService` (design doc §5);
/// `uow`/`outbox`/`audit` are the shared `Arc<dyn ...>` port handles (SMA-606 D1).
#[derive(Clone)]
pub struct MembershipService<M, I, C> {
    repo: M,
    listing: Arc<dyn MembershipListQuery>,
    uow: Arc<dyn UnitOfWork>,
    outbox: Arc<dyn Outbox>,
    audit: Arc<dyn AuditLog>,
    agent_grants: Arc<dyn AgentGrantRemover>,
    policy_gen: Arc<dyn PolicyGenBumper>,
    ids: I,
    clock: C,
}

impl<M, I, C> MembershipService<M, I, C>
where
    M: MembershipRepository,
    I: IdGenerator,
    C: Clock,
{
    pub fn new(deps: MembershipServiceDeps<M, I, C>) -> Self {
        Self {
            repo: deps.repo,
            listing: deps.listing,
            uow: deps.uow,
            outbox: deps.outbox,
            audit: deps.audit,
            agent_grants: deps.agent_grants,
            policy_gen: deps.policy_gen,
            ids: deps.ids,
            clock: deps.clock,
        }
    }

    /// Attaches `principal_prn` to `node_prn`, recording `actor` as the creator. Parses/
    /// validates the wire PRNs and mints the membership id/timestamp, then calls `attach_in` —
    /// every existence/guard check (principal exists, node exists, prn byte-match,
    /// effectively-active, org-membership invariant, duplicate) happens in-txn there (D8, port
    /// doc contract).
    ///
    /// SMA-606 D2 security corollary: the event/entry's `node_prn` (and `principal_prn`) are
    /// read from the **returned** `MembershipRecord`, never from the locally-parsed `node`/
    /// `principal` or the caller's raw `node_prn`/`principal_prn` strings. `attach_in` already
    /// byte-matched the caller's input against the stored PRN and would have answered
    /// `PrnMismatch` on any divergence — but echoing the caller's own input here, rather than
    /// the value the repository actually resolved and stored, would make that defense
    /// irrelevant to the event stream: a future repository bug (or a change that weakens the
    /// byte-match) would then leak a forged PRN to every subscriber even though the write
    /// itself stayed correct.
    pub async fn attach(&self, principal_prn: &str, node_prn: &str, actor: &PrincipalId) -> Result<MembershipRecord, TenancyError> {
        let principal = parse_principal_prn(principal_prn)?;
        let node = parse_node_prn(node_prn)?;
        let stamp = Stamp::new(self.clock.now(), actor.clone());
        let membership = Membership::new(self.ids.new_membership_id(), principal, node, &stamp);
        let corr = self.ids.new_correlation_id();

        let tx = self.uow.begin().await?;
        let record = self.repo.attach_in(&*tx, &membership, &stamp).await?;

        let (ev, entry) = attach_records(&self.ids, &record, &stamp, corr);
        self.outbox.enqueue(&*tx, &ev).await?;
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;

        Ok(record)
    }

    /// Fetches a membership record by id. `NotFound` if absent. SMA-444 Task 20: the
    /// `DetachMembership` HTTP/gRPC handlers call this FIRST to learn the membership's
    /// `node_prn` (the resource `Action::DetachMembership` authorizes against) before
    /// authorizing — mirrors `OrganizationService::get`/`TeamService::get`/
    /// `ProjectService::get`'s existence-check posture.
    pub async fn get(&self, id: Uuid) -> Result<MembershipRecord, TenancyError> {
        self.repo.find(id).await?.ok_or(TenancyError::NotFound)
    }

    /// Detaches a membership by id. `NotFound` if missing. Detaching an org membership
    /// cascades: `detach_in` also detaches the principal's team/project memberships scoped to
    /// that org, in one transaction (rule 5), and returns every row it deleted.
    ///
    /// SMA-606 D6: one event and one audit entry PER DELETED ROW, all sharing ONE correlation
    /// id — one operation, even though it may touch several rows. This is what makes "when did
    /// this principal lose access to project X" answerable by filtering on that project's PRN;
    /// a single org-level event would hide exactly the fact the trail exists to expose. The
    /// directly requested row's detail carries no `cascade_of` key; each cascaded row's detail
    /// carries `"cascade_of": id` — authorization ran once, against the requested node, and an
    /// unmarked cascaded entry would read as a separately authorized `DetachMembership` (D5).
    ///
    /// SMA-1073: when an organization membership ends, the principal's grants at the agents of that
    /// organization end too, on the same transaction. Each gives the event and the audit entry of a
    /// normal revoke, with `cascade_of` in the audit detail. The policy generation is bumped after the
    /// commit, and only when a grant was deleted. The deletion waits for a grant that is not committed
    /// yet, and deletes it too. A grant that starts later waits for this transaction. It is a later
    /// decision of a `GrantRole` holder, and it stays.
    pub async fn detach(&self, id: Uuid, actor: &PrincipalId) -> Result<(), TenancyError> {
        let now = self.clock.now();
        let corr = self.ids.new_correlation_id();

        let tx = self.uow.begin().await?;
        let deleted = self.repo.detach_in(&*tx, id).await?;
        for record in &deleted {
            // SMA-606 fix wave (D9/D5): `cascade_of` is provenance, not payload — D9's table
            // pins the detached payload at exactly `{membership_id, principal_prn, node_prn}`,
            // so it must never appear on the wire event. It belongs on the audit entry's
            // `detail` only. A consumer that wants the grouping already has the shared
            // `correlation_id`.
            let payload = serde_json::json!({
                "membership_id": record.id,
                "principal_prn": record.principal_prn,
                "node_prn": record.node_prn,
            });
            let detail = if record.id == id {
                payload.clone()
            } else {
                serde_json::json!({
                    "membership_id": record.id,
                    "principal_prn": record.principal_prn,
                    "node_prn": record.node_prn,
                    "cascade_of": id,
                })
            };
            let ev = DomainEvent {
                id: self.ids.new_event_id(),
                event_type: EventType::MembershipDetached,
                schema_version: 1,
                aggregate_prn: record.node_prn.clone(),
                actor_prn: Some(actor.canonical()),
                occurred_at: now,
                payload,
                correlation_id: Some(corr),
            };
            let entry = AuditEntry {
                id: self.ids.new_audit_id(),
                occurred_at: now,
                actor_prn: Some(actor.canonical()),
                action: Action::DetachMembership.as_wire().to_string(),
                resource_prn: Some(record.node_prn.clone()),
                outcome: AuditOutcome::Committed,
                determining_policies: vec![],
                detail,
                correlation_id: Some(corr),
            };
            self.outbox.enqueue(&*tx, &ev).await?;
            self.audit.record(&*tx, &entry).await?;
        }
        let mut revoked = false;
        for record in &deleted {
            // Both PRNs come from the stored rows, not from the caller.
            let TenancyNodeRef::Organization(org) = parse_node_prn(&record.node_prn)? else { continue };
            let principal = parse_principal_prn(&record.principal_prn)?;
            for grant in self.agent_grants.remove_agent_grants_in(&*tx, &principal, &org).await? {
                let (event, entry) = revoke_records(&self.ids, &grant, actor.prn(), now, corr, Some(id));
                self.outbox.enqueue(&*tx, &event).await?;
                self.audit.record(&*tx, &entry).await?;
                revoked = true;
            }
        }
        tx.commit().await?;

        if revoked {
            self.policy_gen.bump().await;
        }
        Ok(())
    }

    /// Lists memberships by principal or node, `ORDER BY created_at, id` (design doc §5.1
    /// rule 9). SMA-676 D8: `kind` AND-s with the filter; an unknown kind is refused first
    /// (D7). SMA-649: both axes go through the one guarded port,
    /// `MembershipListQuery::list`, which confirms the supplied principal or node PRN
    /// against storage (`NotFound`, `PrnMismatch`) before it reads a row.
    pub async fn list(&self, filter: MembershipFilter, kind: PrincipalKindFilter, page: Page) -> Result<Vec<MembershipRecord>, TenancyError> {
        let kind = kind.resolve()?;
        let axis = match filter {
            MembershipFilter::Principal(raw) => MembershipAxis::Principal(parse_principal_prn(&raw)?),
            MembershipFilter::Node(raw) => MembershipAxis::Node(parse_node_prn(&raw)?),
        };
        Ok(self.listing.list(&axis, kind, page.limit, page.offset).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::fakes::{FakeAuditLog, FakeOutbox, FakePolicyGenBumper, FakeUnitOfWork, FixedClock, InMemoryMemberships, InMemoryRoleGrants, SeqIds, TenancyStore, test_stamp};
    use crate::application::principal_kind::PrincipalKindFilter;
    use chrono::{DateTime, TimeZone, Utc};
    use paigasus_iam_core::{
        AgentId, GrantScope, NodeStatus, Organization, OrganizationId, PrincipalKind, Project, ProjectId, RepositoryError, RoleGrant, RoleGrantStore, Slug, Team, TeamId, Transaction,
    };

    /// Builds a `MembershipService` over `store` with fresh, unobserved fakes for every
    /// dependency this SMA-606 conversion added — the tests that only care about lifecycle
    /// behaviour (not what got emitted) use this so they don't have to thread outbox/audit/uow
    /// handles through.
    fn new_service(store: TenancyStore) -> MembershipService<InMemoryMemberships, SeqIds, FixedClock> {
        MembershipService::new(MembershipServiceDeps {
            repo: InMemoryMemberships(store.clone()),
            listing: Arc::new(InMemoryMemberships(store.clone())),
            uow: Arc::new(FakeUnitOfWork::default()),
            outbox: Arc::new(FakeOutbox::default()),
            audit: Arc::new(FakeAuditLog::default()),
            agent_grants: Arc::new(InMemoryRoleGrants::default()),
            policy_gen: Arc::new(FakePolicyGenBumper::default()),
            ids: SeqIds::default(),
            clock: FixedClock::default(),
        })
    }

    /// Bundles a `MembershipService` together with every fake it was built over (SMA-606,
    /// mirrors `organizations.rs`/`teams.rs`'s `service_with_fakes`). The `FakeUnitOfWork`
    /// handle is returned (not just consumed) so a test can assert `commits()` directly —
    /// `fakes.rs:1082-1088` documents that every other fake mutates its own state regardless of
    /// whether `commit` is ever called, so a deleted `tx.commit().await?` would otherwise pass
    /// every test unnoticed.
    fn service_with_fakes(store: TenancyStore) -> (MembershipService<InMemoryMemberships, SeqIds, FixedClock>, FakeOutbox, FakeAuditLog, FakeUnitOfWork) {
        let outbox = FakeOutbox::default();
        let audit = FakeAuditLog::default();
        let uow = FakeUnitOfWork::default();
        let svc = MembershipService::new(MembershipServiceDeps {
            repo: InMemoryMemberships(store.clone()),
            listing: Arc::new(InMemoryMemberships(store.clone())),
            uow: Arc::new(uow.clone()),
            outbox: Arc::new(outbox.clone()),
            audit: Arc::new(audit.clone()),
            agent_grants: Arc::new(InMemoryRoleGrants::default()),
            policy_gen: Arc::new(FakePolicyGenBumper::default()),
            ids: SeqIds::default(),
            clock: FixedClock::default(),
        });
        (svc, outbox, audit, uow)
    }

    /// A deterministic `PrincipalId` for `attach`'s `actor` argument — these tests exercise
    /// `attach`'s own guards, not authorization, so any well-formed actor does.
    fn actor(n: u128) -> PrincipalId {
        PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
    }

    /// SMA-1073: the end of an organization membership deletes this principal's agent grants of this
    /// organization, with the records of a revoke in the same correlation, and one policy bump. The
    /// end of a membership with no such grant bumps nothing.
    #[tokio::test]
    async fn detach_of_an_org_membership_removes_the_agent_grants_of_the_org() {
        let store = TenancyStore::default();
        let principal = seed_principal(&store, 1);
        let (org, _team) = seed_org_and_team(&store, 100, 101, Utc.timestamp_opt(1_700_000_000, 0).unwrap());
        let org = OrganizationId::from_uuid(org);
        let grants = InMemoryRoleGrants::default();
        let at_agent = |n: u128, who: &PrincipalId, org: &OrganizationId| RoleGrant {
            id: Uuid::from_u128(n),
            principal: who.clone(),
            role_key: "agent_user".to_string(),
            scope: GrantScope::Agent(AgentId::from_parts(org.uuid(), Uuid::from_u128(0xa))),
            linked_policy_id: format!("grant:{n}"),
            created_at: Utc::now(),
        };
        let other_org = OrganizationId::from_uuid(Uuid::from_u128(0x99));
        for g in [at_agent(1, &principal, &org), at_agent(2, &principal, &other_org), at_agent(3, &actor(77), &org)] {
            grants.grant(&g).await.unwrap();
        }
        let (outbox, audit, bumper) = (FakeOutbox::default(), FakeAuditLog::default(), FakePolicyGenBumper::default());
        let svc = MembershipService::new(MembershipServiceDeps {
            repo: InMemoryMemberships(store.clone()),
            listing: Arc::new(InMemoryMemberships(store.clone())),
            uow: Arc::new(FakeUnitOfWork::default()),
            outbox: Arc::new(outbox.clone()),
            audit: Arc::new(audit.clone()),
            agent_grants: Arc::new(grants.clone()),
            policy_gen: Arc::new(bumper.clone()),
            ids: SeqIds::default(),
            clock: FixedClock::default(),
        });
        let node = TenancyNodeRef::Organization(org).canonical();
        let first = svc.attach(&principal.canonical(), &node, &actor(9)).await.unwrap();
        svc.detach(first.id, &actor(9)).await.unwrap();

        let mut left: Vec<Uuid> = grants.list_all().await.unwrap().iter().map(|g| g.id).collect();
        left.sort();
        assert_eq!(left, [Uuid::from_u128(2), Uuid::from_u128(3)]);
        assert_eq!(bumper.calls(), 1);
        let events = outbox.0.lock().unwrap().clone();
        let types: Vec<EventType> = events.iter().map(|e| e.event_type).collect();
        assert_eq!(types, [EventType::MembershipAttached, EventType::MembershipDetached, EventType::RoleRevoked]);
        assert_eq!(events[2].correlation_id, events[1].correlation_id);
        assert_eq!(events[2].payload.get("cascade_of"), None, "SMA-606 D9: no provenance on the wire");
        let entries = audit.0.lock().unwrap().clone();
        assert_eq!(entries[2].action, "RevokeRole");
        assert_eq!(entries[2].detail["cascade_of"], serde_json::json!(first.id));

        let second = svc.attach(&principal.canonical(), &node, &actor(9)).await.unwrap();
        svc.detach(second.id, &actor(9)).await.unwrap();
        assert_eq!(bumper.calls(), 1, "no grant was deleted");
    }

    /// A `MembershipRepository` whose `attach_in` returns a record carrying a `node_prn`
    /// deliberately DIFFERENT from the membership it was handed (SMA-606 D2 security
    /// corollary). A real repository's byte-match guard makes the two identical on every
    /// successful call, so nothing built over `InMemoryMemberships`/`PgMembershipRepository`
    /// can pull them apart to prove `MembershipService::attach` forwards the REPOSITORY's
    /// returned prn into the event — never its own locally-parsed `node` or the caller's raw
    /// input string. This fake exists solely to make that assertion possible at the unit level.
    #[derive(Clone, Default)]
    struct StoredPrnDiffersRepo;

    #[async_trait::async_trait]
    impl MembershipRepository for StoredPrnDiffersRepo {
        async fn attach(&self, membership: &Membership, stamp: &Stamp) -> Result<MembershipRecord, RepositoryError> {
            let tx: Box<dyn Transaction> = Box::new(crate::application::fakes::CountingTransaction::detached());
            self.attach_in(&*tx, membership, stamp).await
        }

        async fn attach_in(&self, _tx: &dyn Transaction, membership: &Membership, _stamp: &Stamp) -> Result<MembershipRecord, RepositoryError> {
            Ok(MembershipRecord {
                id: membership.id,
                principal_prn: membership.principal_id.canonical(),
                // Deliberately NOT `membership.node.canonical()` — stands in for whatever a
                // real repository resolved and actually stored, which the service must use
                // instead of its own locally-parsed value.
                node_prn: "prn:pgs:iam::00000000-0000-0000-0000-0000000000ab:organization/00000000-0000-0000-0000-0000000000cd".to_string(),
                created_at: membership.created_at,
                created_by: membership.created_by.clone(),
            })
        }

        async fn find(&self, _id: Uuid) -> Result<Option<MembershipRecord>, RepositoryError> {
            unimplemented!("this test double only exercises attach")
        }

        async fn detach(&self, _id: Uuid) -> Result<(), RepositoryError> {
            unimplemented!("this test double only exercises attach")
        }

        async fn detach_in(&self, _tx: &dyn Transaction, _id: Uuid) -> Result<Vec<MembershipRecord>, RepositoryError> {
            unimplemented!("this test double only exercises attach")
        }

        async fn list_by_principal_uuid_trusted(&self, _principal: Uuid, _limit: u64, _offset: u64) -> Result<Vec<MembershipRecord>, RepositoryError> {
            unimplemented!("this test double only exercises attach")
        }
    }

    /// Seeds a principal directly into the shared store's `principals` map (the
    /// canonical-prn record `InMemoryMemberships` checks caller prns against).
    fn seed_principal(store: &TenancyStore, uuid: u128) -> PrincipalId {
        let id = Uuid::from_u128(uuid);
        let principal_id = PrincipalId::from_prn(Prn::build("iam", "", None, "principal", id).unwrap());
        store.principals.lock().unwrap().insert(id, principal_id.canonical());
        principal_id
    }

    /// Seeds an org + a team under it directly into the shared store.
    fn seed_org_and_team(store: &TenancyStore, org_n: u128, team_n: u128, now: DateTime<Utc>) -> (Uuid, Uuid) {
        let stamp = test_stamp(now, 1);
        let org_id = Uuid::from_u128(org_n);
        let org = Organization::new(OrganizationId::from_uuid(org_id), Slug::parse("acme").unwrap(), "Acme", &stamp).unwrap();
        store.orgs.lock().unwrap().insert(org_id, org);

        let team_id = Uuid::from_u128(team_n);
        let team = Team::new(TeamId::from_parts(org_id, team_id), Slug::parse("eng").unwrap(), "Engineering", &stamp).unwrap();
        store.teams.lock().unwrap().insert(team_id, team);

        (org_id, team_id)
    }

    #[tokio::test]
    async fn attach_happy_paths_and_invariant() {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let principal = seed_principal(&store, 1);
        let (org, team) = seed_org_and_team(&store, 100, 101, now);
        let svc = new_service(store.clone());

        let org_prn = OrganizationId::from_uuid(org).canonical();
        let team_prn = TeamId::from_parts(org, team).canonical();

        // Without an org membership, attaching to a team fails the invariant.
        assert_eq!(svc.attach(&principal.canonical(), &team_prn, &actor(999)).await.unwrap_err(), TenancyError::MissingOrgMembership);

        // Attaching to the org itself succeeds and returns the org's canonical prn.
        let org_membership = svc.attach(&principal.canonical(), &org_prn, &actor(999)).await.unwrap();
        assert_eq!(org_membership.node_prn, org_prn);
        assert_eq!(org_membership.principal_prn, principal.canonical());

        // Now that the org membership exists, the team attach succeeds.
        svc.attach(&principal.canonical(), &team_prn, &actor(999)).await.unwrap();

        // A duplicate org attach is a conflict.
        assert_eq!(svc.attach(&principal.canonical(), &org_prn, &actor(999)).await.unwrap_err(), TenancyError::DuplicateMembership);
    }

    #[tokio::test]
    async fn attach_rejects_bad_prns() {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let principal = seed_principal(&store, 10);
        let (org, team) = seed_org_and_team(&store, 200, 201, now);
        let svc = new_service(store.clone());
        let team_prn = TeamId::from_parts(org, team).canonical();

        // Not a PRN at all.
        assert!(matches!(svc.attach("not-a-prn", &team_prn, &actor(999)).await.unwrap_err(), TenancyError::InvalidPrn(_)));

        // Well-formed PRN, but the wrong resource type for a principal.
        let user_prn = Prn::build("iam", "", None, "user", Uuid::from_u128(999)).unwrap().canonical();
        assert!(matches!(svc.attach(&user_prn, &team_prn, &actor(999)).await.unwrap_err(), TenancyError::InvalidPrn(_)));

        // Forged node prn: the correct team uuid, but a different org uuid in the org slot.
        let wrong_org = Uuid::from_u128(9_999);
        let forged_team_prn = format!("prn:pgs:iam::{wrong_org}:team/{team}");
        assert_eq!(svc.attach(&principal.canonical(), &forged_team_prn, &actor(999)).await.unwrap_err(), TenancyError::PrnMismatch);

        // Unknown principal (well-formed, but never seeded into the store).
        let unknown_principal = Prn::build("iam", "", None, "principal", Uuid::from_u128(12_345)).unwrap().canonical();
        assert_eq!(svc.attach(&unknown_principal, &team_prn, &actor(999)).await.unwrap_err(), TenancyError::NotFound);

        // Archived team: satisfy the org-membership invariant first, then archive the team
        // directly in the store and confirm the effective-status guard still fires.
        svc.attach(&principal.canonical(), &OrganizationId::from_uuid(org).canonical(), &actor(999)).await.unwrap();
        store.teams.lock().unwrap().get_mut(&team).unwrap().status = NodeStatus::Archived;
        assert_eq!(svc.attach(&principal.canonical(), &team_prn, &actor(999)).await.unwrap_err(), TenancyError::NodeArchived);
    }

    #[tokio::test]
    async fn detach_cascades_org_memberships() {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let principal = seed_principal(&store, 20);
        let (org, team) = seed_org_and_team(&store, 300, 301, now);

        let project_id = Uuid::from_u128(302);
        let project = Project::new(
            ProjectId::from_parts(org, project_id),
            TeamId::from_parts(org, team),
            Slug::parse("web").unwrap(),
            "Web",
            &test_stamp(now, 1),
        )
        .unwrap();
        store.projects.lock().unwrap().insert(project_id, project);

        let svc = new_service(store.clone());
        let org_prn = OrganizationId::from_uuid(org).canonical();
        let team_prn = TeamId::from_parts(org, team).canonical();
        let project_prn = ProjectId::from_parts(org, project_id).canonical();
        let page = Page::new(None, None).unwrap();

        let org_membership = svc.attach(&principal.canonical(), &org_prn, &actor(999)).await.unwrap();
        svc.attach(&principal.canonical(), &team_prn, &actor(999)).await.unwrap();
        svc.attach(&principal.canonical(), &project_prn, &actor(999)).await.unwrap();
        assert_eq!(svc.list(MembershipFilter::Principal(principal.canonical()), PrincipalKindFilter::Any, page).await.unwrap().len(), 3);

        // Detaching the org membership cascades: the team and project memberships for the
        // same principal in that org go with it.
        svc.detach(org_membership.id, &actor(999)).await.unwrap();
        assert!(svc.list(MembershipFilter::Principal(principal.canonical()), PrincipalKindFilter::Any, page).await.unwrap().is_empty());

        // Detaching an already-detached membership is `NotFound`.
        assert_eq!(svc.detach(org_membership.id, &actor(999)).await.unwrap_err(), TenancyError::NotFound);

        // A team-only detach removes only itself, leaving the org membership intact.
        let org_membership2 = svc.attach(&principal.canonical(), &org_prn, &actor(999)).await.unwrap();
        let team_membership2 = svc.attach(&principal.canonical(), &team_prn, &actor(999)).await.unwrap();
        svc.detach(team_membership2.id, &actor(999)).await.unwrap();
        let remaining = svc.list(MembershipFilter::Principal(principal.canonical()), PrincipalKindFilter::Any, page).await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, org_membership2.id);
    }

    #[tokio::test]
    async fn get_returns_the_record_or_not_found() {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let principal = seed_principal(&store, 30);
        let (org, _team) = seed_org_and_team(&store, 400, 401, now);
        let svc = new_service(store.clone());
        let org_prn = OrganizationId::from_uuid(org).canonical();

        let membership = svc.attach(&principal.canonical(), &org_prn, &actor(999)).await.unwrap();
        let fetched = svc.get(membership.id).await.unwrap();
        assert_eq!(fetched.node_prn, org_prn);
        assert_eq!(fetched.principal_prn, principal.canonical());

        assert_eq!(svc.get(Uuid::from_u128(999_999)).await.unwrap_err(), TenancyError::NotFound);
    }

    /// SMA-606 D1/D2: `attach` emits one event and one entry, sharing one correlation id, with
    /// the action taken from `Action::as_wire()` rather than a hand-typed literal, and the
    /// detail carrying the event's payload shape (not an empty object — Task 8 fix-round
    /// correction). Also asserts `commits()` directly: every other fake mutates its own state
    /// regardless of whether `tx.commit().await?` is ever called, so without this a deleted
    /// commit call would pass unnoticed (`fakes.rs:1082-1088`).
    #[tokio::test]
    async fn attach_emits_one_event_and_entry_and_commits() {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let principal = seed_principal(&store, 500);
        let (org, _team) = seed_org_and_team(&store, 501, 502, now);
        let (svc, outbox, audit, uow) = service_with_fakes(store.clone());
        let actor = actor(1);
        let org_prn = OrganizationId::from_uuid(org).canonical();

        let record = svc.attach(&principal.canonical(), &org_prn, &actor).await.unwrap();
        assert_eq!(uow.commits(), 1, "attach must commit its one transaction");

        let events = outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, EventType::MembershipAttached);
        assert_eq!(events[0].payload["node_prn"], record.node_prn);
        assert_eq!(events[0].payload["principal_prn"], record.principal_prn);

        let entries = audit.0.lock().unwrap().clone();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, Action::AttachMembership.as_wire());
        // SMA-606 D5 / Task 8 fix-round correction: the detail must carry the event's payload
        // shape, not an empty object.
        assert_eq!(entries[0].detail["node_prn"], record.node_prn);
        assert_eq!(entries[0].detail["principal_prn"], record.principal_prn);
        assert_eq!(entries[0].correlation_id, events[0].correlation_id);
    }

    /// SMA-606 D2 security corollary: the event carries the STORED node PRN from the returned
    /// record, never the caller's input (or the service's own locally-parsed value).
    /// `attach_in` byte-matches the supplied PRN against the stored one and answers
    /// `PrnMismatch` on a mismatch; echoing the input on success would make that defense
    /// irrelevant to the event stream should the returned record ever diverge — this test
    /// forces that divergence with [`StoredPrnDiffersRepo`] to prove the wiring is right
    /// regardless.
    #[tokio::test]
    async fn attach_emits_the_stored_node_prn_not_the_callers_input() {
        let outbox = FakeOutbox::default();
        let audit = FakeAuditLog::default();
        let uow = FakeUnitOfWork::default();
        let svc = MembershipService::new(MembershipServiceDeps {
            repo: StoredPrnDiffersRepo,
            listing: Arc::new(InMemoryMemberships::default()),
            uow: Arc::new(uow.clone()),
            outbox: Arc::new(outbox.clone()),
            audit: Arc::new(audit.clone()),
            agent_grants: Arc::new(InMemoryRoleGrants::default()),
            policy_gen: Arc::new(FakePolicyGenBumper::default()),
            ids: SeqIds::default(),
            clock: FixedClock::default(),
        });
        let actor = actor(1);
        let caller_input_prn = OrganizationId::from_uuid(Uuid::from_u128(1)).canonical();
        let caller_principal_prn = PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(2)).unwrap()).canonical();

        let record = svc.attach(&caller_principal_prn, &caller_input_prn, &actor).await.unwrap();
        assert_ne!(
            record.node_prn, caller_input_prn,
            "sanity: the repo's returned record must differ from the caller's input, or this test proves nothing"
        );
        assert_eq!(uow.commits(), 1);

        let events = outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, EventType::MembershipAttached);
        assert_eq!(events[0].payload["node_prn"], record.node_prn, "the event's node_prn is the record's, which the repository resolved");
        assert_ne!(events[0].payload["node_prn"], caller_input_prn, "must never equal the caller's raw, differing input");
        // Fix round 1 (Important): `aggregate_prn` is what a subscriber actually routes/filters
        // on — a `payload["node_prn"]`-only assertion misses an `aggregate_prn: node.canonical()`
        // echo bug entirely, since `node` (the service's own locally-parsed value) is exactly
        // what `StoredPrnDiffersRepo` exists to diverge from `record.node_prn`.
        assert_eq!(events[0].aggregate_prn, record.node_prn, "aggregate_prn must be the repository-resolved prn too");
        assert_ne!(events[0].aggregate_prn, caller_input_prn, "aggregate_prn must never equal the caller's raw, differing input");

        let entries = audit.0.lock().unwrap().clone();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].detail["node_prn"], record.node_prn);
        assert_eq!(entries[0].resource_prn.as_deref(), Some(record.node_prn.as_str()));
    }

    /// SMA-606 D6/D5: a cascading org detach emits one event and one entry PER DELETED ROW,
    /// all on one correlation id, so "when did this principal lose access to project X" is
    /// answerable by filtering on that project's PRN. Each cascaded entry is marked
    /// `cascade_of`; the directly authorized row carries no such key — authorization ran once,
    /// at the org node, and an unmarked cascaded entry would read as a separately authorized
    /// `DetachMembership`. Also asserts `commits()`: detach fans out to three rows but must
    /// still commit exactly ONE transaction.
    #[tokio::test]
    async fn a_cascading_detach_emits_one_event_per_deleted_row() {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let principal = seed_principal(&store, 510);
        let (org, team) = seed_org_and_team(&store, 511, 512, now);
        let project_id = Uuid::from_u128(513);
        let project = Project::new(
            ProjectId::from_parts(org, project_id),
            TeamId::from_parts(org, team),
            Slug::parse("web").unwrap(),
            "Web",
            &test_stamp(now, 1),
        )
        .unwrap();
        store.projects.lock().unwrap().insert(project_id, project);

        let (svc, outbox, audit, uow) = service_with_fakes(store.clone());
        let actor = actor(1);
        let org_prn = OrganizationId::from_uuid(org).canonical();
        let team_prn = TeamId::from_parts(org, team).canonical();
        let project_prn = ProjectId::from_parts(org, project_id).canonical();

        let org_membership = svc.attach(&principal.canonical(), &org_prn, &actor).await.unwrap();
        svc.attach(&principal.canonical(), &team_prn, &actor).await.unwrap();
        svc.attach(&principal.canonical(), &project_prn, &actor).await.unwrap();
        assert_eq!(uow.commits(), 3, "the three attaches each commit their own transaction");
        outbox.0.lock().unwrap().clear();
        audit.0.lock().unwrap().clear();

        svc.detach(org_membership.id, &actor).await.unwrap();
        assert_eq!(uow.commits(), 4, "detach commits exactly one transaction, even though it fans out to three rows");

        let events = outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 3, "the org row plus the two rows its cascade removed");
        assert!(events.iter().all(|e| e.event_type == EventType::MembershipDetached));
        let corr = events[0].correlation_id.unwrap();
        assert!(events.iter().all(|e| e.correlation_id == Some(corr)), "one operation, one correlation id");
        // Fix round 1 (Important): a completeness assertion on `aggregate_prn`, not a
        // `.any(...)` on `payload["node_prn"]` — the latter is satisfied even if all three
        // events wrongly named the same node (e.g. the org), which is exactly the per-row
        // routing failure this fan-out exists to prevent. Collecting the set proves each row
        // got ITS OWN aggregate_prn, not merely that one of the three happened to be right.
        let aggregate_prns: std::collections::HashSet<String> = events.iter().map(|e| e.aggregate_prn.clone()).collect();
        assert_eq!(
            aggregate_prns,
            std::collections::HashSet::from([org_prn.clone(), team_prn.clone(), project_prn.clone()]),
            "each event's aggregate_prn must name its OWN node — one org row event, one team row event, one project row event"
        );

        let entries = audit.0.lock().unwrap().clone();
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|e| e.action == Action::DetachMembership.as_wire()));
        assert!(entries.iter().all(|e| e.correlation_id == Some(corr)));
        assert_eq!(
            entries.iter().filter(|e| e.detail.get("cascade_of").is_some()).count(),
            2,
            "the two cascaded rows are marked; the directly authorized one is not"
        );
        let direct = entries
            .iter()
            .find(|e| e.detail["membership_id"] == org_membership.id.to_string())
            .expect("the directly requested org row has its own entry");
        assert!(direct.detail.get("cascade_of").is_none(), "the directly requested row must carry no cascade_of key");
    }

    /// SMA-676 D8: the kind filter AND-s with the node filter, and with the principal filter.
    #[tokio::test]
    async fn list_filters_by_principal_kind_on_both_axes() {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let person = seed_principal(&store, 40);
        let bot = seed_principal(&store, 41);
        store.principal_kinds.lock().unwrap().insert(person.uuid(), PrincipalKind::User);
        store.principal_kinds.lock().unwrap().insert(bot.uuid(), PrincipalKind::ServiceAccount);
        let (org, _team) = seed_org_and_team(&store, 400, 401, now);
        let org_prn = OrganizationId::from_uuid(org).canonical();
        let svc = new_service(store);
        svc.attach(&person.canonical(), &org_prn, &actor(999)).await.unwrap();
        svc.attach(&bot.canonical(), &org_prn, &actor(999)).await.unwrap();
        let page = Page::new(None, None).unwrap();

        let users = svc.list(MembershipFilter::Node(org_prn.clone()), PrincipalKindFilter::Only(PrincipalKind::User), page).await.unwrap();
        assert_eq!(users.iter().map(|r| r.principal_prn.clone()).collect::<Vec<_>>(), vec![person.canonical()]);
        let bots = svc
            .list(MembershipFilter::Node(org_prn.clone()), PrincipalKindFilter::Only(PrincipalKind::ServiceAccount), page)
            .await
            .unwrap();
        assert_eq!(bots.iter().map(|r| r.principal_prn.clone()).collect::<Vec<_>>(), vec![bot.canonical()]);
        assert_eq!(svc.list(MembershipFilter::Node(org_prn), PrincipalKindFilter::Any, page).await.unwrap().len(), 2);
        assert!(
            svc.list(MembershipFilter::Principal(bot.canonical()), PrincipalKindFilter::Only(PrincipalKind::User), page)
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// D7 for memberships: an unknown kind is refused before the repository is read.
    #[tokio::test]
    async fn list_refuses_an_unknown_kind_before_the_repository() {
        let svc = new_service(TenancyStore::default());
        let page = Page::new(None, None).unwrap();
        let err = svc
            .list(MembershipFilter::Node(OrganizationId::from_uuid(Uuid::from_u128(1)).canonical()), PrincipalKindFilter::Unknown, page)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            TenancyError::InvalidPrincipalKind("principal_kind"),
            "not NotFound: the node does not exist, and the kind is checked first"
        );
    }

    /// SMA-649: a principal PRN with `region` and `org` in the two slots, and `principal`'s uuid.
    /// A stored principal PRN has both slots empty, so any non-empty slot is a forgery.
    fn forged_principal(principal: &PrincipalId, region: &str, org: &str) -> String {
        format!("prn:pgs:iam:{region}:{org}:principal/{}", principal.uuid())
    }

    /// Seeds one `User` principal with one org membership, and returns the service, the
    /// principal and the org uuid. `principal_kinds` is set, so the kind-set path
    /// (`Only(User)`) keeps the row: without it the control list of that path is empty and
    /// proves nothing (spec T1).
    async fn one_member(principal_n: u128, org_n: u128) -> (MembershipService<InMemoryMemberships, SeqIds, FixedClock>, PrincipalId, Uuid) {
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let person = seed_principal(&store, principal_n);
        store.principal_kinds.lock().unwrap().insert(person.uuid(), PrincipalKind::User);
        let (org, _team) = seed_org_and_team(&store, org_n, org_n + 1, now);
        let svc = new_service(store);
        svc.attach(&person.canonical(), &OrganizationId::from_uuid(org).canonical(), &actor(999)).await.unwrap();
        (svc, person, org)
    }

    /// SMA-649 T1 (B1, B2, Review Focus 1 and 2): a forged region or organization slot on the
    /// principal filter answers `PrnMismatch`, with and without a kind. The control in the same
    /// test lists the seeded row, so the refusal cannot pass because `list` is broken for every
    /// input.
    #[tokio::test]
    async fn list_refuses_a_forged_principal_prn() {
        // 0xabc0: the uuid must contain letters, or the upper-case shape changes nothing.
        let (svc, person, org) = one_member(0xabc0, 500).await;
        let page = Page::new(None, None).unwrap();
        let random_org = Uuid::from_u128(0x0f49).to_string();
        let upper_uuid = person.uuid().to_string().to_uppercase();
        let shapes = [
            ("non-empty region", forged_principal(&person, "eu-west-1", "")),
            ("real org uuid in the org slot", forged_principal(&person, "", &org.to_string())),
            ("random org uuid in the org slot", forged_principal(&person, "", &random_org)),
            ("both slots", forged_principal(&person, "eu-west-1", &random_org)),
            ("upper-case uuid and a region", format!("prn:pgs:iam:eu-west-1::principal/{upper_uuid}")),
        ];
        for kind in [PrincipalKindFilter::Any, PrincipalKindFilter::Only(PrincipalKind::User)] {
            let control = svc.list(MembershipFilter::Principal(person.canonical()), kind, page).await.unwrap();
            assert_eq!(control.len(), 1, "{kind:?}: the canonical prn must list the seeded membership");
            for (shape, prn) in &shapes {
                let err = svc.list(MembershipFilter::Principal(prn.clone()), kind, page).await.unwrap_err();
                assert_eq!(err, TenancyError::PrnMismatch, "{kind:?} {shape}");
            }
        }
    }

    /// SMA-649 T1 (B4): a canonical principal PRN whose uuid no principal has answers
    /// `NotFound`, with and without a kind — not an empty OK list.
    #[tokio::test]
    async fn list_answers_not_found_for_an_unknown_principal() {
        let (svc, _person, _org) = one_member(51, 510).await;
        let page = Page::new(None, None).unwrap();
        let unknown = PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(0x0f4a)).unwrap()).canonical();
        for kind in [PrincipalKindFilter::Any, PrincipalKindFilter::Only(PrincipalKind::User)] {
            let err = svc.list(MembershipFilter::Principal(unknown.clone()), kind, page).await.unwrap_err();
            assert_eq!(err, TenancyError::NotFound, "{kind:?}");
        }
    }

    /// SMA-719: the node filter refuses a forged org or team PRN with `PrnMismatch`, with and
    /// without a kind. The control rows prove that the canonical PRNs list the seeded rows.
    #[tokio::test]
    async fn list_refuses_a_forged_node_prn() {
        use crate::application::fakes::FORGED_REGION;
        let store = TenancyStore::default();
        let now = Utc.timestamp_opt(0, 0).unwrap();
        let person = seed_principal(&store, 0xabc1);
        store.principal_kinds.lock().unwrap().insert(person.uuid(), PrincipalKind::User);
        let (org, team) = seed_org_and_team(&store, 540, 541, now);
        let svc = new_service(store);
        let org_prn = OrganizationId::from_uuid(org).canonical();
        let team_prn = TeamId::from_parts(org, team).canonical();
        svc.attach(&person.canonical(), &org_prn, &actor(999)).await.unwrap();
        svc.attach(&person.canonical(), &team_prn, &actor(999)).await.unwrap();
        let page = Page::new(None, None).unwrap();
        let shapes = [
            ("team, wrong org slot", TeamId::from_parts(Uuid::from_u128(0xF0F0), team).canonical()),
            (
                "organization, forged region",
                OrganizationId::from_prn(Prn::build("iam", FORGED_REGION, None, "organization", org).unwrap()).unwrap().canonical(),
            ),
            (
                "team, forged region",
                TeamId::from_prn(Prn::build("iam", FORGED_REGION, Some(org), "team", team).unwrap()).unwrap().canonical(),
            ),
        ];
        for kind in [PrincipalKindFilter::Any, PrincipalKindFilter::Only(PrincipalKind::User)] {
            for control in [&org_prn, &team_prn] {
                let rows = svc.list(MembershipFilter::Node(control.clone()), kind, page).await.unwrap();
                assert_eq!(rows.len(), 1, "{kind:?}: the canonical prn {control} must list the seeded membership");
            }
            for (shape, prn) in &shapes {
                let err = svc.list(MembershipFilter::Node(prn.clone()), kind, page).await.unwrap_err();
                assert_eq!(err, TenancyError::PrnMismatch, "{kind:?} {shape}");
            }
        }
    }

    /// SMA-719: a canonical node PRN that no node has answers `NotFound`, with and without a kind.
    #[tokio::test]
    async fn list_answers_not_found_for_an_unknown_node() {
        let (svc, _person, _org) = one_member(55, 550).await;
        let page = Page::new(None, None).unwrap();
        let unknown = OrganizationId::from_uuid(Uuid::from_u128(0x0f4b)).canonical();
        for kind in [PrincipalKindFilter::Any, PrincipalKindFilter::Only(PrincipalKind::User)] {
            let err = svc.list(MembershipFilter::Node(unknown.clone()), kind, page).await.unwrap_err();
            assert_eq!(err, TenancyError::NotFound, "{kind:?}");
        }
    }

    /// SMA-649 T1 (B3): the canonical PRN with an upper-case uuid is still correct. The guard
    /// compares canonical forms, never the raw request string.
    #[tokio::test]
    async fn list_accepts_an_upper_case_uuid_in_a_correct_principal_prn() {
        let (svc, person, _org) = one_member(0xab, 520).await;
        let page = Page::new(None, None).unwrap();
        let upper = format!("prn:pgs:iam:::principal/{}", person.uuid().to_string().to_uppercase());
        assert_ne!(upper, person.canonical(), "the test uuid must contain letters, or the case changes nothing");
        for kind in [PrincipalKindFilter::Any, PrincipalKindFilter::Only(PrincipalKind::User)] {
            assert_eq!(svc.list(MembershipFilter::Principal(upper.clone()), kind, page).await.unwrap().len(), 1, "{kind:?}");
        }
    }

    /// SMA-649 Review Focus 3: the guard runs before paging. A forged PRN with an offset past
    /// the last row answers `PrnMismatch`, not an empty OK list.
    #[tokio::test]
    async fn list_refuses_a_forged_principal_prn_past_the_last_page() {
        let (svc, person, _org) = one_member(53, 530).await;
        let past_the_end = Page::new(Some(10), Some(1_000)).unwrap();
        let forged = forged_principal(&person, "eu-west-1", "");
        for kind in [PrincipalKindFilter::Any, PrincipalKindFilter::Only(PrincipalKind::User)] {
            let err = svc.list(MembershipFilter::Principal(forged.clone()), kind, past_the_end).await.unwrap_err();
            assert_eq!(err, TenancyError::PrnMismatch, "{kind:?}");
        }
    }

    /// SMA-649 Review Focus 5: a known principal with no membership lists an empty OK list.
    /// The guard tells "no principal" (`NotFound`) from "no rows".
    #[tokio::test]
    async fn list_returns_an_empty_list_for_a_known_principal_without_memberships() {
        let store = TenancyStore::default();
        let lonely = seed_principal(&store, 54);
        store.principal_kinds.lock().unwrap().insert(lonely.uuid(), PrincipalKind::User);
        let svc = new_service(store);
        let page = Page::new(None, None).unwrap();
        for kind in [PrincipalKindFilter::Any, PrincipalKindFilter::Only(PrincipalKind::User)] {
            assert!(svc.list(MembershipFilter::Principal(lonely.canonical()), kind, page).await.unwrap().is_empty(), "{kind:?}");
        }
    }
}
