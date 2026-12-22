// SPDX-License-Identifier: Apache-2.0

//! `InvitationService` (SMA-930, SMA-974): an admin invites a person by email. IAM sends no email
//! and makes no account in the identity provider. Each invite has a link. The admin gives the
//! link to the person, and the person accepts the invite with it.
//!
//! **This service authorizes, not the adapter.** The checks do not depend on `enforce_tenancy`.
//! No permission check runs inside a transaction: a check reads through the connection pool, and
//! a request that holds one connection and waits for a second can block all of IAM. A permission
//! is checked on the STORED node (`TenancyNodes::resolve_and_authorize`), not on the PRN that the
//! caller typed.
//!
//! `create` does its steps in this order (930 section 7.1):
//!
//! 1. `AttachMembership` on the stored node.
//! 2. The role must be the admin or member role of the level (`UnknownRole`, `InvalidScope`).
//!    Then `GrantRole` for it at the node (`grant_rights`).
//! 5. Parse the email.
//!
//! Then one transaction: `lock_node_in`, `delete_dead_in`, `purge_in`, `insert_in` with a new
//! link, the audit record, commit. `delete_dead_in` runs BEFORE `purge_in`: in the other order two
//! creates can deadlock (see `InvitationStore`). A create answers the same for an email that has
//! an account: the person accepts the invite when they sign in.
//!
//! `renew` finds the invite, checks steps 1 and 2 for its stored node and role, then writes a new
//! link and a new expiry in one transaction. The old token finds nothing after that. Renew records
//! the admin who renews as the inviter (`invited_by`), so the accept check of the inviter (step 5
//! there) runs for that admin.
//!
//! The audit `detail` holds the email, which is personal data. It never holds a token or a hash.
//! No log line and no error text of this service holds the email.

use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::invitation_links::LinkIssuer;
use crate::application::pagination::Page;
use crate::application::roles::grant_rights;
use crate::application::tenancy_nodes::{TenancyNodes, node_prn};
use crate::application::user_identities::parse_email;
use chrono::{DateTime, TimeDelta, Utc};
use paigasus_iam_core::authz::roles as authz_roles;
use paigasus_iam_core::{
    Action, AuditEntry, AuditLog, AuditOutcome, Clock, Email, GrantScope, INVITATION_TTL_DAYS, IdGenerator, Invitation, InvitationLink, InvitationStore, LinkToken, NodeStatus, PrincipalId,
    TenancyNodeRef, UnitOfWork,
};
use paigasus_kernel::Prn;
use std::sync::Arc;
use uuid::Uuid;

/// The audit action name of a create. A wire string only: the permission checks are the existing actions.
pub const CREATE_AUDIT_ACTION: &str = "CreateInvitation";

/// The audit action name of a cancel. A wire string only: the permission check is `DetachMembership`.
pub const CANCEL_AUDIT_ACTION: &str = "CancelInvitation";

/// The audit action name of a renew. A wire string only: the permission checks are those of a create.
pub const RENEW_AUDIT_ACTION: &str = "RenewInvitationLink";

/// The longest email that IAM accepts, in bytes.
const MAX_EMAIL_BYTES: usize = 320;

/// An invitation and the token of its new link. The token is shown once: the store holds its hash only.
#[derive(Debug)]
pub struct IssuedLink {
    pub invitation: Invitation,
    pub token: LinkToken,
}

/// The ports `InvitationService` uses.
pub struct InvitationDeps {
    pub authorize: Authorize,
    pub nodes: TenancyNodes,
    pub invitations: Arc<dyn InvitationStore>,
    pub uow: Arc<dyn UnitOfWork>,
    pub audit: Arc<dyn AuditLog>,
    pub ids: Arc<dyn IdGenerator>,
    pub clock: Arc<dyn Clock>,
    pub links: LinkIssuer,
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
    links: LinkIssuer,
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

/// The rights that a person needs to invite into `node` with `role_key` (930 section 7.1, steps 1
/// and 2): attach at the node, and the rights to give the role there ([`grant_rights`]). `create`
/// and `renew` check this for the caller. `node` must be the STORED node.
pub(crate) fn required_rights(node: &TenancyNodeRef, role_key: &str) -> Vec<(Action, Prn)> {
    let mut rights = vec![(Action::AttachMembership, node_prn(node).clone())];
    rights.extend(grant_rights(role_key, &GrantScope::Node(node.clone())));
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
            links: deps.links,
        }
    }

    /// The time of this service. The adapters compute the wire state of one response with one value.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Steps 1 and 2 of `create` (module docs). `audit_action` names the call in the denial audit.
    /// Returns the STORED node.
    async fn authorize_invite(&self, actor: &Prn, claimed: &TenancyNodeRef, role_key: &str, audit_action: &'static str) -> Result<TenancyNodeRef, TenancyError> {
        let stored = self.nodes.resolve_and_authorize(&self.authorize, actor, Action::AttachMembership, claimed, audit_action).await?;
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

    fn audit_entry(&self, actor: &Prn, action: &str, node: &TenancyNodeRef, invitation: &Invitation) -> AuditEntry {
        AuditEntry {
            id: self.ids.new_audit_id(),
            occurred_at: self.clock.now(),
            actor_prn: Some(actor.canonical()),
            action: action.to_string(),
            resource_prn: Some(node.canonical()),
            outcome: AuditOutcome::Committed,
            determining_policies: Vec::new(),
            detail: serde_json::json!({ "invitation_id": invitation.id, "email": invitation.email.as_str(), "role_key": invitation.role_key }),
            correlation_id: Some(self.ids.new_correlation_id()),
        }
    }

    /// Creates an invite with a link. Module docs give the order of the steps.
    pub async fn create(&self, actor: &Prn, node_prn: &str, email: &str, role_key: &str) -> Result<IssuedLink, TenancyError> {
        let claimed = parse_node(node_prn)?;
        let stored = self.authorize_invite(actor, &claimed, role_key, CREATE_AUDIT_ACTION).await?;
        let email = parse_invite_email(email)?;
        let key = email.match_key();

        let tx = self.uow.begin().await?;
        match self.invitations.lock_node_in(&*tx, &stored).await? {
            None => return Err(TenancyError::NotFound),
            Some(NodeStatus::Archived) => return Err(TenancyError::Forbidden),
            Some(NodeStatus::Active) => {}
        }
        // The clock is read after the lock is held. A wait for a lock can cross the expiry of an old invite.
        let now = self.clock.now();
        self.invitations.delete_dead_in(&*tx, &key, &stored, now).await?;
        self.invitations.purge_in(&*tx, now).await?;
        let (token, hash) = self.links.issue();
        let invitation = Invitation {
            // There is no invitation id generator. A membership id is a bare UUIDv7 too.
            id: self.ids.new_membership_id(),
            email,
            node: stored.clone(),
            role_key: role_key.to_string(),
            invited_by: PrincipalId::from_prn(actor.clone()),
            created_at: now,
            expires_at: now + TimeDelta::days(INVITATION_TTL_DAYS),
            link: Some(InvitationLink { hash, created_at: now }),
        };
        // On `Conflict(InvitationExists)` the transaction is aborted. `?` drops it: a rollback.
        self.invitations.insert_in(&*tx, &invitation).await?;
        let entry = self.audit_entry(actor, CREATE_AUDIT_ACTION, &stored, &invitation);
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        Ok(IssuedLink { invitation, token })
    }

    /// Gives an invite a new link and a new expiry. The caller needs the rights of a create for
    /// the stored node and role of the invite. The caller becomes the inviter of the invite. When the update finds no row, another admin was
    /// faster: `NotFound`, and no audit record.
    pub async fn renew(&self, actor: &Prn, id: Uuid) -> Result<IssuedLink, TenancyError> {
        let found = self.invitations.find(id).await?.ok_or(TenancyError::NotFound)?;
        let stored = self.authorize_invite(actor, &found.node, &found.role_key, RENEW_AUDIT_ACTION).await?;
        let tx = self.uow.begin().await?;
        let now = self.clock.now();
        let (token, hash) = self.links.issue();
        let link = InvitationLink { hash, created_at: now };
        let expires_at = now + TimeDelta::days(INVITATION_TTL_DAYS);
        let invited_by = PrincipalId::from_prn(actor.clone());
        if !self.invitations.set_link_in(&*tx, id, &link, expires_at, &invited_by).await? {
            return Err(TenancyError::NotFound);
        }
        let invitation = Invitation {
            link: Some(link),
            expires_at,
            invited_by,
            ..found
        };
        let entry = self.audit_entry(actor, RENEW_AUDIT_ACTION, &stored, &invitation);
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        Ok(IssuedLink { invitation, token })
    }

    /// Lists the invites of exactly this node, in every state. Needs `ListMemberships` on the stored node.
    pub async fn list(&self, actor: &Prn, node_prn: &str, page: Page) -> Result<Vec<Invitation>, TenancyError> {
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
        let entry = self.audit_entry(actor, CANCEL_AUDIT_ACTION, &stored, &invitation);
        self.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::fakes::{
        FakeAuditLog, FakeAuthorizer, FakeSecretHasher, FakeUnitOfWork, FixedClock, InMemoryInvitations, SeqIds, SeqKeyEntropy, TenancyStore, seed_org, seed_project, seed_team, tenancy_nodes,
    };
    use chrono::TimeZone;
    use paigasus_iam_core::{InvitationLink, InvitationState, NodeStatus, OrganizationId, ProjectId, TeamId};

    fn actor() -> Prn {
        Prn::build("iam", "", None, "principal", Uuid::from_u128(1)).unwrap()
    }

    fn now() -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000, 0).unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    struct Fixture {
        svc: InvitationService,
        authz: FakeAuthorizer,
        store: TenancyStore,
        invites: InMemoryInvitations,
        audit: FakeAuditLog,
        uow: FakeUnitOfWork,
        clock: FixedClock,
        issuer: LinkIssuer,
        org: OrganizationId,
        team: TeamId,
        project: ProjectId,
    }

    fn fixture() -> Fixture {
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
        let issuer = LinkIssuer::new(Arc::new(SeqKeyEntropy::default()), Arc::new(FakeSecretHasher));
        let svc = InvitationService::new(InvitationDeps {
            authorize: Authorize::new(Arc::new(authz.clone())),
            nodes: tenancy_nodes(&store),
            invitations: Arc::new(invites.clone()),
            uow: Arc::new(uow.clone()),
            audit: Arc::new(audit.clone()),
            ids: Arc::new(SeqIds::default()),
            clock: Arc::new(clock.clone()),
            links: issuer.clone(),
        });
        Fixture {
            svc,
            authz,
            store,
            invites,
            audit,
            uow,
            clock,
            issuer,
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
        }

        fn org_prn(&self) -> String {
            self.org.canonical()
        }

        fn team_prn(&self) -> String {
            self.team.canonical()
        }

        fn row(&self, email: &str, node: TenancyNodeRef, created_at: DateTime<Utc>) -> Invitation {
            Invitation {
                id: Uuid::from_u128(900),
                email: Email::parse(email).unwrap(),
                node,
                role_key: "org_member".to_string(),
                invited_by: PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(7)).unwrap()),
                created_at,
                expires_at: created_at + TimeDelta::days(INVITATION_TTL_DAYS),
                link: None,
            }
        }

        /// A row of the organization with a link that `LinkToken::from_secret([n; 32])` makes.
        fn linked_row(&self, created_at: DateTime<Utc>) -> (Invitation, LinkToken) {
            let token = LinkToken::from_secret([9; 32]);
            let mut row = self.row("anna@x.io", TenancyNodeRef::Organization(self.org.clone()), created_at);
            row.link = Some(InvitationLink {
                hash: self.issuer.hash(&token),
                created_at,
            });
            (row, token)
        }
    }

    #[tokio::test]
    async fn create_checks_attach_then_grant() {
        let f = fixture();
        f.allow_org();
        f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        assert_eq!(f.authz.checks(), vec![(Action::AttachMembership, f.org.canonical()), (Action::GrantRole, f.org.canonical())]);
    }

    #[tokio::test]
    async fn a_team_admin_can_invite_into_a_team() {
        let f = fixture();
        f.allow_team();
        f.svc.create(&actor(), &f.team_prn(), "anna@x.io", "team_member").await.unwrap();
        // No right at the organization is needed or checked.
        assert_eq!(f.authz.checks(), vec![(Action::AttachMembership, f.team.canonical()), (Action::GrantRole, f.team.canonical())]);
        assert_eq!(f.invites.all().len(), 1);
    }

    #[tokio::test]
    async fn a_project_invite_checks_the_project_only() {
        let f = fixture();
        f.authz.allow(Action::AttachMembership, f.project.prn());
        f.authz.allow(Action::GrantRole, f.project.prn());
        f.svc.create(&actor(), &f.project.canonical(), "anna@x.io", "project_admin").await.unwrap();
        assert_eq!(f.authz.checks(), vec![(Action::AttachMembership, f.project.canonical()), (Action::GrantRole, f.project.canonical())]);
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

    /// A denied caller learns nothing about the role or the email that it sent.
    #[tokio::test]
    async fn a_denied_caller_with_a_bad_role_and_a_bad_email_is_forbidden() {
        let f = fixture();
        let err = f.svc.create(&actor(), &f.org_prn(), "bad", "nope").await.unwrap_err();
        assert_eq!(err, TenancyError::Forbidden);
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
    async fn create_stores_fourteen_days_a_link_and_one_audit_record() {
        let f = fixture();
        f.allow_org();
        let issued = f.svc.create(&actor(), &f.org_prn(), "Anna@x.io", "org_admin").await.unwrap();
        let inv = &issued.invitation;
        assert_eq!(inv.created_at, now());
        assert_eq!(inv.expires_at - inv.created_at, TimeDelta::days(14));
        assert_eq!(inv.email.as_str(), "Anna@x.io");
        assert_eq!(inv.invited_by.canonical(), actor().canonical());
        assert_eq!(inv.node, TenancyNodeRef::Organization(f.org.clone()));
        assert_eq!(inv.link.as_ref().map(|l| l.created_at), Some(now()));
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
    async fn create_answers_the_same_for_a_known_email() {
        // There is no user lookup in a create: a person who has an account gets an invite too.
        let f = fixture();
        f.allow_org();
        let issued = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        assert_eq!(issued.invitation.email.as_str(), "anna@x.io");
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].outcome, AuditOutcome::Committed);
    }

    #[tokio::test]
    async fn create_returns_a_token_that_finds_the_row() {
        let f = fixture();
        f.allow_org();
        let issued = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        let found = f.invites.find_by_link_hash(&f.issuer.hash(&issued.token)).await.unwrap();
        assert_eq!(found, Some(issued.invitation));
    }

    #[tokio::test]
    async fn create_takes_the_locks_in_the_documented_order() {
        let f = fixture();
        f.allow_org();
        f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        assert_eq!(f.invites.calls(), vec!["lock_node_in", "delete_dead_in", "purge_in", "insert_in"]);
    }

    /// The wait for the lock lasts past the expiry of the old row. The clock is read after the lock.
    #[tokio::test]
    async fn an_invite_that_expires_during_the_lock_wait_is_replaced() {
        let f = fixture();
        f.allow_org();
        let old = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now() - TimeDelta::days(14) + TimeDelta::minutes(1));
        f.invites.seed(old.clone());
        let later = now() + TimeDelta::minutes(5);
        f.invites.advance_clock_at_lock(f.clock.clone(), later);
        let issued = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        assert_eq!(issued.invitation.created_at, later);
        assert_eq!(f.invites.all(), vec![issued.invitation]);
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
        let live = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now() - TimeDelta::days(1));
        f.invites.seed(live.clone());
        let err = f.svc.create(&actor(), &f.org_prn(), "ANNA@x.io", "org_admin").await.unwrap_err();
        assert_eq!(err, TenancyError::InvitationAlreadyExists);
        assert_eq!(f.invites.all(), vec![live]);
        assert!(f.audit.0.lock().unwrap().is_empty());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn an_expired_invite_is_replaced() {
        let f = fixture();
        f.allow_org();
        let old = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now() - TimeDelta::days(20));
        f.invites.seed(old.clone());
        let issued = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_admin").await.unwrap();
        assert_ne!(issued.invitation.id, old.id);
        assert_eq!(f.invites.all(), vec![issued.invitation]);
    }

    #[tokio::test]
    async fn renew_writes_a_new_hash_and_fourteen_days() {
        let f = fixture();
        f.allow_org();
        let (row, old_token) = f.linked_row(now() - TimeDelta::days(3));
        f.invites.seed(row.clone());
        let issued = f.svc.renew(&actor(), row.id).await.unwrap();
        // The old token finds nothing. The new one finds the row.
        assert_eq!(f.invites.find_by_link_hash(&f.issuer.hash(&old_token)).await.unwrap(), None);
        assert_eq!(f.invites.find_by_link_hash(&f.issuer.hash(&issued.token)).await.unwrap(), Some(issued.invitation.clone()));
        assert_eq!(issued.invitation.expires_at, now() + TimeDelta::days(14));
        assert_eq!(issued.invitation.link.as_ref().map(|l| l.created_at), Some(now()));
        assert_eq!(issued.invitation.created_at, row.created_at);
        assert_eq!(f.invites.all(), vec![issued.invitation]);
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, "RenewInvitationLink");
        assert_eq!(entries[0].action, RENEW_AUDIT_ACTION);
        assert_eq!(entries[0].outcome, AuditOutcome::Committed);
        assert_eq!(entries[0].resource_prn, Some(f.org.canonical()));
        assert_eq!(entries[0].detail, serde_json::json!({"invitation_id": row.id, "email": "anna@x.io", "role_key": "org_member"}));
        assert_eq!(f.uow.commits(), 1);
    }

    #[tokio::test]
    async fn renew_records_the_renewing_admin_as_the_inviter() {
        let f = fixture();
        f.allow_org();
        let (row, _) = f.linked_row(now() - TimeDelta::days(3));
        assert_ne!(row.invited_by.canonical(), actor().canonical());
        f.invites.seed(row.clone());
        let issued = f.svc.renew(&actor(), row.id).await.unwrap();
        assert_eq!(issued.invitation.invited_by.canonical(), actor().canonical());
        assert_eq!(f.invites.all()[0].invited_by.canonical(), actor().canonical());
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries[0].actor_prn, Some(actor().canonical()));
    }

    #[tokio::test]
    async fn renew_gives_a_0_7_0_row_its_first_link() {
        let f = fixture();
        f.allow_org();
        let row = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now() - TimeDelta::days(1));
        assert!(row.link.is_none());
        f.invites.seed(row.clone());
        let issued = f.svc.renew(&actor(), row.id).await.unwrap();
        assert!(issued.invitation.link.is_some());
        assert!(f.invites.all()[0].link.is_some());
    }

    #[tokio::test]
    async fn renew_makes_an_expired_invite_pending() {
        let f = fixture();
        f.allow_org();
        let (row, _) = f.linked_row(now() - TimeDelta::days(20));
        assert_eq!(row.state(now()), InvitationState::Expired);
        f.invites.seed(row.clone());
        let issued = f.svc.renew(&actor(), row.id).await.unwrap();
        assert_eq!(issued.invitation.state(now()), InvitationState::Pending);
        assert_eq!(f.invites.all()[0].state(now()), InvitationState::Pending);
    }

    #[tokio::test]
    async fn renew_needs_the_create_rights() {
        let f = fixture();
        f.authz.allow(Action::AttachMembership, f.org.prn());
        let (row, _) = f.linked_row(now() - TimeDelta::days(1));
        f.invites.seed(row.clone());
        assert_eq!(f.svc.renew(&actor(), row.id).await.unwrap_err(), TenancyError::Forbidden);
        assert_eq!(f.invites.all(), vec![row]);
        assert!(f.audit.0.lock().unwrap().is_empty());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn an_unknown_invite_cannot_be_renewed() {
        let f = fixture();
        assert_eq!(f.svc.renew(&actor(), Uuid::from_u128(5)).await.unwrap_err(), TenancyError::NotFound);
    }

    #[tokio::test]
    async fn a_renew_that_finds_no_row_is_not_found() {
        let f = fixture();
        f.allow_org();
        let (row, _) = f.linked_row(now() - TimeDelta::days(1));
        f.invites.seed(row.clone());
        f.invites.lose_next_set_link();
        assert_eq!(f.svc.renew(&actor(), row.id).await.unwrap_err(), TenancyError::NotFound);
        assert!(f.audit.0.lock().unwrap().is_empty());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn the_audit_records_hold_no_token_and_no_hash() {
        let f = fixture();
        f.allow_org();
        f.authz.allow(Action::DetachMembership, f.org.prn());
        let created = f.svc.create(&actor(), &f.org_prn(), "anna@x.io", "org_member").await.unwrap();
        let renewed = f.svc.renew(&actor(), created.invitation.id).await.unwrap();
        f.svc.cancel(&actor(), created.invitation.id).await.unwrap();
        let entries = f.audit.0.lock().unwrap();
        assert_eq!(entries.len(), 3);
        let actions: Vec<_> = entries.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(actions, ["CreateInvitation", "RenewInvitationLink", "CancelInvitation"]);
        for issued in [&created, &renewed] {
            let secrets = [
                issued.token.as_str().to_string(),
                hex(f.issuer.hash(&issued.token).as_bytes()),
                String::from_utf8_lossy(f.issuer.hash(&issued.token).as_bytes()).into_owned(),
            ];
            for e in entries.iter() {
                let text = format!("{e:?}");
                for secret in &secrets {
                    assert!(!text.contains(secret.as_str()), "{} holds a secret", e.action);
                }
            }
        }
    }

    #[tokio::test]
    async fn cancel_deletes_and_audits() {
        let f = fixture();
        f.authz.allow(Action::DetachMembership, f.org.prn());
        let row = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now());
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
        let row = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now());
        f.invites.seed(row.clone());
        f.invites.lose_next_delete();
        assert_eq!(f.svc.cancel(&actor(), row.id).await.unwrap_err(), TenancyError::NotFound);
        assert!(f.audit.0.lock().unwrap().is_empty());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn cancel_needs_detach_and_list_needs_list_memberships() {
        let f = fixture();
        let row = f.row("anna@x.io", TenancyNodeRef::Organization(f.org.clone()), now());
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
