// SPDX-License-Identifier: Apache-2.0

//! End-to-end gRPC coverage for `TenancyService`: organization create/get/duplicate-slug/
//! not-found, and a team + membership flow covering the org-membership invariant and the
//! forged-org-slot (`prn-mismatch`) defense. Drives the real `grpc::router(AppState::new(db, &cfg),
//! ..)` over an ephemeral `TcpListener` (mirrors `tests/grpc_health.rs`) against an ephemeral
//! Postgres (Docker; see `tests/support/mod.rs`).
//!
//! Every `TenancyService` RPC is bearer-enforced (Task 12): each request carries a valid
//! `authorization: Bearer <token>` metadata entry (minted from the mock IdP, JIT-provisioned
//! by the enforcement layer on the way in) via the [`authed`] wrapper.

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_iam::adapters::persistence::entities::{audit_log, event_outbox};
use paigasus_iam::application::create_user::NewUser;
use paigasus_iam_core::{Action, EventType};
use paigasus_kernel::Prn;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use paigasus_proto::paigasus::iam::v1::{ArchiveOrganizationRequest, RestoreOrganizationRequest};
use paigasus_proto::paigasus::iam::v1::{
    ArchiveProjectRequest, ArchiveTeamRequest, AttachMembershipRequest, CreateOrganizationRequest, CreateProjectRequest, CreateTeamRequest, GetOrganizationRequest, GetProjectRequest, GetTeamRequest,
    ListMembershipsRequest, ListProjectsRequest, ListTeamsRequest, Organization as ProtoOrganization, PrincipalKind as ProtoPrincipalKind, Project as ProtoProject, RenameOrganizationRequest,
    RenameProjectRequest, RenameTeamRequest, RestoreProjectRequest, RestoreTeamRequest, Team as ProtoTeam, list_memberships_request,
};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::Code;
use tonic::transport::Channel;
use uuid::Uuid;

/// Spawns the real `grpc::router` (health + tenancy + authn, bearer-enforced, Task 12) on an
/// ephemeral port and returns its address plus the server task's handle (`abort()` it when the
/// test is done).
async fn spawn_tenancy_server(state: AppState) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let router = grpc::router(state, Duration::from_secs(5)).await;
    let server = tokio::spawn(async move {
        router.serve_with_incoming(incoming).await.unwrap();
    });
    (addr, server)
}

async fn connect(addr: SocketAddr) -> TenancyServiceClient<Channel> {
    let channel = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    TenancyServiceClient::new(channel)
}

/// Wraps a request message in a `tonic::Request` carrying an `authorization: Bearer <token>`
/// metadata entry — the credential the Task 12 enforcement layer requires on every
/// `TenancyService` RPC.
fn authed<T>(msg: T, token: &str) -> tonic::Request<T> {
    let mut req = tonic::Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

/// Builds the two `AppState`s this file's forged-PRN tests need on ONE database: `enforced`
/// keeps the default `enforce_tenancy = true`, `unenforced` turns it off.
///
/// Two states on one database work (`tests/authz_acceptance.rs:453-454` does the same):
/// `AppState::new` runs no migration and takes no advisory lock, and `reconcile_starter`
/// converges to the code. They do NOT share generation counters, though — `test_config` uses
/// the memory authz cache, so each state builds its own `Generations::memory()`
/// (`http/mod.rs:339-340`). Therefore every node in a case is created, changed and read
/// through the SAME state, and the `platform_admin` grant is seeded through the enforced one.
async fn two_states(db: &DatabaseConnection, idp: &support::MockIdp) -> (AppState, AppState) {
    let enforced = AppState::new(db.clone(), &support::test_config(idp)).await.unwrap();
    let mut cfg = support::test_config(idp);
    cfg.authz.enforce_tenancy = false;
    let unenforced = AppState::new(db.clone(), &cfg).await.unwrap();
    (enforced, unenforced)
}

/// Counts the `audit_log` rows for one action against one resource PRN. The queries below use
/// the SeaORM entities directly, exactly as `tests/mutation_audit_e2e.rs:101-116` does.
async fn audit_count(db: &DatabaseConnection, action: &str, resource_prn: &str) -> u64 {
    audit_log::Entity::find()
        .filter(audit_log::Column::Action.eq(action))
        .filter(audit_log::Column::ResourcePrn.eq(resource_prn))
        .count(db)
        .await
        .expect("count audit_log")
}

/// Counts the `event_outbox` rows for one event type against one aggregate PRN.
async fn outbox_count(db: &DatabaseConnection, event_type: &str, aggregate_prn: &str) -> u64 {
    event_outbox::Entity::find()
        .filter(event_outbox::Column::EventType.eq(event_type))
        .filter(event_outbox::Column::AggregatePrn.eq(aggregate_prn))
        .count(db)
        .await
        .expect("count event_outbox")
}

/// Splits a canonical PRN into its six fields: `prn`, `pgs`, service, region, org, `type/uuid`.
fn prn_fields(prn: &str) -> Vec<&str> {
    let fields: Vec<&str> = prn.splitn(6, ':').collect();
    assert_eq!(fields.len(), 6, "a canonical prn has six fields: {prn}");
    fields
}

/// Replaces the organization slot. `""` removes it.
fn with_org(prn: &str, org: &str) -> String {
    let f = prn_fields(prn);
    format!("prn:pgs:{}:{}:{}:{}", f[2], f[3], org, f[5])
}

/// Replaces the region slot.
fn with_region(prn: &str, region: &str) -> String {
    let f = prn_fields(prn);
    format!("prn:pgs:{}:{}:{}:{}", f[2], region, f[4], f[5])
}

/// Upper-cases ONLY the resource uuid. A correct PRN written this way must still succeed:
/// `Prn::canonical()` lower-cases it, so a fix that compares the raw request string breaks.
fn upper_uuid(prn: &str) -> String {
    let f = prn_fields(prn);
    let (kind, uuid) = f[5].split_once('/').expect("the last prn field is type/uuid");
    format!("prn:pgs:{}:{}:{}:{}/{}", f[2], f[3], f[4], kind, uuid.to_uppercase())
}

/// Total `audit_log` rows, unfiltered. A refused create writes no node, so there is no resource
/// PRN to filter on — and filtering by the PARENT's PRN is vacuous, because a `CreateTeam` audit
/// row carries the NEW team's PRN (`application/teams.rs`, `team_entry`), so a parent-filtered
/// count is zero with the fix present or absent. Each test owns its own Postgres container, so
/// nothing else writes concurrently and a total is safe. Mirrors the snapshot in
/// `an_ungranted_caller_cannot_tell_a_forged_prn_from_a_correct_one`.
async fn audit_total(db: &DatabaseConnection) -> u64 {
    audit_log::Entity::find().count(db).await.expect("count audit_log total")
}

/// The `event_outbox` twin of [`audit_total`].
async fn outbox_total(db: &DatabaseConnection) -> u64 {
    event_outbox::Entity::find().count(db).await.expect("count event_outbox total")
}

/// Records one assertion. Every case collects its failures instead of panicking, so ONE test
/// run shows every failing case — the unfixed run must show all of them, not only the first
/// (spec § 5.1).
fn check(failures: &mut Vec<String>, label: &str, ok: bool, detail: String) {
    if !ok {
        failures.push(format!("{label}: {detail}"));
    }
}

async fn create_org(client: &mut TenancyServiceClient<Channel>, token: &str, slug: &str, name: &str) -> ProtoOrganization {
    client
        .create_organization(authed(
            CreateOrganizationRequest {
                slug: slug.to_string(),
                name: name.to_string(),
            },
            token,
        ))
        .await
        .unwrap_or_else(|e| panic!("create org {slug}: {e}"))
        .into_inner()
        .organization
        .expect("organization")
}

async fn create_team(client: &mut TenancyServiceClient<Channel>, token: &str, org_prn: &str, slug: &str) -> ProtoTeam {
    client
        .create_team(authed(
            CreateTeamRequest {
                org_prn: org_prn.to_string(),
                slug: slug.to_string(),
                name: slug.to_string(),
            },
            token,
        ))
        .await
        .unwrap_or_else(|e| panic!("create team {slug}: {e}"))
        .into_inner()
        .team
        .expect("team")
}

async fn create_project(client: &mut TenancyServiceClient<Channel>, token: &str, team_prn: &str, slug: &str) -> ProtoProject {
    client
        .create_project(authed(
            CreateProjectRequest {
                team_prn: team_prn.to_string(),
                slug: slug.to_string(),
                name: slug.to_string(),
            },
            token,
        ))
        .await
        .unwrap_or_else(|e| panic!("create project {slug}: {e}"))
        .into_inner()
        .project
        .expect("project")
}

/// Reads `ErrorInfo.reason` off a `tonic::Status`. Every IAM status carries one (SMA-504).
fn reason(err: &tonic::Status) -> String {
    let details = tonic_types::StatusExt::get_error_details(err);
    details.error_info().expect("every IAM status carries ErrorInfo").reason.clone()
}

#[tokio::test]
async fn organization_lifecycle_over_grpc() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("grpc-org-tester", Some("grpc-org-tester@example.com"), "paigasus", 3600);
    // SMA-444 Task 20: every `TenancyService` RPC below is now enforced — seed the acting
    // principal a `platform_admin` grant before spawning the server (the same `AppState`,
    // just cloned into the server task, so the seeded grant is visible to it).
    support::provision_platform_admin(&state, &token).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;

    // Create: response has `organization` + `default_team`, both with PRNs parseable by the
    // kernel; the team's `org_prn` matches the org's own `prn`.
    let created = client
        .create_organization(authed(
            CreateOrganizationRequest {
                slug: "acme".to_string(),
                name: "Acme Corp.".to_string(),
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner();
    let org = created.organization.expect("organization");
    let default_team = created.default_team.expect("default_team");
    Prn::parse(&org.prn).unwrap_or_else(|e| panic!("unexpected org prn {}: {e}", org.prn));
    Prn::parse(&default_team.prn).unwrap_or_else(|e| panic!("unexpected team prn {}: {e}", default_team.prn));
    assert_eq!(default_team.org_prn, org.prn);
    assert_eq!(default_team.slug, "default");

    // GetOrganization roundtrip.
    let got = client.get_organization(authed(GetOrganizationRequest { prn: org.prn.clone() }, &token)).await.unwrap().into_inner();
    let got_org = got.organization.expect("organization");
    assert_eq!(got_org.prn, org.prn);
    assert_eq!(got_org.slug, "acme");

    // Duplicate slug -> AlreadyExists, `ErrorInfo.reason` carries the stable `slug-conflict` code.
    let err = client
        .create_organization(authed(
            CreateOrganizationRequest {
                slug: "acme".to_string(),
                name: "Dup".to_string(),
            },
            &token,
        ))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::AlreadyExists);
    // SMA-504: the code is no longer in the message. Read it from ErrorInfo instead — asserting
    // the reason, not a prefix, is what the wire change actually moved.
    let details = tonic_types::StatusExt::get_error_details(&err);
    let info = details.error_info().expect("every IAM status carries ErrorInfo");
    assert_eq!(info.reason, "slug-conflict", "unexpected reason: {info:?}");
    assert_eq!(info.domain, *paigasus_proto::error::IAM_DOMAIN);

    // Unknown org -> NotFound (well-formed PRN, but never created).
    let unknown_prn = Prn::build("iam", "", None, "organization", Uuid::from_u128(999_999)).unwrap().canonical();
    let err = client.get_organization(authed(GetOrganizationRequest { prn: unknown_prn }, &token)).await.unwrap_err();
    assert_eq!(err.code(), Code::NotFound);

    server.abort();
}

#[tokio::test]
async fn team_membership_flow_over_grpc() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();

    // Mint a principal via the application service directly — `TenancyService` has no
    // `CreateUser` RPC (user creation now has its own gRPC surface on the separate
    // `UserService`, SMA-501); this test still calls the application service directly because
    // it only needs a principal to exist, not coverage of that RPC. `AppState.users` is the
    // same service the HTTP `/v1/users` handler and `UserGrpc::create_user` both call.
    let principal_prn = state
        .users
        .execute(NewUser {
            email: "alice@example.com".to_string(),
            display_name: "Alice".to_string(),
            locale: None,
            timezone: None,
        })
        .await
        .unwrap()
        .canonical();

    // The bearer used to authenticate the RPCs below JIT-provisions its OWN principal on the
    // way in (a separate identity from `alice` above); the membership assertions target
    // `alice`'s `principal_prn`, so that extra principal is inert here.
    let token = idp.bearer("grpc-team-tester", Some("grpc-team-tester@example.com"), "paigasus", 3600);
    // SMA-444 Task 20: seed the ACTOR (`grpc-team-tester`, not `alice`) a `platform_admin`
    // grant — every RPC below authorizes the caller, not the membership's target principal.
    support::provision_platform_admin(&state, &token).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;

    let created = client
        .create_organization(authed(
            CreateOrganizationRequest {
                slug: "acme".to_string(),
                name: "Acme".to_string(),
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner();
    let org_prn = created.organization.expect("organization").prn;

    let team = client
        .create_team(authed(
            CreateTeamRequest {
                org_prn: org_prn.clone(),
                slug: "eng".to_string(),
                name: "Engineering".to_string(),
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner()
        .team
        .expect("team");
    assert_eq!(team.org_prn, org_prn);

    // Attaching to the team before the org membership exists -> FailedPrecondition,
    // `ErrorInfo.reason` carries `missing-org-membership` (the org-membership invariant).
    let err = client
        .attach_membership(authed(
            AttachMembershipRequest {
                principal_prn: principal_prn.clone(),
                node_prn: team.prn.clone(),
            },
            &token,
        ))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::FailedPrecondition);
    // SMA-504: the code is no longer in the message. Read it from ErrorInfo instead — asserting
    // the reason, not a prefix, is what the wire change actually moved.
    let details = tonic_types::StatusExt::get_error_details(&err);
    let info = details.error_info().expect("every IAM status carries ErrorInfo");
    assert_eq!(info.reason, "missing-org-membership", "unexpected reason: {info:?}");
    assert_eq!(info.domain, *paigasus_proto::error::IAM_DOMAIN);

    // Attach to the org first, satisfying the invariant; the team attach then succeeds.
    client
        .attach_membership(authed(
            AttachMembershipRequest {
                principal_prn: principal_prn.clone(),
                node_prn: org_prn.clone(),
            },
            &token,
        ))
        .await
        .unwrap();
    let membership = client
        .attach_membership(authed(
            AttachMembershipRequest {
                principal_prn: principal_prn.clone(),
                node_prn: team.prn.clone(),
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner()
        .membership
        .expect("membership");
    assert_eq!(membership.node_prn, team.prn);
    assert_eq!(membership.principal_prn, principal_prn);

    // SMA-676 D8: `ListMemberships` at the org node, filtered by `principal_kind`. `alice`
    // is a `user` (`create_user.rs` always mints `PrincipalKind::User`), so `USER` keeps the
    // org membership and `SERVICE_ACCOUNT` keeps none; an unknown kind is refused before any
    // repository read (mirrors `grpc_authz.rs`'s `ListRoleGrants` kind-filter coverage, D10
    // adapter parity with `http_memberships.rs`'s `principal_kind` case).
    let users_at_org = client
        .list_memberships(authed(
            ListMembershipsRequest {
                filter: Some(list_memberships_request::Filter::NodePrn(org_prn.clone())),
                principal_kind: ProtoPrincipalKind::User as i32,
                ..Default::default()
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner()
        .memberships;
    assert!(users_at_org.iter().any(|m| m.principal_prn == principal_prn), "{users_at_org:?}");

    let service_accounts_at_org = client
        .list_memberships(authed(
            ListMembershipsRequest {
                filter: Some(list_memberships_request::Filter::NodePrn(org_prn.clone())),
                principal_kind: ProtoPrincipalKind::ServiceAccount as i32,
                ..Default::default()
            },
            &token,
        ))
        .await
        .unwrap()
        .into_inner()
        .memberships;
    assert!(service_accounts_at_org.is_empty(), "{service_accounts_at_org:?}");

    let err = client
        .list_memberships(authed(
            ListMembershipsRequest {
                filter: Some(list_memberships_request::Filter::NodePrn(org_prn.clone())),
                principal_kind: 7,
                ..Default::default()
            },
            &token,
        ))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    let details = tonic_types::StatusExt::get_error_details(&err);
    let info = details.error_info().expect("every IAM status carries ErrorInfo");
    assert_eq!(info.reason, "invalid-principal-kind", "unexpected reason: {info:?}");

    // GetTeam with a forged org slot (correct team uuid, wrong org uuid) -> InvalidArgument,
    // `ErrorInfo.reason` carries `prn-mismatch` (the forged-org-slot defense, brief rule 8).
    let team_uuid = team.prn.rsplit('/').next().unwrap();
    let wrong_org = Uuid::from_u128(9_999);
    let forged_prn = format!("prn:pgs:iam::{wrong_org}:team/{team_uuid}");
    let err = client.get_team(authed(GetTeamRequest { prn: forged_prn }, &token)).await.unwrap_err();
    assert_eq!(err.code(), Code::InvalidArgument);
    // SMA-504: the code is no longer in the message. Read it from ErrorInfo instead — asserting
    // the reason, not a prefix, is what the wire change actually moved.
    let details = tonic_types::StatusExt::get_error_details(&err);
    let info = details.error_info().expect("every IAM status carries ErrorInfo");
    assert_eq!(info.reason, "prn-mismatch", "unexpected reason: {info:?}");
    assert_eq!(info.domain, *paigasus_proto::error::IAM_DOMAIN);

    server.abort();
}

/// T2 (spec § 5.2): a CORRECT prn whose uuid is upper-case must still succeed, for all three
/// node kinds. `Prn::canonical()` lower-cases the uuid, so a comparison against the raw request
/// string would refuse this request. This test passes before the SMA-643 fix as well — it
/// guards the fix's shape, and mutation m4 must break it.
#[tokio::test]
async fn an_upper_case_uuid_in_a_correct_prn_still_renames() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("upper-uuid", Some("upper-uuid@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &token).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;

    let org = create_org(&mut client, &token, "upper-org", "Upper Org").await;
    let team = create_team(&mut client, &token, &org.prn, "upper-team").await;
    let project = create_project(&mut client, &token, &team.prn, "upper-project").await;

    let renamed = client
        .rename_organization(authed(
            RenameOrganizationRequest {
                prn: upper_uuid(&org.prn),
                new_slug: Some("upper-org-2".to_string()),
                new_name: None,
            },
            &token,
        ))
        .await
        .expect("an upper-case uuid must still address the organization")
        .into_inner()
        .organization
        .expect("organization");
    assert_eq!(renamed.prn, org.prn, "the answer must carry the stored, canonical prn");
    assert_eq!(renamed.slug, "upper-org-2");

    client
        .rename_team(authed(
            RenameTeamRequest {
                prn: upper_uuid(&team.prn),
                new_slug: Some("upper-team-2".to_string()),
                new_name: None,
            },
            &token,
        ))
        .await
        .expect("an upper-case uuid must still address the team");

    client
        .rename_project(authed(
            RenameProjectRequest {
                prn: upper_uuid(&project.prn),
                new_slug: Some("upper-project-2".to_string()),
                new_name: None,
            },
            &token,
        ))
        .await
        .expect("an upper-case uuid must still address the project");

    server.abort();
}

/// T1 for organizations (spec § 5.2): each of `RenameOrganization`, `ArchiveOrganization` and
/// `RestoreOrganization`, against both `enforce_tenancy` settings, on a FRESH organization per
/// case. A forged prn must answer `prn-mismatch`, must leave the node untouched, and must write
/// neither an `audit_log` row nor an `event_outbox` row. Each positive control targets a FRESH
/// organization: before SMA-643, the forged call itself wrote to the attacked node, so a
/// same-node control could not prove the audit and outbox queries see a real write.
///
/// The stored organization prn has an EMPTY organization slot
/// (`paigasus-iam-core/src/tenancy.rs:79`), so the forged shapes here are a NON-EMPTY slot and a
/// non-empty region. `convert::node_uuid` checks only the service and the resource type, so both
/// reach the comparison.
#[tokio::test]
async fn a_forged_prn_never_writes_an_organization() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("forged-org", Some("forged-org@example.com"), "paigasus", 3600);
    // Seeded through the ENFORCED state: `seed_platform_admin` bumps only the state it gets
    // (`tests/support/mod.rs:639-643`), and the two states have separate generation counters.
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    let forged_slot = Uuid::from_u128(0x0f01).as_hyphenated().to_string();

    for (setting, slug_tag, client) in [("enforce=on", "on", &mut on), ("enforce=off", "off", &mut off)] {
        // ---- rename ----
        let org = create_org(client, &token, &format!("forged-rn-{slug_tag}"), "Rename Me").await;
        let action = Action::RenameOrganization.as_wire();
        let event = EventType::OrganizationRenamed.as_wire();
        let before = client
            .get_organization(authed(GetOrganizationRequest { prn: org.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .organization
            .expect("organization");
        let audits = audit_count(&db, action, &org.prn).await;
        let events = outbox_count(&db, event, &org.prn).await;
        let label = format!("{setting} RenameOrganization");
        let err = client
            .rename_organization(authed(
                RenameOrganizationRequest {
                    prn: with_org(&org.prn, &forged_slot),
                    new_slug: Some(format!("forged-rn-{slug_tag}-renamed")),
                    new_name: Some("Renamed".to_string()),
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_organization(authed(GetOrganizationRequest { prn: org.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .organization
            .expect("organization");
        check(&mut failures, &label, after == before, format!("the organization changed: {before:?} -> {after:?}"));
        check(&mut failures, &label, audit_count(&db, action, &org.prn).await == audits, "an audit_log row was written".to_string());
        check(&mut failures, &label, outbox_count(&db, event, &org.prn).await == events, "an event_outbox row was written".to_string());
        // Positive control: a fresh organization (see the docstring for why).
        let control = create_org(client, &token, &format!("forged-rn-{slug_tag}-control"), "Rename Control").await;
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        // Before SMA-643 the forged call itself renamed the org into `forged-rn-{slug_tag}-renamed`,
        // so this control uses a distinct target slug to avoid a collision.
        client
            .rename_organization(authed(
                RenameOrganizationRequest {
                    prn: control.prn.clone(),
                    new_slug: Some(format!("forged-rn-{slug_tag}-control-renamed")),
                    new_name: Some("Renamed Control".to_string()),
                },
                &token,
            ))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );

        // ---- archive ----
        let org = create_org(client, &token, &format!("forged-ar-{slug_tag}"), "Archive Me").await;
        let action = Action::ArchiveOrganization.as_wire();
        let event = EventType::OrganizationArchived.as_wire();
        let before = client
            .get_organization(authed(GetOrganizationRequest { prn: org.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .organization
            .expect("organization");
        let audits = audit_count(&db, action, &org.prn).await;
        let events = outbox_count(&db, event, &org.prn).await;
        let label = format!("{setting} ArchiveOrganization");
        // a non-empty REGION this time (the second forged shape for this node kind).
        let err = client
            .archive_organization(authed(
                ArchiveOrganizationRequest {
                    prn: with_region(&org.prn, "eu-west-1"),
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_organization(authed(GetOrganizationRequest { prn: org.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .organization
            .expect("organization");
        check(&mut failures, &label, after == before, format!("the organization changed: {before:?} -> {after:?}"));
        check(&mut failures, &label, audit_count(&db, action, &org.prn).await == audits, "an audit_log row was written".to_string());
        check(&mut failures, &label, outbox_count(&db, event, &org.prn).await == events, "an event_outbox row was written".to_string());
        // Positive control: a fresh organization (see the docstring for why).
        let control = create_org(client, &token, &format!("forged-ar-{slug_tag}-control"), "Archive Control").await;
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        client
            .archive_organization(authed(ArchiveOrganizationRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );

        // ---- restore (on a fresh org that this case archives first) ----
        let org = create_org(client, &token, &format!("forged-rs-{slug_tag}"), "Restore Me").await;
        client
            .archive_organization(authed(ArchiveOrganizationRequest { prn: org.prn.clone() }, &token))
            .await
            .expect("setup archive");
        let action = Action::RestoreOrganization.as_wire();
        let event = EventType::OrganizationRestored.as_wire();
        let before = client
            .get_organization(authed(GetOrganizationRequest { prn: org.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .organization
            .expect("organization");
        let audits = audit_count(&db, action, &org.prn).await;
        let events = outbox_count(&db, event, &org.prn).await;
        let label = format!("{setting} RestoreOrganization");
        let err = client
            .restore_organization(authed(
                RestoreOrganizationRequest {
                    prn: with_org(&org.prn, &forged_slot),
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_organization(authed(GetOrganizationRequest { prn: org.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .organization
            .expect("organization");
        check(&mut failures, &label, after == before, format!("the organization changed: {before:?} -> {after:?}"));
        check(&mut failures, &label, audit_count(&db, action, &org.prn).await == audits, "an audit_log row was written".to_string());
        check(&mut failures, &label, outbox_count(&db, event, &org.prn).await == events, "an event_outbox row was written".to_string());
        // Positive control: a fresh organization, archived first so a restore actually changes it.
        let control = create_org(client, &token, &format!("forged-rs-{slug_tag}-control"), "Restore Control").await;
        client
            .archive_organization(authed(ArchiveOrganizationRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("setup archive for the restore control");
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        client
            .restore_organization(authed(RestoreOrganizationRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "forged-prn organization cases failed:\n{}", failures.join("\n"));
}

/// T1 for teams (spec § 5.2): each of `RenameTeam`, `ArchiveTeam` and `RestoreTeam`, against
/// both `enforce_tenancy` settings, on a FRESH team per case. A forged prn must answer
/// `prn-mismatch`, must leave the node untouched, and must write neither an `audit_log` row nor
/// an `event_outbox` row. Each positive control targets a FRESH team: before SMA-643, the forged
/// call itself wrote to the attacked team, so a same-team control could not prove the audit and
/// outbox queries see a real write.
///
/// A team's stored prn carries the parent organization's uuid in the organization slot
/// (`paigasus-iam-core/src/tenancy.rs:79`, `TeamId::canonical`), so the forged shapes here are a
/// WRONG organization uuid and an EMPTY organization slot. `convert::node_uuid` checks only the
/// service and the resource type — it never builds a `TeamId` — so both shapes reach the
/// comparison rather than being refused earlier as `invalid-prn` (measured: both cases below
/// answered `prn-mismatch`).
#[tokio::test]
async fn a_forged_prn_never_writes_a_team() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("forged-team", Some("forged-team@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    let absent_org = Uuid::from_u128(0x0f02).as_hyphenated().to_string();

    for (setting, slug_tag, client) in [("enforce=on", "on", &mut on), ("enforce=off", "off", &mut off)] {
        // ---- rename (forged shape: a wrong organization uuid) ----
        let org = create_org(client, &token, &format!("t-rn-{slug_tag}"), "Team Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("t-rn-{slug_tag}")).await;
        let action = Action::RenameTeam.as_wire();
        let event = EventType::TeamRenamed.as_wire();
        let before = client
            .get_team(authed(GetTeamRequest { prn: team.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .team
            .expect("team");
        let audits = audit_count(&db, action, &team.prn).await;
        let events = outbox_count(&db, event, &team.prn).await;
        let label = format!("{setting} RenameTeam");
        let err = client
            .rename_team(authed(
                RenameTeamRequest {
                    prn: with_org(&team.prn, &absent_org),
                    new_slug: Some(format!("t-rn-{slug_tag}-renamed")),
                    new_name: Some("Renamed".to_string()),
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_team(authed(GetTeamRequest { prn: team.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .team
            .expect("team");
        check(&mut failures, &label, after == before, format!("the team changed: {before:?} -> {after:?}"));
        check(&mut failures, &label, audit_count(&db, action, &team.prn).await == audits, "an audit_log row was written".to_string());
        check(
            &mut failures,
            &label,
            outbox_count(&db, event, &team.prn).await == events,
            "an event_outbox row was written".to_string(),
        );
        // Positive control: a fresh team in the same organization (see the docstring for why).
        let control = create_team(client, &token, &org.prn, &format!("t-rn-{slug_tag}-control")).await;
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        client
            .rename_team(authed(
                RenameTeamRequest {
                    prn: control.prn.clone(),
                    new_slug: Some(format!("t-rn-{slug_tag}-control-renamed")),
                    new_name: Some("Renamed Control".to_string()),
                },
                &token,
            ))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );

        // ---- archive (forged shape: an EMPTY organization slot) ----
        let org = create_org(client, &token, &format!("t-ar-{slug_tag}"), "Team Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("t-ar-{slug_tag}")).await;
        let action = Action::ArchiveTeam.as_wire();
        let event = EventType::TeamArchived.as_wire();
        let before = client
            .get_team(authed(GetTeamRequest { prn: team.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .team
            .expect("team");
        let audits = audit_count(&db, action, &team.prn).await;
        let events = outbox_count(&db, event, &team.prn).await;
        let label = format!("{setting} ArchiveTeam");
        let err = client.archive_team(authed(ArchiveTeamRequest { prn: with_org(&team.prn, "") }, &token)).await.unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_team(authed(GetTeamRequest { prn: team.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .team
            .expect("team");
        check(&mut failures, &label, after == before, format!("the team changed: {before:?} -> {after:?}"));
        check(&mut failures, &label, audit_count(&db, action, &team.prn).await == audits, "an audit_log row was written".to_string());
        check(
            &mut failures,
            &label,
            outbox_count(&db, event, &team.prn).await == events,
            "an event_outbox row was written".to_string(),
        );
        // Positive control: a fresh team (see the docstring for why).
        let control = create_team(client, &token, &org.prn, &format!("t-ar-{slug_tag}-control")).await;
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        client
            .archive_team(authed(ArchiveTeamRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );

        // ---- restore (forged shape: a wrong organization uuid) ----
        let org = create_org(client, &token, &format!("t-rs-{slug_tag}"), "Team Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("t-rs-{slug_tag}")).await;
        client.archive_team(authed(ArchiveTeamRequest { prn: team.prn.clone() }, &token)).await.expect("setup archive");
        let action = Action::RestoreTeam.as_wire();
        let event = EventType::TeamRestored.as_wire();
        let before = client
            .get_team(authed(GetTeamRequest { prn: team.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .team
            .expect("team");
        let audits = audit_count(&db, action, &team.prn).await;
        let events = outbox_count(&db, event, &team.prn).await;
        let label = format!("{setting} RestoreTeam");
        let err = client
            .restore_team(authed(
                RestoreTeamRequest {
                    prn: with_org(&team.prn, &absent_org),
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_team(authed(GetTeamRequest { prn: team.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .team
            .expect("team");
        check(&mut failures, &label, after == before, format!("the team changed: {before:?} -> {after:?}"));
        check(&mut failures, &label, audit_count(&db, action, &team.prn).await == audits, "an audit_log row was written".to_string());
        check(
            &mut failures,
            &label,
            outbox_count(&db, event, &team.prn).await == events,
            "an event_outbox row was written".to_string(),
        );
        // Positive control: a fresh team, archived first so a restore actually changes it.
        let control = create_team(client, &token, &org.prn, &format!("t-rs-{slug_tag}-control")).await;
        client
            .archive_team(authed(ArchiveTeamRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("setup archive for the restore control");
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        client
            .restore_team(authed(RestoreTeamRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "forged-prn team cases failed:\n{}", failures.join("\n"));
}

/// T1 for projects (spec § 5.2): each of `RenameProject`, `ArchiveProject` and `RestoreProject`,
/// against both `enforce_tenancy` settings, on a FRESH project per case. A forged prn must
/// answer `prn-mismatch`, must leave the node untouched, and must write neither an `audit_log`
/// row nor an `event_outbox` row. Each positive control targets a FRESH project: before
/// SMA-643, the forged call itself wrote to the attacked project, so a same-project control
/// could not prove the audit and outbox queries see a real write.
///
/// Forged shapes for this node kind: a wrong organization uuid (rename, restore), and a
/// non-empty region (archive).
#[tokio::test]
async fn a_forged_prn_never_writes_a_project() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("forged-project", Some("forged-project@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    let absent_org = Uuid::from_u128(0x0f03).as_hyphenated().to_string();

    for (setting, slug_tag, client) in [("enforce=on", "on", &mut on), ("enforce=off", "off", &mut off)] {
        // ---- rename (forged shape: a wrong organization uuid) ----
        let org = create_org(client, &token, &format!("p-rn-o-{slug_tag}"), "Project Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("p-rn-t-{slug_tag}")).await;
        let project = create_project(client, &token, &team.prn, &format!("p-rn-p-{slug_tag}")).await;
        let action = Action::RenameProject.as_wire();
        let event = EventType::ProjectRenamed.as_wire();
        let before = client
            .get_project(authed(GetProjectRequest { prn: project.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .project
            .expect("project");
        let audits = audit_count(&db, action, &project.prn).await;
        let events = outbox_count(&db, event, &project.prn).await;
        let label = format!("{setting} RenameProject");
        let err = client
            .rename_project(authed(
                RenameProjectRequest {
                    prn: with_org(&project.prn, &absent_org),
                    new_slug: Some(format!("p-rn-p-{slug_tag}-renamed")),
                    new_name: Some("Renamed".to_string()),
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_project(authed(GetProjectRequest { prn: project.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .project
            .expect("project");
        check(&mut failures, &label, after == before, format!("the project changed: {before:?} -> {after:?}"));
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &project.prn).await == audits,
            "an audit_log row was written".to_string(),
        );
        check(
            &mut failures,
            &label,
            outbox_count(&db, event, &project.prn).await == events,
            "an event_outbox row was written".to_string(),
        );
        // Positive control: a fresh project in the same team (see the docstring for why).
        let control = create_project(client, &token, &team.prn, &format!("p-rn-p-{slug_tag}-c")).await;
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        client
            .rename_project(authed(
                RenameProjectRequest {
                    prn: control.prn.clone(),
                    new_slug: Some(format!("p-rn-p-{slug_tag}-c-renamed")),
                    new_name: Some("Renamed Control".to_string()),
                },
                &token,
            ))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );

        // ---- archive (forged shape: a non-empty region) ----
        let org = create_org(client, &token, &format!("p-ar-o-{slug_tag}"), "Project Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("p-ar-t-{slug_tag}")).await;
        let project = create_project(client, &token, &team.prn, &format!("p-ar-p-{slug_tag}")).await;
        let action = Action::ArchiveProject.as_wire();
        let event = EventType::ProjectArchived.as_wire();
        let before = client
            .get_project(authed(GetProjectRequest { prn: project.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .project
            .expect("project");
        let audits = audit_count(&db, action, &project.prn).await;
        let events = outbox_count(&db, event, &project.prn).await;
        let label = format!("{setting} ArchiveProject");
        let err = client
            .archive_project(authed(
                ArchiveProjectRequest {
                    prn: with_region(&project.prn, "eu-west-1"),
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_project(authed(GetProjectRequest { prn: project.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .project
            .expect("project");
        check(&mut failures, &label, after == before, format!("the project changed: {before:?} -> {after:?}"));
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &project.prn).await == audits,
            "an audit_log row was written".to_string(),
        );
        check(
            &mut failures,
            &label,
            outbox_count(&db, event, &project.prn).await == events,
            "an event_outbox row was written".to_string(),
        );
        // Positive control: a fresh project (see the docstring for why).
        let control = create_project(client, &token, &team.prn, &format!("p-ar-p-{slug_tag}-c")).await;
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        client
            .archive_project(authed(ArchiveProjectRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );

        // ---- restore (forged shape: a wrong organization uuid) ----
        let org = create_org(client, &token, &format!("p-rs-o-{slug_tag}"), "Project Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("p-rs-t-{slug_tag}")).await;
        let project = create_project(client, &token, &team.prn, &format!("p-rs-p-{slug_tag}")).await;
        client.archive_project(authed(ArchiveProjectRequest { prn: project.prn.clone() }, &token)).await.expect("setup archive");
        let action = Action::RestoreProject.as_wire();
        let event = EventType::ProjectRestored.as_wire();
        let before = client
            .get_project(authed(GetProjectRequest { prn: project.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .project
            .expect("project");
        let audits = audit_count(&db, action, &project.prn).await;
        let events = outbox_count(&db, event, &project.prn).await;
        let label = format!("{setting} RestoreProject");
        let err = client
            .restore_project(authed(
                RestoreProjectRequest {
                    prn: with_org(&project.prn, &absent_org),
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        let after = client
            .get_project(authed(GetProjectRequest { prn: project.prn.clone() }, &token))
            .await
            .unwrap()
            .into_inner()
            .project
            .expect("project");
        check(&mut failures, &label, after == before, format!("the project changed: {before:?} -> {after:?}"));
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &project.prn).await == audits,
            "an audit_log row was written".to_string(),
        );
        check(
            &mut failures,
            &label,
            outbox_count(&db, event, &project.prn).await == events,
            "an event_outbox row was written".to_string(),
        );
        // Positive control: a fresh project, archived first so a restore actually changes it.
        let control = create_project(client, &token, &team.prn, &format!("p-rs-p-{slug_tag}-c")).await;
        client
            .archive_project(authed(ArchiveProjectRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("setup archive for the restore control");
        let control_audits = audit_count(&db, action, &control.prn).await;
        let control_events = outbox_count(&db, event, &control.prn).await;
        client
            .restore_project(authed(RestoreProjectRequest { prn: control.prn.clone() }, &token))
            .await
            .expect("the correct prn must succeed");
        check(
            &mut failures,
            &label,
            audit_count(&db, action, &control.prn).await == control_audits + 1 && outbox_count(&db, event, &control.prn).await == control_events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "forged-prn project cases failed:\n{}", failures.join("\n"));
}

/// T3 (spec § 5.2, decision D1): with `enforce_tenancy` on, a principal with NO grant must get
/// `permission-denied` for a forged prn and for the correct prn alike. A different answer for
/// the two would tell the caller which organization owns the node. This test passes before the
/// SMA-643 fix as well; mutation m3 (compare before authorize) must break it.
#[tokio::test]
async fn an_ungranted_caller_cannot_tell_a_forged_prn_from_a_correct_one() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let admin = idp.bearer("t3-admin", Some("t3-admin@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &admin).await;
    // A second principal, JIT-provisioned but never granted anything.
    let stranger = idp.bearer("t3-stranger", Some("t3-stranger@example.com"), "paigasus", 3600);
    support::provision(&state, &stranger).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;

    let org = create_org(&mut client, &admin, "t3-org", "T3 Org").await;
    let team = create_team(&mut client, &admin, &org.prn, "t3-team").await;
    let project = create_project(&mut client, &admin, &team.prn, "t3-project").await;
    let archived_org = create_org(&mut client, &admin, "t3-org-archived", "T3 Archived").await;
    client.archive_organization(authed(ArchiveOrganizationRequest { prn: archived_org.prn.clone() }, &admin)).await.unwrap();
    // RestoreTeam and RestoreProject below use `team` and `project`, which are NOT archived;
    // RestoreOrganization uses `archived_org`, which IS. Both are correct as they stand: the
    // stranger has no grant, so every restore call below is refused at the authorization gate,
    // before the handler ever reaches an archived-state check. `archived_org`'s archived state
    // is set up only so its "correct" case names a plausible restore target — this test's
    // property does not depend on it, and an unarchived org here would be denied the same way.

    // Snapshot the total row counts BEFORE any denied call, after every setup write above (four
    // creates, one archive). Twenty-six calls below span thirteen handlers and three node kinds, so a
    // count filtered to one action/node (as this test's first draft used) would miss a write by
    // any of the other eight handlers. An unfiltered total catches all of them.
    let audit_total_before = audit_log::Entity::find().count(&db).await.expect("count audit_log total");
    let outbox_total_before = event_outbox::Entity::find().count(&db).await.expect("count event_outbox total");

    let mut failures: Vec<String> = Vec::new();
    let absent_org = Uuid::from_u128(0x0f04).as_hyphenated().to_string();
    let forged_org = with_org(&org.prn, &absent_org);
    let forged_archived = with_org(&archived_org.prn, &absent_org);
    let forged_team = with_org(&team.prn, &absent_org);
    let forged_project = with_org(&project.prn, &absent_org);

    // Each row: a label, the correct prn, the forged prn. Both must answer permission-denied.
    let expect_denied = |failures: &mut Vec<String>, label: &str, err: tonic::Status| {
        check(failures, label, err.code() == Code::PermissionDenied, format!("code was {:?}", err.code()));
        check(failures, label, reason(&err) == "forbidden", format!("reason was {}", reason(&err)));
    };

    for (label, prn) in [("RenameOrganization correct", org.prn.clone()), ("RenameOrganization forged", forged_org.clone())] {
        let err = client
            .rename_organization(authed(
                RenameOrganizationRequest {
                    prn,
                    new_slug: Some("t3-stolen".to_string()),
                    new_name: None,
                },
                &stranger,
            ))
            .await
            .unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("ArchiveOrganization correct", org.prn.clone()), ("ArchiveOrganization forged", forged_org.clone())] {
        let err = client.archive_organization(authed(ArchiveOrganizationRequest { prn }, &stranger)).await.unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("RestoreOrganization correct", archived_org.prn.clone()), ("RestoreOrganization forged", forged_archived.clone())] {
        let err = client.restore_organization(authed(RestoreOrganizationRequest { prn }, &stranger)).await.unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("RenameTeam correct", team.prn.clone()), ("RenameTeam forged", forged_team.clone())] {
        let err = client
            .rename_team(authed(
                RenameTeamRequest {
                    prn,
                    new_slug: Some("t3-stolen".to_string()),
                    new_name: None,
                },
                &stranger,
            ))
            .await
            .unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("ArchiveTeam correct", team.prn.clone()), ("ArchiveTeam forged", forged_team.clone())] {
        let err = client.archive_team(authed(ArchiveTeamRequest { prn }, &stranger)).await.unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("RestoreTeam correct", team.prn.clone()), ("RestoreTeam forged", forged_team.clone())] {
        let err = client.restore_team(authed(RestoreTeamRequest { prn }, &stranger)).await.unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("RenameProject correct", project.prn.clone()), ("RenameProject forged", forged_project.clone())] {
        let err = client
            .rename_project(authed(
                RenameProjectRequest {
                    prn,
                    new_slug: Some("t3-stolen".to_string()),
                    new_name: None,
                },
                &stranger,
            ))
            .await
            .unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("ArchiveProject correct", project.prn.clone()), ("ArchiveProject forged", forged_project.clone())] {
        let err = client.archive_project(authed(ArchiveProjectRequest { prn }, &stranger)).await.unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("RestoreProject correct", project.prn.clone()), ("RestoreProject forged", forged_project.clone())] {
        let err = client.restore_project(authed(RestoreProjectRequest { prn }, &stranger)).await.unwrap_err();
        expect_denied(&mut failures, label, err);
    }

    // SMA-645: the four handlers that take a PARENT prn. Each must answer permission-denied for
    // the forged and the correct parent alike — otherwise the difference between the prn mismatch
    // and permission-denied tells an ungranted caller which organization owns the node. These
    // calls sit above the total-count check on purpose, so the "nothing was written" assertion
    // covers the two Creates among them as well.
    for (label, prn) in [("CreateTeam correct", org.prn.clone()), ("CreateTeam forged", forged_org.clone())] {
        let err = client
            .create_team(authed(
                CreateTeamRequest {
                    org_prn: prn,
                    slug: "t3-stolen-team".to_string(),
                    name: "Stolen".to_string(),
                },
                &stranger,
            ))
            .await
            .unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("ListTeams correct", org.prn.clone()), ("ListTeams forged", forged_org.clone())] {
        let err = client
            .list_teams(authed(
                ListTeamsRequest {
                    org_prn: prn,
                    limit: 100,
                    offset: 0,
                    ..Default::default()
                },
                &stranger,
            ))
            .await
            .unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("CreateProject correct", team.prn.clone()), ("CreateProject forged", forged_team.clone())] {
        let err = client
            .create_project(authed(
                CreateProjectRequest {
                    team_prn: prn,
                    slug: "t3-stolen-project".to_string(),
                    name: "Stolen".to_string(),
                },
                &stranger,
            ))
            .await
            .unwrap_err();
        expect_denied(&mut failures, label, err);
    }
    for (label, prn) in [("ListProjects correct", team.prn.clone()), ("ListProjects forged", forged_team.clone())] {
        let err = client
            .list_projects(authed(
                ListProjectsRequest {
                    team_prn: prn,
                    limit: 100,
                    offset: 0,
                    ..Default::default()
                },
                &stranger,
            ))
            .await
            .unwrap_err();
        expect_denied(&mut failures, label, err);
    }

    // Nothing was written by any of the twenty-six denied calls above, across all thirteen
    // handlers. This total-count check holds only because `grpc::router` starts no denial-audit
    // drain (spec fact F5); such a drain would write its own rows and change the counts below.
    check(
        &mut failures,
        "no write: audit_log",
        audit_log::Entity::find().count(&db).await.expect("count audit_log total") == audit_total_before,
        "a denied call wrote an audit_log row".to_string(),
    );
    check(
        &mut failures,
        "no write: event_outbox",
        event_outbox::Entity::find().count(&db).await.expect("count event_outbox total") == outbox_total_before,
        "a denied call wrote an event_outbox row".to_string(),
    );

    server.abort();
    assert!(failures.is_empty(), "authorize-before-compare cases failed:\n{}", failures.join("\n"));
}

/// SMA-645 T1, organization parent: `CreateTeam` must refuse a forged parent PRN with
/// `prn-mismatch`, under both `enforce_tenancy` settings, and must create nothing.
///
/// The stored organization PRN has an EMPTY organization slot and an EMPTY region
/// (`paigasus-iam-core/src/tenancy.rs`, `OrganizationId::from_uuid`), so the forged shapes are a
/// NON-EMPTY organization slot and a non-empty region. Both reach the comparison rather than
/// being refused earlier as `invalid-prn`: `convert::node_uuid` checks only the service and the
/// resource type, and never builds an `OrganizationId`.
///
/// A wrong RESOURCE uuid is deliberately NOT tested here — that answers `not-found`, before the
/// comparison runs.
#[tokio::test]
async fn a_forged_org_parent_never_creates_a_team() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("forged-ct", Some("forged-ct@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    let absent_org = Uuid::from_u128(0x0f05).as_hyphenated().to_string();

    for (setting, tag, client) in [("enforce=on", "on", &mut on), ("enforce=off", "off", &mut off)] {
        let org = create_org(client, &token, &format!("ct-{tag}"), "Create Team Parent").await;

        for (shape, forged) in [("non-empty org slot", with_org(&org.prn, &absent_org)), ("non-empty region", with_region(&org.prn, "eu-west-1"))] {
            let label = format!("{setting} CreateTeam {shape}");
            let audits = audit_total(&db).await;
            let events = outbox_total(&db).await;
            let err = client
                .create_team(authed(
                    CreateTeamRequest {
                        org_prn: forged,
                        slug: format!("ct-{tag}-forged"),
                        name: "Forged".to_string(),
                    },
                    &token,
                ))
                .await
                .unwrap_err();
            check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
            check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
            check(&mut failures, &label, audit_total(&db).await == audits, "an audit_log row was written".to_string());
            check(&mut failures, &label, outbox_total(&db).await == events, "an event_outbox row was written".to_string());
            // The team must not exist. Listing through the CORRECT parent PRN is the only way to
            // ask, and it doubles as proof that ListTeams works for this org.
            //
            // Asserted by SLUG, not by an empty list: creating an organization auto-seeds a
            // `default` team, so the list is never empty and `is_empty()` would fail even with
            // the fix in place.
            let forged_slug = format!("ct-{tag}-forged");
            let teams = client
                .list_teams(authed(
                    ListTeamsRequest {
                        org_prn: org.prn.clone(),
                        limit: 100,
                        offset: 0,
                        ..Default::default()
                    },
                    &token,
                ))
                .await
                .expect("the correct parent prn must list")
                .into_inner()
                .teams;
            check(&mut failures, &label, !teams.iter().any(|t| t.slug == forged_slug), format!("the forged create made a team: {teams:?}"));
        }

        // Positive control: the same call with the CORRECT parent PRN must succeed AND move both
        // totals by exactly one. Without it the two "unchanged" assertions above cannot tell a
        // refusal from a query that sees nothing.
        let label = format!("{setting} CreateTeam control");
        let audits = audit_total(&db).await;
        let events = outbox_total(&db).await;
        create_team(client, &token, &org.prn, &format!("ct-{tag}-control")).await;
        check(
            &mut failures,
            &label,
            audit_total(&db).await == audits + 1 && outbox_total(&db).await == events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "forged org-parent CreateTeam cases failed:\n{}", failures.join("\n"));
}

/// SMA-645 T2, organization parent: `ListTeams` must refuse a forged parent PRN with
/// `prn-mismatch`, under both `enforce_tenancy` settings. A list writes nothing, so the control
/// is that the CORRECT parent PRN returns the seeded team — otherwise the refusal could pass by
/// the RPC being broken for every input.
#[tokio::test]
async fn a_forged_org_parent_never_lists_teams() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("forged-lt", Some("forged-lt@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    let absent_org = Uuid::from_u128(0x0f06).as_hyphenated().to_string();

    for (setting, tag, client) in [("enforce=on", "on", &mut on), ("enforce=off", "off", &mut off)] {
        let org = create_org(client, &token, &format!("lt-{tag}"), "List Teams Parent").await;
        let seeded = create_team(client, &token, &org.prn, &format!("lt-{tag}-seed")).await;

        for (shape, forged) in [("non-empty org slot", with_org(&org.prn, &absent_org)), ("non-empty region", with_region(&org.prn, "eu-west-1"))] {
            let label = format!("{setting} ListTeams {shape}");
            let err = client
                .list_teams(authed(
                    ListTeamsRequest {
                        org_prn: forged,
                        limit: 100,
                        offset: 0,
                        ..Default::default()
                    },
                    &token,
                ))
                .await
                .unwrap_err();
            check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
            check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        }

        // Control: the correct parent PRN returns the seeded team.
        let label = format!("{setting} ListTeams control");
        let teams = client
            .list_teams(authed(
                ListTeamsRequest {
                    org_prn: org.prn.clone(),
                    limit: 100,
                    offset: 0,
                    ..Default::default()
                },
                &token,
            ))
            .await
            .expect("the correct parent prn must list")
            .into_inner()
            .teams;
        check(
            &mut failures,
            &label,
            teams.iter().any(|t| t.prn == seeded.prn),
            format!("the control did not return the seeded team: {teams:?}"),
        );
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "forged org-parent ListTeams cases failed:\n{}", failures.join("\n"));
}

/// SMA-645 T1, team parent: `CreateProject` must refuse a forged parent PRN with `prn-mismatch`,
/// under both `enforce_tenancy` settings, and must create nothing.
///
/// A team's stored PRN carries the parent organization's uuid in the organization slot
/// (`paigasus-iam-core/src/tenancy.rs`, `TeamId::from_parts`), so the forged shapes are a WRONG
/// organization uuid, an EMPTY organization slot, and a non-empty region. All three reach the
/// comparison: `convert::node_uuid` checks only the service and the resource type, and never
/// builds a `TeamId`.
#[tokio::test]
async fn a_forged_team_parent_never_creates_a_project() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("forged-cp", Some("forged-cp@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    let absent_org = Uuid::from_u128(0x0f07).as_hyphenated().to_string();

    for (setting, tag, client) in [("enforce=on", "on", &mut on), ("enforce=off", "off", &mut off)] {
        let org = create_org(client, &token, &format!("cp-{tag}"), "Create Project Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("cp-{tag}")).await;

        for (shape, forged) in [
            ("wrong org uuid", with_org(&team.prn, &absent_org)),
            ("empty org slot", with_org(&team.prn, "")),
            ("non-empty region", with_region(&team.prn, "eu-west-1")),
        ] {
            let label = format!("{setting} CreateProject {shape}");
            let audits = audit_total(&db).await;
            let events = outbox_total(&db).await;
            let err = client
                .create_project(authed(
                    CreateProjectRequest {
                        team_prn: forged,
                        slug: format!("cp-{tag}-forged"),
                        name: "Forged".to_string(),
                    },
                    &token,
                ))
                .await
                .unwrap_err();
            check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
            check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
            check(&mut failures, &label, audit_total(&db).await == audits, "an audit_log row was written".to_string());
            check(&mut failures, &label, outbox_total(&db).await == events, "an event_outbox row was written".to_string());
            // Asserted by SLUG rather than by an empty list, for the same reason as the CreateTeam
            // twin: a parent may already carry children this test did not create.
            let forged_slug = format!("cp-{tag}-forged");
            let projects = client
                .list_projects(authed(
                    ListProjectsRequest {
                        team_prn: team.prn.clone(),
                        limit: 100,
                        offset: 0,
                        ..Default::default()
                    },
                    &token,
                ))
                .await
                .expect("the correct parent prn must list")
                .into_inner()
                .projects;
            check(
                &mut failures,
                &label,
                !projects.iter().any(|p| p.slug == forged_slug),
                format!("the forged create made a project: {projects:?}"),
            );
        }

        // Positive control: see `a_forged_org_parent_never_creates_a_team` for why this is here.
        let label = format!("{setting} CreateProject control");
        let audits = audit_total(&db).await;
        let events = outbox_total(&db).await;
        create_project(client, &token, &team.prn, &format!("cp-{tag}-control")).await;
        check(
            &mut failures,
            &label,
            audit_total(&db).await == audits + 1 && outbox_total(&db).await == events + 1,
            "the positive control wrote no row — the queries cannot see anything".to_string(),
        );
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "forged team-parent CreateProject cases failed:\n{}", failures.join("\n"));
}

/// SMA-645 T2, team parent: `ListProjects` must refuse a forged parent PRN with `prn-mismatch`,
/// under both `enforce_tenancy` settings. The control is that the correct parent PRN returns the
/// seeded project.
#[tokio::test]
async fn a_forged_team_parent_never_lists_projects() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("forged-lp", Some("forged-lp@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    let absent_org = Uuid::from_u128(0x0f08).as_hyphenated().to_string();

    for (setting, tag, client) in [("enforce=on", "on", &mut on), ("enforce=off", "off", &mut off)] {
        let org = create_org(client, &token, &format!("lp-{tag}"), "List Projects Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("lp-{tag}")).await;
        let seeded = create_project(client, &token, &team.prn, &format!("lp-{tag}-seed")).await;

        for (shape, forged) in [
            ("wrong org uuid", with_org(&team.prn, &absent_org)),
            ("empty org slot", with_org(&team.prn, "")),
            ("non-empty region", with_region(&team.prn, "eu-west-1")),
        ] {
            let label = format!("{setting} ListProjects {shape}");
            let err = client
                .list_projects(authed(
                    ListProjectsRequest {
                        team_prn: forged,
                        limit: 100,
                        offset: 0,
                        ..Default::default()
                    },
                    &token,
                ))
                .await
                .unwrap_err();
            check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
            check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
        }

        let label = format!("{setting} ListProjects control");
        let projects = client
            .list_projects(authed(
                ListProjectsRequest {
                    team_prn: team.prn.clone(),
                    limit: 100,
                    offset: 0,
                    ..Default::default()
                },
                &token,
            ))
            .await
            .expect("the correct parent prn must list")
            .into_inner()
            .projects;
        check(
            &mut failures,
            &label,
            projects.iter().any(|p| p.prn == seeded.prn),
            format!("the control did not return the seeded project: {projects:?}"),
        );
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "forged team-parent ListProjects cases failed:\n{}", failures.join("\n"));
}

/// SMA-645 T3: a CORRECT parent PRN written with upper-case uuids must still succeed, on all four
/// handlers. `Prn::canonical()` renders every uuid through `as_hyphenated()`, which lower-cases
/// the resource uuid AND the organization slot — so a fix that compares the raw request string
/// instead of the canonical one breaks these cases.
///
/// All four handlers are covered, not one case per parent type: the canonical string is produced
/// and passed at each CALL SITE, so passing the raw PRN is a per-handler defect that a
/// two-handler test would leave uncaught in the other two.
#[tokio::test]
async fn an_upper_case_uuid_in_a_correct_parent_prn_still_works() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("upper-parent", Some("upper-parent@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &token).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;

    let mut failures: Vec<String> = Vec::new();
    let org = create_org(&mut client, &token, "upper-parent", "Upper Parent").await;
    let team = create_team(&mut client, &token, &org.prn, "upper-parent").await;
    let org_uuid = org.prn.rsplit('/').next().expect("org uuid").to_string();
    let upper_org_slot = with_org(&team.prn, &org_uuid.to_uppercase());

    // CreateTeam: the organization PRN's resource uuid upper-cased.
    let r = client
        .create_team(authed(
            CreateTeamRequest {
                org_prn: upper_uuid(&org.prn),
                slug: "upper-ct".to_string(),
                name: "Upper CT".to_string(),
            },
            &token,
        ))
        .await;
    check(&mut failures, "CreateTeam upper resource uuid", r.is_ok(), format!("refused a correct prn: {:?}", r.err()));

    // ListTeams: the same shape.
    let r = client
        .list_teams(authed(
            ListTeamsRequest {
                org_prn: upper_uuid(&org.prn),
                limit: 100,
                offset: 0,
                ..Default::default()
            },
            &token,
        ))
        .await;
    check(&mut failures, "ListTeams upper resource uuid", r.is_ok(), format!("refused a correct prn: {:?}", r.err()));

    // CreateProject: the team PRN's resource uuid upper-cased.
    let r = client
        .create_project(authed(
            CreateProjectRequest {
                team_prn: upper_uuid(&team.prn),
                slug: "upper-cp".to_string(),
                name: "Upper CP".to_string(),
            },
            &token,
        ))
        .await;
    check(&mut failures, "CreateProject upper resource uuid", r.is_ok(), format!("refused a correct prn: {:?}", r.err()));

    // CreateProject: the team PRN's ORG SLOT uuid upper-cased. `canonical()` folds that uuid too,
    // so this is also a correct PRN — a case `upper_uuid` alone does not reach.
    let r = client
        .create_project(authed(
            CreateProjectRequest {
                team_prn: upper_org_slot.clone(),
                slug: "upper-cp-slot".to_string(),
                name: "Upper CP Slot".to_string(),
            },
            &token,
        ))
        .await;
    check(&mut failures, "CreateProject upper org slot", r.is_ok(), format!("refused a correct prn: {:?}", r.err()));

    // ListProjects: both shapes.
    let r = client
        .list_projects(authed(
            ListProjectsRequest {
                team_prn: upper_uuid(&team.prn),
                limit: 100,
                offset: 0,
                ..Default::default()
            },
            &token,
        ))
        .await;
    check(&mut failures, "ListProjects upper resource uuid", r.is_ok(), format!("refused a correct prn: {:?}", r.err()));

    let r = client
        .list_projects(authed(
            ListProjectsRequest {
                team_prn: upper_org_slot,
                limit: 100,
                offset: 0,
                ..Default::default()
            },
            &token,
        ))
        .await;
    check(&mut failures, "ListProjects upper org slot", r.is_ok(), format!("refused a correct prn: {:?}", r.err()));

    server.abort();
    assert!(failures.is_empty(), "upper-case parent prn cases failed:\n{}", failures.join("\n"));
}

/// SMA-645 row B6: `ListTeams` and `ListProjects` answer `not-found` for a parent that does not
/// exist. This is the one genuinely NEW answer in the change — before it, neither list had an
/// existence check, so an unknown parent returned an empty OK list under
/// `enforce_tenancy = false`.
///
/// Both settings are covered so they are pinned to agree: under `enforce_tenancy = true` the
/// parent was already loaded for the authorize call, so that half already answered `not-found`.
///
/// The gRPC twin of the HTTP behaviour, which already chose `not-found` for the same case.
#[tokio::test]
async fn an_unknown_parent_is_not_found_for_a_list() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("absent-parent", Some("absent-parent@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    // Well-formed, canonical PRNs naming nodes that were never created.
    let absent_org_uuid = Uuid::from_u128(0x0f09).as_hyphenated().to_string();
    let absent_team_uuid = Uuid::from_u128(0x0f0a).as_hyphenated().to_string();
    let absent_org_prn = format!("prn:pgs:iam:::organization/{absent_org_uuid}");
    let absent_team_prn = format!("prn:pgs:iam::{absent_org_uuid}:team/{absent_team_uuid}");

    for (setting, client) in [("enforce=on", &mut on), ("enforce=off", &mut off)] {
        let label = format!("{setting} ListTeams");
        let err = client
            .list_teams(authed(
                ListTeamsRequest {
                    org_prn: absent_org_prn.clone(),
                    limit: 100,
                    offset: 0,
                    ..Default::default()
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::NotFound, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "not-found", format!("reason was {}", reason(&err)));

        let label = format!("{setting} ListProjects");
        let err = client
            .list_projects(authed(
                ListProjectsRequest {
                    team_prn: absent_team_prn.clone(),
                    limit: 100,
                    offset: 0,
                    ..Default::default()
                },
                &token,
            ))
            .await
            .unwrap_err();
        check(&mut failures, &label, err.code() == Code::NotFound, format!("code was {:?}", err.code()));
        check(&mut failures, &label, reason(&err) == "not-found", format!("reason was {}", reason(&err)));
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "unknown-parent list cases failed:\n{}", failures.join("\n"));
}

/// SMA-645 rows B2/B3/B4: for a request naming the WRONG parent, `prn-mismatch` outranks the
/// field and state errors. Without this test those three rows are unasserted claims — every
/// other forged-parent test pairs its forged PRN with a VALID slug, a live parent and
/// `limit: 100`, so they catch the check being REMOVED but not the check being MOVED after
/// `Slug::parse`, after the repository's archived-parent guard, or after `convert::to_page`.
///
/// Four cases, both `enforce_tenancy` settings:
///   - `CreateTeam` / `CreateProject` with a forged parent AND an invalid slug (`Slug::parse`
///     rejects upper case and spaces, `paigasus-iam-core/src/tenancy.rs:20`). Today's order
///     would answer `invalid-slug`, because the service parses the slug before touching the
///     repository.
///   - `ListTeams` / `ListProjects` with a forged parent AND `limit: 9999` (`Page::new` accepts
///     `1..=200`, `application/pagination.rs:23`). This is what pins `to_page` AFTER the check.
///   - `CreateTeam` with a forged parent whose real organization is ARCHIVED, which would
///     otherwise answer `parent-archived` from `pg_teams::create_in`'s in-transaction guard.
#[tokio::test]
async fn a_forged_parent_outranks_a_later_error() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("precedence", Some("precedence@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let mut failures: Vec<String> = Vec::new();
    let absent_org = Uuid::from_u128(0x0f0b).as_hyphenated().to_string();
    // Rejected by `Slug::parse`: upper case and spaces.
    let bad_slug = "NOT A SLUG";

    let expect_mismatch = |failures: &mut Vec<String>, label: &str, err: tonic::Status| {
        check(failures, label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
        check(failures, label, reason(&err) == "prn-mismatch", format!("reason was {} — the check ran too late", reason(&err)));
    };

    for (setting, tag, client) in [("enforce=on", "on", &mut on), ("enforce=off", "off", &mut off)] {
        let org = create_org(client, &token, &format!("prec-{tag}"), "Precedence Parent").await;
        let team = create_team(client, &token, &org.prn, &format!("prec-{tag}")).await;
        let forged_org = with_org(&org.prn, &absent_org);
        let forged_team = with_org(&team.prn, &absent_org);

        // B2 — forged parent + invalid slug, on both creates.
        let err = client
            .create_team(authed(
                CreateTeamRequest {
                    org_prn: forged_org.clone(),
                    slug: bad_slug.to_string(),
                    name: "Bad".to_string(),
                },
                &token,
            ))
            .await
            .unwrap_err();
        expect_mismatch(&mut failures, &format!("{setting} CreateTeam forged+invalid-slug"), err);

        let err = client
            .create_project(authed(
                CreateProjectRequest {
                    team_prn: forged_team.clone(),
                    slug: bad_slug.to_string(),
                    name: "Bad".to_string(),
                },
                &token,
            ))
            .await
            .unwrap_err();
        expect_mismatch(&mut failures, &format!("{setting} CreateProject forged+invalid-slug"), err);

        // B4 — forged parent + an out-of-range limit, on both lists. This is the case that pins
        // `to_page` after the check rather than before it.
        let err = client
            .list_teams(authed(
                ListTeamsRequest {
                    org_prn: forged_org.clone(),
                    limit: 9999,
                    offset: 0,
                    ..Default::default()
                },
                &token,
            ))
            .await
            .unwrap_err();
        expect_mismatch(&mut failures, &format!("{setting} ListTeams forged+bad-limit"), err);

        let err = client
            .list_projects(authed(
                ListProjectsRequest {
                    team_prn: forged_team,
                    limit: 9999,
                    offset: 0,
                    ..Default::default()
                },
                &token,
            ))
            .await
            .unwrap_err();
        expect_mismatch(&mut failures, &format!("{setting} ListProjects forged+bad-limit"), err);

        // B3 — forged parent whose real organization is ARCHIVED, `enforce_tenancy = false` only.
        //
        // MEASURED: under `enforce_tenancy = true` this case cannot be built. Authorizing against
        // an archived organization answers `permission-denied`/`forbidden`, and the authorize step
        // runs BEFORE the comparison by design, so both the forged and the correct prn stop there
        // and `parent-archived` is unreachable at this layer. The control below proves that is a
        // property of the archived parent rather than of the forged prn. So the precedence claim
        // is only assertable with enforcement off — where the authorize step is skipped and
        // `pg_teams::create_in`'s in-transaction guard is the next thing that would fire.
        if setting == "enforce=off" {
            let archived = create_org(client, &token, &format!("prec-arch-{tag}"), "Archived Parent").await;
            client
                .archive_organization(authed(ArchiveOrganizationRequest { prn: archived.prn.clone() }, &token))
                .await
                .expect("archive the parent");
            let err = client
                .create_team(authed(
                    CreateTeamRequest {
                        org_prn: with_org(&archived.prn, &absent_org),
                        slug: format!("prec-arch-{tag}-child"),
                        name: "Child".to_string(),
                    },
                    &token,
                ))
                .await
                .unwrap_err();
            expect_mismatch(&mut failures, &format!("{setting} CreateTeam forged+archived-parent"), err);

            // Control: the CORRECT prn against that same archived parent must still answer
            // `parent-archived`. Without it the case above would pass even if every create were
            // broken, and the precedence assertion would prove nothing.
            let label = format!("{setting} CreateTeam correct+archived-parent control");
            let err = client
                .create_team(authed(
                    CreateTeamRequest {
                        org_prn: archived.prn.clone(),
                        slug: format!("prec-arch-{tag}-ctl"),
                        name: "Control".to_string(),
                    },
                    &token,
                ))
                .await
                .unwrap_err();
            check(
                &mut failures,
                &label,
                reason(&err) == "parent-archived",
                format!("reason was {} — expected the archived-parent error to be reachable at all", reason(&err)),
            );
        }
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "parent-precedence cases failed:\n{}", failures.join("\n"));
}

/// SMA-649 T3 (gRPC): `ListMemberships` with a PRINCIPAL filter confirms the PRN against the
/// stored principal, under both `enforce_tenancy` settings, with `principal_kind` unset and
/// `USER`. A forged region or organization slot answers `prn-mismatch`; an unknown uuid answers
/// `not-found`; an unknown uuid with an out-of-range `limit` still answers
/// `invalid-pagination` (B8, `to_page` runs before the service). Controls: the canonical PRN
/// and its upper-case-uuid form list the seeded membership (B3).
#[tokio::test]
async fn a_forged_principal_prn_never_lists_memberships() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let (enforced, unenforced) = two_states(&db, &idp).await;
    let token = idp.bearer("forged-lm", Some("forged-lm@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&enforced, &token).await;
    let alice = enforced
        .users
        .execute(NewUser {
            email: "lm-alice@example.com".to_string(),
            display_name: "Alice".to_string(),
            locale: None,
            timezone: None,
        })
        .await
        .unwrap()
        .canonical();
    let (on_addr, on_server) = spawn_tenancy_server(enforced).await;
    let (off_addr, off_server) = spawn_tenancy_server(unenforced).await;
    let mut on = connect(on_addr).await;
    let mut off = connect(off_addr).await;

    let org = create_org(&mut on, &token, "lm-org", "List Memberships").await;
    on.attach_membership(authed(
        AttachMembershipRequest {
            principal_prn: alice.clone(),
            node_prn: org.prn.clone(),
        },
        &token,
    ))
    .await
    .expect("attach alice to the org");

    let real_org = org.prn.rsplit('/').next().expect("org prn ends in /<uuid>").to_string();
    let absent_org = Uuid::from_u128(0x0f49).as_hyphenated().to_string();
    let unknown = format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(0x0f4a).as_hyphenated());
    let mut failures: Vec<String> = Vec::new();

    for (setting, client) in [("enforce=on", &mut on), ("enforce=off", &mut off)] {
        for (kind_label, kind) in [("kind unset", ProtoPrincipalKind::Unspecified as i32), ("kind USER", ProtoPrincipalKind::User as i32)] {
            let list = |prn: String, limit: u32| {
                authed(
                    ListMembershipsRequest {
                        filter: Some(list_memberships_request::Filter::PrincipalPrn(prn)),
                        principal_kind: kind,
                        limit,
                        offset: 0,
                    },
                    &token,
                )
            };
            for (shape, forged) in [
                ("non-empty region", with_region(&alice, "eu-west-1")),
                ("real org uuid in the org slot", with_org(&alice, &real_org)),
                ("absent org uuid in the org slot", with_org(&alice, &absent_org)),
            ] {
                let label = format!("{setting} {kind_label} {shape}");
                match client.list_memberships(list(forged, 0)).await {
                    Ok(resp) => failures.push(format!("{label}: listed {:?}", resp.into_inner().memberships)),
                    Err(err) => {
                        check(&mut failures, &label, err.code() == Code::InvalidArgument, format!("code was {:?}", err.code()));
                        check(&mut failures, &label, reason(&err) == "prn-mismatch", format!("reason was {}", reason(&err)));
                    }
                }
            }

            let label = format!("{setting} {kind_label} unknown principal");
            match client.list_memberships(list(unknown.clone(), 0)).await {
                Ok(resp) => failures.push(format!("{label}: listed {:?}", resp.into_inner().memberships)),
                Err(err) => {
                    check(&mut failures, &label, err.code() == Code::NotFound, format!("code was {:?}", err.code()));
                    check(&mut failures, &label, reason(&err) == "not-found", format!("reason was {}", reason(&err)));
                }
            }

            let label = format!("{setting} {kind_label} unknown principal + limit 500 (B8)");
            match client.list_memberships(list(unknown.clone(), 500)).await {
                Ok(_) => failures.push(format!("{label}: listed")),
                Err(err) => check(&mut failures, &label, reason(&err) == "invalid-pagination", format!("reason was {}", reason(&err))),
            }

            for (shape, prn) in [("canonical", alice.clone()), ("upper-case uuid", upper_uuid(&alice))] {
                let label = format!("{setting} {kind_label} control {shape}");
                match client.list_memberships(list(prn, 0)).await {
                    Ok(resp) => {
                        let rows = resp.into_inner().memberships;
                        check(&mut failures, &label, rows.iter().any(|m| m.node_prn == org.prn), format!("the seeded membership is missing: {rows:?}"));
                    }
                    Err(err) => failures.push(format!("{label}: {err:?}")),
                }
            }
        }
    }

    on_server.abort();
    off_server.abort();
    assert!(failures.is_empty(), "forged principal ListMemberships cases failed:\n{}", failures.join("\n"));
}

/// SMA-649 T3, B6 / AC5 (gRPC): with `enforce_tenancy` on, a caller without a root grant gets
/// `forbidden` for a forged, a canonical and an unknown principal PRN alike. The handler
/// authorizes at `root_prn()` before the service runs, so the new `prn-mismatch` and
/// `not-found` answers are not reachable by an unauthorized caller.
#[tokio::test]
async fn an_ungranted_caller_cannot_list_memberships_by_any_principal_prn() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db.clone(), &support::test_config(&idp)).await.unwrap();
    let admin = idp.bearer("b6-admin", Some("b6-admin@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &admin).await;
    let stranger = idp.bearer("b6-stranger", Some("b6-stranger@example.com"), "paigasus", 3600);
    let stranger_prn = support::provision(&state, &stranger).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;

    let unknown = format!("prn:pgs:iam:::principal/{}", Uuid::from_u128(0x0f4a).as_hyphenated());
    let mut failures: Vec<String> = Vec::new();
    for (label, prn) in [
        ("canonical", stranger_prn.clone()),
        ("forged region", with_region(&stranger_prn, "eu-west-1")),
        ("forged org slot", with_org(&stranger_prn, &Uuid::from_u128(0x0f49).as_hyphenated().to_string())),
        ("unknown", unknown),
    ] {
        match client
            .list_memberships(authed(
                ListMembershipsRequest {
                    filter: Some(list_memberships_request::Filter::PrincipalPrn(prn)),
                    ..Default::default()
                },
                &stranger,
            ))
            .await
        {
            Ok(_) => failures.push(format!("{label}: listed")),
            Err(err) => {
                check(&mut failures, label, err.code() == Code::PermissionDenied, format!("code was {:?}", err.code()));
                check(&mut failures, label, reason(&err) == "forbidden", format!("reason was {}", reason(&err)));
            }
        }
    }

    server.abort();
    assert!(failures.is_empty(), "ungranted principal ListMemberships cases failed:\n{}", failures.join("\n"));
}
