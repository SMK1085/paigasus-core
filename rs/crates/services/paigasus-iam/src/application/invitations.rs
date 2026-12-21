// SPDX-License-Identifier: Apache-2.0

//! `InvitationService` (SMA-930): an admin invites a person by email before the first login.
//! IAM sends no email and makes no account in the identity provider. The role is applied at the
//! first login of a person whose email matches.
//!
//! **This service authorizes, not the adapter.** The checks do not depend on `enforce_tenancy`.
//! No permission check runs inside a transaction: a check reads through the connection pool, and
//! a request that holds one connection and waits for a second can block all of IAM. A permission
//! is checked on the STORED node (`TenancyNodes::resolve_and_authorize`), not on the PRN that the
//! caller typed.
//!
//! `create` does its steps in this order (spec 7.1):
//!
//! 1. `AttachMembership` on the stored node.
//! 2. The role must be the admin or member role of the level (`UnknownRole`, `InvalidScope`).
//!    Then `GrantRole` for it at the node (`grant_rights`).
//! 3. For a team or a project, `AttachMembership` on the stored organization too.
//! 4. Refuse when no issuer can accept invites (`InvitationsUnavailable`). A denied caller never
//!    reaches this step, so a denied caller does not learn that invites are off.
//! 5. Parse the email.
//! 6. One transaction: `lock_email_in`, `user_has_email_in`, `lock_node_in`, `delete_dead_in`,
//!    `purge_in`, `insert_in`, the audit record, commit. `delete_dead_in` runs BEFORE `purge_in`: in
//!    the other order two creates can deadlock (see `InvitationStore`).
//!
//! **A user has the email.** The call drops that transaction and writes one audit record with the
//! outcome `Denied` in a new one, as `LookupUserForMembership` does. If that write fails, the
//! answer is `AuditStoreUnavailable`. The refusal tells the caller that the email exists, so it
//! must be audited.
//!
//! The audit `detail` holds the email, which is personal data. No log line and no error text of
//! this service holds it.

use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::pagination::Page;
use crate::application::roles::grant_rights;
use crate::application::tenancy_nodes::{TenancyNodes, node_prn};
use crate::application::user_identities::parse_email;
use chrono::{DateTime, TimeDelta, Utc};
use paigasus_iam_core::authz::roles as authz_roles;
use paigasus_iam_core::{
    Action, AuditEntry, AuditLog, AuditOutcome, Clock, Email, GrantScope, INVITATION_TTL_DAYS, IdGenerator, Invitation, InvitationStore, InvitationView, NodeStatus, OrganizationId, PrincipalId,
    RepositoryError, TenancyNodeRef, UnitOfWork,
};
use paigasus_kernel::Prn;
use std::sync::Arc;
use uuid::Uuid;

/// The audit action name of a create. A wire string only: the permission checks are the existing actions.
pub const CREATE_AUDIT_ACTION: &str = "CreateInvitation";

/// The audit action name of a cancel. A wire string only: the permission check is `DetachMembership`.
pub const CANCEL_AUDIT_ACTION: &str = "CancelInvitation";

/// The longest email that IAM accepts, in bytes.
const MAX_EMAIL_BYTES: usize = 320;

/// The ports `InvitationService` uses.
pub struct InvitationDeps {
    pub authorize: Authorize,
    pub nodes: TenancyNodes,
    pub invitations: Arc<dyn InvitationStore>,
    pub uow: Arc<dyn UnitOfWork>,
    pub audit: Arc<dyn AuditLog>,
    pub ids: Arc<dyn IdGenerator>,
    pub clock: Arc<dyn Clock>,
    /// At least one issuer can accept invites (spec 8.1).
    pub available: bool,
}

#[derive(Clone)]
pub struct InvitationService {
    authorize: Authorize,
    nodes: TenancyNodes,
    invitations: Arc<dyn InvitationStore>,
    uow: Arc<dyn UnitOfWork>,
    audit: Arc<dyn AuditLog>,
    ids: Arc<dyn IdGenerator>,
    clock: Arc<dyn Clock>,
    available: bool,
}

/// Parses the email of an invite: at most 320 bytes, no inner whitespace and no control
/// character, then the rules of `Email::parse`. The error keeps no part of the input.
fn parse_invite_email(raw: &str) -> Result<Email, TenancyError> {
    let trimmed = raw.trim();
    if trimmed.len() > MAX_EMAIL_BYTES || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(TenancyError::InvalidEmail(String::new()));
    }
    parse_email(trimmed)
}

/// Trims `raw` and parses it as a tenancy node (syntax only).
fn parse_node(raw: &str) -> Result<TenancyNodeRef, TenancyError> {
    let prn = Prn::parse(raw.trim()).map_err(|e| TenancyError::InvalidPrn(e.kind().to_owned()))?;
    Ok(TenancyNodeRef::from_prn(prn)?)
}

/// The organization of a team or a project node. `None` for an organization.
pub(crate) fn parent_org(node: &TenancyNodeRef) -> Option<TenancyNodeRef> {
    match node {
        TenancyNodeRef::Organization(_) => None,
        TenancyNodeRef::Team(id) => Some(TenancyNodeRef::Organization(OrganizationId::from_uuid(id.org_uuid()))),
        TenancyNodeRef::Project(id) => Some(TenancyNodeRef::Organization(OrganizationId::from_uuid(id.org_uuid()))),
    }
}

/// The rights that a person needs to invite into `node` with `role_key` (spec 7.1, steps 1 to 3):
/// attach at the node, give the role at the node ([`grant_rights`]), and for a team or a project
/// attach at the organization. This is the one rule. `create` checks it for the caller, and the
/// first login decides it again for the inviter, so an old invite never gives what the inviter
/// cannot give directly. `node` must be the STORED node.
pub(crate) fn required_rights(node: &TenancyNodeRef, role_key: &str) -> Vec<(Action, Prn)> {
    let mut rights = vec![(Action::AttachMembership, node_prn(node).clone())];
    rights.extend(grant_rights(role_key, &GrantScope::Node(node.clone())));
    if let Some(org) = parent_org(node) {
        rights.push((Action::AttachMembership, node_prn(&org).clone()));
    }
    rights
}

impl InvitationService {
    #[must_use]
    pub fn new(deps: InvitationDeps) -> Self {
        InvitationService {
            authorize: deps.authorize,
            nodes: deps.nodes,
            invitations: deps.invitations,
            uow: deps.uow,
            audit: deps.audit,
            ids: deps.ids,
            clock: deps.clock,
            available: deps.available,
        }
    }

    /// The time of this service. The adapters compute the wire state of one response with one value.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Steps 1 to 3 of `create` (module docs). Returns the STORED node.
    async fn authorize_create(&self, actor: &Prn, claimed: &TenancyNodeRef, role_key: &str) -> Result<TenancyNodeRef, TenancyError> {
        let stored = self.nodes.resolve_and_authorize(&self.authorize, actor, Action::AttachMembership, claimed, CREATE_AUDIT_ACTION).await?;
        let scope = GrantScope::Node(stored.clone());
        let role = authz_roles::role(role_key).ok_or_else(|| TenancyError::UnknownRole(role_key.to_string()))?;
        if !authz_roles::is_level_role(&role.key, scope.kind()) {
            return Err(TenancyError::InvalidScope(stored.canonical()));
        }
        // `resolve_and_authorize` checked the attach right at the node.
        let checked = (Action::AttachMembership, node_prn(&stored).clone());
        for (action, resource) in required_rights(&stored, &role.key).into_iter().filter(|right| *right != checked) {
            self.authorize.check(actor, action, &resource).await?;
        }
        Ok(stored)
    }

    fn audit_entry(&self, actor: &Prn, action: &str, node: &TenancyNodeRef, outcome: AuditOutcome, detail: serde_json::Value) -> AuditEntry {
        AuditEntry {
            id: self.ids.new_audit_id(),
            occurred_at: self.clock.now(),
            actor_prn: Some(actor.canonical()),
            action: action.to_string(),
            resource_prn: Some(node.canonical()),
            outcome,
            determining_policies: Vec::new(),
            detail,
            correlation_id: Some(self.ids.new_correlation_id()),
        }
    }

    /// Writes one audit entry in its own unit of work.
    async fn write_audit(&self, entry: &AuditEntry) -> Result<(), RepositoryError> {
        let tx = self.uow.begin().await?;
        self.audit.record(&*tx, entry).await?;
        tx.commit().await
    }

    /// Creates an invite. Module docs give the order of the steps.
    pub async fn create(&self, actor: &Prn, node_prn: &str, email: &str, role_key: &str) -> Result<InvitationView, TenancyError> {
        let claimed = parse_node(node_prn)?;
        let stored = self.authorize_create(actor, &claimed, role_key).await?;
        if !self.available {
            return Err(TenancyError::InvitationsUnavailable);
        }
        let email = parse_invite_email(email)?;
        let key = email.match_key();

        let tx = self.uow.begin().await?;
        self.invitations.lock_email_in(&*tx, &key).await?;
        if self.invitations.user_has_email_in(&*tx, &key).await? {
            // Nothing was written. The refusal is audited in a new transaction.
            drop(tx);
            let entry = self.audit_entry(
                actor,
                CREATE_AUDIT_ACTION,
                &stored,
                AuditOutcome::Denied,
                serde_json::json!({ "email": email.as_str(), "role_key": role_key }),
            );
            self.write_audit(&entry).await.map_err(|e| {
                // The entry holds the email and is never logged.
                tracing::error!(error = %e, action = CREATE_AUDIT_ACTION, "the audit write of a refused invite failed");
                TenancyError::AuditStoreUnavailable
            })?;
            return Err(TenancyError::UserAlreadyExists);
        }
        match self.invitations.lock_node_in(&*tx, &stored).await? {
            None => return Err(TenancyError::NotFound),
            Some(NodeStatus::Archived) => return Err(TenancyError::Forbidden),
            Some(NodeStatus::Active) => {}
        }
        // The clock is read after the locks are held. A wait for a lock can cross the expiry of an old invite.
        let now = self.clock.now();
        self.invitations.delete_dead_in(&*tx, &key, &stored, now).await?;
        self.invitations.purge_in(&*tx, now).await?;
        let invitation = Invitation {
            // There is no invitation id generator. A membership id is a bare UUIDv7 too.
            id: self.ids.new_membership_id(),
            email,
            node: stored.clone(),
            role_key: role_key.to_string(),
            invited_by: PrincipalId::from_prn(actor.clone()),
            created_at: now,
            expires_at: now + TimeDelta::days(INVITATION_TTL_DAYS),
            failure: None,
            link: None,
        };
        // On `Conflict(InvitationExists)` the transaction is aborted. `?` drops it: a rollback.
        self.invitations.insert_in(&*tx, &invitation).await?;
        let entry = self.audit_entry(
            actor,
            CREATE_AUDIT_ACTION,
            &stored,
            AuditOutcome::Committed,
            serde_json::json!({ "invitation_id": invitation.id, "email": invitation.email.as_str(), "role_key": invitation.role_key }),
        );
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        Ok(InvitationView { invitation, user_exists: false })
    }

    /// Lists the invites of exactly this node, in every state. Needs `ListMemberships` on the stored node.
    pub async fn list(&self, actor: &Prn, node_prn: &str, page: Page) -> Result<Vec<InvitationView>, TenancyError> {
        let claimed = parse_node(node_prn)?;
        let stored = self.nodes.resolve_and_authorize(&self.authorize, actor, Action::ListMemberships, &claimed, "ListInvitations").await?;
        Ok(self.invitations.list(&stored, self.clock.now(), page.limit, page.offset).await?)
    }

    /// Cancels an invite. Needs `DetachMembership` on the stored node of the invite. When the
    /// delete removes no row, a login or another admin was faster: `NotFound`, and no audit record.
    pub async fn cancel(&self, actor: &Prn, id: Uuid) -> Result<(), TenancyError> {
        let invitation = self.invitations.find(id).await?.ok_or(TenancyError::NotFound)?;
        let stored = self
            .nodes
            .resolve_and_authorize(&self.authorize, actor, Action::DetachMembership, &invitation.node, CANCEL_AUDIT_ACTION)
            .await?;
        let tx = self.uow.begin().await?;
        if !self.invitations.delete_in(&*tx, id).await? {
            return Err(TenancyError::NotFound);
        }
        let entry = self.audit_entry(
            actor,
            CANCEL_AUDIT_ACTION,
            &stored,
            AuditOutcome::Committed,
            serde_json::json!({ "invitation_id": invitation.id, "email": invitation.email.as_str(), "role_key": invitation.role_key }),
        );
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::fakes::{
        FailingRecord, FakeAuditLog, FakeAuthorizer, FakeUnitOfWork, FixedClock, InMemoryInvitations, SeqIds, TenancyStore, seed_org, seed_project, seed_team, tenancy_nodes,
    };
    use chrono::TimeZone;
    use paigasus_iam_core::{InvitationFailure, NodeStatus, OrganizationId, ProjectId, TeamId};

    fn actor() -> Prn {
        Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap()
    }

    fn now() -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000, 0).unwrap()
    }

    struct Fixture {
        svc: InvitationService,
        authz: FakeAuthorizer,
        store: TenancyStore,
        invites: InMemoryInvitations,
        audit: FakeAuditLog,
        uow: FakeUnitOfWork,
        clock: FixedClock,
        org: OrganizationId,
        team: TeamId,
        project: ProjectId,
    }

    fn fixture() -> Fixture {
        fixture_with(true, None)
    }

    fn fixture_with(available: bool, audit_port: Option<Arc<dyn AuditLog>>) -> Fixture {
        let store = TenancyStore::default();
        let org = seed_org(&store, 100);
        let team = seed_team(&store, &org, 101);
        let project = seed_project(&store, &team, 102);
        let authz = FakeAuthorizer::default();
        let invites = InMemoryInvitations::with_store(store.clone());
        let audit = FakeAuditLog::default();
        let uow = FakeUnitOfWork::default();
        let clock = FixedClock::default();
        clock.set(now());
        let svc = InvitationService::new(InvitationDeps {
            authorize: Authorize::new(Arc::new(authz.clone())),
            nodes: tenancy_nodes(&store),
            invitations: Arc::new(invites.clone()),
            uow: Arc::new(uow.clone()),
            audit: audit_port.unwrap_or_else(|| Arc::new(audit.clone())),
            ids: Arc::new(SeqIds::default()),
            clock: Arc::new(clock.clone()),
            available,
        });
        Fixture {
            svc,
            authz,
            store,
            invites,
            audit,
            uow,
            clock,
            org,
            team,
            project,
        }
    }

    impl Fixture {
        fn allow_org(&self) {
            self.authz.allow(Action::AttachMembership, self.org.prn());
            self.authz.allow(Action::GrantRole, self.org.prn());
        }

        fn allow_team(&self) {
            self.authz.allow(Action::AttachMembership, self.team.prn());
            self.authz.allow(Action::GrantRole, self.team.prn());
            self.authz.allow(Action::AttachMembership, self.org.prn());
        }

        fn org_prn(&self) -> String {
            self.org.canonical()
        }

        fn team_prn(&self) -> String {
            self.team.canonical()
        }

        fn row(&self, email: &str, node: TenancyNodeRef, created_at: DateTime<Utc>, failure: Option<InvitationFailure>) -> Invitation {
            Invitation {
                id: Uuid::from_u128(900),
                email: Email::parse(email).unwrap(),
                node,
                role_key: "org_member".to_string(),
                invited_by: PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(7)).unwrap()),
                created_at,
                expires_at: created_at + TimeDelta::days(INVITATION_TTL_DAYS),
                failure,
                link: None,
            }
        }
    }

    #[tokio::test]
    async fn create_checks_attach_then_grant_then_org_attach() {
        let f = fixture();
        f.allow_team();
        f.svc.create(&actor(), &f.team_prn(), "anna@x.io", "team_member").await.unwrap();
        assert_eq!(
            f.authz.checks(),
            vec![
                (Action::AttachMembership, f.team.canonical()),
                (Action::GrantRole, f.team.canonical()),
                (Action::AttachMembership, f.org.canonical()),
            ]
        );
    }

    #[tokio::test]
    async fn an_org_invite_checks_the_org_one_time() {
        let f = fixture();
        f.allow_org();
        f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        assert_eq!(f.authz.checks(), vec![(Action::AttachMembership, f.org.canonical()), (Action::GrantRole, f.org.canonical())]);
    }

    #[tokio::test]
    async fn a_project_invite_checks_the_org_too() {
        let f = fixture();
        f.authz.allow(Action::AttachMembership, f.project.prn());
        f.authz.allow(Action::GrantRole, f.project.prn());
        f.authz.allow(Action::AttachMembership, f.org.prn());
        f.svc.create(&actor(), &f.project.canonical(), "anna@x.io", "project_admin").await.unwrap();
        assert_eq!(f.authz.checks().last(), Some(&(Action::AttachMembership, f.org.canonical())));
    }

    #[tokio::test]
    async fn a_team_admin_cannot_invite_into_the_org() {
        let f = fixture();
        f.authz.allow(Action::AttachMembership, f.team.prn());
        f.authz.allow(Action::GrantRole, f.team.prn());
        let err = f.svc.create(&actor(), &f.team_prn(), "anna@x.io", "team_member").await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
        assert!(f.invites.all().is_empty());
        assert!(f.invites.calls().is_empty());
    }

    #[tokio::test]
    async fn a_missing_grant_right_is_forbidden() {
        let f = fixture();
        f.authz.allow(Action::AttachMembership, f.org.prn());
        let err = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_admin").await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
        assert!(f.invites.all().is_empty());
    }

    #[tokio::test]
    async fn a_role_of_another_level_is_refused() {
        let f = fixture();
        f.allow_team();
        f.allow_org();
        let at_team = f.svc.create(&actor(), &f.team_prn(), "anna@x.io", "org_admin").await.unwrap_err();
        assert!(matches!(at_team, TenancyError::InvalidScope(_)), "{at_team:?}");
        let unknown = f.svc.create(&actor(), &f.team_prn(), "anna@x.io", "nope").await.unwrap_err();
        assert_eq!(unknown, TenancyError::UnknownRole("nope".to_string()));
        let at_org = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "gateway_user").await.unwrap_err();
        assert!(matches!(at_org, TenancyError::InvalidScope(_)), "{at_org:?}");
        assert!(f.invites.all().is_empty());
    }

    #[tokio::test]
    async fn a_denied_caller_does_not_learn_that_invites_are_off() {
        let f = fixture_with(false, None);
        let err = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
    }

    /// A denied caller learns nothing about the role or the email that it sent.
    #[tokio::test]
    async fn a_denied_caller_with_a_bad_role_and_a_bad_email_is_forbidden() {
        let f = fixture();
        let err = f.svc.create(&actor(), &f.org_prn(), "bad", "nope").await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
    }

    /// The organization check of step 3 comes before the availability check of step 4.
    #[tokio::test]
    async fn a_team_admin_without_the_org_right_does_not_learn_that_invites_are_off() {
        let f = fixture_with(false, None);
        f.authz.allow(Action::AttachMembership, f.team.prn());
        f.authz.allow(Action::GrantRole, f.team.prn());
        let err = f.svc.create(&actor(), &f.team_prn(), "anna@x.io", "team_member").await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
    }

    #[tokio::test]
    async fn unavailable_comes_before_the_email_check() {
        let f = fixture_with(false, None);
        f.allow_org();
        let err = f.svc.create(&actor(), &f.org_prn(), "bad", "org_member").await.unwrap_err();
        assert_eq!(err, TenancyError::InvitationsUnavailable);
    }

    #[tokio::test]
    async fn create_refuses_a_bad_email() {
        let f = fixture();
        f.allow_org();
        let too_long = format!("{}@x.io", "a".repeat(316));
        assert_eq!(too_long.len(), 321);
        for bad in [too_long.as_str(), "a b@x.io", "a\u{0}@x.io", "a\u{7}@x.io", "a\u{a0}b@x.io", ""] {
            let err = f.svc.create(&actor(), &f.org_prn(), bad, "org_member").await.unwrap_err();
            assert_eq!(err, TenancyError::InvalidEmail(String::new()), "{bad:?}");
        }
        assert!(f.invites.all().is_empty());
        // 320 bytes and a padded value are fine.
        let longest = format!("{}@x.io", "a".repeat(315));
        assert_eq!(longest.len(), 320);
        f.svc.create(&actor(), &f.org_prn(), &longest, "org_member").await.unwrap();
        f.svc.create(&actor(), &f.org_prn(), "  Anna@x.io  ", "org_member").await.unwrap();
    }

    #[tokio::test]
    async fn create_stores_fourteen_days_and_one_audit_record() {
        let f = fixture();
        f.allow_org();
        let view = f.svc.create(&actor(), &f.org_prn(), "Anna@x.io", "org_admin").await.unwrap();
        let inv = &view.invitation;
        assert!(!view.user_exists);
        assert_eq!(inv.created_at, now());
        assert_eq!(inv.expires_at - inv.created_at, TimeDelta::days(14));
        assert_eq!(inv.email.as_str(), "Anna@x.io");
        assert_eq!(inv.invited_by.canonical(), actor().canonical());
        assert_eq!(inv.node, TenancyNodeRef::Organization(f.org.clone()));
        assert_eq!(f.invites.all(), vec![inv.clone()]);
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.action, "CreateInvitation");
        assert_eq!(e.outcome, AuditOutcome::Committed);
        assert_eq!(e.resource_prn, Some(f.org.canonical()));
        assert_eq!(e.detail, serde_json::json!({"invitation_id": inv.id, "email": "Anna@x.io", "role_key": "org_admin"}));
        assert_eq!(f.uow.commits(), 1);
    }

    #[tokio::test]
    async fn create_takes_the_locks_in_the_documented_order() {
        let f = fixture();
        f.allow_org();
        f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        assert_eq!(f.invites.calls(), vec!["lock_email_in", "user_has_email_in", "lock_node_in", "delete_dead_in", "purge_in", "insert_in"]);
    }

    /// The wait for the lock lasts past the expiry of the old row. The clock is read after the locks.
    #[tokio::test]
    async fn an_invite_that_expires_during_the_lock_wait_is_replaced() {
        let f = fixture();
        f.allow_org();
        let old = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now() - TimeDelta::days(14) + TimeDelta::minutes(1), None);
        f.invites.seed(old.clone());
        let later = now() + TimeDelta::minutes(5);
        f.invites.advance_clock_at_lock(f.clock.clone(), later);
        let view = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        assert_eq!(view.invitation.created_at, later);
        assert_eq!(f.invites.all(), vec![view.invitation]);
    }

    #[tokio::test]
    async fn an_existing_user_is_refused_and_audited() {
        let f = fixture();
        f.allow_org();
        f.invites.seed_user_email("anna@x.io");
        let err = f.svc.create(&actor(), &f.org_prn(), "ANNA@x.io", "org_member").await.unwrap_err();
        assert_eq!(err, TenancyError::UserAlreadyExists);
        assert!(f.invites.all().is_empty());
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].outcome, AuditOutcome::Denied);
        assert_eq!(entries[0].action, "CreateInvitation");
        assert_eq!(entries[0].detail, serde_json::json!({"email": "ANNA@x.io", "role_key": "org_member"}));
        assert_eq!(f.invites.calls(), vec!["lock_email_in", "user_has_email_in"]);
    }

    #[tokio::test]
    async fn a_failed_refusal_audit_is_store_unavailable() {
        let f = fixture_with(true, Some(Arc::new(FailingRecord)));
        f.allow_org();
        f.invites.seed_user_email("anna@x.io");
        let err = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap_err();
        assert_eq!(err, TenancyError::AuditStoreUnavailable);
    }

    #[tokio::test]
    async fn an_archived_node_is_forbidden() {
        let f = fixture();
        f.allow_org();
        f.store.orgs.lock().unwrap().get_mut(&f.org.uuid()).unwrap().status = NodeStatus::Archived;
        let err = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
        assert!(f.invites.all().is_empty());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn a_live_invite_is_a_conflict() {
        let f = fixture();
        f.allow_org();
        let live = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now() - TimeDelta::days(1), None);
        f.invites.seed(live.clone());
        let err = f.svc.create(&actor(), &f.org_prn(), "ANNA@x.io", "org_admin").await.unwrap_err();
        assert_eq!(err, TenancyError::InvitationAlreadyExists);
        assert_eq!(f.invites.all(), vec![live]);
        assert!(f.audit.0.lock().unwrap().is_empty());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn an_expired_or_failed_invite_is_replaced() {
        for (created_at, failure) in [(now() - TimeDelta::days(20), None), (now() - TimeDelta::days(1), Some(InvitationFailure::EmailNotVerified))] {
            let f = fixture();
            f.allow_org();
            let old = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), created_at, failure);
            f.invites.seed(old.clone());
            let view = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_admin").await.unwrap();
            assert_ne!(view.invitation.id, old.id);
            assert_eq!(view.invitation.failure, None);
            assert_eq!(f.invites.all(), vec![view.invitation]);
        }
    }

    #[tokio::test]
    async fn cancel_deletes_and_audits() {
        let f = fixture();
        f.authz.allow(Action::DetachMembership, f.org.prn());
        let row = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now(), None);
        f.invites.seed(row.clone());
        f.svc.cancel(&actor(), row.id).await.unwrap();
        assert!(f.invites.all().is_empty());
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, "CancelInvitation");
        assert_eq!(entries[0].outcome, AuditOutcome::Committed);
        assert_eq!(entries[0].resource_prn, Some(f.org.canonical()));
        assert_eq!(entries[0].detail, serde_json::json!({"invitation_id": row.id, "email": "anna@x.io", "role_key": "org_member"}));
        assert_eq!(f.uow.commits(), 1);
    }

    #[tokio::test]
    async fn an_unknown_invite_is_not_found() {
        let f = fixture();
        assert_eq!(f.svc.cancel(&actor(), Uuid::from_u128(5)).await.unwrap_err(), TenancyError::NotFound);
    }

    #[tokio::test]
    async fn a_cancel_that_removes_no_row_is_not_found() {
        let f = fixture();
        f.authz.allow(Action::DetachMembership, f.org.prn());
        let row = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now(), None);
        f.invites.seed(row.clone());
        f.invites.lose_next_delete();
        assert_eq!(f.svc.cancel(&actor(), row.id).await.unwrap_err(), TenancyError::NotFound);
        assert!(f.audit.0.lock().unwrap().is_empty());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn cancel_needs_detach_and_list_needs_list_memberships() {
        let f = fixture();
        let row = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now(), None);
        f.invites.seed(row.clone());
        // Attach and grant rights do not open cancel or list.
        f.allow_org();
        assert_eq!(f.svc.cancel(&actor(), row.id).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(f.svc.list(&actor(), &f.org_prn(), Page::new(None, None).unwrap()).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(f.invites.all(), vec![row]);
        f.authz.allow(Action::ListMemberships, f.org.prn());
        assert_eq!(f.svc.list(&actor(), &f.org_prn(), Page::new(None, None).unwrap()).await.unwrap().len(), 1);
        let checks = f.authz.checks();
        assert!(checks.contains(&(Action::DetachMembership, f.org.canonical())));
        assert!(checks.contains(&(Action::ListMemberships, f.org.canonical())));
    }
}
