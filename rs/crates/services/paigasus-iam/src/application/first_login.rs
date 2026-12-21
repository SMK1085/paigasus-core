// SPDX-License-Identifier: Apache-2.0

//! The first login of a person (SMA-930, spec 8.2): it writes the principal, the user and the
//! external identity, and it applies the pending invites of the email, in one transaction.
//!
//! The order, and why:
//!
//! 1. **Decide, before the transaction.** Read the live invites and decide for each one whether the
//!    inviter is still an active principal and still has the rights of `required_rights`. The status
//!    needs its own read: no Cedar policy reads it, and the archive of a service account leaves its
//!    grants. A decision reads through the connection pool. A request that holds one connection and
//!    waits for a second can block all of IAM, so no decision runs inside the transaction.
//! 2. `lock_email_in`, the first statement of the transaction. `CreateInvitation` takes the same
//!    lock, so an invite and a first login for one email cannot miss each other.
//! 3. `user_has_email_in`, BEFORE the insert. After the insert it is always true. When a user
//!    already has the email in another letter case, this is not the first login of that email, and
//!    the invites stay as they are.
//! 4. `provision_in`.
//! 5. `live_in`, with row locks. A row that step 1 did not decide rolls everything back, and the
//!    login starts again, at most [`MAX_TRIES`] times.
//! 6. Refuse or apply each row. No expected case makes a statement fail, because a failed statement
//!    aborts a Postgres transaction and there is no savepoint. So each check runs before the write.
//! 7. Commit. Then bump the policy generation and wait for it, so that the same request already
//!    sees the new role. The loser of a race between two first requests of one person bumps too
//!    ([`FirstLogin::lost_race`]), because the winner may not have bumped yet. A conflict without a
//!    winner does not bump: a person whose email another user has gets it at every request.
//!
//! A backend error rolls everything back, so a person never gets a user with a part of the access.
//!
//! The service writes the event and the audit record of `AttachMembership` and of `GrantRole`, with
//! the inviter as the actor. No log line and no error text holds the email.

use crate::application::authorize::Authorize;
use crate::application::invitations::{parent_org, required_rights};
use crate::application::log_rate_limit::{LOG_RATE_LIMIT_INTERVAL, LogRateLimiter};
use crate::application::memberships::attach_records;
use crate::application::roles::grant_records;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use paigasus_iam_core::authz::roles as authz_roles;
use paigasus_iam_core::{
    AccessRequest, AuditEntry, AuditLog, AuditOutcome, AuthzError, Clock, DomainEvent, Effect, EmailVerification, ExternalIdentity, GrantScope, IdGenerator, Invitation, InvitationFailure,
    InvitationStore, Issuer, Membership, MembershipRepository, NodeStatus, Outbox, PolicyGenBumper, Principal, PrincipalId, PrincipalRepository, PrincipalStatus, RepositoryError, RequestContext,
    RoleGrant, RoleGrantStore, Stamp, TenancyNodeRef, Transaction, UnitOfWork, User,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// The audit action name of an invite that a first login refused. A wire string only.
pub const APPLY_AUDIT_ACTION: &str = "ApplyInvitation";

/// The `source` of the audit records that a first login writes for an invite.
const AUDIT_SOURCE: &str = "invitation";

/// How often a first login starts again when an invite arrives during the login.
const MAX_TRIES: usize = 3;

/// The write of a first login. `AuthenticateToken` calls it for an unknown identity.
#[async_trait]
pub trait FirstLogin: Send + Sync {
    /// Writes the principal, the user and the identity, and applies the invites, in one transaction.
    /// The conflicts are those of `ExternalIdentityRepository::provision`.
    async fn provision(&self, principal: &Principal, user: &User, identity: &ExternalIdentity, email: EmailVerification) -> Result<(), RepositoryError>;

    /// The caller lost the race of two first requests of one person, and it goes on as the winner's
    /// principal. The winner may not have bumped the policy generation yet, so this bumps it. Call it
    /// only when the re-read after a conflict found the winner, and wait for it.
    async fn lost_race(&self);
}

/// The identity write of a first login on the caller's transaction. After a `Conflict` the
/// transaction is aborted: the caller must roll back.
#[async_trait]
pub trait FirstLoginWriter: Send + Sync {
    async fn provision_in(&self, tx: &dyn Transaction, principal: &Principal, user: &User, identity: &ExternalIdentity) -> Result<(), RepositoryError>;
}

/// The ports that [`FirstLoginService`] uses.
pub struct FirstLoginDeps {
    pub writer: Arc<dyn FirstLoginWriter>,
    pub invitations: Arc<dyn InvitationStore>,
    /// Reads the status of the inviter.
    pub principals: Arc<dyn PrincipalRepository>,
    pub memberships: Arc<dyn MembershipRepository>,
    pub grants: Arc<dyn RoleGrantStore>,
    pub authorize: Authorize,
    pub uow: Arc<dyn UnitOfWork>,
    pub outbox: Arc<dyn Outbox>,
    pub audit: Arc<dyn AuditLog>,
    pub gen_bumper: Arc<dyn PolicyGenBumper>,
    pub ids: Arc<dyn IdGenerator>,
    pub clock: Arc<dyn Clock>,
    /// The issuers whose first logins can accept an invite (`AuthnConfig::invitation_issuers`).
    pub issuers: HashSet<Issuer>,
}

/// Module docs give the algorithm.
pub struct FirstLoginService {
    deps: FirstLoginDeps,
    /// At most one "the provider does not say" line per issuer in 10 s.
    unknown_verification_log: LogRateLimiter<()>,
}

/// The result of one invite of a committed login. `None` means applied.
type Outcome = (Uuid, Option<InvitationFailure>);

fn backend(what: &str) -> RepositoryError {
    RepositoryError::Backend(Box::new(std::io::Error::other(what.to_string())))
}

fn backend_authz(e: AuthzError) -> RepositoryError {
    RepositoryError::Backend(Box::new(e))
}

/// Why an invite cannot be applied when the provider does not vouch for the email. `None` when it does.
fn verification_failure(email: EmailVerification) -> Option<InvitationFailure> {
    match email {
        EmailVerification::Verified => None,
        EmailVerification::NotVerified => Some(InvitationFailure::EmailNotVerified),
        EmailVerification::Unknown => Some(InvitationFailure::EmailVerificationUnknown),
    }
}

impl FirstLoginService {
    #[must_use]
    pub fn new(deps: FirstLoginDeps) -> Self {
        FirstLoginService {
            deps,
            unknown_verification_log: LogRateLimiter::new(LOG_RATE_LIMIT_INTERVAL),
        }
    }

    /// Step 1 of the module docs, for one invite. `Some` is the reason to refuse it. The decision
    /// is unaudited: the inviter does nothing now, so a denial is not an attempt of the inviter.
    async fn decide(&self, invitation: &Invitation) -> Result<Option<InvitationFailure>, RepositoryError> {
        if !authz_roles::is_level_role(&invitation.role_key, GrantScope::Node(invitation.node.clone()).kind()) {
            return Ok(Some(InvitationFailure::Internal));
        }
        let inviter = self.deps.principals.find_principal(&invitation.invited_by).await?;
        if inviter.is_none_or(|inviter| inviter.status != PrincipalStatus::Active) {
            return Ok(Some(InvitationFailure::InviterNotPermitted));
        }
        for (action, resource) in required_rights(&invitation.node, &invitation.role_key) {
            let request = AccessRequest {
                principal: invitation.invited_by.prn().clone(),
                action,
                resource,
                context: RequestContext::empty(),
            };
            if self.deps.authorize.decide_unaudited(&request).await.map_err(backend_authz)?.effect == Effect::Deny {
                return Ok(Some(InvitationFailure::InviterNotPermitted));
            }
        }
        Ok(None)
    }

    /// One try: steps 1 to 6 and the commit. `None` means that an undecided invite arrived, and
    /// the try is rolled back. Every early return drops the transaction, which is a rollback.
    async fn attempt(&self, principal: &Principal, user: &User, identity: &ExternalIdentity, email: EmailVerification) -> Result<Option<Vec<Outcome>>, RepositoryError> {
        let invitations = &self.deps.invitations;
        let key = user.email.match_key();
        let accepts = self.deps.issuers.contains(&identity.issuer);
        let unverified = verification_failure(email);
        // The first read of the live invites keeps this earlier time. The clock is read again after
        // the lock. A later time can only remove rows, so no row without a decision can appear.
        let read_at = self.deps.clock.now();

        let mut decided: HashMap<Uuid, Option<InvitationFailure>> = HashMap::new();
        if accepts && unverified.is_none() {
            for invitation in invitations.live(&key, read_at).await? {
                decided.insert(invitation.id, self.decide(&invitation).await?);
            }
        }

        let tx = self.deps.uow.begin().await?;
        invitations.lock_email_in(&*tx, &key).await?;
        // The wait for the lock can last past an expiry. The second read and the writes use this time.
        let now = self.deps.clock.now();
        let user_existed = invitations.user_has_email_in(&*tx, &key).await?;
        self.deps.writer.provision_in(&*tx, principal, user, identity).await?;

        let mut outcomes = Vec::new();
        if accepts && !user_existed {
            let mut rows = invitations.live_in(&*tx, &key, now).await?;
            // Org invites first: they give the org membership that a team or a project needs.
            rows.sort_by_key(|row| (!matches!(row.node, TenancyNodeRef::Organization(_)), row.id));
            if let Some(failure) = unverified {
                for row in &rows {
                    self.refuse(&*tx, &principal.id, row, failure, now).await?;
                    outcomes.push((row.id, Some(failure)));
                }
            } else {
                // Every row must be decided before the first write.
                let Some(decisions) = rows.iter().map(|row| decided.get(&row.id).copied()).collect::<Option<Vec<_>>>() else {
                    return Ok(None);
                };
                let mut attached_orgs = HashSet::new();
                for (row, decision) in rows.iter().zip(decisions) {
                    outcomes.push((row.id, self.settle(&*tx, &principal.id, row, decision, now, &mut attached_orgs).await?));
                }
            }
        }
        tx.commit().await?;
        Ok(Some(outcomes))
    }

    /// Applies one decided invite, or refuses it. An archived or missing node comes before the
    /// decision, because the Cedar policy denies the inviter on an archived node.
    async fn settle(
        &self,
        tx: &dyn Transaction,
        person: &PrincipalId,
        invitation: &Invitation,
        decision: Option<InvitationFailure>,
        now: DateTime<Utc>,
        attached_orgs: &mut HashSet<Uuid>,
    ) -> Result<Option<InvitationFailure>, RepositoryError> {
        let failure = match self.deps.invitations.lock_node_in(tx, &invitation.node).await? {
            Some(NodeStatus::Active) => decision,
            Some(NodeStatus::Archived) | None => Some(InvitationFailure::NodeArchived),
        };
        if let Some(failure) = failure {
            self.refuse(tx, person, invitation, failure, now).await?;
            return Ok(Some(failure));
        }

        let stamp = Stamp::new(now, invitation.invited_by.clone());
        let corr = self.deps.ids.new_correlation_id();
        let parent = parent_org(&invitation.node);
        let org = parent.as_ref().unwrap_or(&invitation.node);
        // The person is new, so every org membership comes from this login.
        if attached_orgs.insert(org.resource_uuid()) {
            self.attach(tx, person, invitation, org, &stamp, corr).await?;
        }
        if parent.is_some() {
            self.attach(tx, person, invitation, &invitation.node, &stamp, corr).await?;
        }
        self.grant(tx, person, invitation, &stamp, corr).await?;
        // `live_in` holds the row lock, so no cancel can have taken the row.
        if !self.deps.invitations.delete_in(tx, invitation.id).await? {
            return Err(backend("an invitation row that the first login locked is gone"));
        }
        Ok(None)
    }

    async fn attach(&self, tx: &dyn Transaction, person: &PrincipalId, invitation: &Invitation, node: &TenancyNodeRef, stamp: &Stamp, corr: Uuid) -> Result<(), RepositoryError> {
        let membership = Membership::new(self.deps.ids.new_membership_id(), person.clone(), node.clone(), stamp);
        let record = self.deps.memberships.attach_in(tx, &membership, stamp).await?;
        let (event, entry) = attach_records(&*self.deps.ids, &record, stamp, corr);
        self.record(tx, person, invitation, &event, entry).await
    }

    async fn grant(&self, tx: &dyn Transaction, person: &PrincipalId, invitation: &Invitation, stamp: &Stamp, corr: Uuid) -> Result<(), RepositoryError> {
        let id = self.deps.ids.new_membership_id();
        let grant = RoleGrant {
            id,
            principal: person.clone(),
            role_key: invitation.role_key.clone(),
            scope: GrantScope::Node(invitation.node.clone()),
            linked_policy_id: format!("grant:{id}"),
            created_at: stamp.at,
        };
        self.deps.grants.grant_in(tx, &grant).await.map_err(backend_authz)?;
        let (event, entry) = grant_records(&*self.deps.ids, &grant, stamp.by.prn(), corr);
        self.record(tx, person, invitation, &event, entry).await
    }

    /// Writes the event, and the audit entry with the person and the invite in its detail.
    async fn record(&self, tx: &dyn Transaction, person: &PrincipalId, invitation: &Invitation, event: &DomainEvent, mut entry: AuditEntry) -> Result<(), RepositoryError> {
        entry.detail["principal_prn"] = person.canonical().into();
        entry.detail["invitation_id"] = invitation.id.to_string().into();
        entry.detail["source"] = AUDIT_SOURCE.into();
        self.deps.outbox.enqueue(tx, event).await?;
        self.deps.audit.record(tx, &entry).await
    }

    /// Stores the failure of an invite with its audit record. The actor is the person who logs in:
    /// the inviter did nothing at this time.
    async fn refuse(&self, tx: &dyn Transaction, person: &PrincipalId, invitation: &Invitation, failure: InvitationFailure, now: DateTime<Utc>) -> Result<(), RepositoryError> {
        self.deps.invitations.set_failure_in(tx, invitation.id, failure).await?;
        let entry = AuditEntry {
            id: self.deps.ids.new_audit_id(),
            occurred_at: now,
            actor_prn: Some(person.canonical()),
            action: APPLY_AUDIT_ACTION.to_string(),
            resource_prn: Some(invitation.node.canonical()),
            outcome: AuditOutcome::Denied,
            determining_policies: Vec::new(),
            detail: serde_json::json!({
                "principal_prn": person.canonical(),
                "invitation_id": invitation.id,
                "role_key": invitation.role_key,
                "failure": failure.as_str(),
                "source": AUDIT_SOURCE,
            }),
            correlation_id: Some(self.deps.ids.new_correlation_id()),
        };
        self.deps.audit.record(tx, &entry).await
    }

    /// Writes one line for each invite of a committed login, and the rate-limited line that tells
    /// an operator why the provider's logins accept no invite. No line holds the email.
    fn log(&self, issuer: &Issuer, email: EmailVerification, outcomes: &[Outcome]) {
        for (id, failure) in outcomes {
            match failure {
                None => tracing::info!(invitation_id = %id, outcome = "applied", "a first login applied an invitation"),
                Some(failure) => tracing::info!(invitation_id = %id, outcome = failure.as_str(), "a first login did not apply an invitation"),
            }
        }
        if email == EmailVerification::Unknown
            && !outcomes.is_empty()
            && let Some(suppressed) = self.unknown_verification_log.admit_at(issuer.as_str(), (), Instant::now())
        {
            tracing::warn!(
                issuer = issuer.as_str(),
                suppressed,
                "an invitation was not applied: the access token has no email_verified claim; configure the provider to send it, or set assume_email_verified = true for the issuer if a person cannot choose their own email there"
            );
        }
    }
}

#[async_trait]
impl FirstLogin for FirstLoginService {
    async fn provision(&self, principal: &Principal, user: &User, identity: &ExternalIdentity, email: EmailVerification) -> Result<(), RepositoryError> {
        for _ in 0..MAX_TRIES {
            match self.attempt(principal, user, identity, email).await {
                Ok(None) => {}
                Ok(Some(outcomes)) => {
                    if outcomes.iter().any(|(_, failure)| failure.is_none()) {
                        self.deps.gen_bumper.bump().await;
                    }
                    self.log(&identity.issuer, email, &outcomes);
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
        Err(backend("the invitations changed during three tries of a first login"))
    }

    async fn lost_race(&self) {
        self.deps.gen_bumper.bump().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::fakes::{
        BumpSnapshotBumper, FakeAuditLog, FakeAuthorizer, FakeOutbox, FakeUnitOfWork, FixedClock, InMemoryInvitations, InMemoryMemberships, InMemoryRoleGrants, InMemoryTenancyPrincipals, SeqIds,
        TenancyStore, seed_org, seed_project, seed_team,
    };
    use chrono::{TimeDelta, TimeZone};
    use paigasus_iam_core::{Action, Authorizer, ConflictKind, Decision, Email, EventType, INVITATION_TTL_DAYS, OrganizationId, PrincipalKind, ProjectId, TeamId};
    use paigasus_kernel::Prn;

    const ISSUER: &str = "https://idp.example.com/realm";
    const EMAIL: &str = "anna@x.io";

    fn now() -> DateTime<Utc> {
        Utc.timestamp_opt(1_800_000_000, 0).unwrap()
    }

    fn principal_id(n: u128) -> PrincipalId {
        PrincipalId::from_prn(Prn::build("iam", "", None, "principal", Uuid::from_u128(n)).unwrap())
    }

    /// The person who logs in.
    fn person() -> PrincipalId {
        principal_id(500)
    }

    fn inviter() -> PrincipalId {
        principal_id(7)
    }

    /// Takes its place in `InMemoryInvitations::calls`, so a test can pin the order.
    struct FakeWriter {
        store: TenancyStore,
        invites: InMemoryInvitations,
        conflict: Option<ConflictKind>,
    }

    #[async_trait]
    impl FirstLoginWriter for FakeWriter {
        async fn provision_in(&self, _tx: &dyn Transaction, principal: &Principal, _user: &User, _identity: &ExternalIdentity) -> Result<(), RepositoryError> {
            self.invites.record("provision_in");
            if let Some(kind) = self.conflict {
                return Err(RepositoryError::Conflict(kind));
            }
            self.store.principals.lock().unwrap().insert(principal.id.uuid(), principal.id.canonical());
            Ok(())
        }
    }

    /// An authorizer that always fails.
    struct BrokenAuthorizer;

    #[async_trait]
    impl Authorizer for BrokenAuthorizer {
        async fn is_authorized(&self, _req: &AccessRequest) -> Result<Decision, AuthzError> {
            Err(AuthzError::Evaluation("broken".to_string()))
        }
        async fn decide_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
            self.is_authorized(req).await
        }
        async fn decide_uncached_unaudited(&self, req: &AccessRequest) -> Result<Decision, AuthzError> {
            self.is_authorized(req).await
        }
    }

    struct Fixture {
        svc: FirstLoginService,
        authz: FakeAuthorizer,
        store: TenancyStore,
        invites: InMemoryInvitations,
        grants: InMemoryRoleGrants,
        outbox: FakeOutbox,
        audit: FakeAuditLog,
        uow: FakeUnitOfWork,
        bumper: BumpSnapshotBumper,
        clock: FixedClock,
        org: OrganizationId,
        team: TeamId,
        project: ProjectId,
    }

    fn fixture() -> Fixture {
        fixture_with(true, None, None)
    }

    fn fixture_with(accepts: bool, conflict: Option<ConflictKind>, authorizer: Option<Arc<dyn Authorizer>>) -> Fixture {
        let store = TenancyStore::default();
        let org = seed_org(&store, 100);
        let team = seed_team(&store, &org, 101);
        let project = seed_project(&store, &team, 102);
        store.principals.lock().unwrap().insert(inviter().uuid(), inviter().canonical());
        let authz = FakeAuthorizer::default();
        for prn in [org.prn(), team.prn(), project.prn()] {
            authz.allow(Action::AttachMembership, prn);
            authz.allow(Action::GrantRole, prn);
        }
        let invites = InMemoryInvitations::with_store(store.clone());
        let grants = InMemoryRoleGrants::default();
        let outbox = FakeOutbox::default();
        let audit = FakeAuditLog::default();
        let uow = FakeUnitOfWork::default();
        let bumper = BumpSnapshotBumper::new(uow.clone());
        let clock = FixedClock::default();
        clock.set(now());
        let svc = FirstLoginService::new(FirstLoginDeps {
            writer: Arc::new(FakeWriter {
                store: store.clone(),
                invites: invites.clone(),
                conflict,
            }),
            invitations: Arc::new(invites.clone()),
            principals: Arc::new(InMemoryTenancyPrincipals(store.clone())),
            memberships: Arc::new(InMemoryMemberships(store.clone())),
            grants: Arc::new(grants.clone()),
            authorize: Authorize::new(authorizer.unwrap_or_else(|| Arc::new(authz.clone()))),
            uow: Arc::new(uow.clone()),
            outbox: Arc::new(outbox.clone()),
            audit: Arc::new(audit.clone()),
            gen_bumper: Arc::new(bumper.clone()),
            ids: Arc::new(SeqIds::default()),
            clock: Arc::new(clock.clone()),
            issuers: accepts.then(|| Issuer::parse(ISSUER).unwrap()).into_iter().collect(),
        });
        Fixture {
            svc,
            authz,
            store,
            invites,
            grants,
            outbox,
            audit,
            uow,
            bumper,
            clock,
            org,
            team,
            project,
        }
    }

    impl Fixture {
        async fn login(&self, email: EmailVerification) -> Result<(), RepositoryError> {
            let principal = Principal::new(person(), PrincipalKind::User, PrincipalStatus::Active, now(), now());
            let user = User::new(person(), Email::parse(EMAIL).unwrap(), "Anna".to_string(), None, None, now(), now());
            let identity = ExternalIdentity {
                id: Uuid::from_u128(501),
                principal_id: person(),
                issuer: Issuer::parse(ISSUER).unwrap(),
                subject: "anna".to_string(),
                created_at: now(),
                updated_at: now(),
            };
            self.svc.provision(&principal, &user, &identity, email).await
        }

        fn org_node(&self) -> TenancyNodeRef {
            TenancyNodeRef::Organization(self.org.clone())
        }

        fn team_node(&self) -> TenancyNodeRef {
            TenancyNodeRef::Team(self.team.clone())
        }

        /// The nodes of the person's memberships, sorted.
        fn member_of(&self) -> Vec<String> {
            let rows = self.store.memberships.lock().unwrap();
            let mut nodes: Vec<String> = rows.values().filter(|m| m.principal_id == person()).map(|m| m.node.canonical()).collect();
            nodes.sort();
            nodes
        }

        /// The `(role, scope)` pairs of the person's grants, sorted.
        fn granted(&self) -> Vec<(String, String)> {
            let rows = self.grants.0.lock().unwrap();
            let mut grants: Vec<(String, String)> = rows.values().filter(|g| g.principal == person()).map(|g| (g.role_key.clone(), g.scope.canonical_prn())).collect();
            grants.sort();
            grants
        }

        fn user_was_written(&self) -> bool {
            self.store.principals.lock().unwrap().contains_key(&person().uuid())
        }
    }

    fn sorted(nodes: &[&TenancyNodeRef]) -> Vec<String> {
        let mut nodes: Vec<String> = nodes.iter().map(|n| n.canonical()).collect();
        nodes.sort();
        nodes
    }

    fn invite(n: u128, node: &TenancyNodeRef, role_key: &str) -> Invitation {
        let created_at = now() - TimeDelta::days(1);
        Invitation {
            id: Uuid::from_u128(n),
            email: Email::parse(EMAIL).unwrap(),
            node: node.clone(),
            role_key: role_key.to_string(),
            invited_by: inviter(),
            created_at,
            expires_at: created_at + TimeDelta::days(INVITATION_TTL_DAYS),
            failure: None,
            link: None,
        }
    }

    #[tokio::test]
    async fn an_org_invite_gives_membership_and_role() {
        let f = fixture();
        f.invites.seed(invite(900, &f.org_node(), "org_admin"));
        f.login(EmailVerification::Verified).await.unwrap();
        assert_eq!(f.member_of(), vec![f.org.canonical()]);
        assert_eq!(f.granted(), vec![("org_admin".to_string(), f.org.canonical())]);
        let types: Vec<EventType> = f.outbox.0.lock().unwrap().iter().map(|e| e.event_type).collect();
        assert_eq!(types, vec![EventType::MembershipAttached, EventType::RoleGranted]);
        assert!(f.invites.all().is_empty());
        assert_eq!(f.uow.commits(), 1);
        // The lock is the first statement, and the user check comes before the insert.
        assert_eq!(f.invites.calls(), vec!["lock_email_in", "user_has_email_in", "provision_in", "live_in", "lock_node_in", "delete_in"]);
        // The decision is not an attempt of the inviter.
        assert!(f.authz.audited_checks().is_empty());
    }

    #[tokio::test]
    async fn a_team_invite_gives_the_org_membership_without_an_org_role() {
        let f = fixture();
        f.invites.seed(invite(900, &f.team_node(), "team_member"));
        f.login(EmailVerification::Verified).await.unwrap();
        assert_eq!(f.member_of(), sorted(&[&f.org_node(), &f.team_node()]));
        assert_eq!(f.granted(), vec![("team_member".to_string(), f.team.canonical())]);
    }

    #[tokio::test]
    async fn two_team_invites_of_one_org_attach_the_org_once() {
        let f = fixture();
        let second = seed_team(&f.store, &f.org, 103);
        f.authz.allow(Action::AttachMembership, second.prn());
        f.authz.allow(Action::GrantRole, second.prn());
        let second = TenancyNodeRef::Team(second);
        f.invites.seed(invite(900, &f.team_node(), "team_member"));
        f.invites.seed(invite(901, &second, "team_admin"));
        f.login(EmailVerification::Verified).await.unwrap();
        assert_eq!(f.member_of(), sorted(&[&f.org_node(), &f.team_node(), &second]));
        assert_eq!(f.granted().len(), 2);
        assert!(f.invites.all().is_empty());
    }

    #[tokio::test]
    async fn the_records_name_the_inviter_and_the_invite() {
        let f = fixture();
        f.invites.seed(invite(900, &f.team_node(), "team_admin"));
        f.login(EmailVerification::Verified).await.unwrap();
        let entries = f.audit.0.lock().unwrap();
        let actions: Vec<&str> = entries.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(actions, vec!["AttachMembership", "AttachMembership", "GrantRole"]);
        for e in entries.iter() {
            assert_eq!(e.actor_prn, Some(inviter().canonical()));
            assert_eq!(e.outcome, AuditOutcome::Committed);
            assert_eq!(e.detail["principal_prn"], person().canonical());
            assert_eq!(e.detail["invitation_id"], Uuid::from_u128(900).to_string());
            assert_eq!(e.detail["source"], "invitation");
            assert!(!e.detail.to_string().contains(EMAIL), "{}", e.detail);
        }
        for e in f.outbox.0.lock().unwrap().iter() {
            assert_eq!(e.actor_prn, Some(inviter().canonical()));
            // The provenance is in the audit record only. The event keeps its payload.
            assert!(e.payload.get("invitation_id").is_none(), "{}", e.payload);
        }
        for m in f.store.memberships.lock().unwrap().values() {
            assert_eq!(m.created_by, Some(inviter()));
        }
    }

    #[tokio::test]
    async fn the_failure_matrix() {
        use EmailVerification::{NotVerified, Unknown, Verified};
        type Prepare = fn(&Fixture);
        let nothing: Prepare = |_| {};
        let archive_team: Prepare = |f| f.store.teams.lock().unwrap().get_mut(&f.team.uuid()).unwrap().status = NodeStatus::Archived;
        let archive_org: Prepare = |f| f.store.orgs.lock().unwrap().get_mut(&f.org.uuid()).unwrap().status = NodeStatus::Archived;
        let cases: [(InvitationFailure, EmailVerification, &str, bool, Prepare); 6] = [
            (InvitationFailure::EmailNotVerified, NotVerified, "team_member", true, nothing),
            (InvitationFailure::EmailVerificationUnknown, Unknown, "team_member", true, nothing),
            (InvitationFailure::NodeArchived, Verified, "team_member", true, archive_team),
            (InvitationFailure::NodeArchived, Verified, "team_member", true, archive_org),
            (InvitationFailure::InviterNotPermitted, Verified, "team_member", false, nothing),
            (InvitationFailure::Internal, Verified, "retired_role", true, nothing),
        ];
        for (failure, email, role_key, permitted, prepare) in cases {
            let key = failure.as_str();
            let f = fixture_with(true, None, (!permitted).then(|| Arc::new(FakeAuthorizer::default()) as Arc<dyn Authorizer>));
            prepare(&f);
            f.invites.seed(invite(900, &f.team_node(), role_key));
            f.login(email).await.unwrap();

            let rows = f.invites.all();
            assert_eq!(rows.len(), 1, "{key}");
            assert_eq!(rows[0].failure, Some(failure));
            assert!(f.user_was_written(), "{key}");
            assert!(f.member_of().is_empty(), "{key}");
            assert!(f.granted().is_empty(), "{key}");
            assert!(f.outbox.0.lock().unwrap().is_empty(), "{key}");
            assert_eq!(f.uow.commits(), 1, "{key}");
            let entries = f.audit.0.lock().unwrap();
            assert_eq!(entries.len(), 1, "{key}");
            assert_eq!(entries[0].action, "ApplyInvitation");
            assert_eq!(entries[0].outcome, AuditOutcome::Denied);
            assert_eq!(entries[0].actor_prn, Some(person().canonical()));
            assert_eq!(entries[0].resource_prn, Some(f.team.canonical()));
            assert_eq!(entries[0].detail["failure"], key);
            assert_eq!(entries[0].detail["invitation_id"], Uuid::from_u128(900).to_string());
        }
    }

    /// Each right of § 7.1 is needed. Without one of them, the invite gives nothing.
    #[tokio::test]
    async fn the_inviter_needs_every_right_of_a_create() {
        let probe = fixture();
        let node = TenancyNodeRef::Project(probe.project.clone());
        let rights = required_rights(&node, "project_member");
        assert_eq!(
            rights.iter().map(|(action, prn)| (*action, prn.canonical())).collect::<Vec<_>>(),
            vec![
                (Action::AttachMembership, probe.project.canonical()),
                (Action::GrantRole, probe.project.canonical()),
                (Action::AttachMembership, probe.org.canonical()),
            ]
        );
        for missing in 0..rights.len() {
            let authz = FakeAuthorizer::default();
            for (_, (action, prn)) in rights.iter().enumerate().filter(|(i, _)| *i != missing) {
                authz.allow(*action, prn);
            }
            let f = fixture_with(true, None, Some(Arc::new(authz)));
            f.invites.seed(invite(900, &node, "project_member"));
            f.login(EmailVerification::Verified).await.unwrap();
            assert_eq!(f.invites.all()[0].failure, Some(InvitationFailure::InviterNotPermitted), "without {:?}", rights[missing].0);
            assert!(f.granted().is_empty());
        }
    }

    /// The authorizer allows everything here, because no Cedar policy reads the principal status.
    #[tokio::test]
    async fn a_disabled_inviter_gives_nothing() {
        let f = fixture();
        f.store.principal_statuses.lock().unwrap().insert(inviter().uuid(), PrincipalStatus::Disabled);
        assert_the_inviter_is_refused(&f).await;
    }

    #[tokio::test]
    async fn a_missing_inviter_gives_nothing() {
        let f = fixture();
        f.store.principals.lock().unwrap().remove(&inviter().uuid());
        assert_the_inviter_is_refused(&f).await;
    }

    async fn assert_the_inviter_is_refused(f: &Fixture) {
        f.invites.seed(invite(900, &f.org_node(), "org_admin"));
        f.login(EmailVerification::Verified).await.unwrap();
        assert!(f.user_was_written());
        assert!(f.member_of().is_empty(), "{:?}", f.member_of());
        assert!(f.granted().is_empty(), "{:?}", f.granted());
        assert_eq!(f.invites.all()[0].failure, Some(InvitationFailure::InviterNotPermitted));
    }

    #[tokio::test]
    async fn an_error_of_the_inviter_read_is_a_backend_error() {
        let f = fixture();
        // The fake answers a backend error for a stored PRN that does not parse.
        f.store.principals.lock().unwrap().insert(inviter().uuid(), "not a prn".to_string());
        f.invites.seed(invite(900, &f.org_node(), "org_member"));
        let err = f.login(EmailVerification::Verified).await.unwrap_err();
        assert!(matches!(err, RepositoryError::Backend(_)), "{err:?}");
        assert!(!f.user_was_written());
        assert_eq!(f.invites.all()[0].failure, None);
        // The read runs before the transaction, so no statement of the transaction ran.
        assert!(f.invites.calls().is_empty());
    }

    #[tokio::test]
    async fn an_authorizer_error_is_a_backend_error() {
        let f = fixture_with(true, None, Some(Arc::new(BrokenAuthorizer)));
        f.invites.seed(invite(900, &f.org_node(), "org_member"));
        let err = f.login(EmailVerification::Verified).await.unwrap_err();
        assert!(matches!(err, RepositoryError::Backend(_)), "{err:?}");
        assert!(!f.user_was_written());
        assert_eq!(f.invites.all()[0].failure, None);
        // The decision runs before the transaction, so no statement of the transaction ran.
        assert!(f.invites.calls().is_empty());
    }

    #[tokio::test]
    async fn an_archived_node_wins_over_a_denied_inviter() {
        let f = fixture_with(true, None, Some(Arc::new(FakeAuthorizer::default())));
        f.store.orgs.lock().unwrap().get_mut(&f.org.uuid()).unwrap().status = NodeStatus::Archived;
        f.invites.seed(invite(900, &f.org_node(), "org_member"));
        f.login(EmailVerification::Verified).await.unwrap();
        assert_eq!(f.invites.all()[0].failure, Some(InvitationFailure::NodeArchived));
    }

    #[tokio::test]
    async fn one_failed_invite_does_not_stop_the_others() {
        let f = fixture();
        // The org invite comes first, and it fails. The team invite still attaches the org.
        f.invites.seed(invite(900, &f.org_node(), "retired_role"));
        f.invites.seed(invite(901, &f.team_node(), "team_member"));
        f.login(EmailVerification::Verified).await.unwrap();
        assert_eq!(f.member_of(), sorted(&[&f.org_node(), &f.team_node()]));
        assert_eq!(f.granted(), vec![("team_member".to_string(), f.team.canonical())]);
        let rows = f.invites.all();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id, rows[0].failure), (Uuid::from_u128(900), Some(InvitationFailure::Internal)));
    }

    #[tokio::test]
    async fn an_issuer_that_cannot_accept_leaves_the_invite() {
        for email in [EmailVerification::Verified, EmailVerification::NotVerified, EmailVerification::Unknown] {
            let f = fixture_with(false, None, None);
            let row = invite(900, &f.org_node(), "org_admin");
            f.invites.seed(row.clone());
            f.login(email).await.unwrap();
            assert!(f.user_was_written());
            assert_eq!(f.invites.all(), vec![row]);
            assert!(f.member_of().is_empty() && f.granted().is_empty());
            assert!(f.audit.0.lock().unwrap().is_empty());
            // The lock is taken also here, so a create always sees the new user.
            assert_eq!(f.invites.calls()[0], "lock_email_in");
        }
    }

    #[tokio::test]
    async fn a_user_with_the_email_in_other_case_blocks_the_invite() {
        let f = fixture();
        f.invites.seed_user_email("ANNA@x.io");
        let row = invite(900, &f.org_node(), "org_admin");
        f.invites.seed(row.clone());
        f.login(EmailVerification::Verified).await.unwrap();
        assert!(f.user_was_written());
        assert!(f.member_of().is_empty() && f.granted().is_empty());
        assert_eq!(f.invites.all(), vec![row]);
    }

    /// The wait for the lock lasts past the expiry of the invite. The clock is read after the lock.
    #[tokio::test]
    async fn an_invite_that_expires_during_the_lock_wait_is_not_applied() {
        let f = fixture();
        let mut row = invite(900, &f.org_node(), "org_admin");
        row.expires_at = now() + TimeDelta::minutes(1);
        f.invites.seed(row.clone());
        f.invites.advance_clock_at_lock(f.clock.clone(), now() + TimeDelta::minutes(5));
        f.login(EmailVerification::Verified).await.unwrap();
        assert!(f.user_was_written());
        assert!(f.member_of().is_empty() && f.granted().is_empty());
        assert_eq!(f.invites.all(), vec![row]);
        assert_eq!(f.uow.commits(), 1);
    }

    #[tokio::test]
    async fn an_undecided_invite_starts_again() {
        let f = fixture();
        f.invites.arrive_at_lock(invite(900, &f.org_node(), "org_member"));
        f.login(EmailVerification::Verified).await.unwrap();
        assert_eq!(f.granted(), vec![("org_member".to_string(), f.org.canonical())]);
        assert_eq!(f.uow.commits(), 1);

        // A new row on each try.
        let f = fixture();
        f.invites.arrive_at_lock(invite(900, &f.org_node(), "org_member"));
        f.invites.arrive_at_lock(invite(901, &f.team_node(), "team_member"));
        f.invites.arrive_at_lock(invite(902, &TenancyNodeRef::Project(f.project.clone()), "project_member"));
        let err = f.login(EmailVerification::Verified).await.unwrap_err();
        assert!(matches!(err, RepositoryError::Backend(_)), "{err:?}");
        assert_eq!(f.uow.commits(), 0);
        assert_eq!(f.bumper.calls(), 0);
    }

    #[tokio::test]
    async fn the_bump_runs_after_the_commit() {
        let f = fixture();
        f.invites.seed(invite(900, &f.org_node(), "org_member"));
        f.login(EmailVerification::Verified).await.unwrap();
        assert_eq!(f.bumper.calls(), 1);
        assert_eq!(f.bumper.snapshot_at_bump(), Some(1));
    }

    #[tokio::test]
    async fn a_login_without_invites_does_not_bump() {
        let f = fixture();
        f.login(EmailVerification::Verified).await.unwrap();
        assert_eq!(f.uow.commits(), 1);
        assert_eq!(f.bumper.calls(), 0);
    }

    #[tokio::test]
    async fn a_conflict_does_not_bump_and_a_lost_race_does() {
        for kind in [ConflictKind::ExternalIdentityExists, ConflictKind::EmailTaken] {
            let f = fixture_with(true, Some(kind), None);
            f.invites.seed(invite(900, &f.org_node(), "org_member"));
            let err = f.login(EmailVerification::Verified).await.unwrap_err();
            assert!(matches!(err, RepositoryError::Conflict(k) if k == kind), "{err:?}");
            assert_eq!(f.bumper.calls(), 0, "a conflict alone is not a lost race");
            assert_eq!(f.uow.commits(), 0);
            assert!(f.granted().is_empty());

            f.svc.lost_race().await;
            assert_eq!(f.bumper.calls(), 1);
        }
    }

    #[tokio::test]
    async fn the_log_lines_name_the_invite_and_the_setting_but_not_the_email() {
        let (logs, _guard) = paigasus_logging::test_support::capture_logs();
        let f = fixture();
        f.invites.seed(invite(900, &f.org_node(), "org_member"));
        f.login(EmailVerification::Unknown).await.unwrap();
        f.invites.seed(invite(901, &f.team_node(), "team_member"));
        f.login(EmailVerification::Unknown).await.unwrap();
        let text = logs.text();
        assert!(text.contains(&Uuid::from_u128(900).to_string()) && text.contains("email_verification_unknown"), "{text}");
        assert_eq!(text.lines().filter(|l| l.contains("assume_email_verified")).count(), 1, "one line per issuer in the interval: {text}");
        assert!(text.contains(ISSUER), "{text}");
        assert!(!text.contains(EMAIL), "{text}");
    }
}
