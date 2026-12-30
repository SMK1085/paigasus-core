// SPDX-License-Identifier: Apache-2.0

//! `InvitationAcceptService` (SMA-974): the preview and the accept of an invite link. The accept
//! decides who gets access, so the order of its checks is part of the contract (spec 8.3, 8.4).
//!
//! Only a human user with an OIDC token may call. A service account or an API key gets
//! `Forbidden`, and nothing is written. The token of the link is the permission to see the
//! preview. No permission check runs inside a transaction: a check reads through the connection
//! pool, and a request that holds one connection and waits for a second can block all of IAM.
//!
//! `accept` runs these steps. Each refusal of steps 2 to 6 writes one `Denied` audit record in its
//! own transaction and leaves the invite as it is. So the person can try again with the right
//! account.
//!
//! 0. The caller, the token text and the row. An unknown, malformed, used, cancelled or replaced
//!    token is `InvitationInvalid`, and an expired row is `InvitationExpired`. Neither writes a
//!    record, because there is no invite to point to.
//! 2. The email of the token (or the stored email of the user, when the token has no `email`
//!    claim) must equal the email of the invite in ASCII lower case.
//! 3. The IdP must not say that the email is not verified. `Verified` and `Unknown` pass.
//! 4. The node and its parents must not be archived. This read takes no lock.
//! 5. The inviter must exist, be active, and still hold the rights of a create
//!    ([`required_rights`]), decided with `decide_unaudited`.
//! 6. For a team or a project invite, the person must be a member of the org, or the inviter must
//!    hold `AttachMembership` at the org.
//!
//! Then one transaction: `lock_in` (FOR UPDATE), the compare of the link hash, the expiry on the
//! time after the lock, `lock_node_in`, the writes, the delete, the audit records, the commit.
//! After the commit the policy generation is bumped and awaited, so that the next request of the
//! person sees the role. A refusal that the transaction finds (an archived node) drops the
//! transaction and writes its `Denied` record in a new one (D9).
//!
//! The records of the writes name the person as the actor. No log line and no record holds the
//! token, its hash or an email.

use crate::application::authorize::Authorize;
use crate::application::error::TenancyError;
use crate::application::invitation_links::LinkIssuer;
use crate::application::invitations::required_rights;
use crate::application::memberships::attach_records;
use crate::application::roles::grant_records;
use crate::application::tenancy_nodes::{TenancyNodes, node_prn};
use chrono::{DateTime, Utc};
use paigasus_iam_core::{
    AccessRequest, Action, AuditEntry, AuditLog, AuditOutcome, AuthnPrincipal, Clock, Credential, DomainEvent, Effect, Email, EmailVerification, GrantScope, IdGenerator, Invitation, InvitationState,
    InvitationStore, LinkToken, Membership, MembershipRepository, NodeStatus, OrganizationId, Outbox, PolicyGenBumper, PrincipalId, PrincipalKind, PrincipalRepository, PrincipalStatus,
    RequestContext, RoleGrant, RoleGrantStore, ServiceAccountRepository, Stamp, TenancyNodeRef, TokenEmail, Transaction, UnitOfWork,
};
use paigasus_kernel::Prn;
use std::sync::Arc;
use uuid::Uuid;

/// The audit action name of an accept. A wire string only: no permission is checked by this name.
pub const ACCEPT_AUDIT_ACTION: &str = "AcceptInvitation";

/// The `source` of the audit records that an accept writes for the membership and the role.
const AUDIT_SOURCE: &str = "invitation";

/// The ports `InvitationAcceptService` uses.
#[derive(Clone)]
pub struct InvitationAcceptDeps {
    pub authorize: Authorize,
    pub nodes: TenancyNodes,
    pub invitations: Arc<dyn InvitationStore>,
    pub principals: Arc<dyn PrincipalRepository>,
    pub service_accounts: Arc<dyn ServiceAccountRepository>,
    pub memberships: Arc<dyn MembershipRepository>,
    pub grants: Arc<dyn RoleGrantStore>,
    pub links: LinkIssuer,
    pub uow: Arc<dyn UnitOfWork>,
    pub outbox: Arc<dyn Outbox>,
    pub audit: Arc<dyn AuditLog>,
    pub gen_bumper: Arc<dyn PolicyGenBumper>,
    pub ids: Arc<dyn IdGenerator>,
    pub clock: Arc<dyn Clock>,
}

/// What the page shows before the person accepts.
#[derive(Debug, Clone, PartialEq)]
pub struct InvitationPreview {
    pub node: TenancyNodeRef,
    pub node_name: String,
    /// The name of the parent org of a team or a project. `None` for an org.
    pub org_name: Option<String>,
    pub role_key: String,
    /// The display name of the inviter. `None` when the inviter is gone.
    pub inviter_name: Option<String>,
    pub email: Email,
    pub expires_at: DateTime<Utc>,
    /// Whether the email of the caller equals the email of the invite in ASCII lower case.
    pub email_matches: bool,
}

#[derive(Clone)]
pub struct InvitationAcceptService {
    deps: InvitationAcceptDeps,
}

/// The organization of a team or a project node. `None` for an organization.
fn parent_org(node: &TenancyNodeRef) -> Option<TenancyNodeRef> {
    match node {
        TenancyNodeRef::Organization(_) => None,
        TenancyNodeRef::Team(id) => Some(TenancyNodeRef::Organization(OrganizationId::from_uuid(id.org_uuid()))),
        TenancyNodeRef::Project(id) => Some(TenancyNodeRef::Organization(OrganizationId::from_uuid(id.org_uuid()))),
    }
}

/// The person and the email claim of a caller that may preview or accept. Only a user with an
/// OIDC token may.
fn human(caller: &AuthnPrincipal) -> Result<(&PrincipalId, &TokenEmail), TenancyError> {
    if caller.kind != PrincipalKind::User {
        return Err(TenancyError::Forbidden);
    }
    match &caller.credential {
        Credential::Oidc { email, .. } => Ok((&caller.principal_id, email)),
        Credential::ApiKey { .. } => Err(TenancyError::Forbidden),
    }
}

impl InvitationAcceptService {
    #[must_use]
    pub fn new(deps: InvitationAcceptDeps) -> Self {
        InvitationAcceptService { deps }
    }

    /// Step 0: the live row of the token. No write, no record.
    async fn find_row(&self, token: &str) -> Result<Invitation, TenancyError> {
        let token = LinkToken::parse(token).ok_or(TenancyError::InvitationInvalid)?;
        let hash = self.deps.links.hash(&token);
        let row = self.deps.invitations.find_by_link_hash(&hash).await?.ok_or(TenancyError::InvitationInvalid)?;
        if row.state(self.deps.clock.now()) == InvitationState::Expired {
            return Err(TenancyError::InvitationExpired);
        }
        Ok(row)
    }

    /// The email that the caller proves: the claim of the token in ASCII lower case, else the
    /// stored email of the user. Empty when neither exists, and no invite has an empty key.
    async fn email_key(&self, person: &PrincipalId, claim: &TokenEmail) -> Result<String, TenancyError> {
        if let Some(email) = &claim.email {
            return Ok(email.to_ascii_lowercase());
        }
        Ok(self.deps.principals.find_user(person).await?.map(|(_, user)| user.email.match_key()).unwrap_or_default())
    }

    /// The name and the effective status of a node. `None` when the node is gone. No lock.
    async fn node_view(&self, node: &TenancyNodeRef) -> Result<Option<(String, NodeStatus)>, TenancyError> {
        let nodes = &self.deps.nodes;
        Ok(match node {
            TenancyNodeRef::Organization(id) => nodes.orgs.find(id.uuid()).await?.map(|v| (v.node.name, v.effective_status)),
            TenancyNodeRef::Team(id) => nodes.teams.find(id.uuid()).await?.map(|v| (v.node.name, v.effective_status)),
            TenancyNodeRef::Project(id) => nodes.projects.find(id.uuid()).await?.map(|v| (v.node.name, v.effective_status)),
        })
    }

    /// The display name of the inviter: a user's display name, or the name of a service account.
    async fn inviter_name(&self, inviter: &PrincipalId) -> Result<Option<String>, TenancyError> {
        let Some(principal) = self.deps.principals.find_principal(inviter).await? else {
            return Ok(None);
        };
        Ok(match principal.kind {
            PrincipalKind::User => self.deps.principals.find_user(inviter).await?.map(|(_, user)| user.display_name),
            PrincipalKind::ServiceAccount => self.deps.service_accounts.find(inviter).await?.map(|record| record.account.name),
        })
    }

    /// What the token shows. The token is the permission, so the call needs no right on the node.
    /// A read writes no audit record.
    pub async fn preview(&self, caller: &AuthnPrincipal, token: &str) -> Result<InvitationPreview, TenancyError> {
        let (person, claim) = human(caller)?;
        let row = self.find_row(token).await?;
        let key = self.email_key(person, claim).await?;
        // A node that is gone takes its invites with it, so a row without a node is a lost race.
        let (node_name, _) = self.node_view(&row.node).await?.ok_or(TenancyError::InvitationInvalid)?;
        let org_name = match parent_org(&row.node) {
            Some(org) => Some(self.node_view(&org).await?.ok_or(TenancyError::InvitationInvalid)?.0),
            None => None,
        };
        Ok(InvitationPreview {
            node_name,
            org_name,
            role_key: row.role_key.clone(),
            inviter_name: self.inviter_name(&row.invited_by).await?,
            email_matches: key == row.email.match_key(),
            expires_at: row.expires_at,
            email: row.email,
            node: row.node,
        })
    }

    /// Whether `inviter` holds `action` at `resource`. Unaudited: the inviter does nothing now,
    /// so a denial is not an attempt of the inviter.
    async fn inviter_may(&self, inviter: &PrincipalId, action: Action, resource: &Prn) -> Result<bool, TenancyError> {
        let request = AccessRequest {
            principal: inviter.prn().clone(),
            action,
            resource: resource.clone(),
            context: RequestContext::empty(),
        };
        Ok(self.deps.authorize.decide_unaudited(&request).await?.effect == Effect::Allow)
    }

    /// Step 5: the inviter exists, is active, and holds every right of a create.
    async fn inviter_permitted(&self, row: &Invitation) -> Result<bool, TenancyError> {
        let inviter = self.deps.principals.find_principal(&row.invited_by).await?;
        if inviter.is_none_or(|inviter| inviter.status != PrincipalStatus::Active) {
            return Ok(false);
        }
        for (action, resource) in required_rights(&row.node, &row.role_key) {
            if !self.inviter_may(&row.invited_by, action, &resource).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Writes the `Denied` record of a refusal in its own transaction, and answers `refusal`.
    /// When the write itself fails, the failure of the write is the answer: a backend error is a
    /// backend error, not a refusal.
    async fn deny(&self, person: &PrincipalId, row: &Invitation, refusal: TenancyError) -> TenancyError {
        match self.write_denied(person, row, refusal.code()).await {
            Ok(()) => refusal,
            Err(e) => e,
        }
    }

    async fn write_denied(&self, person: &PrincipalId, row: &Invitation, reason: &str) -> Result<(), TenancyError> {
        let tx = self.deps.uow.begin().await?;
        let entry = AuditEntry {
            id: self.deps.ids.new_audit_id(),
            occurred_at: self.deps.clock.now(),
            actor_prn: Some(person.canonical()),
            action: ACCEPT_AUDIT_ACTION.to_string(),
            resource_prn: Some(row.node.canonical()),
            outcome: AuditOutcome::Denied,
            determining_policies: Vec::new(),
            detail: serde_json::json!({
                "invitation_id": row.id,
                "invited_by": row.invited_by.canonical(),
                "role_key": row.role_key,
                "reason": reason,
            }),
            correlation_id: Some(self.deps.ids.new_correlation_id()),
        };
        self.deps.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Accepts the invite: the person gets the membership and the role. Module docs give the order.
    /// Returns the node of the invite.
    pub async fn accept(&self, caller: &AuthnPrincipal, token: &str) -> Result<TenancyNodeRef, TenancyError> {
        let (person, claim) = human(caller)?;
        let row = self.find_row(token).await?;

        // Step 2: the email.
        if self.email_key(person, claim).await? != row.email.match_key() {
            return Err(self.deny(person, &row, TenancyError::InvitationEmailMismatch).await);
        }
        // Step 3: the claim. `Verified` and `Unknown` pass (rule A).
        if claim.verification == EmailVerification::NotVerified {
            return Err(self.deny(person, &row, TenancyError::InvitationEmailNotVerified).await);
        }
        // Step 4: the node, without a lock. The transaction checks again.
        if !matches!(self.node_view(&row.node).await?, Some((_, NodeStatus::Active))) {
            return Err(self.deny(person, &row, TenancyError::InvitationNodeArchived).await);
        }
        // Step 5: the inviter.
        if !self.inviter_permitted(&row).await? {
            return Err(self.deny(person, &row, TenancyError::InvitationInviterNotPermitted).await);
        }
        // Step 6: the org of a team or a project invite.
        // `org_by_membership`: the step passed only because the person is a member. The
        // transaction checks that again, because it must not attach the org without a decision.
        let mut org_by_membership = false;
        if let Some(org) = parent_org(&row.node) {
            if self.deps.invitations.is_member(person, &org).await? {
                org_by_membership = true;
            } else if !self.inviter_may(&row.invited_by, Action::AttachMembership, node_prn(&org)).await? {
                return Err(self.deny(person, &row, TenancyError::InvitationOrgMembershipRequired).await);
            }
        }

        self.apply(person, &row, org_by_membership).await
    }

    /// The transaction of an accept.
    async fn apply(&self, person: &PrincipalId, row: &Invitation, org_by_membership: bool) -> Result<TenancyNodeRef, TenancyError> {
        let invitations = &self.deps.invitations;
        // Every early return drops the transaction, which is a rollback.
        let tx = self.deps.uow.begin().await?;
        let Some(locked) = invitations.lock_in(&*tx, row.id).await? else {
            return Err(TenancyError::InvitationInvalid);
        };
        if locked.link.as_ref().map(|link| &link.hash) != row.link.as_ref().map(|link| &link.hash) {
            return Err(TenancyError::InvitationInvalid);
        }
        // The clock is read after the lock is held. The wait for the lock can cross the expiry.
        let now = self.deps.clock.now();
        if locked.state(now) == InvitationState::Expired {
            return Err(TenancyError::InvitationExpired);
        }
        if !matches!(invitations.lock_node_in(&*tx, &row.node).await?, Some(NodeStatus::Active)) {
            drop(tx);
            return Err(self.deny(person, row, TenancyError::InvitationNodeArchived).await);
        }

        // Step 6 passed by membership only. If an admin detached the person since then, no one
        // decided the org attach: refuse (a data read, not a permission check).
        if org_by_membership
            && let Some(org) = parent_org(&row.node)
            && !invitations.is_member_in(&*tx, person, &org).await?
        {
            drop(tx);
            return Err(self.deny(person, row, TenancyError::InvitationOrgMembershipRequired).await);
        }

        let stamp = Stamp::new(now, person.clone());
        let corr = self.deps.ids.new_correlation_id();
        // A team or a project needs the org membership first. No org role comes with it.
        // A person who passed step 6 by membership already has it. The attach of the team or the
        // project locks that row and refuses when a concurrent detach removed it, so the accept
        // never restores a membership that an admin removed.
        if !org_by_membership && let Some(org) = parent_org(&row.node) {
            self.attach_missing(&*tx, person, row, &org, &stamp, corr).await?;
        }
        match self.attach_missing(&*tx, person, row, &row.node, &stamp, corr).await {
            Ok(()) => {}
            // A detach that commits between the check above and this attach: the attach refuses without the org
            // membership. It is the same refusal as above, so it writes the same `Denied` record.
            Err(TenancyError::MissingOrgMembership) => {
                drop(tx);
                return Err(self.deny(person, row, TenancyError::InvitationOrgMembershipRequired).await);
            }
            Err(error) => return Err(error),
        }
        self.grant_missing(&*tx, person, row, &stamp, corr).await?;
        // `lock_in` holds the row, so no cancel or renew can have taken it.
        if !invitations.delete_in(&*tx, row.id).await? {
            return Err(TenancyError::Internal);
        }
        let entry = AuditEntry {
            id: self.deps.ids.new_audit_id(),
            occurred_at: now,
            actor_prn: Some(person.canonical()),
            action: ACCEPT_AUDIT_ACTION.to_string(),
            resource_prn: Some(row.node.canonical()),
            outcome: AuditOutcome::Allowed,
            determining_policies: Vec::new(),
            detail: serde_json::json!({
                "invitation_id": row.id,
                "invited_by": row.invited_by.canonical(),
                "role_key": row.role_key,
            }),
            correlation_id: Some(corr),
        };
        self.deps.audit.record(&*tx, &entry).await?;
        tx.commit().await?;
        // Awaited, so that the next request of the person sees the role.
        self.deps.gen_bumper.bump().await;
        tracing::info!(invitation_id = %row.id, "an invitation was accepted");
        Ok(row.node.clone())
    }

    /// Attaches the membership unless the person has it. An existing membership is not an error.
    async fn attach_missing(&self, tx: &dyn Transaction, person: &PrincipalId, row: &Invitation, node: &TenancyNodeRef, stamp: &Stamp, corr: Uuid) -> Result<(), TenancyError> {
        if self.deps.invitations.is_member_in(tx, person, node).await? {
            return Ok(());
        }
        let membership = Membership::new(self.deps.ids.new_membership_id(), person.clone(), node.clone(), stamp);
        let record = self.deps.memberships.attach_in(tx, &membership, stamp).await?;
        let (event, entry) = attach_records(&*self.deps.ids, &record, stamp, corr);
        self.record(tx, row, &event, entry).await
    }

    /// Gives the role at the node unless the person has it. An existing role is not an error.
    async fn grant_missing(&self, tx: &dyn Transaction, person: &PrincipalId, row: &Invitation, stamp: &Stamp, corr: Uuid) -> Result<(), TenancyError> {
        if self.deps.invitations.has_grant_in(tx, person, &row.role_key, &row.node).await? {
            return Ok(());
        }
        let id = self.deps.ids.new_membership_id();
        let grant = RoleGrant {
            id,
            principal: person.clone(),
            role_key: row.role_key.clone(),
            scope: GrantScope::Node(row.node.clone()),
            linked_policy_id: format!("grant:{id}"),
            created_at: stamp.at,
        };
        self.deps.grants.grant_in(tx, &grant).await?;
        let (event, mut entry) = grant_records(&*self.deps.ids, &grant, stamp.by.prn(), corr);
        entry.detail["principal_prn"] = person.canonical().into();
        self.record(tx, row, &event, entry).await
    }

    /// Writes the event, and the audit entry with the invite in its detail.
    async fn record(&self, tx: &dyn Transaction, row: &Invitation, event: &DomainEvent, mut entry: AuditEntry) -> Result<(), TenancyError> {
        entry.detail["invitation_id"] = row.id.to_string().into();
        entry.detail["invited_by"] = row.invited_by.canonical().into();
        entry.detail["source"] = AUDIT_SOURCE.into();
        self.deps.outbox.enqueue(tx, event).await?;
        self.deps.audit.record(tx, &entry).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::fakes::{
        BumpSnapshotBumper, FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeSecretHasher, FakeUnitOfWork, FixedClock, InMemoryInvitations, InMemoryMemberships, InMemoryRoleGrants,
        InMemoryServiceAccounts, InMemoryTenancyPrincipals, SeqIds, SeqKeyEntropy, TenancyStore, seed_org, seed_project, seed_team, tenancy_nodes,
    };
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use chrono::{TimeDelta, TimeZone};
    use paigasus_iam_core::{ApiKeyId, EventType, INVITATION_TTL_DAYS, InvitationLink, LinkHash, OrganizationId, ProjectId, ServiceAccount, TeamId, User};

    fn now() -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000, 0).unwrap()
    }

    fn pid(n: u128) -> PrincipalId {
        PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
    }

    /// The person who accepts.
    fn person() -> PrincipalId {
        pid(500)
    }

    fn inviter() -> PrincipalId {
        pid(7)
    }

    fn seed_user(store: &TenancyStore, n: u128, email: &str, name: &str) {
        let id = pid(n);
        store.principals.lock().unwrap().insert(id.uuid(), id.canonical());
        store.users.lock().unwrap().insert(
            id.uuid(),
            User {
                principal_id: id,
                email: Email::parse(email).unwrap(),
                display_name: name.to_string(),
                locale: None,
                timezone: None,
                created_at: now(),
                updated_at: now(),
            },
        );
    }

    struct Fixture {
        svc: InvitationAcceptService,
        authz: FakeAuthorizer,
        store: TenancyStore,
        invites: InMemoryInvitations,
        audit: FakeAuditLog,
        outbox: FakeOutbox,
        uow: FakeUnitOfWork,
        clock: FixedClock,
        grants: InMemoryRoleGrants,
        accounts: InMemoryServiceAccounts,
        bumper: BumpSnapshotBumper,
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
        store.orgs.lock().unwrap().get_mut(&org.uuid()).unwrap().name = "Acme".to_string();
        store.teams.lock().unwrap().get_mut(&team.uuid()).unwrap().name = "Platform".to_string();
        seed_user(&store, 500, "anna@x.io", "Anna");
        seed_user(&store, 7, "ivy@x.io", "Ivy Inviter");
        let authz = FakeAuthorizer::default();
        let invites = InMemoryInvitations::with_store(store.clone());
        let audit = FakeAuditLog::default();
        let outbox = FakeOutbox::default();
        let uow = FakeUnitOfWork::default();
        let clock = FixedClock::default();
        clock.set(now());
        let grants = InMemoryRoleGrants::default();
        let accounts = InMemoryServiceAccounts::default();
        let bumper = BumpSnapshotBumper::new(uow.clone());
        let issuer = LinkIssuer::new(Arc::new(SeqKeyEntropy::default()), Arc::new(FakeSecretHasher));
        let svc = InvitationAcceptService::new(InvitationAcceptDeps {
            authorize: Authorize::new(Arc::new(authz.clone())),
            nodes: tenancy_nodes(&store),
            invitations: Arc::new(invites.clone()),
            principals: Arc::new(InMemoryTenancyPrincipals(store.clone())),
            service_accounts: Arc::new(accounts.clone()),
            memberships: Arc::new(InMemoryMemberships(store.clone())),
            grants: Arc::new(grants.clone()),
            links: issuer.clone(),
            uow: Arc::new(uow.clone()),
            outbox: Arc::new(outbox.clone()),
            audit: Arc::new(audit.clone()),
            gen_bumper: Arc::new(bumper.clone()),
            ids: Arc::new(SeqIds::default()),
            clock: Arc::new(clock.clone()),
        });
        Fixture {
            svc,
            authz,
            store,
            invites,
            audit,
            outbox,
            uow,
            clock,
            grants,
            accounts,
            bumper,
            issuer,
            org,
            team,
            project,
        }
    }

    fn token() -> LinkToken {
        LinkToken::from_secret([9; 32])
    }

    impl Fixture {
        fn org_node(&self) -> TenancyNodeRef {
            TenancyNodeRef::Organization(self.org.clone())
        }

        fn team_node(&self) -> TenancyNodeRef {
            TenancyNodeRef::Team(self.team.clone())
        }

        fn project_node(&self) -> TenancyNodeRef {
            TenancyNodeRef::Project(self.project.clone())
        }

        /// Seeds an invite for `anna@x.io` with the link of `token()`.
        fn invite(&self, node: TenancyNodeRef, role_key: &str) -> Invitation {
            self.invite_for("anna@x.io", node, role_key)
        }

        fn invite_for(&self, email: &str, node: TenancyNodeRef, role_key: &str) -> Invitation {
            let row = Invitation {
                id: Uuid::from_u128(900),
                email: Email::parse(email).unwrap(),
                node,
                role_key: role_key.to_string(),
                invited_by: inviter(),
                created_at: now(),
                expires_at: now() + TimeDelta::days(INVITATION_TTL_DAYS),
                link: Some(InvitationLink {
                    hash: self.issuer.hash(&token()),
                    created_at: now(),
                }),
            };
            self.invites.seed(row.clone());
            row
        }

        /// The inviter holds the rights of a create for the node and the role.
        fn allow_rights(&self, node: &TenancyNodeRef, role_key: &str) {
            for (action, resource) in required_rights(node, role_key) {
                self.authz.allow(action, &resource);
            }
        }

        fn allow_org_attach(&self) {
            self.authz.allow(Action::AttachMembership, self.org.prn());
        }

        fn caller(&self, email: Option<&str>, verification: EmailVerification) -> AuthnPrincipal {
            AuthnPrincipal {
                principal_id: person(),
                kind: PrincipalKind::User,
                status: PrincipalStatus::Active,
                credential: Credential::Oidc {
                    issuer: paigasus_iam_core::Issuer::parse("https://idp.example.com").unwrap(),
                    subject: "sub-500".to_string(),
                    expires_at: now() + TimeDelta::hours(1),
                    authorized_party: None,
                    email: TokenEmail {
                        email: email.map(str::to_string),
                        verification,
                    },
                },
            }
        }

        /// The caller whose token proves `anna@x.io`.
        fn anna(&self) -> AuthnPrincipal {
            self.caller(Some("anna@x.io"), EmailVerification::Verified)
        }

        fn records(&self) -> Vec<AuditEntry> {
            self.audit.0.lock().unwrap().clone()
        }

        fn events(&self) -> Vec<DomainEvent> {
            self.outbox.0.lock().unwrap().clone()
        }

        fn membership_nodes(&self) -> Vec<TenancyNodeRef> {
            self.store.memberships.lock().unwrap().values().map(|m| m.node.clone()).collect()
        }

        fn grant_count(&self) -> usize {
            self.grants.0.lock().unwrap().len()
        }

        /// Nothing was written for the person.
        fn assert_no_access(&self) {
            assert!(self.membership_nodes().is_empty(), "membership written");
            assert_eq!(self.grant_count(), 0, "grant written");
            assert!(self.events().is_empty(), "event written");
            assert_eq!(self.bumper.calls(), 0, "the bump ran");
        }
    }

    #[tokio::test]
    async fn preview_answers_the_names_the_role_and_the_match() {
        let f = fixture();
        let row = f.invite(f.team_node(), "team_member");
        let preview = f.svc.preview(&f.anna(), token().as_str()).await.unwrap();
        assert_eq!(
            preview,
            InvitationPreview {
                node: f.team_node(),
                node_name: "Platform".to_string(),
                org_name: Some("Acme".to_string()),
                role_key: "team_member".to_string(),
                inviter_name: Some("Ivy Inviter".to_string()),
                email: row.email.clone(),
                expires_at: row.expires_at,
                email_matches: true,
            }
        );
        let other = f.caller(Some("bob@x.io"), EmailVerification::Verified);
        assert!(!f.svc.preview(&other, token().as_str()).await.unwrap().email_matches);
        assert!(f.records().is_empty(), "a read writes no audit record");
        assert_eq!(f.uow.commits(), 0);
        assert_eq!(f.invites.calls(), Vec::<&str>::new());
    }

    #[tokio::test]
    async fn preview_of_an_org_invite_has_no_org_name() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        let preview = f.svc.preview(&f.anna(), token().as_str()).await.unwrap();
        assert_eq!((preview.node_name.as_str(), preview.org_name), ("Acme", None));
    }

    #[tokio::test]
    async fn preview_names_a_service_account_inviter() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.store.principal_kinds.lock().unwrap().insert(inviter().uuid(), PrincipalKind::ServiceAccount);
        let account = ServiceAccount::new(inviter(), f.org_node(), "ci-bot", now()).unwrap();
        f.accounts.accounts.lock().unwrap().insert(inviter().uuid(), account);
        let preview = f.svc.preview(&f.anna(), token().as_str()).await.unwrap();
        assert_eq!(preview.inviter_name.as_deref(), Some("ci-bot"));
    }

    #[tokio::test]
    async fn preview_of_a_malformed_or_unknown_token_is_invalid() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        let real = token();
        let unknown = LinkToken::from_secret([8; 32]);
        let with_dot = format!("{}.", real.as_str());
        let padded = format!(" {}", real.as_str());
        for bad in ["", &"a".repeat(42), with_dot.as_str(), padded.as_str(), unknown.as_str()] {
            assert_eq!(f.svc.preview(&f.anna(), bad).await.unwrap_err(), TenancyError::InvitationInvalid, "{bad:?}");
            assert_eq!(f.svc.accept(&f.anna(), bad).await.unwrap_err(), TenancyError::InvitationInvalid, "{bad:?}");
        }
        // A malformed token makes no store call. The unknown one does one lookup, which is no `_in` call.
        assert!(f.records().is_empty());
        assert_eq!(f.invites.calls(), Vec::<&str>::new());
        assert_eq!(f.uow.commits(), 0);
    }

    #[tokio::test]
    async fn preview_of_an_expired_invite_is_expired() {
        let f = fixture();
        let row = f.invite(f.org_node(), "org_member");
        f.clock.set(row.expires_at - TimeDelta::seconds(1));
        f.svc.preview(&f.anna(), token().as_str()).await.unwrap();
        f.clock.set(row.expires_at);
        assert_eq!(f.svc.preview(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationExpired);
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationExpired);
        assert!(f.records().is_empty(), "an expired token writes no record");
        assert_eq!(f.invites.all(), vec![row]);
    }

    #[tokio::test]
    async fn a_service_account_and_an_api_key_are_forbidden() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        let oidc = f.anna();
        let service_account = AuthnPrincipal {
            kind: PrincipalKind::ServiceAccount,
            ..oidc.clone()
        };
        let api_key = AuthnPrincipal {
            credential: Credential::ApiKey {
                key_id: ApiKeyId::from_uuid(Uuid::from_u128(1)),
                expires_at: None,
                scope_prn: f.org.canonical(),
                key_prefix: String::new(),
                principal_name: String::new(),
            },
            ..oidc.clone()
        };
        let service_account_key = AuthnPrincipal {
            kind: PrincipalKind::ServiceAccount,
            ..api_key.clone()
        };
        for caller in [&service_account, &api_key, &service_account_key] {
            assert_eq!(f.svc.preview(caller, token().as_str()).await.unwrap_err(), TenancyError::Forbidden);
            assert_eq!(f.svc.accept(caller, token().as_str()).await.unwrap_err(), TenancyError::Forbidden);
        }
        assert!(f.records().is_empty());
        assert_eq!(f.uow.commits(), 0);
        f.assert_no_access();
    }

    #[tokio::test]
    async fn preview_with_a_missing_inviter_has_no_name() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.store.principals.lock().unwrap().remove(&inviter().uuid());
        let preview = f.svc.preview(&f.anna(), token().as_str()).await.unwrap();
        assert_eq!(preview.inviter_name, None);
    }

    /// Review Focus 2.
    #[tokio::test]
    async fn the_email_match_ignores_ascii_letter_case() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        let caller = f.caller(Some("Anna@X.io"), EmailVerification::Verified);
        assert!(f.svc.preview(&caller, token().as_str()).await.unwrap().email_matches);
        assert_eq!(f.svc.accept(&caller, token().as_str()).await.unwrap(), f.org_node());
    }

    /// Review Focus 3.
    #[tokio::test]
    async fn without_an_email_claim_the_stored_email_decides() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        let no_claim = f.caller(None, EmailVerification::Unknown);
        assert!(f.svc.preview(&no_claim, token().as_str()).await.unwrap().email_matches);
        assert_eq!(f.svc.accept(&no_claim, token().as_str()).await.unwrap(), f.org_node());

        let g = fixture();
        g.invite_for("b@x.io", g.org_node(), "org_member");
        g.allow_rights(&g.org_node(), "org_member");
        let no_claim = g.caller(None, EmailVerification::Unknown);
        assert!(!g.svc.preview(&no_claim, token().as_str()).await.unwrap().email_matches);
        assert_eq!(g.svc.accept(&no_claim, token().as_str()).await.unwrap_err(), TenancyError::InvitationEmailMismatch);
        g.assert_no_access();
    }

    struct Case {
        name: &'static str,
        node: fn(&Fixture) -> TenancyNodeRef,
        role: &'static str,
        /// Runs after the invite is seeded, before `allow_rights`. Returns `false` to skip `allow_rights`.
        setup: fn(&Fixture) -> bool,
        claim: Option<&'static str>,
        verification: EmailVerification,
        expected: TenancyError,
        reason: &'static str,
    }

    fn cases() -> Vec<Case> {
        vec![
            Case {
                name: "email mismatch",
                node: Fixture::org_node,
                role: "org_member",
                setup: |_| true,
                claim: Some("bob@x.io"),
                verification: EmailVerification::Verified,
                expected: TenancyError::InvitationEmailMismatch,
                reason: "invitation-email-mismatch",
            },
            Case {
                name: "stored email mismatch without a claim",
                node: Fixture::org_node,
                role: "org_member",
                setup: |f| {
                    seed_user(&f.store, 500, "bob@x.io", "Bob");
                    true
                },
                claim: None,
                verification: EmailVerification::Unknown,
                expected: TenancyError::InvitationEmailMismatch,
                reason: "invitation-email-mismatch",
            },
            Case {
                name: "email not verified",
                node: Fixture::org_node,
                role: "org_member",
                setup: |_| true,
                claim: Some("anna@x.io"),
                verification: EmailVerification::NotVerified,
                expected: TenancyError::InvitationEmailNotVerified,
                reason: "invitation-email-not-verified",
            },
            Case {
                name: "own archive",
                node: Fixture::team_node,
                role: "team_member",
                setup: |f| {
                    f.store.teams.lock().unwrap().get_mut(&f.team.uuid()).unwrap().status = NodeStatus::Archived;
                    true
                },
                claim: Some("anna@x.io"),
                verification: EmailVerification::Verified,
                expected: TenancyError::InvitationNodeArchived,
                reason: "invitation-node-archived",
            },
            Case {
                name: "parent archive",
                node: Fixture::project_node,
                role: "project_member",
                setup: |f| {
                    f.store.orgs.lock().unwrap().get_mut(&f.org.uuid()).unwrap().status = NodeStatus::Archived;
                    true
                },
                claim: Some("anna@x.io"),
                verification: EmailVerification::Verified,
                expected: TenancyError::InvitationNodeArchived,
                reason: "invitation-node-archived",
            },
            Case {
                name: "inviter missing",
                node: Fixture::org_node,
                role: "org_member",
                setup: |f| {
                    f.store.principals.lock().unwrap().remove(&inviter().uuid());
                    true
                },
                claim: Some("anna@x.io"),
                verification: EmailVerification::Verified,
                expected: TenancyError::InvitationInviterNotPermitted,
                reason: "invitation-inviter-not-permitted",
            },
            Case {
                name: "inviter disabled",
                node: Fixture::org_node,
                role: "org_member",
                setup: |f| {
                    f.store.principal_statuses.lock().unwrap().insert(inviter().uuid(), PrincipalStatus::Disabled);
                    true
                },
                claim: Some("anna@x.io"),
                verification: EmailVerification::Verified,
                expected: TenancyError::InvitationInviterNotPermitted,
                reason: "invitation-inviter-not-permitted",
            },
            Case {
                name: "inviter lost the attach right",
                node: Fixture::org_node,
                role: "org_member",
                setup: |f| {
                    f.authz.allow(Action::GrantRole, f.org.prn());
                    false
                },
                claim: Some("anna@x.io"),
                verification: EmailVerification::Verified,
                expected: TenancyError::InvitationInviterNotPermitted,
                reason: "invitation-inviter-not-permitted",
            },
            Case {
                name: "inviter lost the grant right",
                node: Fixture::org_node,
                role: "org_admin",
                setup: |f| {
                    f.authz.allow(Action::AttachMembership, f.org.prn());
                    false
                },
                claim: Some("anna@x.io"),
                verification: EmailVerification::Verified,
                expected: TenancyError::InvitationInviterNotPermitted,
                reason: "invitation-inviter-not-permitted",
            },
            Case {
                name: "org membership required",
                node: Fixture::team_node,
                role: "team_member",
                setup: |_| true,
                claim: Some("anna@x.io"),
                verification: EmailVerification::Verified,
                expected: TenancyError::InvitationOrgMembershipRequired,
                reason: "invitation-org-membership-required",
            },
        ]
    }

    #[tokio::test]
    async fn each_refusal_maps_to_its_reason_and_keeps_the_row() {
        for case in cases() {
            let f = fixture();
            let node = (case.node)(&f);
            let row = f.invite(node.clone(), case.role);
            if (case.setup)(&f) {
                f.allow_rights(&node, case.role);
            }
            let err = f.svc.accept(&f.caller(case.claim, case.verification), token().as_str()).await.unwrap_err();
            assert_eq!(err, case.expected, "{}", case.name);
            // The row is unchanged and the same token still finds it.
            assert_eq!(f.invites.all(), vec![row.clone()], "{}", case.name);
            assert_eq!(f.invites.find_by_link_hash(&f.issuer.hash(&token())).await.unwrap(), Some(row.clone()), "{}", case.name);
            // One record, in its own transaction, and nothing else.
            let records = f.records();
            assert_eq!(records.len(), 1, "{}: {records:?}", case.name);
            let record = &records[0];
            assert_eq!(record.action, "AcceptInvitation", "{}", case.name);
            assert_eq!(record.outcome, AuditOutcome::Denied, "{}", case.name);
            assert_eq!(record.actor_prn, Some(person().canonical()), "{}", case.name);
            assert_eq!(record.resource_prn, Some(node.canonical()), "{}", case.name);
            assert_eq!(
                record.detail,
                serde_json::json!({"invitation_id": row.id, "invited_by": inviter().canonical(), "role_key": case.role, "reason": case.reason}),
                "{}",
                case.name
            );
            assert_eq!(f.uow.commits(), 1, "{}", case.name);
            f.assert_no_access();
        }
    }

    /// The checks run in the order of the spec. Two failures give the reason of the earlier step.
    #[tokio::test]
    async fn the_refusals_run_in_the_documented_order() {
        // Steps 2 and 3: a mismatch and a not-verified claim.
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        let both = f.caller(Some("bob@x.io"), EmailVerification::NotVerified);
        assert_eq!(f.svc.accept(&both, token().as_str()).await.unwrap_err(), TenancyError::InvitationEmailMismatch);

        // Steps 3 and 4: not verified, and an archived node.
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.store.orgs.lock().unwrap().get_mut(&f.org.uuid()).unwrap().status = NodeStatus::Archived;
        let unverified = f.caller(Some("anna@x.io"), EmailVerification::NotVerified);
        assert_eq!(f.svc.accept(&unverified, token().as_str()).await.unwrap_err(), TenancyError::InvitationEmailNotVerified);

        // Steps 4 and 5: an archived node, and an inviter without the rights.
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.store.orgs.lock().unwrap().get_mut(&f.org.uuid()).unwrap().status = NodeStatus::Archived;
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationNodeArchived);

        // Steps 5 and 6: an inviter without the rights at the node and without the attach right at the org.
        let f = fixture();
        f.invite(f.team_node(), "team_member");
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationInviterNotPermitted);
    }

    #[tokio::test]
    async fn unknown_verification_is_accepted() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        let caller = f.caller(Some("anna@x.io"), EmailVerification::Unknown);
        assert_eq!(f.svc.accept(&caller, token().as_str()).await.unwrap(), f.org_node());
    }

    #[tokio::test]
    async fn an_org_invite_gives_membership_and_role() {
        let f = fixture();
        let row = f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap(), f.org_node());
        assert_eq!(f.membership_nodes(), vec![f.org_node()]);
        let grants: Vec<RoleGrant> = f.grants.0.lock().unwrap().values().cloned().collect();
        assert_eq!(grants.len(), 1);
        assert_eq!(
            (grants[0].principal.clone(), grants[0].role_key.as_str(), grants[0].scope.clone()),
            (person(), "org_member", GrantScope::Node(f.org_node()))
        );
        assert!(f.invites.all().is_empty(), "the row is deleted");
        let types: Vec<EventType> = f.events().iter().map(|e| e.event_type).collect();
        assert_eq!(types, vec![EventType::MembershipAttached, EventType::RoleGranted]);
        assert_eq!(f.invites.calls(), vec!["lock_in", "lock_node_in", "is_member_in", "has_grant_in", "delete_in"]);
        assert_eq!(f.uow.commits(), 1);
        let _ = row;
    }

    #[tokio::test]
    async fn a_team_invite_attaches_the_org_without_an_org_role() {
        let f = fixture();
        f.invite(f.team_node(), "team_member");
        f.allow_rights(&f.team_node(), "team_member");
        f.allow_org_attach();
        f.svc.accept(&f.anna(), token().as_str()).await.unwrap();
        let mut nodes = f.membership_nodes();
        nodes.sort_by_key(TenancyNodeRef::canonical);
        let mut expected = vec![f.org_node(), f.team_node()];
        expected.sort_by_key(TenancyNodeRef::canonical);
        assert_eq!(nodes, expected);
        let grants: Vec<RoleGrant> = f.grants.0.lock().unwrap().values().cloned().collect();
        assert_eq!(grants.len(), 1, "no org role comes with the org membership");
        assert_eq!((grants[0].role_key.as_str(), grants[0].scope.clone()), ("team_member", GrantScope::Node(f.team_node())));
        let types: Vec<EventType> = f.events().iter().map(|e| e.event_type).collect();
        assert_eq!(types, vec![EventType::MembershipAttached, EventType::MembershipAttached, EventType::RoleGranted]);
    }

    #[tokio::test]
    async fn a_project_invite_attaches_the_org_and_the_project() {
        let f = fixture();
        f.invite(f.project_node(), "project_member");
        f.allow_rights(&f.project_node(), "project_member");
        f.allow_org_attach();
        f.svc.accept(&f.anna(), token().as_str()).await.unwrap();
        assert_eq!(f.membership_nodes().len(), 2);
        assert_eq!(f.grant_count(), 1);
    }

    #[tokio::test]
    async fn a_team_admin_invite_for_an_org_member_needs_no_org_right() {
        let f = fixture();
        f.invite(f.team_node(), "team_admin");
        f.allow_rights(&f.team_node(), "team_admin");
        f.invites.seed_member(person(), f.org_node());
        // The fake store of the memberships needs the same row, for the team attach.
        let existing = Membership::new(Uuid::from_u128(800), person(), f.org_node(), &Stamp::new(now(), inviter()));
        f.store.memberships.lock().unwrap().insert(existing.id, existing);
        f.svc.accept(&f.anna(), token().as_str()).await.unwrap();
        assert!(
            !f.authz.checks().iter().any(|(action, resource)| *action == Action::AttachMembership && *resource == f.org.canonical()),
            "{:?}",
            f.authz.checks()
        );
        let mut nodes = f.membership_nodes();
        nodes.sort_by_key(TenancyNodeRef::canonical);
        let mut expected = vec![f.org_node(), f.team_node()];
        expected.sort_by_key(TenancyNodeRef::canonical);
        assert_eq!(nodes, expected, "one org membership, which exists already, and one team membership");
    }

    #[tokio::test]
    async fn an_existing_membership_or_role_is_not_an_error() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        f.invites.seed_member(person(), f.org_node());
        f.invites.seed_grant(person(), "org_member", f.org_node());
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap(), f.org_node());
        f.assert_no_access_written_but_row_deleted();
    }

    impl Fixture {
        fn assert_no_access_written_but_row_deleted(&self) {
            assert!(self.membership_nodes().is_empty());
            assert_eq!(self.grant_count(), 0);
            assert!(self.events().is_empty());
            assert!(self.invites.all().is_empty());
            let records = self.records();
            assert_eq!(records.len(), 1);
            assert_eq!((records[0].action.as_str(), records[0].outcome), ("AcceptInvitation", AuditOutcome::Allowed));
        }
    }

    #[tokio::test]
    async fn the_records_name_the_person_as_actor() {
        let f = fixture();
        let row = f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        f.svc.accept(&f.anna(), token().as_str()).await.unwrap();
        let records = f.records();
        let actions: Vec<(&str, AuditOutcome)> = records.iter().map(|r| (r.action.as_str(), r.outcome)).collect();
        assert_eq!(
            actions,
            vec![
                ("AttachMembership", AuditOutcome::Committed),
                ("GrantRole", AuditOutcome::Committed),
                ("AcceptInvitation", AuditOutcome::Allowed)
            ]
        );
        for record in &records {
            assert_eq!(record.actor_prn, Some(person().canonical()), "{}", record.action);
            assert_eq!(record.detail["invitation_id"], serde_json::json!(row.id), "{}", record.action);
            assert_eq!(record.detail["invited_by"], serde_json::json!(inviter().canonical()), "{}", record.action);
        }
        for record in &records[..2] {
            assert_eq!(record.detail["source"], "invitation");
            assert_eq!(record.detail["principal_prn"], serde_json::json!(person().canonical()));
        }
        for event in f.events() {
            assert_eq!(event.actor_prn, Some(person().canonical()));
        }
    }

    #[tokio::test]
    async fn no_record_holds_the_token_or_the_hash() {
        let f = fixture();
        let row = f.invite(f.team_node(), "team_member");
        f.allow_rights(&f.team_node(), "team_member");
        // One refusal and one success.
        assert_eq!(
            f.svc.accept(&f.caller(Some("bob@x.io"), EmailVerification::Verified), token().as_str()).await.unwrap_err(),
            TenancyError::InvitationEmailMismatch
        );
        f.allow_org_attach();
        f.svc.accept(&f.anna(), token().as_str()).await.unwrap();
        let hash = row.link.unwrap().hash;
        let hex: String = hash.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
        let b64 = URL_SAFE_NO_PAD.encode(hash.as_bytes());
        let everything = format!("{:?}{:?}", f.records(), f.events());
        assert!(!f.records().is_empty() && !f.events().is_empty());
        for secret in [token().as_str().to_string(), hex, b64] {
            assert!(!everything.contains(&secret), "a record holds {secret}");
        }
    }

    #[tokio::test]
    async fn a_renew_by_another_admin_lets_the_accept_pass_when_the_inviter_lost_the_rights() {
        use crate::application::invitations::{InvitationDeps, InvitationService};
        let f = fixture();
        seed_user(&f.store, 8, "bea@x.io", "Bea Admin");
        f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        // Inviter A is gone: the accept refuses the old link.
        f.store.principals.lock().unwrap().remove(&inviter().uuid());
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationInviterNotPermitted);
        // Admin B renews. The renew passes the create rights check for B.
        let renewals = InvitationService::new(InvitationDeps {
            authorize: Authorize::new(Arc::new(f.authz.clone())),
            nodes: tenancy_nodes(&f.store),
            invitations: Arc::new(f.invites.clone()),
            uow: Arc::new(f.uow.clone()),
            audit: Arc::new(f.audit.clone()),
            ids: Arc::new(SeqIds::default()),
            clock: Arc::new(f.clock.clone()),
            links: f.issuer.clone(),
        });
        let admin_b = pid(8);
        let issued = renewals.renew(admin_b.prn(), Uuid::from_u128(900)).await.unwrap();
        assert_eq!(f.invites.all()[0].invited_by.canonical(), admin_b.canonical());
        f.svc.accept(&f.anna(), issued.token.as_str()).await.unwrap();
        assert_eq!(f.membership_nodes(), vec![f.org_node()]);
    }

    #[tokio::test]
    async fn a_hash_that_changed_before_the_lock_is_invalid() {
        let f = fixture();
        let row = f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        let renewed = InvitationLink {
            hash: LinkHash::new(vec![1; 32]),
            created_at: now(),
        };
        f.invites.renew_at_next_row_lock(renewed.clone(), row.expires_at + TimeDelta::days(1));
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationInvalid);
        assert_eq!(f.invites.all().len(), 1, "the row stays, with its new link");
        assert_eq!(f.invites.all()[0].link, Some(renewed));
        assert!(f.records().is_empty());
        assert_eq!(f.uow.commits(), 0);
        f.assert_no_access();
    }

    #[tokio::test]
    async fn an_invite_that_expires_during_the_lock_wait_is_expired() {
        let f = fixture();
        let row = f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        f.invites.advance_clock_at_lock(f.clock.clone(), row.expires_at);
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationExpired);
        assert_eq!(f.invites.all(), vec![row]);
        assert!(f.records().is_empty());
        f.assert_no_access();
    }

    /// D9: the archive commits between the lock-free read and the lock.
    #[tokio::test]
    async fn an_archived_node_found_after_the_lock_is_refused() {
        for answer in [Some(NodeStatus::Archived), None] {
            let f = fixture();
            let row = f.invite(f.org_node(), "org_member");
            f.allow_rights(&f.org_node(), "org_member");
            f.invites.answer_next_node_lock(answer);
            assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationNodeArchived);
            assert_eq!(f.invites.all(), vec![row.clone()], "the row is kept");
            let records = f.records();
            assert_eq!(records.len(), 1, "{records:?}");
            assert_eq!((records[0].action.as_str(), records[0].outcome), ("AcceptInvitation", AuditOutcome::Denied));
            assert_eq!(records[0].detail["reason"], "invitation-node-archived");
            assert_eq!(f.uow.commits(), 1, "only the Denied record commits");
            f.assert_no_access();
        }
    }

    /// A detach commits after the membership check and before the attach of the team. The attach refuses with
    /// `MissingOrgMembership`. The accept maps it to the same refusal and writes one `Denied` record.
    #[tokio::test]
    async fn an_org_detach_during_the_team_attach_is_refused_with_a_denied_record() {
        let f = fixture();
        let row = f.invite(f.team_node(), "team_member");
        f.allow_rights(&f.team_node(), "team_member");
        f.invites.seed_member(person(), f.org_node());
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationOrgMembershipRequired);
        assert_eq!(f.invites.all(), vec![row]);
        let records = f.records();
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!((records[0].action.as_str(), records[0].outcome), ("AcceptInvitation", AuditOutcome::Denied));
        assert_eq!(records[0].detail["reason"], "invitation-org-membership-required");
        f.assert_no_access();
    }

    /// An admin detaches the person from the org after step 6 passed by membership. The accept
    /// must not attach the org again: it refuses, keeps the row and writes one `Denied` record.
    #[tokio::test]
    async fn an_org_membership_lost_after_step_6_is_refused() {
        let f = fixture();
        let row = f.invite(f.team_node(), "team_member");
        f.allow_rights(&f.team_node(), "team_member");
        f.invites.seed_member(person(), f.org_node());
        f.invites.forget_members_at_next_row_lock();
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationOrgMembershipRequired);
        assert_eq!(f.invites.all(), vec![row]);
        let records = f.records();
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!((records[0].action.as_str(), records[0].outcome), ("AcceptInvitation", AuditOutcome::Denied));
        assert_eq!(records[0].detail["reason"], "invitation-org-membership-required");
        f.assert_no_access();
    }

    /// Review Focus 4.
    #[tokio::test]
    async fn a_second_accept_after_success_is_invalid() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        f.svc.accept(&f.anna(), token().as_str()).await.unwrap();
        let before = f.records().len();
        assert_eq!(f.svc.accept(&f.anna(), token().as_str()).await.unwrap_err(), TenancyError::InvitationInvalid);
        assert_eq!(f.records().len(), before, "the second accept writes no record");
        assert_eq!(f.bumper.calls(), 1);
    }

    #[tokio::test]
    async fn the_bump_runs_after_the_commit() {
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        f.allow_rights(&f.org_node(), "org_member");
        f.svc.accept(&f.anna(), token().as_str()).await.unwrap();
        assert_eq!(f.bumper.calls(), 1);
        assert_eq!(f.bumper.snapshot_at_bump(), Some(1), "the bump saw the commit");
    }

    #[tokio::test]
    async fn a_backend_error_is_not_a_refusal() {
        // The audit write of the refusal fails: the caller gets the backend error and not the reason.
        let f = fixture();
        f.invite(f.org_node(), "org_member");
        let failing = InvitationAcceptService::new(InvitationAcceptDeps {
            audit: Arc::new(crate::application::fakes::FailingRecord),
            ..f.svc.deps.clone()
        });
        let err = failing.accept(&f.caller(Some("bob@x.io"), EmailVerification::Verified), token().as_str()).await.unwrap_err();
        assert_eq!(err, TenancyError::Internal);
        assert_eq!(f.invites.all().len(), 1);
    }
}
