// SPDX-License-Identifier: Apache-2.0

//! The sort and the text filter of the offset lists against Postgres (SMA-1134). The rows
//! go in through the entities, so each test sets `created_at`. Docker: see `tests/support/mod.rs`.

mod support;

use chrono::{DateTime, Duration, TimeZone, Utc};
use paigasus_iam::adapters::authz::Generations;
use paigasus_iam::adapters::persistence::entities::{api_key, organization, principal, project, service_account, team};
use paigasus_iam::adapters::persistence::{PgApiKeyRepository, PgOrganizationRepository, PgProjectRepository, PgServiceAccountRepository, PgTeamRepository};
use paigasus_iam_core::{
    ApiKeyRepository, ApiKeySortField, ListQuery, NodeSortField, OrganizationId, OrganizationRepository, PrincipalId, ProjectId, ProjectRepository, ServiceAccountRepository, ServiceAccountSortField,
    Sort, SortDirection, TeamId, TeamRepository, TenancyNodeRef,
};
use paigasus_kernel::Prn;
use sea_orm::{ActiveModelTrait, DatabaseConnection, Set};
use uuid::Uuid;

/// `(id, name, slug, created_at in microseconds from T)`.
const ROWS: [(u128, &str, &str, i64); 6] = [
    (1, "beta", "s-3", 0),
    (2, "Beta", "s-1", 0),
    (3, "Ärger", "s-2", 1),
    (4, "zeta_1", "s-5", 2),
    (5, "100% sure", "s-4", -1),
    (6, "alpha", "s-6", 1),
];

/// The ascending id order of each field. The descending order is the exact reverse.
const ORDERS: [(NodeSortField, [u128; 6]); 3] = [
    (NodeSortField::CreatedAt, [5, 1, 2, 3, 6, 4]),
    (NodeSortField::Name, [5, 6, 1, 2, 4, 3]),
    (NodeSortField::Slug, [2, 3, 1, 5, 4, 6]),
];

/// The search texts and the ids that each one gives.
const QUERIES: [(&str, &[u128]); 7] = [("BETA", &[1, 2]), ("ärger", &[3]), ("%", &[5]), ("_", &[4]), ("S-6", &[6]), ("nothing", &[]), ("\\", &[])];

fn at(micros: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000, 0).unwrap() + Duration::microseconds(micros)
}

async fn insert_org(db: &DatabaseConnection, id: u128, name: &str, slug: &str, micros: i64) {
    let uuid = Uuid::from_u128(id);
    organization::ActiveModel {
        id: Set(uuid),
        prn: Set(OrganizationId::from_uuid(uuid).canonical()),
        slug: Set(slug.to_string()),
        name: Set(name.to_string()),
        status: Set("active".to_string()),
        created_at: Set(at(micros)),
        updated_at: Set(at(micros)),
        created_by: Set(None),
        modified_by: Set(None),
    }
    .insert(db)
    .await
    .expect("insert organization");
}

async fn insert_team(db: &DatabaseConnection, org: u128, id: u128, name: &str, slug: &str, micros: i64) {
    let (org, uuid) = (Uuid::from_u128(org), Uuid::from_u128(id));
    team::ActiveModel {
        id: Set(uuid),
        org_id: Set(org),
        prn: Set(TeamId::from_parts(org, uuid).canonical()),
        slug: Set(slug.to_string()),
        name: Set(name.to_string()),
        status: Set("active".to_string()),
        created_at: Set(at(micros)),
        updated_at: Set(at(micros)),
        created_by: Set(None),
        modified_by: Set(None),
    }
    .insert(db)
    .await
    .expect("insert team");
}

async fn insert_project(db: &DatabaseConnection, org: u128, team: u128, id: u128, name: &str, slug: &str, micros: i64) {
    let (org, team, uuid) = (Uuid::from_u128(org), Uuid::from_u128(team), Uuid::from_u128(id));
    project::ActiveModel {
        id: Set(uuid),
        team_id: Set(team),
        org_id: Set(org),
        prn: Set(ProjectId::from_parts(org, uuid).canonical()),
        slug: Set(slug.to_string()),
        name: Set(name.to_string()),
        status: Set("active".to_string()),
        created_at: Set(at(micros)),
        updated_at: Set(at(micros)),
        created_by: Set(None),
        modified_by: Set(None),
    }
    .insert(db)
    .await
    .expect("insert project");
}

async fn seed_orgs(db: &DatabaseConnection) {
    for (id, name, slug, micros) in ROWS {
        insert_org(db, id, name, slug, micros).await;
    }
}

/// The six teams below organization 100, and one team below organization 200.
async fn seed_teams(db: &DatabaseConnection) {
    insert_org(db, 100, "parent", "parent", 0).await;
    insert_org(db, 200, "other", "other", 0).await;
    for (id, name, slug, micros) in ROWS {
        insert_team(db, 100, id, name, slug, micros).await;
    }
    insert_team(db, 200, 7, "beta", "s-6", 0).await;
}

/// The six projects below team 100, and one project below team 200.
async fn seed_projects(db: &DatabaseConnection) {
    insert_org(db, 10, "org", "org", 0).await;
    insert_team(db, 10, 100, "parent", "parent", 0).await;
    insert_team(db, 10, 200, "other", "other", 0).await;
    for (id, name, slug, micros) in ROWS {
        insert_project(db, 10, 100, id, name, slug, micros).await;
    }
    insert_project(db, 10, 200, 7, "beta", "s-6", 0).await;
}

fn query(field: NodeSortField, direction: SortDirection, text: Option<&str>, limit: u64, offset: u64) -> ListQuery<NodeSortField> {
    ListQuery {
        sort: Sort { field, direction },
        text: text.map(str::to_string),
        limit,
        offset,
    }
}

/// Reads the whole list in pages of two for each field and direction, and compares the ids.
async fn assert_all_sorts<F>(list: F)
where
    F: AsyncFn(ListQuery<NodeSortField>) -> Vec<Uuid>,
{
    for (field, ascending) in ORDERS {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let mut ids = Vec::new();
            for offset in [0, 2, 4] {
                ids.extend(list(query(field, direction, None, 2, offset)).await);
            }
            let mut want: Vec<Uuid> = ascending.iter().copied().map(Uuid::from_u128).collect();
            if direction == SortDirection::Desc {
                want.reverse();
            }
            assert_eq!(ids, want, "{field:?} {direction:?}");
        }
    }
}

/// Runs each search text and compares the set of ids.
async fn assert_all_queries<F>(list: F)
where
    F: AsyncFn(ListQuery<NodeSortField>) -> Vec<Uuid>,
{
    for (text, expected) in QUERIES {
        let mut ids = list(query(NodeSortField::CreatedAt, SortDirection::Asc, Some(text), 50, 0)).await;
        ids.sort();
        let want: Vec<Uuid> = expected.iter().copied().map(Uuid::from_u128).collect();
        assert_eq!(ids, want, "query {text:?}");
    }
}

async fn org_ids(repo: &PgOrganizationRepository, q: ListQuery<NodeSortField>) -> Vec<Uuid> {
    repo.list(&q).await.expect("list organizations").iter().map(|v| v.node.id.uuid()).collect()
}

async fn team_ids(repo: &PgTeamRepository, q: ListQuery<NodeSortField>) -> Vec<Uuid> {
    repo.list_by_org(Uuid::from_u128(100), &q).await.expect("list teams").iter().map(|v| v.node.id.uuid()).collect()
}

async fn project_ids(repo: &PgProjectRepository, q: ListQuery<NodeSortField>) -> Vec<Uuid> {
    repo.list_by_team(Uuid::from_u128(100), &q).await.expect("list projects").iter().map(|v| v.node.id.uuid()).collect()
}

#[tokio::test]
async fn organizations_sort_by_each_field_in_both_directions() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_orgs(&db).await;
    let repo = PgOrganizationRepository::new(db, Generations::memory());
    assert_all_sorts(async |q| org_ids(&repo, q).await).await;
}

#[tokio::test]
async fn teams_sort_by_each_field_in_both_directions() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_teams(&db).await;
    let repo = PgTeamRepository::new(db, Generations::memory());
    assert_all_sorts(async |q| team_ids(&repo, q).await).await;
}

#[tokio::test]
async fn projects_sort_by_each_field_in_both_directions() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_projects(&db).await;
    let repo = PgProjectRepository::new(db, Generations::memory());
    assert_all_sorts(async |q| project_ids(&repo, q).await).await;
}

#[tokio::test]
async fn the_query_matches_name_and_slug_without_case_and_literally() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_orgs(&db).await;
    let orgs = PgOrganizationRepository::new(db, Generations::memory());
    assert_all_queries(async |q| org_ids(&orgs, q).await).await;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_teams(&db).await;
    let teams = PgTeamRepository::new(db, Generations::memory());
    assert_all_queries(async |q| team_ids(&teams, q).await).await;

    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_projects(&db).await;
    let projects = PgProjectRepository::new(db, Generations::memory());
    assert_all_queries(async |q| project_ids(&projects, q).await).await;
}

fn principal_prn(id: u128) -> Prn {
    Prn::build("iam", "", None, "principal", Uuid::from_u128(id)).expect("principal prn")
}

async fn insert_service_account(db: &DatabaseConnection, org: u128, id: u128, name: &str, micros: i64) {
    let uuid = Uuid::from_u128(id);
    principal::ActiveModel {
        id: Set(uuid),
        prn: Set(principal_prn(id).canonical()),
        kind: Set("service_account".to_string()),
        status: Set("active".to_string()),
        created_at: Set(at(micros)),
        updated_at: Set(at(micros)),
    }
    .insert(db)
    .await
    .expect("insert principal");
    service_account::ActiveModel {
        principal_id: Set(uuid),
        owner_org_id: Set(Some(Uuid::from_u128(org))),
        owner_team_id: Set(None),
        owner_project_id: Set(None),
        name: Set(name.to_string()),
        created_at: Set(at(micros)),
        updated_at: Set(at(micros)),
    }
    .insert(db)
    .await
    .expect("insert service account");
}

/// The six accounts of organization 100, and one account of organization 200.
async fn seed_service_accounts(db: &DatabaseConnection) {
    insert_org(db, 100, "parent", "parent", 0).await;
    insert_org(db, 200, "other", "other", 0).await;
    for (id, name, _slug, micros) in ROWS {
        insert_service_account(db, 100, id, name, micros).await;
    }
    insert_service_account(db, 200, 7, "beta", 0).await;
}

async fn account_ids(repo: &PgServiceAccountRepository, field: ServiceAccountSortField, direction: SortDirection, text: Option<&str>, limit: u64, offset: u64) -> Vec<Uuid> {
    let owner = TenancyNodeRef::Organization(OrganizationId::from_uuid(Uuid::from_u128(100)));
    let q = ListQuery {
        sort: Sort { field, direction },
        text: text.map(str::to_string),
        limit,
        offset,
    };
    repo.list_by_owner(&owner, &q)
        .await
        .expect("list service accounts")
        .iter()
        .map(|v| v.account.principal_id.uuid())
        .collect()
}

#[tokio::test]
async fn service_accounts_sort_by_each_field_in_both_directions() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_service_accounts(&db).await;
    let repo = PgServiceAccountRepository::new(db);
    for (field, ascending) in [(ServiceAccountSortField::CreatedAt, ORDERS[0].1), (ServiceAccountSortField::Name, ORDERS[1].1)] {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            let mut ids = Vec::new();
            for offset in [0, 2, 4, 6] {
                ids.extend(account_ids(&repo, field, direction, None, 2, offset).await);
            }
            let mut want: Vec<Uuid> = ascending.iter().copied().map(Uuid::from_u128).collect();
            if direction == SortDirection::Desc {
                want.reverse();
            }
            assert_eq!(ids, want, "{field:?} {direction:?}");
        }
    }
}

#[tokio::test]
async fn the_service_account_query_reads_the_name() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    seed_service_accounts(&db).await;
    let repo = PgServiceAccountRepository::new(db);
    for (text, expected) in [("BETA", &[1_u128, 2][..]), ("_", &[4][..])] {
        let mut ids = account_ids(&repo, ServiceAccountSortField::CreatedAt, SortDirection::Asc, Some(text), 50, 0).await;
        ids.sort();
        let want: Vec<Uuid> = expected.iter().copied().map(Uuid::from_u128).collect();
        assert_eq!(ids, want, "query {text:?}");
    }
}

/// `(id, created_at, expires_at, last_used_at)`, the times in microseconds from T.
const KEYS: [(u128, i64, Option<i64>, Option<i64>); 5] = [(1, 0, None, Some(0)), (2, 0, Some(1), None), (3, 1, Some(0), Some(1)), (4, 2, Some(0), None), (5, 3, None, Some(0))];

/// The ids of each sort: the field, the ascending order, the descending order. A missing time is
/// last in both directions.
const KEY_ORDERS: [(ApiKeySortField, [u128; 5], [u128; 5]); 3] = [
    (ApiKeySortField::CreatedAt, [1, 2, 3, 4, 5], [5, 4, 3, 2, 1]),
    (ApiKeySortField::ExpiresAt, [3, 4, 2, 1, 5], [2, 4, 3, 5, 1]),
    (ApiKeySortField::LastUsedAt, [1, 5, 3, 2, 4], [3, 5, 1, 4, 2]),
];

#[tokio::test]
async fn api_keys_sort_by_each_field_and_put_a_missing_time_last() {
    let Some((_node, db)) = support::start_migrated_postgres().await else {
        return;
    };
    insert_org(&db, 100, "parent", "parent", 0).await;
    insert_service_account(&db, 100, 9, "bot", 0).await;
    for (id, created, expires, last_used) in KEYS {
        api_key::ActiveModel {
            id: Set(Uuid::from_u128(id)),
            service_account_id: Set(Uuid::from_u128(9)),
            scope_org_id: Set(Some(Uuid::from_u128(100))),
            scope_team_id: Set(None),
            scope_project_id: Set(None),
            prefix: Set(format!("pk_{id}")),
            key_hash: Set(format!("{id:02x}")),
            status: Set("active".to_string()),
            expires_at: Set(expires.map(at)),
            last_used_at: Set(last_used.map(at)),
            created_at: Set(at(created)),
            revoked_at: Set(None),
            scope_actions: Set(None),
            scope_roles: Set(None),
        }
        .insert(&db)
        .await
        .expect("insert api key");
    }
    let repo = PgApiKeyRepository::new(db);
    let account = PrincipalId::from_prn(principal_prn(9));
    for (field, ascending, descending) in KEY_ORDERS {
        for (direction, expected) in [(SortDirection::Asc, ascending), (SortDirection::Desc, descending)] {
            let mut ids = Vec::new();
            for offset in [0, 2, 4] {
                let page = repo.list_by_service_account(&account, Sort { field, direction }, 2, offset).await.expect("list api keys");
                ids.extend(page.iter().map(|k| k.id.uuid()));
            }
            let want: Vec<Uuid> = expected.iter().copied().map(Uuid::from_u128).collect();
            assert_eq!(ids, want, "{field:?} {direction:?}");
        }
    }
}
