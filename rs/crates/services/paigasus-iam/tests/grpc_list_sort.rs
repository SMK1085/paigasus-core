// SPDX-License-Identifier: Apache-2.0

//! The sort fields and the text filter of the three tenancy list RPCs (SMA-1134): the refusals,
//! their order behind the authorization, and the default sort. Docker: see `tests/support/mod.rs`.

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use paigasus_proto::paigasus::iam::v1::{CreateOrganizationRequest, CreateTeamRequest, ListOrganizationsRequest, ListProjectsRequest, ListTeamsRequest};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tonic::transport::Channel;
use tonic::{Code, Status};

const BAD_SORTS: [(i32, i32); 4] = [(2, 0), (0, 1), (99, 1), (2, 99)];

/// The same server as `tests/grpc_tenancy.rs`.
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

fn authed<T>(msg: T, token: &str) -> tonic::Request<T> {
    let mut req = tonic::Request::new(msg);
    support::grpc_bearer(&mut req, token);
    req
}

/// One organization and one team, made by the admin. Returns their PRNs.
async fn seed_parents(client: &mut TenancyServiceClient<Channel>, token: &str) -> (String, String) {
    let org = client
        .create_organization(authed(
            CreateOrganizationRequest {
                slug: "acme".to_string(),
                name: "Acme".to_string(),
            },
            token,
        ))
        .await
        .expect("create organization")
        .into_inner()
        .organization
        .expect("organization");
    let team = client
        .create_team(authed(
            CreateTeamRequest {
                org_prn: org.prn.clone(),
                slug: "core".to_string(),
                name: "Core".to_string(),
            },
            token,
        ))
        .await
        .expect("create team")
        .into_inner()
        .team
        .expect("team");
    (org.prn, team.prn)
}

/// Sends the same sort and query to the three list RPCs. Returns the three errors.
async fn refusals(client: &mut TenancyServiceClient<Channel>, token: &str, parents: &(String, String), order_by: i32, order_direction: i32, query: &str) -> [(&'static str, Status); 3] {
    let orgs = client
        .list_organizations(authed(
            ListOrganizationsRequest {
                order_by,
                order_direction,
                query: query.to_string(),
                ..Default::default()
            },
            token,
        ))
        .await
        .expect_err("ListOrganizations");
    let teams = client
        .list_teams(authed(
            ListTeamsRequest {
                org_prn: parents.0.clone(),
                order_by,
                order_direction,
                query: query.to_string(),
                ..Default::default()
            },
            token,
        ))
        .await
        .expect_err("ListTeams");
    let projects = client
        .list_projects(authed(
            ListProjectsRequest {
                team_prn: parents.1.clone(),
                order_by,
                order_direction,
                query: query.to_string(),
                ..Default::default()
            },
            token,
        ))
        .await
        .expect_err("ListProjects");
    [("ListOrganizations", orgs), ("ListTeams", teams), ("ListProjects", projects)]
}

#[tokio::test]
async fn a_bad_sort_or_query_is_invalid_argument() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("admin", Some("admin@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &token).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;
    let parents = seed_parents(&mut client, &token).await;

    for (order_by, order_direction) in BAD_SORTS {
        for (rpc, status) in refusals(&mut client, &token, &parents, order_by, order_direction, "").await {
            assert_eq!(status.code(), Code::InvalidArgument, "{rpc} ({order_by}, {order_direction})");
            assert_eq!(support::reason_of(&status), "invalid-sort", "{rpc} ({order_by}, {order_direction})");
        }
    }
    for query in ["a".repeat(201), "a\0b".to_string()] {
        for (rpc, status) in refusals(&mut client, &token, &parents, 0, 0, &query).await {
            assert_eq!(status.code(), Code::InvalidArgument, "{rpc}");
            assert_eq!(support::reason_of(&status), "invalid-pagination", "{rpc}");
        }
    }

    server.abort();
}

#[tokio::test]
async fn a_denied_caller_gets_the_permission_error_for_a_bad_sort_or_query() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let admin = idp.bearer("admin", Some("admin@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &admin).await;
    let outsider = idp.bearer("outsider", Some("outsider@example.com"), "paigasus", 3600);
    support::provision(&state, &outsider).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;
    let parents = seed_parents(&mut client, &admin).await;

    let long = "a".repeat(201);
    let cases = BAD_SORTS.iter().map(|&(f, d)| (f, d, "")).chain([(0, 0, long.as_str()), (0, 0, "a\0b")]);
    for (order_by, order_direction, query) in cases {
        for (rpc, status) in refusals(&mut client, &outsider, &parents, order_by, order_direction, query).await {
            assert_eq!(status.code(), Code::PermissionDenied, "{rpc} ({order_by}, {order_direction})");
            assert_eq!(support::reason_of(&status), "forbidden", "{rpc} ({order_by}, {order_direction})");
        }
    }

    server.abort();
}

#[tokio::test]
async fn an_explicit_default_sort_equals_no_sort() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("admin", Some("admin@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &token).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut client = connect(addr).await;
    seed_parents(&mut client, &token).await;
    client
        .create_organization(authed(
            CreateOrganizationRequest {
                slug: "beta".to_string(),
                name: "Beta".to_string(),
            },
            &token,
        ))
        .await
        .expect("create organization");

    let explicit = client
        .list_organizations(authed(
            ListOrganizationsRequest {
                order_by: 1,
                order_direction: 1,
                ..Default::default()
            },
            &token,
        ))
        .await
        .expect("explicit default sort")
        .into_inner();
    let implicit = client.list_organizations(authed(ListOrganizationsRequest::default(), &token)).await.expect("no sort").into_inner();
    assert_eq!(implicit.organizations.len(), 2);
    assert_eq!(explicit, implicit);

    server.abort();
}
