// SPDX-License-Identifier: Apache-2.0

//! The first login of an invited person against real Postgres (SMA-930, spec 8.2). Each test
//! drives the real `AppState`: `state.invitations` makes the invite, and
//! `state.authn.resolve(token, Provisioning::Enabled)` is the first login, as in the middleware.
//!
//! The race tests run many rounds. Each round checks that the two sides agree.

mod support;

use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::id::KernelIdGenerator;
use paigasus_iam::application::authenticate_token::Provisioning;
use paigasus_iam::application::error::TenancyError;
use paigasus_iam::application::pagination::Page;
use paigasus_iam_core::{AccessRequest, Action, AuthnError, AuthnPrincipal, Authorizer, Effect, IdGenerator, InvitationFailure, InvitationState, PrincipalId, RequestContext, TenancyNodeRef};
use paigasus_kernel::Prn;
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement};
use serde_json::json;
use std::time::Duration;
use support::MockIdp;
use uuid::Uuid;

/// The rounds of a race test.
const ROUNDS: u32 = 20;

struct Harness {
    node: testcontainers::ContainerAsync<testcontainers_modules::postgres::Postgres>,
    db: DatabaseConnection,
    state: AppState,
    idp: MockIdp,
    admin: Prn,
    org: TenancyNodeRef,
    team: TenancyNodeRef,
    project: TenancyNodeRef,
}

async fn raw(db: &DatabaseConnection, sql: &str) {
    db.execute_raw(Statement::from_string(DbBackend::Postgres, sql.to_string())).await.unwrap();
}

async fn count(db: &DatabaseConnection, from: &str) -> i64 {
    let row = db.query_one_raw(Statement::from_string(DbBackend::Postgres, format!("SELECT count(*) AS n FROM {from}"))).await;
    row.unwrap().unwrap().try_get::<i64>("", "n").unwrap()
}

/// A fresh database with a platform admin, one organization, one team and one project.
async fn harness() -> Option<Harness> {
    let (node, db) = support::start_migrated_postgres().await?;
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.expect("AppState::new");
    let admin = support::provision_platform_admin(&state, &idp.bearer("admin", Some("admin@example.com"), "paigasus", 3600)).await;
    let org = support::seed_org_ref(&db).await;
    let team = support::seed_team_ref(&db, &org).await;
    let project = KernelIdGenerator.new_project_id(org.resource_uuid());
    raw(
        &db,
        &format!(
            r#"INSERT INTO "project" (id, team_id, org_id, prn, slug, name, status, created_at, updated_at)
               VALUES ('{}', '{}', '{}', '{}', 'project', 'Project', 'active', now(), now())"#,
            project.uuid(),
            team.resource_uuid(),
            org.resource_uuid(),
            project.canonical(),
        ),
    )
    .await;
    Some(Harness {
        node,
        db,
        state,
        idp,
        admin: Prn::parse(&admin).unwrap(),
        org,
        team,
        project: TenancyNodeRef::Project(project),
    })
}

/// Runs `side` after a head start of the other side that grows with the round. So the two
/// sides overlap at a different point in each round, and each side wins some rounds.
async fn after_head_start<T>(round: u32, side: impl Future<Output = T>) -> T {
    tokio::time::sleep(Duration::from_micros(u64::from(round) * 500)).await;
    side.await
}

impl Harness {
    /// A token of `email` with the claim `email_verified: true`. The subject is the email.
    fn token(&self, email: &str) -> String {
        self.idp.bearer_with(email, Some(email), "paigasus", 3600, json!({"email_verified": true}))
    }

    async fn invite(&self, node: &TenancyNodeRef, email: &str, role_key: &str) -> Uuid {
        let view = self.state.invitations.create(&self.admin, &node.canonical(), email, role_key).await.expect("create an invite");
        view.invitation.id
    }

    async fn login(&self, email: &str) -> Result<AuthnPrincipal, AuthnError> {
        self.state.authn.resolve(&self.token(email), Provisioning::Enabled).await
    }

    /// The state of every invite of `node`, as the list shows it.
    async fn states(&self, node: &TenancyNodeRef) -> Vec<InvitationState> {
        let views = self.state.invitations.list(&self.admin, &node.canonical(), Page::new(None, None).unwrap()).await.unwrap();
        views.iter().map(|v| v.invitation.state(v.user_exists, self.state.invitations.now())).collect()
    }

    /// The `(role, scope)` pairs of the grants, sorted.
    async fn grants(&self, person: &AuthnPrincipal) -> Vec<(String, String)> {
        let grants = self.state.role_grant_store.list_by_principal(&person.principal_id).await.unwrap();
        let mut pairs: Vec<_> = grants.into_iter().map(|g| (g.role_key, g.scope.canonical_prn())).collect();
        pairs.sort();
        pairs
    }

    async fn membership_count(&self, person: &AuthnPrincipal) -> i64 {
        count(&self.db, &format!("membership WHERE principal_id = '{}'", person.principal_id.uuid())).await
    }

    /// Whether the person has the whole access of one `org_member` invite. A part of it is a defect.
    async fn has_org_access(&self, person: &AuthnPrincipal) -> bool {
        let found = (self.membership_count(person).await, self.grants(person).await.len());
        assert!(found == (0, 0) || found == (1, 1), "a person has a part of the access: {found:?}");
        found == (1, 1)
    }

    async fn may_read_the_org(&self, person: &AuthnPrincipal) -> bool {
        let TenancyNodeRef::Organization(org) = &self.org else { unreachable!() };
        let request = AccessRequest {
            principal: person.principal_id.prn().clone(),
            action: Action::GetOrganization,
            resource: org.prn().clone(),
            context: RequestContext::empty(),
        };
        self.state.authz.is_authorized(&request).await.unwrap().effect == Effect::Allow
    }
}

#[tokio::test]
async fn an_org_a_team_and_a_project_invite_are_applied_together() {
    let Some(h) = harness().await else { return };
    // The project invite is the oldest one. The org invite must still come first.
    h.invite(&h.project, "anna@example.com", "project_member").await;
    h.invite(&h.team, "anna@example.com", "team_admin").await;
    h.invite(&h.org, "anna@example.com", "org_member").await;
    let person = h.login("anna@example.com").await.unwrap();

    assert_eq!(h.membership_count(&person).await, 3);
    let mut expected = vec![
        ("org_member".to_string(), h.org.canonical()),
        ("project_member".to_string(), h.project.canonical()),
        ("team_admin".to_string(), h.team.canonical()),
    ];
    expected.sort();
    assert_eq!(h.grants(&person).await, expected);
    assert_eq!(count(&h.db, "invitation").await, 0);

    let admin = h.admin.canonical();
    assert_eq!(count(&h.db, &format!("membership WHERE created_by = '{admin}'")).await, 3);
    let of_invite = format!(
        "actor_prn = '{admin}' AND detail::jsonb->>'source' = 'invitation' AND detail::jsonb->>'principal_prn' = '{}'",
        person.principal_id.canonical()
    );
    assert_eq!(count(&h.db, &format!("audit_log WHERE action = 'AttachMembership' AND {of_invite}")).await, 3);
    assert_eq!(count(&h.db, &format!("audit_log WHERE action = 'GrantRole' AND {of_invite}")).await, 3);
    assert_eq!(count(&h.db, "event_outbox WHERE event_type = 'iam.membership.attached'").await, 3);
    assert_eq!(count(&h.db, "event_outbox WHERE event_type = 'iam.role.granted'").await, 3);
}

#[tokio::test]
async fn the_invite_matches_a_different_letter_case() {
    let Some(h) = harness().await else { return };
    h.invite(&h.org, "Anna@Example.com", "org_member").await;
    let person = h.login("anna@example.COM").await.unwrap();
    assert!(h.has_org_access(&person).await);
}

#[tokio::test]
async fn an_expired_invite_gives_nothing() {
    let Some(h) = harness().await else { return };
    h.invite(&h.org, "anna@example.com", "org_member").await;
    raw(&h.db, "UPDATE invitation SET created_at = now() - interval '15 days', expires_at = now() - interval '1 day'").await;
    assert_eq!(h.states(&h.org).await, vec![InvitationState::Expired]);
    let person = h.login("anna@example.com").await.unwrap();
    assert!(!h.has_org_access(&person).await);
    assert_eq!(h.states(&h.org).await, vec![InvitationState::Failed(InvitationFailure::UserExists)]);
}

#[tokio::test]
async fn an_archived_parent_fails_the_invite() {
    let Some(h) = harness().await else { return };
    h.invite(&h.project, "anna@example.com", "project_member").await;
    raw(&h.db, &format!("UPDATE organization SET status = 'archived' WHERE id = '{}'", h.org.resource_uuid())).await;
    let person = h.login("anna@example.com").await.unwrap();
    assert_eq!(h.membership_count(&person).await, 0);
    assert!(h.grants(&person).await.is_empty());
    assert_eq!(h.states(&h.project).await, vec![InvitationState::Failed(InvitationFailure::NodeArchived)]);
}

#[tokio::test]
async fn a_retired_role_fails_the_invite_as_internal() {
    let Some(h) = harness().await else { return };
    h.invite(&h.org, "anna@example.com", "org_member").await;
    raw(
        &h.db,
        r#"INSERT INTO "policy" (policy_id, kind, source, system, created_at, updated_at)
           VALUES ('retired_role', 'template', 'permit(principal == ?principal, action, resource in ?resource);', false, now(), now())"#,
    )
    .await;
    raw(
        &h.db,
        r#"INSERT INTO "role" (key, template_id, scope_kinds, system, created_at) VALUES ('retired_role', 'retired_role', '[]', false, now())"#,
    )
    .await;
    raw(&h.db, "UPDATE invitation SET role_key = 'retired_role'").await;
    let person = h.login("anna@example.com").await.unwrap();
    assert!(!h.has_org_access(&person).await);
    assert_eq!(h.states(&h.org).await, vec![InvitationState::Failed(InvitationFailure::Internal)]);
}

/// The verification failures, and an inviter who lost the admin role after the invite. The real
/// Cedar authorizer decides on the inviter here.
#[tokio::test]
async fn a_refused_invite_stores_its_failure_and_one_audit_record() {
    let Some(h) = harness().await else { return };
    let refused = async |email: &str, token: String, failure: InvitationFailure| {
        let person = h.state.authn.resolve(&token, Provisioning::Enabled).await.unwrap();
        assert!(!h.has_org_access(&person).await, "{failure:?}");
        let stored = format!("invitation WHERE email = '{email}' AND failure = '{}'", failure.as_str());
        assert_eq!(count(&h.db, &stored).await, 1, "{failure:?}");
        let audited = format!(
            "audit_log WHERE action = 'ApplyInvitation' AND outcome = 'denied' AND actor_prn = '{}' AND detail::jsonb->>'failure' = '{}'",
            person.principal_id.canonical(),
            failure.as_str()
        );
        assert_eq!(count(&h.db, &audited).await, 1, "{failure:?}");
    };

    h.invite(&h.org, "no@example.com", "org_member").await;
    let token = h.idp.bearer_with("no", Some("no@example.com"), "paigasus", 3600, json!({"email_verified": false}));
    refused("no@example.com", token, InvitationFailure::EmailNotVerified).await;

    h.invite(&h.org, "absent@example.com", "org_member").await;
    let token = h.idp.bearer("absent", Some("absent@example.com"), "paigasus", 3600);
    refused("absent@example.com", token, InvitationFailure::EmailVerificationUnknown).await;

    h.invite(&h.org, "late@example.com", "org_admin").await;
    for grant in h.state.role_grant_store.list_by_principal(&PrincipalId::from_prn(h.admin.clone())).await.unwrap() {
        h.state.role_grant_store.revoke(grant.id).await.unwrap();
    }
    refused("late@example.com", h.token("late@example.com"), InvitationFailure::InviterNotPermitted).await;
}

/// An archive sets the principal to `disabled` and leaves its grants, and no Cedar policy reads the
/// status. So the grants of the archived service account alone would still allow the invite.
#[tokio::test]
async fn an_invite_of_an_archived_service_account_gives_nothing() {
    let Some(h) = harness().await else { return };
    let account = h.state.service_accounts.create(&h.admin, h.org.clone(), "inviter").await.expect("create the service account");
    let inviter = account.account.principal_id;
    h.state.roles.grant(&h.admin, &inviter.canonical(), "org_admin", &h.org.canonical()).await.expect("grant org_admin");
    h.state
        .invitations
        .create(inviter.prn(), &h.org.canonical(), "anna@example.com", "org_admin")
        .await
        .expect("the active service account invites");
    h.state.service_accounts.archive(&h.admin, &inviter).await.expect("archive the service account");
    assert_eq!(h.state.role_grant_store.list_by_principal(&inviter).await.unwrap().len(), 1, "the archive leaves the grant");

    let person = h.login("anna@example.com").await.unwrap();
    assert_eq!(count(&h.db, &format!("principal WHERE id = '{}'", person.principal_id.uuid())).await, 1);
    assert_eq!(h.membership_count(&person).await, 0);
    assert!(h.grants(&person).await.is_empty());
    assert_eq!(h.states(&h.org).await, vec![InvitationState::Failed(InvitationFailure::InviterNotPermitted)]);
}

#[tokio::test]
async fn a_backend_error_leaves_no_user() {
    let Some(h) = harness().await else { return };
    h.invite(&h.org, "anna@example.com", "org_member").await;
    let before = count(&h.db, "principal").await;
    raw(
        &h.db,
        "CREATE FUNCTION refuse_grant() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused by the test'; END $$",
    )
    .await;
    raw(&h.db, "CREATE TRIGGER refuse_grant BEFORE INSERT ON role_grant FOR EACH ROW EXECUTE FUNCTION refuse_grant()").await;

    let err = h.login("anna@example.com").await.unwrap_err();
    assert!(matches!(err, AuthnError::Backend(_)), "{err:?}");
    assert_eq!(count(&h.db, "principal").await, before);
    assert_eq!(count(&h.db, r#""user" WHERE email = 'anna@example.com'"#).await, 0);
    assert_eq!(count(&h.db, "external_identity WHERE subject = 'anna@example.com'").await, 0);
    assert_eq!(count(&h.db, "membership").await, 0);
    assert_eq!(h.states(&h.org).await, vec![InvitationState::Pending]);

    raw(&h.db, "DROP TRIGGER refuse_grant ON role_grant").await;
    let person = h.login("anna@example.com").await.unwrap();
    assert!(h.has_org_access(&person).await);
}

#[tokio::test]
async fn two_first_requests_at_once_give_one_user_with_access() {
    let Some(h) = harness().await else { return };
    for round in 0..ROUNDS {
        let email = format!("twice-{round}@example.com");
        h.invite(&h.org, &email, "org_member").await;
        let (first, second) = tokio::join!(
            async {
                let person = h.login(&email).await.unwrap();
                assert!(h.may_read_the_org(&person).await, "round {round}: the first request is authorized");
                person
            },
            async {
                let person = h.login(&email).await.unwrap();
                assert!(h.may_read_the_org(&person).await, "round {round}: the second request is authorized");
                person
            }
        );
        assert_eq!(first.principal_id, second.principal_id, "round {round}");
        assert!(h.has_org_access(&first).await, "round {round}");
        assert_eq!(count(&h.db, &format!(r#""user" WHERE email = '{email}'"#)).await, 1, "round {round}");
    }
}

#[tokio::test]
async fn an_invite_and_a_first_login_at_once_never_miss() {
    let Some(h) = harness().await else { return };
    for round in 0..ROUNDS {
        let email = format!("race-{round}@example.com");
        let org = h.org.canonical();
        let (created, person) = tokio::join!(h.state.invitations.create(&h.admin, &org, &email, "org_member"), after_head_start(round, h.login(&email)));
        let access = h.has_org_access(&person.unwrap()).await;
        match created {
            Ok(_) => assert!(access, "round {round}: the create answered ok, and the person has no access"),
            Err(TenancyError::UserAlreadyExists) => assert!(!access, "round {round}: the create answered user-already-exists, and the person has access"),
            Err(e) => panic!("round {round}: {e:?}"),
        }
    }
}

#[tokio::test]
async fn a_cancel_and_a_first_login_at_once_agree() {
    let Some(h) = harness().await else { return };
    for round in 0..ROUNDS {
        let email = format!("cancel-{round}@example.com");
        let id = h.invite(&h.org, &email, "org_member").await;
        let (cancelled, person) = tokio::join!(after_head_start(round, h.state.invitations.cancel(&h.admin, id)), h.login(&email));
        let access = h.has_org_access(&person.unwrap()).await;
        match cancelled {
            Ok(()) => assert!(!access, "round {round}: the cancel answered ok, and the person has access"),
            Err(TenancyError::NotFound) => assert!(access, "round {round}: the cancel answered not-found, and the person has no access"),
            Err(e) => panic!("round {round}: {e:?}"),
        }
    }
}

/// The race tests above accept each winner, so one side could win every round. Here each order
/// runs one time without an overlap, and it has only one correct result.
#[tokio::test]
async fn each_fixed_order_of_an_invite_a_cancel_and_a_first_login_has_one_result() {
    let Some(h) = harness().await else { return };
    let org = h.org.canonical();

    let id = h.invite(&h.org, "cancel-login@example.com", "org_member").await;
    h.state.invitations.cancel(&h.admin, id).await.expect("the cancel comes first");
    let person = h.login("cancel-login@example.com").await.unwrap();
    assert!(!h.has_org_access(&person).await, "cancel, then login");

    let id = h.invite(&h.org, "login-cancel@example.com", "org_member").await;
    let person = h.login("login-cancel@example.com").await.unwrap();
    let err = h.state.invitations.cancel(&h.admin, id).await.unwrap_err();
    assert!(matches!(err, TenancyError::NotFound), "login, then cancel: {err:?}");
    assert!(h.has_org_access(&person).await, "login, then cancel");

    h.invite(&h.org, "invite-login@example.com", "org_member").await;
    let person = h.login("invite-login@example.com").await.unwrap();
    assert!(h.has_org_access(&person).await, "invite, then login");

    let person = h.login("login-invite@example.com").await.unwrap();
    let err = h.state.invitations.create(&h.admin, &org, "login-invite@example.com", "org_member").await.unwrap_err();
    assert!(matches!(err, TenancyError::UserAlreadyExists), "login, then invite: {err:?}");
    assert!(!h.has_org_access(&person).await, "login, then invite");
}

/// Another user already has the email in another letter case, so this is not the first login of
/// that email. `create` refuses such an invite, so the test writes the row. The inviter is the
/// admin, so only the guard on the existing user can stop the invite.
#[tokio::test]
async fn an_existing_user_in_another_letter_case_blocks_the_invite() {
    let Some(h) = harness().await else { return };
    let other = h.login("ANNA@example.com").await.unwrap();
    assert_eq!(count(&h.db, r#""user" WHERE email = 'ANNA@example.com'"#).await, 1);
    raw(
        &h.db,
        &format!(
            "INSERT INTO invitation (id, email, email_key, org_id, role_key, invited_by, created_at, expires_at)
             VALUES ('{}', 'anna@example.com', 'anna@example.com', '{}', 'org_member', '{}', now(), now() + interval '14 days')",
            Uuid::from_u128(1),
            h.org.resource_uuid(),
            h.admin.canonical(),
        ),
    )
    .await;

    let person = h.login("anna@example.com").await.unwrap();
    assert_ne!(person.principal_id, other.principal_id);
    assert_eq!(count(&h.db, r#""user" WHERE email = 'anna@example.com'"#).await, 1);
    for who in [&person, &other] {
        assert_eq!(h.membership_count(who).await, 0);
        assert!(h.grants(who).await.is_empty());
    }
    assert_eq!(count(&h.db, "invitation WHERE email_key = 'anna@example.com' AND failure IS NULL AND expires_at > now()").await, 1);
}

/// `AppState::new` must attach the first login with DPoP on, too.
#[tokio::test]
async fn an_app_state_with_dpop_on_applies_the_invite() {
    let Some(h) = harness().await else { return };
    h.invite(&h.org, "anna@example.com", "org_member").await;
    let state = AppState::new(h.db.clone(), &support::test_config_dpop(&h.idp)).await.expect("AppState::new");
    assert!(state.authn.dpop_enabled());
    let person = state.authn.resolve(&h.token("anna@example.com"), Provisioning::Enabled).await.unwrap();
    assert!(h.has_org_access(&person).await);
}

/// A first login that reads through the pool inside its transaction would wait for itself here.
#[tokio::test]
async fn one_pool_connection_is_enough() {
    let Some(h) = harness().await else { return };
    h.invite(&h.org, "anna@example.com", "org_member").await;
    h.invite(&h.project, "anna@example.com", "project_member").await;
    let mut options = ConnectOptions::new(support::connection_url(&h.node).await);
    options.max_connections(1);
    let db = Database::connect(options).await.unwrap();
    let state = AppState::new(db, &support::test_config(&h.idp)).await.expect("AppState::new");
    let token = h.token("anna@example.com");
    let person = tokio::time::timeout(Duration::from_secs(30), state.authn.resolve(&token, Provisioning::Enabled))
        .await
        .expect("the first login finishes with one connection")
        .unwrap();
    assert_eq!(h.membership_count(&person).await, 2);
    assert_eq!(h.grants(&person).await.len(), 2);
}

#[tokio::test]
async fn introspect_does_not_apply_an_invite() {
    let Some(h) = harness().await else { return };
    h.invite(&h.org, "anna@example.com", "org_member").await;
    let err = h.state.authn.introspect(&h.token("anna@example.com")).await.unwrap_err();
    assert!(matches!(err, AuthnError::IdentityNotProvisioned), "{err:?}");
    assert_eq!(count(&h.db, r#""user" WHERE email = 'anna@example.com'"#).await, 0);
    assert_eq!(h.states(&h.org).await, vec![InvitationState::Pending]);
}
