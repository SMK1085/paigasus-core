// SPDX-License-Identifier: Apache-2.0

//! The permission for one agent (SMA-1073), against a real Postgres and a real Redis (Docker).
//!
//! IAM stores no agent. The slice of an agent is the agent, the organization in its PRN, `Root` and
//! the principal. These tests prove three things:
//!
//! - the slice loader, the slice cache and the engine work for a resource that IAM does not store;
//! - `agent_user` at one agent or at an organization permits exactly the agents of that scope, also
//!   when two organizations have an agent with the same UUID;
//! - each wrong request is a refusal or a denial, and never an internal error.

mod support;

use axum::Router;
use axum::http::StatusCode;
use paigasus_iam::adapters::authz::{Generations, SliceCache};
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::{Migrator, PgEntitySliceLoader, PgPolicyStore, SeaOrmUnitOfWork};
use paigasus_iam::config::{AuthzCacheBackend, AuthzCacheConfig, IamConfig};
use paigasus_iam_core::authz::engine::DEFAULT_DENY_MARKER;
use paigasus_iam_core::authz::model::ContextValue;
use paigasus_iam_core::authz::roles::FORBID_ARCHIVED_WRITES_ID;
use paigasus_iam_core::{AgentId, AuthzError, EntitySliceLoader, GrantScope, PolicyStore, PrincipalId, RoleGrant, UnitOfWork};
use paigasus_kernel::{Prn, to_cedar_uid};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use std::sync::Arc;
use support::{app_with_config, provision, provision_platform_admin, seed_org_role, send};
use uuid::Uuid;

/// The UUID of the agent that each organization of these tests has.
const AGENT_A: Uuid = Uuid::from_u128(0x0190_a1f8_0000_7000_8000_0000_0000_000a);
const AGENT_B: Uuid = Uuid::from_u128(0x0190_a1f8_0000_7000_8000_0000_0000_000b);

fn uid(prn: &Prn) -> (String, String) {
    let u = to_cedar_uid(prn);
    (u.entity_type, u.entity_id)
}

fn org_uuid(org_prn: &str) -> Uuid {
    Prn::parse(org_prn).unwrap().resource_id()
}

fn agent(org_prn: &str, id: Uuid) -> String {
    AgentId::from_parts(org_uuid(org_prn), id).canonical()
}

/// The test configuration with the setting that permits a grant at one agent.
fn agent_config(idp: &support::MockIdp) -> IamConfig {
    let mut cfg = support::test_config(idp);
    cfg.authz.agent_grants_enabled = true;
    cfg
}

/// One IAM with a platform admin, one user `alice` that has no grant, and a token of `bob`, who is
/// not in the database.
struct World {
    app: Router,
    state: AppState,
    admin: String,
    alice: String,
    alice_prn: String,
    bob: String,
}

impl World {
    async fn new(app: Router, state: AppState, idp: &support::MockIdp) -> Self {
        let admin = idp.bearer("agent-admin", Some("agent-admin@example.com"), "paigasus", 3600);
        provision_platform_admin(&state, &admin).await;
        let alice = idp.bearer("alice", Some("alice@example.com"), "paigasus", 3600);
        let alice_prn = provision(&state, &alice).await;
        let bob = idp.bearer("bob", Some("bob@example.com"), "paigasus", 3600);
        World {
            app,
            state,
            admin,
            alice,
            alice_prn,
            bob,
        }
    }

    /// Makes an organization. Returns its PRN and the PRN of its default team.
    async fn org(&self, slug: &str) -> (String, String) {
        let (status, body) = send(&self.app, "POST", "/v1/organizations", Some(json!({"slug": slug, "name": slug})), Some(&self.admin)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        (body["organization"]["prn"].as_str().unwrap().to_string(), body["default_team"]["prn"].as_str().unwrap().to_string())
    }

    async fn grant_as(&self, token: &str, role_key: &str, scope_prn: &str) -> (StatusCode, Value) {
        send(
            &self.app,
            "POST",
            "/v1/authz/role-grants",
            Some(json!({"principal_prn": self.alice_prn, "role_key": role_key, "scope_prn": scope_prn})),
            Some(token),
        )
        .await
    }

    /// Grants `role_key` to alice as the platform admin. Returns the id of the grant.
    async fn grant(&self, role_key: &str, scope_prn: &str) -> String {
        let (status, body) = self.grant_as(&self.admin, role_key, scope_prn).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().unwrap().to_string()
    }

    /// The decision for alice, who asks about their own access. The status is always 200.
    async fn decide(&self, action: &str, resource_prn: &str, context: Value) -> (bool, Value) {
        let (status, body) = send(
            &self.app,
            "POST",
            "/v1/authz/is-authorized",
            Some(json!({"principal_prn": self.alice_prn, "action": action, "resource_prn": resource_prn, "context": context})),
            Some(&self.alice),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "a denial is an answer, not an error: {body}");
        (body["allowed"].as_bool().unwrap(), body["determining_policies"].clone())
    }

    async fn can_invoke(&self, agent_prn: &str) -> bool {
        self.decide("InvokeAgent", agent_prn, json!({"entry_path": "interactive"})).await.0
    }

    async fn set_archived(&self, org_prn: &str, archived: bool) {
        let verb = if archived { "archive" } else { "restore" };
        let (status, body) = send(&self.app, "POST", &format!("/v1/organizations/{}/{verb}", org_uuid(org_prn)), None, Some(&self.admin)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

async fn start_world() -> Option<(impl Sized, DatabaseConnection, World)> {
    let (node, db) = support::start_migrated_postgres().await?;
    let idp = support::start_mock_idp().await;
    let (app, state) = app_with_config(db.clone(), &agent_config(&idp)).await;
    let world = World::new(app, state, &idp).await;
    Some(((node, idp), db, world))
}

// --- The proof: a resource that IAM does not store, in the loader and in the caches ----------

#[tokio::test]
async fn the_slice_of_an_agent_has_the_organization_of_its_prn_as_parent() {
    let Some((_keep, db, w)) = start_world().await else { return };
    let (org_prn, _) = w.org("slice-org").await;
    let org = Prn::parse(&org_prn).unwrap();
    let agent_prn = Prn::parse(&agent(&org_prn, AGENT_A)).unwrap();
    let alice = Prn::parse(&w.alice_prn).unwrap();
    let loader = PgEntitySliceLoader::new(db, Generations::memory());

    for status in ["active", "archived"] {
        w.set_archived_if(&org_prn, status).await;
        let slice = loader.load(&agent_prn, &alice).await.unwrap();
        assert_eq!(slice.entities.len(), 4, "Root, agent, organization, principal: {:?}", slice.entities);
        let find = |id: &(String, String)| slice.entities.iter().find(|e| &e.uid == id).unwrap_or_else(|| panic!("no {id:?}"));
        let agent_entity = find(&uid(&agent_prn));
        assert_eq!(agent_entity.uid.0, "Pgs::Agents::Agent");
        assert_eq!(agent_entity.parents, vec![uid(&org)]);
        assert_eq!(agent_entity.attrs["effective_status"], ContextValue::Str(status.to_string()));
        assert_eq!(find(&uid(&org)).attrs["effective_status"], ContextValue::Str(status.to_string()));
    }
}

impl World {
    async fn set_archived_if(&self, org_prn: &str, status: &str) {
        if status == "archived" {
            self.set_archived(org_prn, true).await;
        }
    }
}

/// An organization that is not in the database, and an agent PRN with a wrong form, give
/// `ResourceNotFound`. The authorizer makes a denial from it.
#[tokio::test]
async fn an_agent_prn_that_names_no_agent_is_resource_not_found() {
    let Some((_keep, db, w)) = start_world().await else { return };
    let (org_prn, _) = w.org("form-org").await;
    let alice = Prn::parse(&w.alice_prn).unwrap();
    let loader = PgEntitySliceLoader::new(db, Generations::memory());
    for prn in [
        AgentId::from_parts(Uuid::from_u128(0xdead), AGENT_A).prn().clone(),
        Prn::build("agents", "eu", Some(org_uuid(&org_prn)), "agent", AGENT_A).unwrap(),
        Prn::build("agents", "", None, "agent", AGENT_A).unwrap(),
    ] {
        let err = loader.load(&prn, &alice).await.expect_err("no slice");
        assert!(matches!(err, AuthzError::ResourceNotFound(_)), "{}: {err:?}", prn.canonical());
    }
}

/// The Redis slice cache gives back the slice of an agent without a change. The agents of two
/// organizations with the same UUID have two cache entries.
#[tokio::test]
async fn the_slice_of_an_agent_survives_the_redis_cache() {
    let Some((_keep, db, w)) = start_world().await else { return };
    let Some((_redis, url)) = support::docker::start_redis_or_skip("authz_agent_scope").await else {
        return;
    };
    let (org_x, _) = w.org("cache-x").await;
    let (org_y, _) = w.org("cache-y").await;
    let alice = Prn::parse(&w.alice_prn).unwrap();
    let loader: Arc<dyn EntitySliceLoader> = Arc::new(PgEntitySliceLoader::new(db, Generations::memory()));
    let cache = SliceCache::connect(loader.clone(), &url, 3600).await.unwrap();

    for org in [&org_x, &org_y] {
        let prn = Prn::parse(&agent(org, AGENT_A)).unwrap();
        let direct = loader.load(&prn, &alice).await.unwrap();
        assert_eq!(cache.load(&prn, &alice).await.unwrap(), direct, "a miss");
        assert_eq!(cache.load(&prn, &alice).await.unwrap(), direct, "a hit");
    }
}

/// The complete path with the Redis backend: the decision cache, the slice cache and the policy
/// snapshot. Each question is asked two times, so that the second answer comes from the cache.
#[tokio::test]
async fn the_decisions_are_correct_with_the_redis_backend() {
    let Some((_keep, _db, w)) = start_redis_world().await else { return };
    let (org_x, _) = w.org("redis-x").await;
    let (org_y, _) = w.org("redis-y").await;
    let (a_x, a_y) = (agent(&org_x, AGENT_A), agent(&org_y, AGENT_A));

    assert!(!w.can_invoke(&a_x).await, "no grant");
    let grant_id = w.grant("agent_user", &a_x).await;
    for _ in 0..2 {
        assert!(w.can_invoke(&a_x).await, "the grant is visible immediately");
        assert!(!w.can_invoke(&a_y).await, "the same UUID in a different organization");
    }
    w.set_archived(&org_x, true).await;
    for _ in 0..2 {
        assert!(!w.can_invoke(&a_x).await, "the organization is archived");
    }
    w.set_archived(&org_x, false).await;
    assert!(w.can_invoke(&a_x).await, "the organization is active again");

    let (status, body) = send(&w.app, "DELETE", &format!("/v1/authz/role-grants/{grant_id}"), None, Some(&w.admin)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(!w.can_invoke(&a_x).await, "the grant is revoked");
}

// --- The acceptance criteria -----------------------------------------------------------------

#[tokio::test]
async fn agent_user_at_one_agent_permits_only_that_agent() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, team_x) = w.org("one-x").await;
    let (org_y, _) = w.org("one-y").await;
    let a_x = agent(&org_x, AGENT_A);
    let grant_id = w.grant("agent_user", &a_x).await;

    let (allowed, policies) = w.decide("InvokeAgent", &a_x, json!({"entry_path": "interactive"})).await;
    assert!(allowed);
    assert_eq!(policies, json!([format!("grant:{grant_id}")]));
    assert!(!w.can_invoke(&agent(&org_x, AGENT_B)).await, "agent B of the same organization");
    assert!(!w.can_invoke(&agent(&org_y, AGENT_A)).await, "the same UUID in a different organization");
    // The grant gives nothing at the organization or below it.
    for (action, resource) in [
        ("GetOrganization", &org_x),
        ("ReadAgents", &org_x),
        ("ListRoleGrants", &org_x),
        ("GetTeam", &team_x),
        ("GrantRole", &a_x),
    ] {
        assert!(!w.decide(action, resource, json!({})).await.0, "{action} at {resource}");
    }
}

#[tokio::test]
async fn agent_user_at_the_organization_permits_each_agent_of_it() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("all-x").await;
    let (org_y, _) = w.org("all-y").await;
    w.grant("agent_user", &org_x).await;
    assert!(w.can_invoke(&agent(&org_x, AGENT_A)).await);
    assert!(w.can_invoke(&agent(&org_x, AGENT_B)).await);
    assert!(!w.can_invoke(&agent(&org_y, AGENT_A)).await, "an agent of a different organization");
}

/// `org_admin` and `org_member` do not hold `InvokeAgent`.
#[tokio::test]
async fn the_organization_roles_do_not_permit_an_agent() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("roles-x").await;
    for role_key in ["org_admin", "org_member", "agent_admin", "external_agent_registrar"] {
        seed_org_role(&w.state, &w.alice_prn, &org_x, role_key).await;
        assert!(!w.can_invoke(&agent(&org_x, AGENT_A)).await, "{role_key}");
    }
}

#[tokio::test]
async fn an_agent_of_an_archived_organization_is_denied_and_the_grant_stays() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("arch-x").await;
    let a = agent(&org_x, AGENT_A);
    w.grant("agent_user", &a).await;
    assert!(w.can_invoke(&a).await);
    w.set_archived(&org_x, true).await;
    let (allowed, policies) = w.decide("InvokeAgent", &a, json!({})).await;
    assert!(!allowed);
    assert_eq!(policies, json!([FORBID_ARCHIVED_WRITES_ID]));
    // No new grant at an agent of an archived organization.
    let (status, body) = w.grant_as(&w.admin, "agent_user", &agent(&org_x, AGENT_B)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    w.set_archived(&org_x, false).await;
    assert!(w.can_invoke(&a).await);
}

/// `IsAuthorized` on an agent that no organization has is a denial with HTTP 200 (`World::decide`
/// checks the status). Also for the platform admin, who has each action.
#[tokio::test]
async fn an_agent_of_a_missing_organization_is_a_denial() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("miss-x").await;
    w.grant("platform_admin", &paigasus_iam_core::authz::model::root_prn().canonical()).await;
    assert!(w.can_invoke(&agent(&org_x, AGENT_A)).await, "sanity: the platform admin can call an agent");
    for prn in [
        AgentId::from_parts(Uuid::from_u128(0xdead), AGENT_A).canonical(),
        Prn::build("agents", "eu", Some(org_uuid(&org_x)), "agent", AGENT_A).unwrap().canonical(),
        Prn::build("agents", "", None, "agent", AGENT_A).unwrap().canonical(),
    ] {
        assert!(!w.can_invoke(&prn).await, "{prn}");
    }
}

#[tokio::test]
async fn the_context_of_the_request_gives_a_decision() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("ctx-x").await;
    let a = agent(&org_x, AGENT_A);
    // With no grant the answer is the default denial, not an evaluation error.
    let (allowed, policies) = w.decide("InvokeAgent", &a, json!({"entry_path": "interactive"})).await;
    assert!(!allowed);
    assert_eq!(policies, json!([DEFAULT_DENY_MARKER]));
    w.grant("agent_user", &a).await;
    for context in [
        json!({}),
        json!({"entry_path": "agent_call"}),
        json!({"entry_path": "interactive", "attended": "true", "via_agent": "x"}),
    ] {
        assert!(w.decide("InvokeAgent", &a, context.clone()).await.0, "{context}");
    }
}

// --- Who can grant, and at which scope -------------------------------------------------------

/// The holder of `GrantRole` at the organization can grant, list and revoke at an agent of it, and
/// not at an agent of a different organization. A caller with no `GrantRole` can do none of it.
#[tokio::test]
async fn grant_role_at_the_organization_manages_the_grants_of_its_agents() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("mgr-x").await;
    let (org_y, _) = w.org("mgr-y").await;
    let a_x = agent(&org_x, AGENT_A);

    // Alice has no `GrantRole`. A grant to alice by alice is refused.
    let (status, body) = w.grant_as(&w.alice, "agent_user", &a_x).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // `agent_user` does not give the right to grant `agent_user`.
    let own = w.grant("agent_user", &a_x).await;
    let (status, body) = w.grant_as(&w.alice, "agent_user", &agent(&org_x, AGENT_B)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let list = format!("/v1/authz/role-grants?scope_prn={a_x}");
    let (status, body) = send(&w.app, "GET", &list, None, Some(&w.alice)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = send(&w.app, "DELETE", &format!("/v1/authz/role-grants/{own}"), None, Some(&w.alice)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // Now alice is an admin of organization X only.
    seed_org_role(&w.state, &w.alice_prn, &org_x, "org_admin").await;
    let (status, body) = w.grant_as(&w.alice, "agent_user", &agent(&org_x, AGENT_B)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(w.can_invoke(&agent(&org_x, AGENT_B)).await);
    let (status, body) = send(&w.app, "GET", &list, None, Some(&w.alice)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ids: Vec<&str> = body.as_array().or_else(|| body["grants"].as_array()).unwrap().iter().map(|g| g["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [own.as_str()], "only the grant at agent A: {body}");
    let (status, body) = send(&w.app, "DELETE", &format!("/v1/authz/role-grants/{own}"), None, Some(&w.alice)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(!w.can_invoke(&a_x).await);

    // The agent of organization Y has the same UUID.
    let (status, body) = w.grant_as(&w.alice, "agent_user", &agent(&org_y, AGENT_A)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(!w.can_invoke(&agent(&org_y, AGENT_A)).await);
}

/// Each role that has no action on an agent is refused at an agent. `agent_user` is refused at a
/// team, at a project and at `Root`. No refused grant is stored.
#[tokio::test]
async fn a_grant_at_a_scope_that_the_role_does_not_permit_is_refused() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, team_x) = w.org("kind-x").await;
    let (status, body) = send(
        &w.app,
        "POST",
        &format!("/v1/teams/{}/projects", org_uuid(&team_x)),
        Some(json!({"slug": "p", "name": "P"})),
        Some(&w.admin),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let project_x = body["prn"].as_str().unwrap().to_string();
    let a_x = agent(&org_x, AGENT_A);

    for role in paigasus_iam_core::authz::roles::system_roles() {
        if role.key != "agent_user" {
            let (status, body) = w.grant_as(&w.admin, &role.key, &a_x).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{} at an agent: {body}", role.key);
        }
    }
    for scope in [team_x, project_x, paigasus_iam_core::authz::model::root_prn().canonical()] {
        let (status, body) = w.grant_as(&w.admin, "agent_user", &scope).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "agent_user at {scope}: {body}");
    }
    let alice = PrincipalId::from_prn(Prn::parse(&w.alice_prn).unwrap());
    assert_eq!(w.state.role_grant_store.list_by_principal(&alice).await.unwrap(), vec![]);
}

/// A scope that names no agent is refused, also for the platform admin.
#[tokio::test]
async fn a_grant_at_an_agent_prn_that_names_no_agent_is_refused() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("bad-x").await;
    let missing = AgentId::from_parts(Uuid::from_u128(0xdead), AGENT_A).canonical();
    let (status, body) = w.grant_as(&w.admin, "agent_user", &missing).await;
    assert!(status.is_client_error(), "{status} {body}");
    for (service, region, org, kind) in [
        ("agents", "eu", Some(org_uuid(&org_x)), "agent"),
        ("agents", "", None, "agent"),
        ("agents", "", Some(org_uuid(&org_x)), "inbox"),
        ("iam", "", Some(org_uuid(&org_x)), "agent"),
    ] {
        let prn = Prn::build(service, region, org, kind, AGENT_A).unwrap().canonical();
        let (status, body) = w.grant_as(&w.admin, "agent_user", &prn).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{prn}: {body}");
    }
}

// --- The database ----------------------------------------------------------------------------

async fn count_grants(db: &DatabaseConnection, kind: &str) -> i64 {
    let stmt = Statement::from_sql_and_values(DbBackend::Postgres, "SELECT count(*) AS n FROM role_grant WHERE scope_kind = $1", [kind.into()]);
    db.query_one_raw(stmt).await.unwrap().unwrap().try_get("", "n").unwrap()
}

/// The row of an agent grant names no organization in `scope_org_id`, so no query takes it for a
/// grant at the organization. The constraint refuses a row that does.
#[tokio::test]
async fn an_agent_grant_round_trips_and_is_not_an_organization_grant() {
    let Some((_keep, db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("row-x").await;
    w.grant("agent_user", &agent(&org_x, AGENT_A)).await;

    let alice = PrincipalId::from_prn(Prn::parse(&w.alice_prn).unwrap());
    let grants: Vec<RoleGrant> = w.state.role_grant_store.list_by_principal(&alice).await.unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].scope, GrantScope::Agent(AgentId::from_parts(org_uuid(&org_x), AGENT_A)));

    let stmt = Statement::from_string(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM role_grant WHERE scope_kind = 'agent' AND scope_org_id IS NULL AND scope_team_id IS NULL AND scope_project_id IS NULL",
    );
    let n: i64 = db.query_one_raw(stmt).await.unwrap().unwrap().try_get("", "n").unwrap();
    assert_eq!(n, 1);

    let set_org = format!("UPDATE role_grant SET scope_org_id = '{}' WHERE scope_kind = 'agent'", org_uuid(&org_x));
    let err = db.execute_unprepared(&set_org).await.expect_err("an agent row with an organization id");
    assert!(err.to_string().contains("ck_role_grant_scope"), "{err}");
}

/// The rollback deletes the grants at an agent and keeps the others. The new version can start again.
#[tokio::test]
async fn the_migration_down_deletes_only_the_grants_at_an_agent() {
    let Some((_keep, db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("down-x").await;
    w.grant("agent_user", &agent(&org_x, AGENT_A)).await;
    w.grant("agent_user", &org_x).await;
    let before = count_grants(&db, "organization").await;
    assert_eq!(count_grants(&db, "agent").await, 1);

    Migrator::down(&db, Some(support::steps_down_to("m0026_model_api_support"))).await.expect("m0027 down");
    assert_eq!(count_grants(&db, "agent").await, 0);
    assert_eq!(count_grants(&db, "organization").await, before);
    let as_agent = "UPDATE role_grant SET scope_kind = 'agent', scope_org_id = NULL WHERE scope_kind = 'organization'";
    assert!(db.execute_unprepared(as_agent).await.is_err(), "the old constraint refuses the kind `agent`");

    Migrator::up(&db, None).await.expect("m0027 up again");
    assert_eq!(count_grants(&db, "organization").await, before);
}

// --- The end of a membership ------------------------------------------------------------------

impl World {
    async fn attach(&self, principal_prn: &str, node_prn: &str) -> String {
        let body = json!({"principal_prn": principal_prn, "node_prn": node_prn});
        let (status, body) = send(&self.app, "POST", "/v1/memberships", Some(body), Some(&self.admin)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        body["id"].as_str().unwrap().to_string()
    }

    async fn detach(&self, membership_id: &str) {
        let (status, body) = send(&self.app, "DELETE", &format!("/v1/memberships/{membership_id}"), None, Some(&self.admin)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }

    async fn list(&self, token: &str, query: &str) -> (StatusCode, Value) {
        send(&self.app, "GET", &format!("/v1/authz/role-grants?{query}"), None, Some(token)).await
    }

    /// The sorted ids of a listing that must succeed.
    async fn listed_ids(&self, token: &str, query: &str) -> Vec<String> {
        let (status, body) = self.list(token, query).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        let mut ids: Vec<String> = body.as_array().unwrap().iter().map(|g| g["id"].as_str().unwrap().to_string()).collect();
        ids.sort();
        ids
    }
}

fn sorted(ids: &[&String]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|s| (*s).clone()).collect();
    ids.sort();
    ids
}

async fn start_redis_world() -> Option<(impl Sized, DatabaseConnection, World)> {
    let (pg, db) = support::start_migrated_postgres().await?;
    let (redis, url) = support::docker::start_redis_or_skip("authz_agent_scope").await?;
    let idp = support::start_mock_idp().await;
    let mut cfg = agent_config(&idp);
    cfg.authz.cache = AuthzCacheConfig {
        backend: AuthzCacheBackend::Redis,
        redis_url: Some(url.into()),
    };
    let (app, state) = app_with_config(db.clone(), &cfg).await;
    let world = World::new(app, state, &idp).await;
    Some(((pg, redis, idp), db, world))
}

/// The removal of the organization membership removes the agent grants of this principal in this
/// organization, and nothing else.
async fn removal_of_a_member_removes_the_agent_grants(db: DatabaseConnection, w: World) {
    let (org_x, team_x) = w.org("off-x").await;
    let (org_y, _) = w.org("off-y").await;
    let membership = w.attach(&w.alice_prn, &org_x).await;
    let team_membership = w.attach(&w.alice_prn, &team_x).await;
    w.attach(&w.alice_prn, &org_y).await;
    let (a_x, b_x, a_y) = (agent(&org_x, AGENT_A), agent(&org_x, AGENT_B), agent(&org_y, AGENT_A));
    let gone = [w.grant("agent_user", &a_x).await, w.grant("agent_user", &b_x).await];
    let other_org = w.grant("agent_user", &a_y).await;
    let node_grant = w.grant("org_member", &org_x).await;
    // Another principal with a grant at the same agent keeps it.
    let admin_prn = provision(&w.state, &w.admin).await;
    let body = json!({"principal_prn": admin_prn, "role_key": "agent_user", "scope_prn": a_x});
    let (status, body) = send(&w.app, "POST", "/v1/authz/role-grants", Some(body), Some(&w.admin)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let other_principal = body["id"].as_str().unwrap().to_string();

    // The end of a team membership removes no agent grant.
    w.detach(&team_membership).await;
    for prn in [&a_x, &b_x, &a_y] {
        // Two times: the second answer comes from the decision cache.
        assert!(w.can_invoke(prn).await);
        assert!(w.can_invoke(prn).await);
    }

    w.detach(&membership).await;
    for prn in [&a_x, &b_x] {
        assert!(!w.can_invoke(prn).await, "{prn}: the member is removed");
        assert!(!w.can_invoke(prn).await, "{prn}: the member is removed");
    }
    assert!(w.can_invoke(&a_y).await, "the other organization");
    let left = w.listed_ids(&w.admin, &format!("principal_prn={}", w.alice_prn)).await;
    assert_eq!(left, sorted(&[&other_org, &node_grant]), "a grant at a tenancy node is not removed, as before");
    assert_eq!(w.listed_ids(&w.admin, &format!("scope_prn={a_x}")).await, [other_principal]);

    // One event and one audit entry for each grant, in the correlation of the detach.
    let stmt = Statement::from_string(
        DbBackend::Postgres,
        "SELECT e.aggregate_prn, e.actor_prn, e.payload::text AS payload, e.correlation_id FROM event_outbox e WHERE e.event_type = 'iam.role.revoked'",
    );
    let events = db.query_all_raw(stmt).await.unwrap();
    let mut ids: Vec<String> = Vec::new();
    for row in &events {
        assert_eq!(row.try_get::<String>("", "aggregate_prn").unwrap(), w.alice_prn);
        assert_eq!(row.try_get::<String>("", "actor_prn").unwrap(), admin_prn);
        let payload: Value = serde_json::from_str(&row.try_get::<String>("", "payload").unwrap()).unwrap();
        assert_eq!(payload.as_object().unwrap().len(), 3, "the payload of a normal revoke: {payload}");
        assert_eq!(payload["role_key"], "agent_user");
        ids.push(payload["grant_id"].as_str().unwrap().to_string());
    }
    ids.sort();
    assert_eq!(ids, sorted(&[&gone[0], &gone[1]]));

    let stmt = Statement::from_string(
        DbBackend::Postgres,
        "SELECT a.resource_prn, a.detail::text AS detail, a.correlation_id FROM audit_log a WHERE a.action = 'RevokeRole' AND a.outcome = 'committed'",
    );
    let audits = db.query_all_raw(stmt).await.unwrap();
    assert_eq!(audits.len(), 2);
    let correlation: Uuid = events[0].try_get("", "correlation_id").unwrap();
    for row in audits {
        assert_eq!(row.try_get::<Uuid>("", "correlation_id").unwrap(), correlation);
        let detail: Value = serde_json::from_str(&row.try_get::<String>("", "detail").unwrap()).unwrap();
        assert_eq!(detail["cascade_of"], json!(membership));
        assert!([&a_x, &b_x].contains(&&row.try_get::<String>("", "resource_prn").unwrap()));
    }
    let stmt = Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT count(*) AS n FROM event_outbox WHERE event_type = 'iam.membership.detached' AND correlation_id = $1",
        [correlation.into()],
    );
    let n: i64 = db.query_one_raw(stmt).await.unwrap().unwrap().try_get("", "n").unwrap();
    assert_eq!(n, 1, "the detach has the same correlation");
}

#[tokio::test]
async fn a_removed_member_loses_the_grants_at_the_agents_of_the_organization() {
    let Some((_keep, db, w)) = start_world().await else { return };
    removal_of_a_member_removes_the_agent_grants(db, w).await;
}

#[tokio::test]
async fn a_removed_member_loses_the_agent_grants_with_the_redis_backend() {
    let Some((_keep, db, w)) = start_redis_world().await else { return };
    removal_of_a_member_removes_the_agent_grants(db, w).await;
}

/// The detach and the removal of the grants are one transaction. When the removal fails, the
/// membership stays.
#[tokio::test]
async fn a_failed_removal_of_the_agent_grants_keeps_the_membership() {
    let Some((_keep, db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("atomic-x").await;
    let membership = w.attach(&w.alice_prn, &org_x).await;
    let a_x = agent(&org_x, AGENT_A);
    w.grant("agent_user", &a_x).await;
    db.execute_unprepared(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$;
         CREATE TRIGGER refuse BEFORE DELETE ON role_grant FOR EACH ROW EXECUTE FUNCTION refuse();",
    )
    .await
    .unwrap();
    let (status, body) = send(&w.app, "DELETE", &format!("/v1/memberships/{membership}"), None, Some(&w.admin)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    let (status, body) = send(&w.app, "GET", &format!("/v1/memberships?node={org_x}"), None, Some(&w.admin)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains(&membership), "the membership stays: {body}");
    assert!(w.can_invoke(&a_x).await);
}

/// A grant that is not committed yet when the detach starts. The detach waits for it and then deletes
/// it, so no grant that commits before the end of the membership stays.
#[tokio::test]
async fn a_detach_waits_for_a_concurrent_agent_grant_and_removes_it() {
    let Some((_keep, db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("race-x").await;
    let membership = w.attach(&w.alice_prn, &org_x).await;
    let a_x = agent(&org_x, AGENT_A);
    let id = Uuid::from_u128(0x5ace);
    let grant = RoleGrant {
        id,
        principal: PrincipalId::from_prn(Prn::parse(&w.alice_prn).unwrap()),
        role_key: "agent_user".to_string(),
        scope: GrantScope::Agent(AgentId::from_prn(Prn::parse(&a_x).unwrap()).unwrap()),
        linked_policy_id: format!("grant:{id}"),
        created_at: chrono::Utc::now(),
    };
    let tx = SeaOrmUnitOfWork::new(db.clone()).begin().await.unwrap();
    w.state.role_grant_store.grant_in(&*tx, &grant).await.unwrap();

    let (app, admin) = (w.app.clone(), w.admin.clone());
    let detach = tokio::spawn(async move { send(&app, "DELETE", &format!("/v1/memberships/{membership}"), None, Some(&admin)).await });
    // Not a fixed sleep: a slow request would look like a wait.
    let waiting = Statement::from_string(
        DbBackend::Postgres,
        "SELECT 1 FROM pg_locks WHERE NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
    );
    while db.query_one_raw(waiting.clone()).await.unwrap().is_none() {
        assert!(!detach.is_finished(), "the detach did not wait for the open grant");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tx.commit().await.unwrap();
    let (status, body) = detach.await.unwrap();
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(w.listed_ids(&w.admin, &format!("agent_org_prn={org_x}")).await, Vec::<String>::new());
    assert!(!w.can_invoke(&a_x).await);
}

// --- The list of the agent grants of an organization ------------------------------------------

/// An org admin finds and revokes a grant that they cannot find by its scope: the principal is no
/// member, and the agent does not exist.
#[tokio::test]
async fn an_org_admin_lists_and_revokes_the_agent_grants_of_the_organization() {
    let Some((_keep, _db, w)) = start_world().await else { return };
    let (org_x, team_x) = w.org("find-x").await;
    let (org_y, _) = w.org("find-y").await;
    let bob = w.bob.clone();
    let bob_prn = provision(&w.state, &bob).await;
    seed_org_role(&w.state, &bob_prn, &org_x, "org_admin").await;

    let nowhere = agent(&org_x, Uuid::from_u128(0xbad));
    let lost = w.grant("agent_user", &nowhere).await;
    let second = w.grant("agent_user", &agent(&org_x, AGENT_A)).await;
    let other_org = w.grant("agent_user", &agent(&org_y, AGENT_A)).await;
    let org_wide = w.grant("agent_user", &org_x).await;

    let all = format!("agent_org_prn={org_x}");
    assert_eq!(w.listed_ids(&bob, &all).await, sorted(&[&lost, &second]), "no grant at the organization, none of organization Y");
    assert_eq!(w.listed_ids(&w.admin, &format!("agent_org_prn={org_y}")).await, [other_org]);
    // The other filters narrow it.
    assert_eq!(w.listed_ids(&bob, &format!("{all}&principal_prn={}", w.alice_prn)).await.len(), 2);
    assert_eq!(w.listed_ids(&bob, &format!("{all}&principal_prn={bob_prn}")).await, Vec::<String>::new());
    assert_eq!(w.listed_ids(&bob, &format!("{all}&role_key=org_admin")).await, Vec::<String>::new());
    assert_eq!(w.listed_ids(&bob, &format!("{all}&principal_kind=service_account")).await, Vec::<String>::new());
    assert_eq!(w.listed_ids(&bob, &format!("{all}&limit=1")).await.len(), 1);

    // Authorized at the organization.
    for (token, org) in [(&w.alice, &org_x), (&bob, &org_y)] {
        let (status, body) = w.list(token, &format!("agent_org_prn={org}")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }
    let missing = Prn::build("iam", "", None, "organization", Uuid::from_u128(0xdead)).unwrap().canonical();
    let (status, body) = w.list(&bob, &format!("agent_org_prn={missing}")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // Only an organization, and not together with a scope.
    for bad in [&team_x, &nowhere, &paigasus_iam_core::authz::model::root_prn().canonical()] {
        let (status, body) = w.list(&w.admin, &format!("agent_org_prn={bad}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    let (status, body) = w.list(&w.admin, &format!("{all}&scope_prn={org_x}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "mutually-exclusive-fields", "{body}");

    // The grant at the organization also permits the agent, so it goes first. Then only the grant at
    // the agent permits it.
    for (id, still_permitted) in [(&org_wide, true), (&lost, false)] {
        let (status, body) = send(&w.app, "DELETE", &format!("/v1/authz/role-grants/{id}"), None, Some(&bob)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_eq!(w.can_invoke(&nowhere).await, still_permitted);
    }
    assert_eq!(w.listed_ids(&bob, &all).await, [second]);
}

// --- The switch -------------------------------------------------------------------------------

/// With the default settings IAM refuses a grant at one agent. The rest of the role works, and a
/// grant that exists can be listed, used and revoked.
#[tokio::test]
async fn a_grant_at_one_agent_is_refused_while_the_setting_is_off() {
    let Some((_pg, db)) = support::start_migrated_postgres().await else { return };
    let idp = support::start_mock_idp().await;
    let on = {
        let (app, state) = app_with_config(db.clone(), &agent_config(&idp)).await;
        World::new(app, state, &idp).await
    };
    let (org_x, _) = on.org("off-switch").await;
    let a_x = agent(&org_x, AGENT_A);
    let existing = on.grant("agent_user", &a_x).await;

    let cfg = support::test_config(&idp);
    let (app, state) = app_with_config(db.clone(), &cfg).await;
    let w = World { app, state, ..on };
    for scope in [&agent(&org_x, AGENT_B), &a_x] {
        let (status, body) = w.grant_as(&w.admin, "agent_user", scope).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["error"]["code"], "agent-grants-disabled", "{body}");
    }
    assert_eq!(count_grants(&db, "agent").await, 1, "no row is stored");
    // A caller with no right at the agent learns nothing about the setting.
    let (status, body) = w.grant_as(&w.alice, "agent_user", &a_x).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    assert!(w.can_invoke(&a_x).await);
    assert_eq!(w.listed_ids(&w.admin, &format!("agent_org_prn={org_x}")).await, std::slice::from_ref(&existing));
    let (status, body) = send(&w.app, "DELETE", &format!("/v1/authz/role-grants/{existing}"), None, Some(&w.admin)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(!w.can_invoke(&a_x).await);
    w.grant("agent_user", &org_x).await;
    assert!(w.can_invoke(&a_x).await, "a grant at the organization does not need the setting");
}

// --- A row from a later version ---------------------------------------------------------------

/// Inserts a grant of alice with a scope kind that this binary does not know.
async fn insert_unknown_kind(db: &DatabaseConnection, w: &World, role_key: &str) {
    db.execute_unprepared("ALTER TABLE role_grant DROP CONSTRAINT IF EXISTS ck_role_grant_scope_kind, DROP CONSTRAINT IF EXISTS ck_role_grant_scope")
        .await
        .unwrap();
    let id = Uuid::from_u128(0x77);
    let stmt = Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO role_grant (id, principal_id, role_key, scope_kind, scope_node_prn, linked_policy_id, created_at)
         VALUES ($1, $2, $3, 'galaxy', 'prn:pgs:later:::galaxy/x', $4, now())",
        [id.into(), Prn::parse(&w.alice_prn).unwrap().resource_id().into(), role_key.into(), format!("grant:{id}").into()],
    );
    db.execute_raw(stmt).await.unwrap();
}

/// A grant with a scope kind of a later version does not stop the policy load. A revoke after it
/// takes effect. The strict reads still fail, because they decide what a key can do.
#[tokio::test]
async fn a_grant_with_an_unknown_scope_kind_does_not_stop_the_policy_load() {
    let Some((_keep, db, w)) = start_world().await else { return };
    let (org_x, _) = w.org("later-x").await;
    let admin_grant = w.grant("org_admin", &org_x).await;
    assert!(w.decide("GrantRole", &org_x, json!({})).await.0);
    insert_unknown_kind(&db, &w, "agent_user").await;

    let (status, body) = send(&w.app, "DELETE", &format!("/v1/authz/role-grants/{admin_grant}"), None, Some(&w.admin)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(!w.decide("GrantRole", &org_x, json!({})).await.0, "the revoke takes effect");
    assert!(w.state.role_grant_store.list_all().await.is_err(), "only the policy load can skip a grant");
    let alice = PrincipalId::from_prn(Prn::parse(&w.alice_prn).unwrap());
    assert!(w.state.role_grant_store.list_by_principal(&alice).await.is_err(), "a key must not get a grant that nobody checked");
}

/// A skipped grant must not widen a right. So the load fails when the grant links a template that
/// is not a `permit`. An operator can have such a template at an id that a later role takes.
#[tokio::test]
async fn a_grant_with_an_unknown_scope_kind_that_links_a_forbid_stops_the_policy_load() {
    let Some((_keep, db, w)) = start_world().await else { return };
    insert_unknown_kind(&db, &w, "agent_user").await;
    let policies = PgPolicyStore::new(db.clone(), Generations::memory());
    let grants = &w.state.role_grant_store;
    let permit = policies.list_all().await.unwrap();
    assert!(grants.list_for_compile(&permit).await.is_ok(), "sanity: the template of the role is a permit");
    let mut changed = permit.clone();
    let i = changed.iter().position(|p| p.policy_id == "agent_user").unwrap();
    // The stored template stays a `permit`. The documents that the load compiles decide, so a change
    // of the template during a load cannot hide a `forbid`.
    for source in ["forbid(principal == ?principal, action, resource in ?resource);", "this is not a policy"] {
        changed[i].source = source.to_string();
        assert!(grants.list_for_compile(&changed).await.is_err(), "{source}");
    }
    changed.remove(i);
    assert!(grants.list_for_compile(&changed).await.is_ok(), "a grant with no template gives nothing");

    // The same with a stored `forbid`.
    let stmt = Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE policy SET source = $1 WHERE policy_id = 'agent_user'",
        ["forbid(principal == ?principal, action, resource in ?resource);".into()],
    );
    db.execute_raw(stmt).await.unwrap();
    let docs = policies.list_all().await.unwrap();
    assert!(grants.list_for_compile(&docs).await.is_err());
}
