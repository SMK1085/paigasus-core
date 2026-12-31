// SPDX-License-Identifier: Apache-2.0

//! The sort fields and the text filter of the tenancy, service account and API key list RPCs
//! (SMA-1134): the refusals, their order behind the authorization, the default sort, and the
//! mapping of the wire fields. Docker: see `tests/support/mod.rs`.

mod support;

use std::net::SocketAddr;
use std::time::Duration;

use paigasus_iam::adapters::grpc;
use paigasus_iam::adapters::http::AppState;
use paigasus_proto::paigasus::iam::v1::service_account_service_client::ServiceAccountServiceClient;
use paigasus_proto::paigasus::iam::v1::tenancy_service_client::TenancyServiceClient;
use paigasus_proto::paigasus::iam::v1::{
    CreateOrganizationRequest, CreateProjectRequest, CreateServiceAccountRequest, CreateTeamRequest, IssueApiKeyRequest, ListApiKeysRequest, ListOrganizationsRequest, ListProjectsRequest,
    ListServiceAccountsRequest, ListTeamsRequest,
};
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

async fn connect_accounts(addr: SocketAddr) -> ServiceAccountServiceClient<Channel> {
    let channel = tonic::transport::Endpoint::new(format!("http://{addr}")).unwrap().connect().await.unwrap();
    ServiceAccountServiceClient::new(channel)
}

/// One service account owned by `owner_prn`. Returns its PRN.
async fn create_account(client: &mut ServiceAccountServiceClient<Channel>, token: &str, owner_prn: &str, name: &str) -> String {
    client
        .create_service_account(authed(
            CreateServiceAccountRequest {
                owner_prn: owner_prn.to_string(),
                name: name.to_string(),
            },
            token,
        ))
        .await
        .expect("create service account")
        .into_inner()
        .service_account
        .expect("service account")
        .prn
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

/// The clients and the parents that the error tests send their requests to.
struct Targets {
    tenancy: TenancyServiceClient<Channel>,
    accounts: ServiceAccountServiceClient<Channel>,
    org: String,
    team: String,
    account: String,
}

async fn targets(addr: SocketAddr, token: &str) -> Targets {
    let mut tenancy = connect(addr).await;
    let (org, team) = seed_parents(&mut tenancy, token).await;
    let mut accounts = connect_accounts(addr).await;
    let account = create_account(&mut accounts, token, &org, "bot").await;
    Targets {
        tenancy,
        accounts,
        org,
        team,
        account,
    }
}

/// Sends the same sort and query to the five list RPCs. Returns the errors. `ListApiKeys` has no
/// query, so it takes part only when `query` is empty.
async fn refusals(targets: &mut Targets, token: &str, order_by: i32, order_direction: i32, query: &str) -> Vec<(&'static str, Status)> {
    let client = &mut targets.tenancy;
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
                org_prn: targets.org.clone(),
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
                team_prn: targets.team.clone(),
                order_by,
                order_direction,
                query: query.to_string(),
                ..Default::default()
            },
            token,
        ))
        .await
        .expect_err("ListProjects");
    let accounts = targets
        .accounts
        .list_service_accounts(authed(
            ListServiceAccountsRequest {
                owner_prn: targets.org.clone(),
                order_by,
                order_direction,
                query: query.to_string(),
                ..Default::default()
            },
            token,
        ))
        .await
        .expect_err("ListServiceAccounts");
    let mut errors = vec![("ListOrganizations", orgs), ("ListTeams", teams), ("ListProjects", projects), ("ListServiceAccounts", accounts)];
    if query.is_empty() {
        let keys = targets
            .accounts
            .list_api_keys(authed(
                ListApiKeysRequest {
                    service_account_prn: targets.account.clone(),
                    order_by,
                    order_direction,
                    ..Default::default()
                },
                token,
            ))
            .await
            .expect_err("ListApiKeys");
        errors.push(("ListApiKeys", keys));
    }
    errors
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
    let mut targets = targets(addr, &token).await;

    for (order_by, order_direction) in BAD_SORTS {
        for (rpc, status) in refusals(&mut targets, &token, order_by, order_direction, "").await {
            assert_eq!(status.code(), Code::InvalidArgument, "{rpc} ({order_by}, {order_direction})");
            assert_eq!(support::reason_of(&status), "invalid-sort", "{rpc} ({order_by}, {order_direction})");
        }
    }
    for query in ["a".repeat(201), "a\0b".to_string()] {
        for (rpc, status) in refusals(&mut targets, &token, 0, 0, &query).await {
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
    let mut targets = targets(addr, &admin).await;

    let long = "a".repeat(201);
    let cases = BAD_SORTS.iter().map(|&(f, d)| (f, d, "")).chain([(0, 0, long.as_str()), (0, 0, "a\0b")]);
    for (order_by, order_direction, query) in cases {
        for (rpc, status) in refusals(&mut targets, &outsider, order_by, order_direction, query).await {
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

/// Each adapter maps `order_by`, `order_direction` and `query` to the correct fields. The two
/// numbers of each request differ, and each expected order differs from the order that the
/// swapped numbers give.
#[tokio::test]
async fn a_valid_sort_and_query_reach_the_store() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    let idp = support::start_mock_idp().await;
    let state = AppState::new(db, &support::test_config(&idp)).await.unwrap();
    let token = idp.bearer("admin", Some("admin@example.com"), "paigasus", 3600);
    support::provision_platform_admin(&state, &token).await;
    let (addr, server) = spawn_tenancy_server(state).await;
    let mut tenancy = connect(addr).await;
    let mut accounts = connect_accounts(addr).await;

    // The slug order of each node list differs from its name order and from its creation order.
    // The text filter reads the slug too, so no slug adds a match to a query below.
    let nodes = [("Bravo", "mm"), ("Alpha", "zz"), ("Charlie", "aa")];
    // Organizations. The creation order is Bravo, Alpha, Charlie.
    let mut orgs = Vec::new();
    for (name, slug) in nodes {
        let request = CreateOrganizationRequest {
            slug: slug.to_string(),
            name: name.to_string(),
        };
        let org = tenancy
            .create_organization(authed(request, &token))
            .await
            .expect("create organization")
            .into_inner()
            .organization
            .expect("organization");
        orgs.push(org.prn);
    }
    // Teams of the first organization. Its default team, "Default", is the first one.
    let mut teams = Vec::new();
    for (name, slug) in [("Mike", "mm"), ("Kilo", "zz"), ("November", "aa")] {
        let request = CreateTeamRequest {
            org_prn: orgs[0].clone(),
            slug: slug.to_string(),
            name: name.to_string(),
        };
        let team = tenancy.create_team(authed(request, &token)).await.expect("create team").into_inner().team.expect("team");
        teams.push(team.prn);
    }
    for (name, slug) in nodes {
        let request = CreateProjectRequest {
            team_prn: teams[0].clone(),
            slug: slug.to_string(),
            name: name.to_string(),
        };
        tenancy.create_project(authed(request, &token)).await.expect("create project");
    }
    let mut account_prns = Vec::new();
    for name in ["bravo", "alpha", "charlie"] {
        account_prns.push(create_account(&mut accounts, &token, &orgs[0], name).await);
    }
    // Three keys. The expiry order is the second, the first, the third.
    let mut keys = Vec::new();
    for hours in [2, 1, 3] {
        let request = IssueApiKeyRequest {
            service_account_prn: account_prns[0].clone(),
            scope_prn: orgs[0].clone(),
            expires_at: Some(prost_types::Timestamp {
                seconds: chrono::Utc::now().timestamp() + hours * 3600,
                nanos: 0,
            }),
            ..Default::default()
        };
        let key = accounts.issue_api_key(authed(request, &token)).await.expect("issue api key").into_inner().api_key.expect("api key");
        keys.push(key.id);
    }

    let none = "";
    for (order_by, order_direction, query, want) in [
        (0, 0, none, ["Bravo", "Alpha", "Charlie"].as_slice()),
        (2, 1, none, &["Alpha", "Bravo", "Charlie"]),
        (1, 2, none, &["Charlie", "Alpha", "Bravo"]),
        (0, 0, "r", &["Bravo", "Charlie"]),
    ] {
        let request = ListOrganizationsRequest {
            order_by,
            order_direction,
            query: query.to_string(),
            ..Default::default()
        };
        let got = tenancy.list_organizations(authed(request, &token)).await.expect("ListOrganizations").into_inner();
        let got: Vec<&str> = got.organizations.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(got, want, "ListOrganizations ({order_by}, {order_direction}, {query:?})");

        let request = ListProjectsRequest {
            team_prn: teams[0].clone(),
            order_by,
            order_direction,
            query: query.to_string(),
            ..Default::default()
        };
        let got = tenancy.list_projects(authed(request, &token)).await.expect("ListProjects").into_inner();
        let got: Vec<&str> = got.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(got, want, "ListProjects ({order_by}, {order_direction}, {query:?})");

        let request = ListServiceAccountsRequest {
            owner_prn: orgs[0].clone(),
            order_by,
            order_direction,
            query: query.to_string(),
            ..Default::default()
        };
        let got = accounts.list_service_accounts(authed(request, &token)).await.expect("ListServiceAccounts").into_inner();
        let got: Vec<&str> = got.service_accounts.iter().map(|a| a.name.as_str()).collect();
        let want: Vec<String> = want.iter().map(|n| n.to_lowercase()).collect();
        assert_eq!(got, want, "ListServiceAccounts ({order_by}, {order_direction}, {query:?})");
    }

    // Sort by slug. Service accounts have no slug.
    for (order_direction, want) in [(1, ["Charlie", "Bravo", "Alpha"]), (2, ["Alpha", "Bravo", "Charlie"])] {
        let request = ListOrganizationsRequest {
            order_by: 3,
            order_direction,
            ..Default::default()
        };
        let got = tenancy.list_organizations(authed(request, &token)).await.expect("ListOrganizations").into_inner();
        let got: Vec<&str> = got.organizations.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(got, want, "ListOrganizations (slug, {order_direction})");

        let request = ListProjectsRequest {
            team_prn: teams[0].clone(),
            order_by: 3,
            order_direction,
            ..Default::default()
        };
        let got = tenancy.list_projects(authed(request, &token)).await.expect("ListProjects").into_inner();
        let got: Vec<&str> = got.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(got, want, "ListProjects (slug, {order_direction})");
    }

    // The slug of the default team is "default".
    for (order_by, order_direction, query, want) in [
        (0, 0, none, ["Default", "Mike", "Kilo", "November"].as_slice()),
        (2, 1, none, &["Default", "Kilo", "Mike", "November"]),
        (1, 2, none, &["November", "Kilo", "Mike", "Default"]),
        (0, 0, "i", &["Mike", "Kilo"]),
        (3, 1, none, &["November", "Default", "Mike", "Kilo"]),
        (3, 2, none, &["Kilo", "Mike", "Default", "November"]),
    ] {
        let request = ListTeamsRequest {
            org_prn: orgs[0].clone(),
            order_by,
            order_direction,
            query: query.to_string(),
            ..Default::default()
        };
        let got = tenancy.list_teams(authed(request, &token)).await.expect("ListTeams").into_inner();
        let got: Vec<&str> = got.teams.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(got, want, "ListTeams ({order_by}, {order_direction}, {query:?})");
    }

    for (order_by, order_direction, want) in [(0, 0, [0, 1, 2]), (2, 1, [1, 0, 2]), (1, 2, [2, 1, 0])] {
        let request = ListApiKeysRequest {
            service_account_prn: account_prns[0].clone(),
            order_by,
            order_direction,
            ..Default::default()
        };
        let got = accounts.list_api_keys(authed(request, &token)).await.expect("ListApiKeys").into_inner();
        let got: Vec<&str> = got.api_keys.iter().map(|k| k.id.as_str()).collect();
        let want: Vec<&str> = want.iter().map(|&i: &usize| keys[i].as_str()).collect();
        assert_eq!(got, want, "ListApiKeys ({order_by}, {order_direction})");
    }

    server.abort();
}
