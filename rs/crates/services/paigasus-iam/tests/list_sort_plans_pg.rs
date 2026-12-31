// SPDX-License-Identifier: Apache-2.0

//! SMA-1134: the query plans of the sorted lists. This file checks that the statement of the
//! `EMAIL` sort reads the index that its sort expression names, and it measures the sorts that
//! have no index. It `EXPLAIN`s the exact statement of the adapter, not a copy that can drift.
//!
//! Measured limit: the keyset compares `(sort value, p.prn)`, and the two columns are in two
//! tables. So the planner applies it as a filter after the join, not as an index condition. For
//! this reason the statement of a later page has one more term, on the sort value alone. That
//! term is an index condition on `ix_user_email_lower`.
//!
//! **The measurements** are `#[ignore]`, so the normal suite does not run them:
//!
//! ```text
//! PAIGASUS_REQUIRE_DOCKER=1 cargo nextest run --release --locked -p paigasus-iam \
//!     --test list_sort_plans_pg --run-ignored only --no-capture
//! ```
//!
//! Each case is the median of "Execution Time" of five runs of `EXPLAIN (ANALYZE, BUFFERS)`.
//! Results of 2026-12-31 on the development Mac (release build, Postgres in Docker).
//!
//! **The rule:** a list gets an index only if a median of that list is more than 50 ms.
//! **Decision: no new index.** The largest median is 8.0 ms for the organizations and 3.6 ms for
//! the dead letters.
//!
//! Organizations, 10 000 rows, limit 200, median in ms:
//!
//! | sort | asc, offset 0 | asc, offset 9 800 | desc, offset 0 | desc, offset 9 800 |
//! |---|---|---|---|---|
//! | `CREATED_AT` | 1.209 | 2.423 | 1.948 | 2.613 |
//! | `NAME` | 4.878 | 8.027 | 4.840 | 7.983 |
//! | `SLUG` | 4.741 | 7.874 | 4.747 | 7.905 |
//!
//! `NAME` ascending at offset 0 with a query that matches one row: 6.198 ms.
//!
//! Dead letters, sort `PARKED_AT`, 10 000 parked rows (1 000 with no park time) and 50 000 other
//! rows, limit 200, median in ms:
//!
//! | direction | first page | page after row 5 000 |
//! |---|---|---|
//! | ascending | 3.115 | 2.180 |
//! | descending | 3.566 | 2.470 |
//!
//! Users, sort `EMAIL`, 10 000 rows, limit 50, median in ms, without and with the one more term
//! of the keyset:
//!
//! | case | without the term | with the term |
//! |---|---|---|
//! | ascending, first page | 0.156 | 0.123 |
//! | ascending, page after row 9 000 | 8.924 | 1.840 |
//! | descending, first page | 0.115 | 0.119 |
//! | descending, page after row 9 000 | 8.891 | 1.833 |
//!
//! Without the term, the deep page read 9 051 index rows and 29 000 buffers. With the term, it
//! reads the 1 001 index rows from the cursor to the end, and about 200 buffers. So the cost of
//! a later page still grows with the number of rows after the cursor.
//!
//! The test has its own Postgres server. The binary has `retries = 0` (`.config/nextest.toml`),
//! so a plan that changes from run to run is red at once.

mod support;

use chrono::{DateTime, Utc};
use paigasus_iam::adapters::persistence::pg_user_directory::search_statement;
use paigasus_iam::adapters::persistence::{pg_dead_letters, pg_organizations};
use paigasus_iam_core::{DeadLetterFilter, DeadLetterPosition, DeadLetterSortField, ListQuery, NodeSortField, Sort, SortDirection, UserSearchQuery, UserSortField, UserSortKey};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};

async fn explain(db: &DatabaseConnection, mut statement: Statement) -> String {
    statement.sql = format!("EXPLAIN {}", statement.sql);
    let rows = db.query_all_raw(statement).await.unwrap();
    rows.iter().map(|r| r.try_get::<String>("", "QUERY PLAN").unwrap()).collect::<Vec<_>>().join("\n")
}

/// 10 000 users with the emails `u<n>@x.io` and the names `User <n>`.
async fn seed_users(db: &DatabaseConnection) {
    db.execute_unprepared(
        "INSERT INTO principal (id, prn, kind, status, created_at, updated_at) \
         SELECT u, 'prn:pgs:iam:::principal/' || u::text, 'user', 'active', now(), now() \
         FROM (SELECT md5(n::text)::uuid AS u FROM generate_series(1, 10000) AS n) AS s;",
    )
    .await
    .unwrap();
    db.execute_unprepared(
        r#"INSERT INTO "user" (principal_id, email, display_name, created_at, updated_at)
           SELECT md5(n::text)::uuid, 'u' || n || '@x.io', 'User ' || n, now(), now() FROM generate_series(1, 10000) AS n;"#,
    )
    .await
    .unwrap();
    db.execute_unprepared(r#"ANALYZE principal; ANALYZE "user";"#).await.unwrap();
}

/// Runs `EXPLAIN (ANALYZE, BUFFERS)` five times. Prints the last plan and the median of
/// "Execution Time" in milliseconds.
async fn measure(db: &DatabaseConnection, label: &str, statement: Statement) {
    let mut times = Vec::new();
    let mut plan = String::new();
    for _ in 0..5 {
        let mut run = statement.clone();
        run.sql = format!("EXPLAIN (ANALYZE, BUFFERS) {}", run.sql);
        let rows = db.query_all_raw(run).await.unwrap();
        plan = rows.iter().map(|r| r.try_get::<String>("", "QUERY PLAN").unwrap()).collect::<Vec<_>>().join("\n");
        let time = plan
            .lines()
            .find_map(|l| l.trim().strip_prefix("Execution Time: "))
            .and_then(|t| t.strip_suffix(" ms"))
            .unwrap_or_else(|| panic!("no execution time: {plan}"));
        times.push(time.parse::<f64>().unwrap());
    }
    times.sort_by(f64::total_cmp);
    println!("===== {label}\n{plan}");
    println!("RESULT {label}: median={:.3} ms min={:.3} ms max={:.3} ms", times[2], times[0], times[4]);
}

#[tokio::test]
async fn the_email_sort_reads_its_index() {
    let Some((_pg, db)) = support::start_own_migrated_postgres().await else {
        return;
    };
    seed_users(&db).await;

    for direction in [SortDirection::Asc, SortDirection::Desc] {
        let second_page = UserSortKey {
            value: "u5000@x.io".to_string(),
            prn: "prn:pgs:iam:::principal/x".to_string(),
        };
        for after in [None, Some(second_page)] {
            let query = UserSearchQuery {
                text: String::new(),
                scope: None,
                after,
                limit: 50,
                sort: Sort {
                    field: UserSortField::Email,
                    direction,
                },
            };
            let plan = explain(&db, search_statement(&query)).await;
            println!("{direction:?}, after {:?}:\n{plan}", query.after);
            assert!(plan.contains("ix_user_email_lower"), "{direction:?} {:?}:\n{plan}", query.after);
            // A later page must start at the cursor in the index, not at the start of the index.
            if query.after.is_some() {
                let condition = plan.lines().skip_while(|l| !l.contains("ix_user_email_lower")).nth(1).unwrap_or_default();
                assert!(condition.contains("Index Cond") && condition.contains("u5000@x.io"), "{direction:?}:\n{plan}");
            }
        }
    }
}

#[tokio::test]
#[ignore = "a measurement, not a check; see the module comment"]
async fn measure_list_organizations_at_10_000_rows() {
    let Some((_pg, db)) = support::start_own_migrated_postgres().await else {
        return;
    };
    // The names and the slugs are in another order than `created_at`. Row 4242 has the only name
    // that holds "needle".
    db.execute_unprepared(
        "INSERT INTO organization (id, prn, slug, name, status, created_at, updated_at) \
         SELECT md5(n::text)::uuid, 'prn:pgs:iam:::organization/' || md5(n::text)::uuid::text, \
                's-' || md5('slug' || n::text), \
                CASE WHEN n = 4242 THEN 'Needle ' ELSE 'Org ' END || md5('name' || n::text), \
                'active', timestamptz '2026-01-01' + n * interval '1 second', now() \
         FROM generate_series(1, 10000) AS n;",
    )
    .await
    .unwrap();
    db.execute_unprepared("ANALYZE organization;").await.unwrap();

    for field in [NodeSortField::CreatedAt, NodeSortField::Name, NodeSortField::Slug] {
        for direction in [SortDirection::Asc, SortDirection::Desc] {
            for offset in [0, 9800] {
                let query = ListQuery {
                    sort: Sort { field, direction },
                    text: None,
                    limit: 200,
                    offset,
                };
                let label = format!("organizations {field:?} {direction:?} offset {offset}");
                measure(&db, &label, pg_organizations::list_statement(&query)).await;
            }
        }
    }
    let query = ListQuery {
        sort: Sort {
            field: NodeSortField::Name,
            direction: SortDirection::Asc,
        },
        text: Some("needle".to_string()),
        limit: 200,
        offset: 0,
    };
    measure(&db, "organizations Name Asc offset 0 query needle", pg_organizations::list_statement(&query)).await;
}

#[tokio::test]
#[ignore = "a measurement, not a check; see the module comment"]
async fn measure_the_parked_at_sort_at_10_000_rows() {
    let Some((_pg, db)) = support::start_own_migrated_postgres().await else {
        return;
    };
    // 60 000 rows. Each sixth row is parked (10 000). Each tenth parked row has no park time.
    db.execute_unprepared(
        "INSERT INTO event_outbox (id, occurred_at, event_type, aggregate_prn, payload, published_at, parked, parked_at) \
         SELECT md5(n::text)::uuid, now(), 'iam.test', 'prn:pgs:iam:::organization/x', '{}', \
                CASE WHEN n % 6 = 0 THEN NULL ELSE now() END, \
                n % 6 = 0, \
                CASE WHEN n % 6 = 0 AND n % 60 <> 0 THEN timestamptz '2026-01-01' + n * interval '1 second' END \
         FROM generate_series(1, 60000) AS n;",
    )
    .await
    .unwrap();
    db.execute_unprepared("ANALYZE event_outbox;").await.unwrap();

    for direction in [SortDirection::Asc, SortDirection::Desc] {
        let order = match direction {
            SortDirection::Asc => "ASC",
            SortDirection::Desc => "DESC",
        };
        let row = db
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                format!(
                    "SELECT id, parked_at FROM event_outbox WHERE parked = true \
                     ORDER BY COALESCE(parked_at, 'epoch'::timestamptz) {order}, id {order} OFFSET 4999 LIMIT 1"
                ),
            ))
            .await
            .unwrap()
            .unwrap();
        let middle = DeadLetterPosition {
            id: row.try_get("", "id").unwrap(),
            parked_at: row.try_get::<Option<DateTime<Utc>>>("", "parked_at").unwrap(),
        };
        for (page, cursor) in [("first page", None), ("middle page", Some(middle))] {
            let filter = DeadLetterFilter {
                event_type: None,
                parked_from: None,
                parked_to: None,
                cursor,
                sort: Sort {
                    field: DeadLetterSortField::ParkedAt,
                    direction,
                },
                limit: 200,
            };
            measure(&db, &format!("dead letters ParkedAt {direction:?} {page}"), pg_dead_letters::list_statement(&filter)).await;
        }
    }
}

#[tokio::test]
#[ignore = "a measurement, not a check; see the module comment"]
async fn measure_a_deep_email_page_at_10_000_users() {
    let Some((_pg, db)) = support::start_own_migrated_postgres().await else {
        return;
    };
    seed_users(&db).await;

    for direction in [SortDirection::Asc, SortDirection::Desc] {
        let order = match direction {
            SortDirection::Asc => "ASC",
            SortDirection::Desc => "DESC",
        };
        let row = db
            .query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                format!(
                    r#"SELECT lower(u.email COLLATE "C") AS value, p.prn AS prn FROM "user" u JOIN principal p ON p.id = u.principal_id
                       ORDER BY lower(u.email COLLATE "C") {order}, p.prn COLLATE "C" {order} OFFSET 8999 LIMIT 1"#
                ),
            ))
            .await
            .unwrap()
            .unwrap();
        let deep = UserSortKey {
            value: row.try_get("", "value").unwrap(),
            prn: row.try_get("", "prn").unwrap(),
        };
        for (page, after) in [("first page", None), ("page after row 9000", Some(deep))] {
            let query = UserSearchQuery {
                text: String::new(),
                scope: None,
                after,
                limit: 50,
                sort: Sort {
                    field: UserSortField::Email,
                    direction,
                },
            };
            measure(&db, &format!("users Email {direction:?} {page}"), search_statement(&query)).await;
        }
    }
}
